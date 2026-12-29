//! Purpose: Serve control requests and CAN traffic to local clients.
//! Constraints: A connection closes on its first malformed line. Otherwise a web page could reach the broker by hiding commands in an HTTP request body.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    collections::HashMap,
    io,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};
use tracing::{debug, info};
use vcan_core::CanFrame;
use vcan_protocol::{
    VERSION,
    control::{Command, DataOpened, MAX_LINE, OpenData, Reply, Request},
    data::{HEADER_LEN, Message, TxErrorReason},
};

use crate::{Broker, ClientId, Interface, Subscriber};

/// Frames one client may have waiting for one interface before its connection is no longer read.
const TX_QUEUE: usize = 64;
/// Frames of one client that may wait for their outcome. Long enough that a frame lost inside the
/// adapter, whose outcome takes a second, does not hold up the frames after it.
const TX_PIPELINE: usize = 8192;
/// Messages written to a client in one system call.
const WRITE_BATCH: usize = 256;
/// Time allowed to deliver the last messages to a departing client.
const FLUSH: Duration = Duration::from_secs(1);

type FrameQueue = mpsc::Sender<(u32, CanFrame)>;

impl Broker {
    /// Serves clients until a shutdown request arrives, then stops every interface.
    pub async fn serve(self: &Arc<Self>, listener: TcpListener, queue: usize) -> io::Result<()> {
        info!(address = %listener.local_addr()?, "broker ready");
        loop {
            tokio::select! {
                () = self.shutdown.notified() => break,
                accepted = listener.accept() => {
                    // A failed accept concerns that client only.
                    let Ok((stream, peer)) = accepted else { continue };
                    let broker = self.clone();
                    tokio::spawn(async move {
                        if let Err(error) = broker.connection(stream, queue).await {
                            debug!(%peer, %error, "connection ended");
                        }
                    });
                }
            }
        }
        self.stop_all().await;
        self.release_kernel().await;
        info!("broker stopped");
        Ok(())
    }

    async fn connection(self: Arc<Self>, stream: TcpStream, queue: usize) -> io::Result<()> {
        stream.set_nodelay(true)?;
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        loop {
            let mut line = Vec::new();
            (&mut read)
                .take(MAX_LINE as u64)
                .read_until(b'\n', &mut line)
                .await?;
            if line.is_empty() {
                return Ok(());
            }
            let request = match serde_json::from_slice::<Request>(&line) {
                Ok(request) if request.version == VERSION => request,
                Ok(request) => {
                    let text = format!("unsupported protocol version {}", request.version);
                    return reply(&mut write, &Reply::new::<()>(Err(text))).await;
                }
                Err(error) => {
                    let text = format!("malformed request: {error}");
                    return reply(&mut write, &Reply::new::<()>(Err(text))).await;
                }
            };
            let answer = match request.command {
                Command::OpenData(request) => match self.attach(&request, queue) {
                    Ok(session) => {
                        let opened = DataOpened {
                            interface_ids: session.interfaces.iter().map(|i| i.id).collect(),
                        };
                        reply(&mut write, &Reply::new(Ok(opened))).await?;
                        return session.run(read, write).await;
                    }
                    Err(error) => Reply::new::<()>(Err(error)),
                },
                Command::Shutdown => {
                    reply(&mut write, &Reply::new(Ok(()))).await?;
                    self.request_shutdown();
                    return Ok(());
                }
                Command::Status => Reply::new(Ok(self.status())),
                Command::Scan => Reply::new(self.scan().await),
                Command::Bind { config } => Reply::new(self.bind(config).await),
                Command::Unbind { interface } => Reply::new(self.unbind(&interface).await),
                Command::Start { interface, bitrate } => {
                    Reply::new(self.start(&interface, bitrate).await)
                }
                Command::Stop { interface } => Reply::new(self.stop(&interface).await),
                Command::StartAll => Reply::new(self.start_all().await),
                Command::StopAll => {
                    self.stop_all().await;
                    Reply::new(Ok(()))
                }
                Command::CreateVirtualRange {
                    prefix,
                    first,
                    last,
                } => Reply::new(self.create_range(&prefix, first, last).await),
                Command::DeleteVirtual { interface } => {
                    Reply::new(self.delete_virtual(&interface).await)
                }
            };
            reply(&mut write, &answer).await?;
        }
    }

    /// Subscribes a client to its interfaces. Either all of them are joined and locked as requested, or none.
    fn attach(self: &Arc<Self>, request: &OpenData, queue: usize) -> Result<Session, String> {
        if request.interfaces.is_empty() {
            return Err("name at least one interface".into());
        }
        let mut interfaces: Vec<Arc<Interface>> = Vec::new();
        for name in &request.interfaces {
            let interface = self.get(name)?;
            if interfaces.iter().any(|item| item.id == interface.id) {
                return Err(format!("{name} is listed twice"));
            }
            interfaces.push(interface);
        }
        let client = self.new_client();
        let (messages, receiver) = mpsc::channel(queue);
        self.clients.fetch_add(1, Ordering::Relaxed);
        // From here on, dropping the session undoes everything.
        let session = Session {
            broker: self.clone(),
            client,
            interfaces,
            messages,
            receiver: Some(receiver),
            dropped: Arc::default(),
        };
        for interface in &session.interfaces {
            if request.exclusive_tx && !interface.lock_tx(client) {
                return Err(format!("{} is reserved by another client", interface.name));
            }
        }
        for interface in &session.interfaces {
            interface.bus.subscribe(Subscriber {
                client,
                queue: session.messages.clone(),
                dropped: session.dropped.clone(),
                receive_own: request.receive_own,
                filters: request.filters.clone(),
            });
        }
        info!(client, name = %request.client, interfaces = ?request.interfaces, "client joined");
        Ok(session)
    }
}

async fn reply(write: &mut OwnedWriteHalf, reply: &Reply) -> io::Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    write.write_all(&line).await
}

/// One client's membership of its interfaces. Dropping it leaves them and releases any transmit lock.
struct Session {
    broker: Arc<Broker>,
    client: ClientId,
    interfaces: Vec<Arc<Interface>>,
    messages: mpsc::Sender<Message>,
    receiver: Option<mpsc::Receiver<Message>>,
    dropped: Arc<AtomicU32>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for interface in &self.interfaces {
            interface.bus.unsubscribe(self.client);
            interface.unlock_tx(self.client);
        }
        self.broker.clients.fetch_sub(1, Ordering::Relaxed);
        debug!(client = self.client, "client left");
    }
}

impl Session {
    async fn run(
        mut self,
        read: BufReader<OwnedReadHalf>,
        write: OwnedWriteHalf,
    ) -> io::Result<()> {
        let Some(receiver) = self.receiver.take() else {
            return Ok(());
        };
        let mut writer = tokio::spawn(write_messages(write, receiver, self.dropped.clone()));
        // One queue per interface, so a stalled adapter does not hold up the others.
        let mut queues = HashMap::new();
        let mut workers: Vec<JoinHandle<()>> = Vec::new();
        for interface in &self.interfaces {
            let (queue, frames) = mpsc::channel(TX_QUEUE);
            queues.insert(interface.id, queue);
            workers.push(tokio::spawn(transmit(
                interface.clone(),
                self.client,
                frames,
                self.messages.clone(),
            )));
        }
        let outcome = self.read_messages(read, &queues).await;
        // Frames already accepted are still sent, so a client may send and leave.
        drop(queues);
        for worker in workers {
            let _ = worker.await;
        }
        drop(self);
        if timeout(FLUSH, &mut writer).await.is_err() {
            writer.abort();
        }
        outcome
    }

    async fn read_messages(
        &self,
        mut read: BufReader<OwnedReadHalf>,
        queues: &HashMap<u32, FrameQueue>,
    ) -> io::Result<()> {
        let invalid = |error| io::Error::new(io::ErrorKind::InvalidData, error);
        loop {
            let mut header = [0; HEADER_LEN];
            match read.read_exact(&mut header).await {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                other => other?,
            };
            let mut payload = vec![0; Message::payload_len(&header).map_err(invalid)?];
            read.read_exact(&mut payload).await?;
            let Message::Frame {
                interface,
                sequence,
                frame,
            } = Message::decode(&header, &payload).map_err(invalid)?
            else {
                continue;
            };
            if let Some(queue) = queues.get(&interface) {
                let _ = queue.send((sequence, frame)).await;
            } else {
                let error = Message::TxError {
                    interface,
                    sequence,
                    reason: TxErrorReason::UnknownInterface,
                };
                let _ = self.messages.send(error).await;
            }
        }
    }
}

/// Submits a client's frames in order, and reports each outcome in the same order.
async fn transmit(
    interface: Arc<Interface>,
    client: ClientId,
    mut frames: mpsc::Receiver<(u32, CanFrame)>,
    messages: mpsc::Sender<Message>,
) {
    let (submitted, mut waiting) = mpsc::channel(TX_PIPELINE);
    let submit = async {
        while let Some((sequence, frame)) = frames.recv().await {
            let outcome = interface.submit(client, frame).await;
            if submitted.send((sequence, outcome)).await.is_err() {
                break;
            }
        }
        drop(submitted);
    };
    let complete = async {
        while let Some((sequence, outcome)) = waiting.recv().await {
            let outcome = match outcome {
                Ok(frame) => interface.complete(client, sequence, frame).await,
                Err(reason) => Err(reason),
            };
            if let Err(reason) = outcome {
                // Fails only when the client is gone. Its remaining frames are still sent.
                let _ = messages
                    .send(Message::TxError {
                        interface: interface.id,
                        sequence,
                        reason,
                    })
                    .await;
            }
        }
    };
    tokio::join!(submit, complete);
}

async fn write_messages(
    mut write: OwnedWriteHalf,
    mut messages: mpsc::Receiver<Message>,
    dropped: Arc<AtomicU32>,
) {
    let mut reported = 0;
    let mut batch = Vec::new();
    let mut bytes = Vec::new();
    while messages.recv_many(&mut batch, WRITE_BATCH).await > 0 {
        bytes.clear();
        for message in batch.drain(..) {
            message.encode(&mut bytes);
        }
        let total = dropped.load(Ordering::Relaxed);
        if total != reported {
            reported = total;
            Message::Dropped { total }.encode(&mut bytes);
        }
        if write.write_all(&bytes).await.is_err() {
            return;
        }
    }
}

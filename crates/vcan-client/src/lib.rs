//! Purpose: Blocking client for the broker.
//! Rationale: No async runtime, so command-line tools, the GUI worker and later C and Python bindings can use it directly.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

mod launch;

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

use serde::de::DeserializeOwned;
use thiserror::Error;
use vcan_core::{CanError, CanFrame};
use vcan_protocol::{
    control::{BrokerStatus, Command, DataOpened, OpenData, Reply, Request},
    data::{HEADER_LEN, Message},
};

pub use launch::{ensure_running, shutdown, spawn_beside};
pub use vcan_protocol as protocol;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Generous, because starting every interface or scanning USB takes time.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("cannot reach the broker: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Rejected(String),
    #[error("protocol error: {0}")]
    Protocol(#[from] CanError),
}

/// A control connection.
pub struct Control {
    stream: BufReader<TcpStream>,
}

impl Control {
    pub fn connect(address: SocketAddr) -> Result<Self, ClientError> {
        let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        Ok(Self {
            stream: BufReader::new(stream),
        })
    }

    pub fn request<T: DeserializeOwned>(&mut self, command: Command) -> Result<T, ClientError> {
        let mut line = serde_json::to_vec(&Request::from(command)).map_err(io::Error::from)?;
        line.push(b'\n');
        self.stream.get_mut().write_all(&line)?;
        let mut answer = String::new();
        if self.stream.read_line(&mut answer)? == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        let reply: Reply = serde_json::from_str(&answer).map_err(io::Error::from)?;
        reply.into_result().map_err(ClientError::Rejected)
    }

    pub fn status(&mut self) -> Result<BrokerStatus, ClientError> {
        self.request(Command::Status)
    }

    /// Joins interfaces. The ids returned are in the order requested.
    pub fn open_data(
        mut self,
        request: OpenData,
    ) -> Result<(DataSender, DataReceiver, Vec<u32>), ClientError> {
        let opened: DataOpened = self.request(Command::OpenData(request))?;
        let sender = DataSender {
            stream: self.stream.get_ref().try_clone()?,
            buffer: Vec::new(),
        };
        let receiver = DataReceiver {
            buffer: self.stream.buffer().to_vec(),
            stream: self.stream.into_inner(),
        };
        Ok((sender, receiver, opened.interface_ids))
    }
}

pub struct DataSender {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl DataSender {
    /// Hands a frame to the broker. A failure to transmit arrives later as [`Message::TxError`].
    pub fn send(&mut self, interface: u32, sequence: u32, frame: CanFrame) -> io::Result<()> {
        self.buffer.clear();
        let message = Message::Frame {
            interface,
            sequence,
            frame,
        };
        message.encode(&mut self.buffer);
        self.stream.write_all(&self.buffer)
    }
}

pub struct DataReceiver {
    stream: TcpStream,
    /// Bytes read but not yet decoded. Kept across timeouts, so none are lost.
    buffer: Vec<u8>,
}

impl DataReceiver {
    /// Waits for the next message. Returns `None` if none arrives in time.
    ///
    /// Windows may round short waits up to about half a second.
    pub fn recv(&mut self, wait: Duration) -> Result<Option<Message>, ClientError> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(message) = self.decode()? {
                return Ok(Some(message));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.stream
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            let mut chunk = [0; 16 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if left.is_zero() || Instant::now() >= deadline {
                        return Ok(None);
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn decode(&mut self) -> Result<Option<Message>, ClientError> {
        let Some((header, rest)) = self.buffer.split_first_chunk::<HEADER_LEN>() else {
            return Ok(None);
        };
        let length = Message::payload_len(header)?;
        let Some(payload) = rest.get(..length) else {
            return Ok(None);
        };
        let message = Message::decode(header, payload)?;
        self.buffer.drain(..HEADER_LEN + length);
        Ok(Some(message))
    }
}

//! Purpose: One tool's membership of its broker interfaces.
//! Rationale: Each tool connection is a broker client of its own, so transmit locks, queues and drop counts apply to it unchanged.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    io,
    net::{Shutdown, SocketAddr, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use tracing::{info, warn};
use vcan_client::{
    ClientError, Control, DataReceiver, DataSender,
    protocol::{
        control::{InterfaceInfo, OpenData},
        data::{Message, TxErrorReason},
    },
};
use vcan_core::CanFrame;

/// How soon a forwarding thread notices that its tool has left.
const POLL: Duration = Duration::from_millis(500);

/// Sends a tool's frames.
pub struct Transmitter {
    sender: DataSender,
    interfaces: Vec<u32>,
    sequence: u32,
}

impl Transmitter {
    /// Sends a frame. A `bus` that does not exist is ignored.
    pub fn send(&mut self, bus: usize, frame: CanFrame) -> io::Result<()> {
        let sequence = self.next_sequence();
        self.send_as(bus, sequence, frame)
    }

    /// Zero marks frames of other clients, so it is left out.
    pub fn next_sequence(&mut self) -> u32 {
        self.sequence = self.sequence.wrapping_add(1).max(1);
        self.sequence
    }

    pub fn send_as(&mut self, bus: usize, sequence: u32, frame: CanFrame) -> io::Result<()> {
        match self.interfaces.get(bus) {
            Some(&interface) => self.sender.send(interface, sequence, frame),
            None => Ok(()),
        }
    }
}

/// What the broker reports to a tool. `bus` is the position in the requested list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// `sequence` is zero unless this is the tool's own frame.
    Frame {
        bus: usize,
        sequence: u32,
        frame: CanFrame,
    },
    NotSent {
        sequence: u32,
        reason: TxErrorReason,
    },
    /// Frames were lost because the tool reads too slowly.
    Lost,
}

pub struct Receiver {
    receiver: DataReceiver,
    interfaces: Vec<u32>,
    tool: String,
    lost: u32,
    last_error: Option<TxErrorReason>,
}

impl Receiver {
    fn next(&mut self) -> Result<Option<Event>, ClientError> {
        let event = match self.receiver.recv(POLL)? {
            None => return Ok(None),
            Some(Message::Frame {
                interface,
                sequence,
                frame,
            }) => {
                if sequence != 0 {
                    self.last_error = None;
                }
                let bus = self.interfaces.iter().position(|&id| id == interface);
                return Ok(bus.map(|bus| Event::Frame {
                    bus,
                    sequence,
                    frame,
                }));
            }
            Some(Message::TxError {
                sequence, reason, ..
            }) => {
                if self.last_error.replace(reason) != Some(reason) {
                    warn!(tool = %self.tool, ?reason, "frame not sent");
                }
                Event::NotSent { sequence, reason }
            }
            Some(Message::Dropped { total }) => {
                self.lost = total;
                Event::Lost
            }
        };
        Ok(Some(event))
    }

    /// Runs `deliver` for each event on a new thread until it fails, `stop` is set or the broker goes away. Then runs `ended`.
    pub fn forward(
        mut self,
        stop: Arc<AtomicBool>,
        mut deliver: impl FnMut(Event) -> io::Result<()> + Send + 'static,
        ended: impl FnOnce() + Send + 'static,
    ) {
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match self.next() {
                    Ok(None) => {}
                    Ok(Some(event)) => {
                        if deliver(event).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        warn!(tool = %self.tool, %error, "broker connection lost");
                        break;
                    }
                }
            }
            if self.lost > 0 {
                warn!(tool = %self.tool, frames = self.lost, "tool read too slowly, frames lost");
            }
            ended();
        });
    }
}

/// Joins interfaces on behalf of a tool.
pub fn join(
    broker: SocketAddr,
    tool: &str,
    names: &[String],
    receive_own: bool,
) -> Result<(Transmitter, Receiver), ClientError> {
    let (sender, receiver, interfaces) = Control::connect(broker)?.open_data(OpenData {
        interfaces: names.to_vec(),
        client: tool.to_owned(),
        receive_own,
        ..OpenData::default()
    })?;
    info!(%tool, interfaces = ?names, "tool connected");
    let transmitter = Transmitter {
        sender,
        interfaces: interfaces.clone(),
        sequence: 0,
    };
    let receiver = Receiver {
        receiver,
        interfaces,
        tool: tool.to_owned(),
        lost: 0,
        last_error: None,
    };
    Ok((transmitter, receiver))
}

/// Purpose: Report that a tool wants a bitrate the interface does not use.
/// Rationale: Other programs share the interface, so one tool does not get to change it.
/// Reference: plans/20261226_161353_native-tool-access.md
pub fn check_bitrate(tool: &str, interface: &InterfaceInfo, wanted: u32) {
    if let Some(physical) = &interface.physical
        && physical.bitrate != wanted
    {
        warn!(
            %tool, interface = %interface.name, wanted, actual = physical.bitrate,
            "tool asked for another bitrate, the interface keeps its own"
        );
    }
}

/// Ends a tool's connection, which also wakes the thread that reads it.
pub fn hang_up(stream: &TcpStream) {
    // Fails only when the connection is gone already.
    let _ = stream.shutdown(Shutdown::Both);
}

/// Purpose: Count frames a tool's protocol cannot express, and report the total when the tool leaves.
/// Reference: plans/20261226_161353_native-tool-access.md
pub struct Skipped {
    tool: String,
    kind: &'static str,
    frames: u64,
}

impl Skipped {
    pub fn new(tool: &str, kind: &'static str) -> Self {
        Self {
            tool: tool.to_owned(),
            kind,
            frames: 0,
        }
    }

    pub fn note(&mut self) {
        self.frames += 1;
    }
}

impl Drop for Skipped {
    fn drop(&mut self) {
        if self.frames > 0 {
            warn!(tool = %self.tool, frames = self.frames, "skipped {} the tool cannot receive", self.kind);
        }
    }
}

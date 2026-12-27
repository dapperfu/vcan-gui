//! Purpose: Offer the simulated adapters over USB/IP, so that a virtual host controller can plug them in.
//! Rationale: To Windows and to every tool they are then ordinary USB devices.
//! Constraints: Protocol version 1.1.1. All header values are big-endian.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    collections::{BTreeSet, VecDeque},
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tracing::{info, warn};
use vcan_client::protocol::control::InterfaceInfo;

use crate::{
    adapter::{Adapter, Host, Setup},
    gateway::interfaces,
    gs_usb,
    session::hang_up,
};

const VERSION: u16 = 0x0111;
const LIST_REQUEST: u16 = 0x8005;
const LIST_REPLY: u16 = 0x0005;
const IMPORT_REQUEST: u16 = 0x8003;
const IMPORT_REPLY: u16 = 0x0003;
const BUS_ID_LENGTH: usize = 32;

const STATUS_OK: u32 = 0;
const STATUS_BUSY: u32 = 2;
const STATUS_NO_DEVICE: u32 = 4;

const SUBMIT: u32 = 1;
const UNLINK: u32 = 2;
const SUBMIT_REPLY: u32 = 3;
const UNLINK_REPLY: u32 = 4;

// Results are negative Linux error numbers.
const STALLED: i32 = -32;
const TOO_LONG: i32 = -75;
const UNLINKED: i32 = -104;

/// Largest transfer accepted from the host. A frame has at most 80 bytes.
const MAX_TRANSFER: usize = 1 << 16;
/// Packets kept for a tool that reads too slowly.
const MAX_READY: usize = 4096;

/// Names of the adapters that are plugged in. Each can be plugged in once.
#[derive(Clone, Default)]
pub struct Attached(Arc<Mutex<BTreeSet<String>>>);

struct Claim {
    attached: Attached,
    name: String,
}

impl Attached {
    pub fn names(&self) -> Vec<String> {
        lock(&self.0).iter().cloned().collect()
    }

    fn claim(&self, name: &str) -> Option<Claim> {
        let claimed = lock(&self.0).insert(name.to_owned());
        claimed.then(|| Claim {
            attached: self.clone(),
            name: name.to_owned(),
        })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        lock(&self.attached.0).remove(&self.name);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves one USB/IP connection.
pub fn client(broker: SocketAddr, attached: &Attached, mut stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let [v0, v1, c0, c1, ..] = read::<8>(&mut stream)?;
    if u16::from_be_bytes([v0, v1]) != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a USB/IP client",
        ));
    }
    match u16::from_be_bytes([c0, c1]) {
        LIST_REQUEST => {
            let list = offered(broker)?;
            let mut reply = operation(LIST_REPLY, STATUS_OK);
            reply.extend((list.len() as u32).to_be_bytes());
            for (number, item) in &list {
                reply.extend(device(*number, &item.name));
                reply.extend([0xFF, 0xFF, 0xFF, 0]);
            }
            stream.write_all(&reply)
        }
        IMPORT_REQUEST => {
            let id = read::<BUS_ID_LENGTH>(&mut stream)?;
            let id = id.split(|&byte| byte == 0).next().unwrap_or_default();
            let list = offered(broker)?;
            let found = list.iter().find(|(_, item)| item.name.as_bytes() == id);
            let Some((number, item)) = found else {
                return stream.write_all(&operation(IMPORT_REPLY, STATUS_NO_DEVICE));
            };
            let Some(_claim) = attached.claim(&item.name) else {
                return stream.write_all(&operation(IMPORT_REPLY, STATUS_BUSY));
            };
            let mut reply = operation(IMPORT_REPLY, STATUS_OK);
            reply.extend(device(*number, &item.name));
            stream.write_all(&reply)?;
            info!(interface = %item.name, "adapter plugged in");
            let result = transfers(broker, &item.name, stream);
            info!(interface = %item.name, "adapter unplugged");
            result
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown USB/IP operation",
        )),
    }
}

/// The interfaces with their device numbers. Their names always fit in a bus id.
fn offered(broker: SocketAddr) -> io::Result<Vec<(u32, InterfaceInfo)>> {
    let list = interfaces(broker).map_err(io::Error::other)?;
    Ok((1..).zip(list).collect())
}

fn read<const N: usize>(stream: &mut TcpStream) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn operation(code: u16, status: u32) -> Vec<u8> {
    let mut bytes = VERSION.to_be_bytes().to_vec();
    bytes.extend(code.to_be_bytes());
    bytes.extend(status.to_be_bytes());
    bytes
}

fn device(number: u32, name: &str) -> Vec<u8> {
    const BUS: u32 = 1;
    const FULL_SPEED: u32 = 2;
    let mut bytes = format!("/vcan-rs/{name}").into_bytes();
    bytes.resize(256, 0);
    bytes.extend(name.as_bytes());
    bytes.resize(256 + BUS_ID_LENGTH, 0);
    for value in [BUS, number, FULL_SPEED] {
        bytes.extend(value.to_be_bytes());
    }
    for value in [
        gs_usb::VENDOR_ID,
        gs_usb::PRODUCT_ID,
        gs_usb::DEVICE_VERSION,
    ] {
        bytes.extend(value.to_be_bytes());
    }
    // Class, subclass, protocol, active configuration, configurations, interfaces.
    bytes.extend([0, 0, 0, 1, 1, 1]);
    bytes
}

fn reply_header(command: u32, sequence: u32, status: i32, length: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(48 + length);
    for value in [command, sequence, 0, 0, 0, status as u32, length as u32] {
        bytes.extend(value.to_be_bytes());
    }
    bytes.resize(48, 0);
    bytes
}

/// A read that waits for a packet.
struct Waiting {
    sequence: u32,
    length: usize,
}

struct Pipe {
    stream: TcpStream,
    waiting: VecDeque<Waiting>,
    ready: VecDeque<Vec<u8>>,
    lost: bool,
}

impl Pipe {
    fn reply(&mut self, sequence: u32, status: i32, data: &[u8]) -> io::Result<()> {
        let mut bytes = reply_header(SUBMIT_REPLY, sequence, status, data.len());
        bytes.extend(data);
        self.stream.write_all(&bytes)
    }

    fn complete(&mut self, waiting: &Waiting, packet: &[u8]) -> io::Result<()> {
        if packet.len() > waiting.length {
            return self.reply(waiting.sequence, TOO_LONG, &[]);
        }
        self.reply(waiting.sequence, 0, packet)
    }
}

/// The host side of one adapter: reads that wait for packets, or packets that wait for reads.
#[derive(Clone)]
struct Link(Arc<Mutex<Pipe>>);

impl Link {
    fn read(&self, waiting: Waiting) -> io::Result<()> {
        let mut pipe = lock(&self.0);
        match pipe.ready.pop_front() {
            Some(packet) => pipe.complete(&waiting, &packet),
            None => {
                pipe.waiting.push_back(waiting);
                Ok(())
            }
        }
    }

    fn cancel(&self, sequence: u32, target: u32) -> io::Result<()> {
        let mut pipe = lock(&self.0);
        let position = pipe.waiting.iter().position(|item| item.sequence == target);
        let status = match position {
            Some(position) => {
                pipe.waiting.remove(position);
                UNLINKED
            }
            // Completed already.
            None => 0,
        };
        pipe.stream
            .write_all(&reply_header(UNLINK_REPLY, sequence, status, 0))
    }
}

impl Host for Link {
    fn deliver(&self, mut packet: Vec<u8>) -> io::Result<()> {
        let mut pipe = lock(&self.0);
        if pipe.ready.len() == MAX_READY {
            pipe.lost = true;
            return Ok(());
        }
        if std::mem::take(&mut pipe.lost) {
            gs_usb::mark_overflow(&mut packet);
        }
        match pipe.waiting.pop_front() {
            Some(waiting) => pipe.complete(&waiting, &packet),
            None => {
                pipe.ready.push_back(packet);
                Ok(())
            }
        }
    }

    fn note_loss(&self) {
        lock(&self.0).lost = true;
    }

    fn clear(&self) {
        let mut pipe = lock(&self.0);
        pipe.ready.clear();
        pipe.lost = false;
    }

    fn unplug(&self) {
        warn!("adapter removed because the broker went away");
        hang_up(&lock(&self.0).stream);
    }
}

fn transfers(broker: SocketAddr, name: &str, mut stream: TcpStream) -> io::Result<()> {
    let link = Link(Arc::new(Mutex::new(Pipe {
        stream: stream.try_clone()?,
        waiting: VecDeque::new(),
        ready: VecDeque::new(),
        lost: false,
    })));
    let mut adapter = Adapter::new(broker, name, link.clone());
    let mut data = Vec::new();
    loop {
        let mut header = [0; 48];
        match stream.read_exact(&mut header) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            result => result?,
        }
        let (fields, setup) = header.split_at(40);
        let mut words = [0; 10];
        for (word, bytes) in words.iter_mut().zip(fields.as_chunks().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        let [command, sequence, _, direction, endpoint, _, length, ..] = words;
        match command {
            SUBMIT => {
                let length = length as usize;
                let reads = direction == 1;
                data.clear();
                if !reads {
                    if length > MAX_TRANSFER {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "transfer too long",
                        ));
                    }
                    data.resize(length, 0);
                    stream.read_exact(&mut data)?;
                }
                match (endpoint, reads) {
                    (0, _) => {
                        let setup = Setup::new(setup.try_into().unwrap_or_default());
                        let result = adapter.control(setup, &data);
                        let mut pipe = lock(&link.0);
                        match result {
                            Ok(reply) if reads => {
                                pipe.reply(sequence, 0, &reply[..reply.len().min(length)])?
                            }
                            Ok(_) => pipe.accepted(sequence, length)?,
                            Err(_) => pipe.reply(sequence, STALLED, &[])?,
                        }
                    }
                    (gs_usb::ENDPOINT_IN, true) => link.read(Waiting { sequence, length })?,
                    (gs_usb::ENDPOINT_OUT, false) => {
                        adapter.transmit(&data)?;
                        lock(&link.0).accepted(sequence, length)?;
                    }
                    _ => lock(&link.0).reply(sequence, STALLED, &[])?,
                }
            }
            UNLINK => link.cancel(sequence, words[5])?,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown USB/IP command",
                ));
            }
        }
    }
}

impl Pipe {
    /// Confirms a write. The length is reported, but no data follows.
    fn accepted(&mut self, sequence: u32, length: usize) -> io::Result<()> {
        self.stream
            .write_all(&reply_header(SUBMIT_REPLY, sequence, 0, length))
    }
}

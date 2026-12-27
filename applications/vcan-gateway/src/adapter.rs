//! Purpose: One simulated gs_usb adapter, which joins its broker interface while a tool has it started.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use tracing::{debug, warn};
use vcan_client::protocol::{control::InterfaceInfo, data::TxErrorReason};
use vcan_core::{InterfaceState, host_time_ns};

use crate::{
    gateway::interfaces,
    gs_usb::{self, Format, feature, request},
    session::{Event, Skipped, Transmitter, check_bitrate, join},
};

/// Limit for frames whose outcome is unknown. Tools have far fewer in flight.
const MAX_UNCONFIRMED: usize = 1024;

/// A USB control request.
#[derive(Debug, Clone, Copy)]
pub struct Setup {
    pub kind: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
}

impl Setup {
    pub fn new(bytes: [u8; 8]) -> Self {
        let [kind, request, value @ .., _, _] = bytes;
        let [v0, v1, i0, i1] = value;
        Self {
            kind,
            request,
            value: u16::from_le_bytes([v0, v1]),
            index: u16::from_le_bytes([i0, i1]),
        }
    }
}

/// The request is not supported, or its content is invalid.
#[derive(Debug, PartialEq, Eq)]
pub struct Stall;

/// Where an adapter puts the packets for its tool.
pub trait Host: Clone + Send + 'static {
    fn deliver(&self, packet: Vec<u8>) -> io::Result<()>;
    /// Marks the next packet as following a loss.
    fn note_loss(&self);
    /// Discards packets the tool has not read.
    fn clear(&self);
    /// Removes the adapter from the tool's computer.
    fn unplug(&self);
}

/// Sequence number and echo id of each frame whose outcome is unknown, oldest first.
type Unconfirmed = Arc<Mutex<VecDeque<(u32, u32)>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The broker reports outcomes in order, so older entries will not be reported any more.
fn confirm(unconfirmed: &Unconfirmed, sequence: u32) -> Option<u32> {
    let mut entries = lock(unconfirmed);
    let position = entries.iter().position(|entry| entry.0 == sequence)?;
    entries.drain(..=position).next_back().map(|entry| entry.1)
}

struct Running {
    transmitter: Transmitter,
    unconfirmed: Unconfirmed,
    listen_only: bool,
    stop: Arc<AtomicBool>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct Adapter<H> {
    broker: SocketAddr,
    interface: String,
    tool: String,
    host: H,
    configuration: u8,
    running: Option<Running>,
}

impl<H: Host> Adapter<H> {
    pub fn new(broker: SocketAddr, interface: &str, host: H) -> Self {
        Self {
            broker,
            interface: interface.to_owned(),
            tool: format!("gs_usb {interface}"),
            host,
            configuration: 0,
            running: None,
        }
    }

    fn info(&self) -> Result<InterfaceInfo, Stall> {
        let list = interfaces(self.broker).map_err(|error| {
            warn!(tool = %self.tool, %error, "broker does not answer");
            Stall
        })?;
        list.into_iter()
            .find(|item| item.name == self.interface)
            .ok_or(Stall)
    }

    /// Answers a control request. The caller cuts the reply to the requested length.
    pub fn control(&mut self, setup: Setup, data: &[u8]) -> Result<Vec<u8>, Stall> {
        const FROM_DEVICE: u8 = 0x80;
        let reads = setup.kind & FROM_DEVICE != 0;
        match (setup.kind >> 5) & 3 {
            0 => self.standard(setup, reads),
            2 if reads => self.vendor_read(setup),
            2 => self.vendor_write(setup, data).map(|()| Vec::new()),
            _ => Err(Stall),
        }
    }

    fn standard(&mut self, setup: Setup, reads: bool) -> Result<Vec<u8>, Stall> {
        let [low, high] = setup.value.to_le_bytes();
        match (reads, setup.request, high) {
            // Status of the device, the interface or an endpoint.
            (true, 0, _) => Ok(vec![0, 0]),
            (true, 6, 1) => Ok(gs_usb::device_descriptor()),
            (true, 6, 2) if low == 0 => Ok(gs_usb::configuration_descriptor()),
            (true, 6, 3) => gs_usb::string_descriptor(low, &self.interface).ok_or(Stall),
            (true, 8, _) => Ok(vec![self.configuration]),
            (false, 9, _) if low <= 1 => {
                self.configuration = low;
                self.stop();
                Ok(Vec::new())
            }
            (true, 10, _) => Ok(vec![0]),
            // Clear feature and set interface have nothing to change.
            (false, 1, _) => Ok(Vec::new()),
            (false, 11, _) if setup.value == 0 => Ok(Vec::new()),
            _ => Err(Stall),
        }
    }

    fn vendor_read(&self, setup: Setup) -> Result<Vec<u8>, Stall> {
        match setup.request {
            gs_usb::MICROSOFT_REQUEST => gs_usb::microsoft_descriptor(setup.index).ok_or(Stall),
            request::DEVICE_CONFIG => Ok(gs_usb::device_config()),
            request::TIMESTAMP => Ok(((host_time_ns() / 1000) as u32).to_le_bytes().to_vec()),
            // The other requests name a channel.
            _ if setup.value != 0 => Err(Stall),
            request::TIMING_LIMITS => Ok(gs_usb::timing_limits(
                gs_usb::supports_fd(&self.info()?),
                false,
            )),
            request::TIMING_LIMITS_FD if gs_usb::supports_fd(&self.info()?) => {
                Ok(gs_usb::timing_limits(true, true))
            }
            request::STATE => {
                const ACTIVE: u8 = 0;
                const BUS_OFF: u8 = 3;
                let active = self.info()?.state == InterfaceState::Active;
                let mut reply = vec![0; 12];
                reply[0] = if active { ACTIVE } else { BUS_OFF };
                Ok(reply)
            }
            _ => Err(Stall),
        }
    }

    fn vendor_write(&mut self, setup: Setup, data: &[u8]) -> Result<(), Stall> {
        match setup.request {
            request::HOST_FORMAT => {
                const LITTLE_ENDIAN: u32 = 0xBEEF;
                (gs_usb::u32_at(data, 0) == Some(LITTLE_ENDIAN))
                    .then_some(())
                    .ok_or(Stall)
            }
            _ if setup.value != 0 => Err(Stall),
            request::BIT_TIMING => {
                let wanted = gs_usb::bitrate(data).ok_or(Stall)?;
                check_bitrate(&self.tool, &self.info()?, wanted);
                Ok(())
            }
            request::DATA_BIT_TIMING => {
                let wanted = gs_usb::bitrate(data).ok_or(Stall)?;
                if let Some(config) = self.info()?.physical
                    && config.fd
                    && config.data_bitrate != wanted
                {
                    warn!(
                        tool = %self.tool, wanted, actual = config.data_bitrate,
                        "tool asked for another data bitrate, the interface keeps its own"
                    );
                }
                Ok(())
            }
            request::MODE => {
                let mode = gs_usb::u32_at(data, 0).ok_or(Stall)?;
                let flags = gs_usb::u32_at(data, 4).ok_or(Stall)?;
                self.stop();
                match mode {
                    0 => Ok(()),
                    1 => self.start(flags),
                    _ => Err(Stall),
                }
            }
            _ => Err(Stall),
        }
    }

    fn stop(&mut self) {
        self.running = None;
        self.host.clear();
    }

    fn start(&mut self, flags: u32) -> Result<(), Stall> {
        let info = self.info()?;
        let format = Format {
            fd: flags & feature::FD != 0,
            timestamps: flags & feature::HW_TIMESTAMP != 0,
        };
        let names = [self.interface.clone()];
        let (transmitter, receiver) =
            join(self.broker, &self.tool, &names, true).map_err(|error| {
                warn!(tool = %self.tool, %error, "cannot join the interface");
                Stall
            })?;

        let stop = Arc::new(AtomicBool::new(false));
        let unconfirmed = Unconfirmed::default();
        let active = info.state == InterfaceState::Active;
        if !active {
            // Joining does not start the interface, because that could put an adapter on a live bus.
            warn!(tool = %self.tool, state = ?info.state, "interface is not running");
            self.host
                .deliver(gs_usb::encode_error(true, format, host_time_ns()))
                .map_err(|_| Stall)?;
        }

        let (host, pending, stopped) = (self.host.clone(), unconfirmed.clone(), stop.clone());
        let mut skipped = Skipped::new(&self.tool, "CAN FD frames");
        let mut bus_off = !active;
        let deliver = move |event| {
            if stopped.load(Ordering::Relaxed) {
                return Ok(());
            }
            match event {
                Event::Frame {
                    sequence, frame, ..
                } => {
                    bus_off = false;
                    let echo = match sequence {
                        0 => gs_usb::NO_ECHO,
                        sequence => match confirm(&pending, sequence) {
                            Some(echo) => echo,
                            None => return Ok(()),
                        },
                    };
                    match gs_usb::encode_frame(&frame, echo, format) {
                        Some(packet) => host.deliver(packet),
                        None => {
                            skipped.note();
                            Ok(())
                        }
                    }
                }
                Event::NotSent { sequence, reason } => {
                    confirm(&pending, sequence);
                    let off = reason == TxErrorReason::NotRunning;
                    // One report is enough while the interface stays stopped.
                    if off && std::mem::replace(&mut bus_off, true) {
                        return Ok(());
                    }
                    host.deliver(gs_usb::encode_error(off, format, host_time_ns()))
                }
                Event::Lost => {
                    host.note_loss();
                    Ok(())
                }
            }
        };
        let (host, stopped) = (self.host.clone(), stop.clone());
        receiver.forward(stop.clone(), deliver, move || {
            if !stopped.load(Ordering::Relaxed) {
                host.unplug();
            }
        });
        self.running = Some(Running {
            transmitter,
            unconfirmed,
            listen_only: flags & feature::LISTEN_ONLY != 0,
            stop,
        });
        Ok(())
    }

    /// Sends a frame from the tool. Like real hardware, it is ignored unless the channel is started.
    pub fn transmit(&mut self, packet: &[u8]) -> io::Result<()> {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        if running.listen_only {
            return Ok(());
        }
        let Some((echo, frame)) = gs_usb::decode_frame(packet) else {
            debug!(tool = %self.tool, "tool sent an invalid frame");
            return Ok(());
        };
        // Recorded first, because the outcome can arrive before `send_as` returns.
        let sequence = running.transmitter.next_sequence();
        {
            let mut entries = lock(&running.unconfirmed);
            if entries.len() == MAX_UNCONFIRMED {
                entries.pop_front();
            }
            entries.push_back((sequence, echo));
        }
        running.transmitter.send_as(0, sequence, frame)
    }
}

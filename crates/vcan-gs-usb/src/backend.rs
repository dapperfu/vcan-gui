//! Purpose: Run one GS-USB channel and translate its traffic into link events.
//! Rationale: The adapter silently discards frames once its buffers are full, although the USB write succeeds. Waiting for its transmit echoes, as the Linux driver does, prevents that. `gsusbio` 0.1 does not wait, and lost two thirds of a 2000-frame burst.
//! Constraints: One channel per adapter, because the USB interface has a single owner.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::time::Duration;

use nusb::{
    Device, Endpoint, Interface,
    transfer::{Buffer, Bulk, In, Out},
};
use tokio::{
    sync::oneshot,
    time::{Instant, MissedTickBehavior, interval, sleep, timeout},
};
use vcan_core::{
    CanError, ClockDomain,
    config::PhysicalConfig,
    device::{self, DeviceInfo},
    host_time_ns,
    link::{Link, LinkEvent, LinkPeer, TxRequest, link},
};

use crate::{
    discovery::{self, FEATURE_FD, FEATURE_LISTEN_ONLY, list_usb, read, word, write},
    wire::{self, Input, Limits, Timing},
};

const RX_QUEUE: usize = 8192;
const TX_QUEUE: usize = 64;
/// Reads kept queued, so the operating system can store frames while this process waits for the CPU.
const READS: usize = 64;
/// Frames handed to the adapter but not yet echoed. The Linux driver uses the same limit.
const IN_FLIGHT: usize = 10;
/// How long a frame may wait for its echo before its sender is told.
const TX_TIMEOUT: Duration = Duration::from_secs(1);
const TIMEOUT_CHECK: Duration = Duration::from_millis(100);
/// Silence that shows the adapter holds no frames from before it was opened.
const PURGE: Duration = Duration::from_millis(20);
/// A closed adapter is not released immediately, so opening is retried.
const OPEN_ATTEMPTS: u32 = 5;
const OPEN_RETRY: Duration = Duration::from_millis(100);

const ENDPOINT_IN: u8 = 0x81;
const ENDPOINT_OUT: u8 = 0x02;

const REQUEST_TIMING: u8 = 1;
const REQUEST_MODE: u8 = 2;
const REQUEST_DATA_TIMING: u8 = 10;
const REQUEST_LIMITS_EXTENDED: u8 = 11;

const MODE_RESET: u32 = 0;
const MODE_START: u32 = 1;
const MODE_LISTEN_ONLY: u32 = 1 << 0;
const MODE_FD: u32 = 1 << 8;

/// Opens the adapter named by the binding, configures it and starts the CAN controller.
pub async fn open(config: &PhysicalConfig) -> Result<Link, CanError> {
    let found = list_usb().await?;
    let infos: Vec<DeviceInfo> = found.iter().map(|(info, _)| info.clone()).collect();
    let wanted = device::resolve(config, &infos)?;
    let (_, usb) = found
        .iter()
        .find(|(info, _)| info == wanted)
        .ok_or_else(|| CanError::NotPresent(config.name.clone()))?;

    let mut attempt = 1;
    let (device, interface) = loop {
        match claim(usb).await {
            Ok(claimed) => break claimed,
            Err(_) if attempt < OPEN_ATTEMPTS => {
                attempt += 1;
                sleep(OPEN_RETRY).await;
            }
            Err(error) => return Err(CanError::Open(discovery::explain(error))),
        }
    };
    let channel = Channel::start(device, interface, config)
        .await
        .map_err(CanError::Open)?;
    let (link, peer) = link(TX_QUEUE, RX_QUEUE);
    tokio::spawn(channel.run(peer));
    Ok(link)
}

async fn claim(usb: &nusb::DeviceInfo) -> Result<(Device, Interface), nusb::Error> {
    let device = usb.open().await?;
    let interface = device.detach_and_claim_interface(0).await?;
    Ok((device, interface))
}

type Outcome = oneshot::Sender<Result<(), CanError>>;

/// A frame the adapter has accepted but not yet echoed.
struct Pending {
    /// Taken once the sender has been told that its frame is overdue.
    done: Option<Outcome>,
    sent: Instant,
}

/// Frames handed to the adapter, indexed by echo id.
#[derive(Default)]
struct InFlight([Option<Pending>; IN_FLIGHT]);

impl InFlight {
    fn free(&self) -> Option<usize> {
        self.0.iter().position(Option::is_none)
    }

    /// With every slot overdue the bus is blocked, so new frames fail at once.
    fn stuck(&self) -> bool {
        self.0.iter().flatten().all(|frame| frame.done.is_none())
    }

    fn add(&mut self, slot: usize, done: Outcome, now: Instant) {
        self.0[slot] = Some(Pending {
            done: Some(done),
            sent: now,
        });
    }

    /// Handles an echo. It also frees the slots of frames that the adapter has lost: they were
    /// already overdue when the echoed frame was sent, so they were passed over.
    fn confirm(&mut self, echo: u32) {
        let Some(frame) = self.0.get_mut(echo as usize).and_then(Option::take) else {
            return;
        };
        if let Some(done) = frame.done {
            let _ = done.send(Ok(()));
        }
        for slot in &mut self.0 {
            if slot
                .as_ref()
                .is_some_and(|old| old.done.is_none() && old.sent + TX_TIMEOUT <= frame.sent)
            {
                *slot = None;
            }
        }
    }

    /// Reports overdue frames. Their slots stay taken, because the adapter may still hold them.
    fn expire(&mut self, now: Instant) {
        for frame in self.0.iter_mut().flatten() {
            if now >= frame.sent + TX_TIMEOUT
                && let Some(done) = frame.done.take()
            {
                let _ = done.send(Err(blocked()));
            }
        }
    }
}

struct Channel {
    input: Endpoint<Bulk, In>,
    output: Endpoint<Bulk, Out>,
    interface: Interface,
    _device: Device,
    number: u8,
    in_flight: InFlight,
}

impl Channel {
    async fn start(
        device: Device,
        interface: Interface,
        config: &PhysicalConfig,
    ) -> Result<Self, String> {
        let number = config.channel;
        let details = discovery::handshake(&interface, number).await?;
        if number >= details.channels {
            return Err(format!("the adapter has no channel {number}"));
        }
        let mut mode = 0;
        if config.listen_only {
            if details.features & FEATURE_LISTEN_ONLY == 0 {
                return Err("the adapter has no listen-only mode".into());
            }
            mode |= MODE_LISTEN_ONLY;
        }
        let find = |limits: Option<Limits>, bitrate: u32| {
            let timing = limits.and_then(|limits| Timing::find(&limits, bitrate));
            timing.ok_or_else(|| format!("the adapter cannot run at exactly {bitrate} bit/s"))
        };
        let clock = word(&details.limits, 4).ok_or("short USB reply")?;
        let nominal = find(Limits::parse(clock, &details.limits, 8), config.bitrate)?;
        let data = if config.fd {
            if details.features & FEATURE_FD == 0 {
                return Err("the adapter does not support CAN FD".into());
            }
            mode |= MODE_FD;
            let extended = read(&interface, REQUEST_LIMITS_EXTENDED, number, 72).await?;
            Some(find(
                Limits::parse(clock, &extended, 40),
                config.data_bitrate,
            )?)
        } else {
            None
        };

        let open = |error: nusb::Error| error.to_string();
        let mut channel = Self {
            input: interface.endpoint(ENDPOINT_IN).map_err(open)?,
            output: interface.endpoint(ENDPOINT_OUT).map_err(open)?,
            interface,
            _device: device,
            number,
            in_flight: InFlight::default(),
        };
        channel.set_mode(MODE_RESET, 0).await?;
        channel.purge().await?;
        let interface = &channel.interface;
        write(interface, REQUEST_TIMING, number, &nominal.encode()).await?;
        if let Some(data) = data {
            write(interface, REQUEST_DATA_TIMING, number, &data.encode()).await?;
        }
        channel.set_mode(MODE_START, mode).await?;
        Ok(channel)
    }

    async fn set_mode(&self, mode: u32, flags: u32) -> Result<(), String> {
        let bytes = [mode.to_le_bytes(), flags.to_le_bytes()].concat();
        write(&self.interface, REQUEST_MODE, self.number, &bytes).await
    }

    /// Queues the reads, and discards frames left over from an earlier session.
    async fn purge(&mut self) -> Result<(), String> {
        let packet = self.input.max_packet_size().max(1);
        for _ in 0..READS {
            self.input
                .submit(Buffer::new(128_usize.next_multiple_of(packet)));
        }
        while let Ok(stale) = timeout(PURGE, self.input.next_complete()).await {
            stale.status.map_err(|error| error.to_string())?;
            self.input.submit(stale.buffer);
        }
        Ok(())
    }

    async fn run(mut self, peer: LinkPeer) {
        let LinkPeer { mut tx, events } = peer;
        let mut check = interval(TIMEOUT_CHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut writing = 0;
        let lost = loop {
            let free = self.in_flight.free();
            let stuck = self.in_flight.stuck();
            tokio::select! {
                biased;
                read = self.input.next_complete() => {
                    if let Err(error) = read.status {
                        break Some(error.to_string());
                    }
                    let input = wire::decode(&read.buffer[..read.actual_len], self.number);
                    self.input.submit(read.buffer);
                    match input {
                        Input::Echo(id) => self.in_flight.confirm(id),
                        Input::Events(found) => {
                            for event in found {
                                let event = match event {
                                    LinkEvent::Frame(frame) => LinkEvent::Frame(
                                        frame.stamped(host_time_ns(), ClockDomain::Host),
                                    ),
                                    other => other,
                                };
                                if events.send(event).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                written = self.output.next_complete(), if writing > 0 => {
                    writing -= 1;
                    if let Err(error) = written.status {
                        break Some(error.to_string());
                    }
                }
                _ = check.tick() => self.in_flight.expire(Instant::now()),
                request = tx.recv(), if free.is_some() || stuck => match request {
                    Some(request) => writing += usize::from(self.send(request, free)),
                    None => break None,
                },
            }
        };
        if let Some(cause) = lost {
            let _ = events.send(LinkEvent::Lost(cause)).await;
        }
        let _ = self.set_mode(MODE_RESET, 0).await;
        // The owner reads the end of `events` as "device released", so release it first.
        drop(self);
        drop(events);
    }

    /// Hands a frame to the adapter. Returns false if it was refused.
    fn send(&mut self, request: TxRequest, slot: Option<usize>) -> bool {
        let TxRequest { frame, done } = request;
        let encoded = match slot {
            Some(slot) => wire::encode(&frame, slot as u32, self.number).map(|b| (slot, b)),
            None => Err(blocked()),
        };
        match encoded {
            Ok((slot, bytes)) => {
                self.output.submit(bytes.into());
                self.in_flight.add(slot, done, Instant::now());
                true
            }
            Err(error) => {
                let _ = done.send(Err(error));
                false
            }
        }
    }
}

fn blocked() -> CanError {
    CanError::Transmit("the adapter could not send the frame, check the bus".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(
        frames: &mut InFlight,
        slot: usize,
        now: Instant,
    ) -> oneshot::Receiver<Result<(), CanError>> {
        let (done, outcome) = oneshot::channel();
        frames.add(slot, done, now);
        outcome
    }

    #[test]
    fn a_lost_frame_is_reported_and_its_slot_reused() {
        let mut frames = InFlight::default();
        let start = Instant::now();
        let mut lost = add(&mut frames, 0, start);
        let mut early = add(&mut frames, 1, start + TX_TIMEOUT / 2);
        frames.confirm(1);
        assert!(matches!(early.try_recv(), Ok(Ok(()))));
        assert!(lost.try_recv().is_err(), "still waiting");

        frames.expire(start + TX_TIMEOUT);
        assert!(matches!(lost.try_recv(), Ok(Err(_))));
        assert_eq!(frames.free(), Some(1), "the adapter may still hold it");

        let _later = add(&mut frames, 1, start + TX_TIMEOUT);
        frames.confirm(1);
        assert_eq!(frames.free(), Some(0));
    }

    #[test]
    fn a_blocked_bus_is_stuck_until_an_echo_arrives() {
        let mut frames = InFlight::default();
        let start = Instant::now();
        let outcomes: Vec<_> = (0..IN_FLIGHT)
            .map(|slot| add(&mut frames, slot, start))
            .collect();
        assert!(frames.free().is_none() && !frames.stuck());
        frames.expire(start + TX_TIMEOUT);
        assert!(frames.free().is_none() && frames.stuck());
        frames.confirm(3);
        assert_eq!(frames.free(), Some(3));
        drop(outcomes);
    }
}

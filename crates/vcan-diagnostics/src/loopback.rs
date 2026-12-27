//! Purpose: Exchange verified frames between two adapters on one physical bus.
//! Rationale: Frames sent by local clients carry the LOCAL flag. Only frames without it, received on the opposite adapter, prove transmission over the wire.
//! Assumptions: The bus is isolated, and the two test identifiers are free on it.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    io,
    net::SocketAddr,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use vcan_client::{ClientError, Control, DataSender};
use vcan_core::{
    CanError, CanFrame, FrameFlags, InterfaceState, InterfaceStats, config::BackendKind,
    host_time_ns,
};
use vcan_protocol::{
    control::{InterfaceInfo, OpenData},
    data::Message,
};

use crate::{AdapterReport, Report, tracker::Tracker};

/// Extra listening time after the last expected frame, to catch duplicates.
const SETTLE: Duration = Duration::from_millis(200);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Bits in a Classical CAN data frame with an 11-bit identifier and 8 data bytes, including interframe space, without stuff bits.
const FRAME_BITS: f64 = 111.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopbackConfig {
    pub interface_a: String,
    pub interface_b: String,
    /// Frames sent in each direction.
    pub count: u32,
    pub period_us: u64,
    pub timeout_ms: u64,
    pub id_a: u32,
    pub id_b: u32,
    /// Also send from B to A.
    pub bidirectional: bool,
}

impl Default for LoopbackConfig {
    fn default() -> Self {
        Self {
            interface_a: "can0".into(),
            interface_b: "can1".into(),
            count: 10_000,
            period_us: 10_000,
            timeout_ms: 100,
            id_a: 0x701,
            id_b: 0x702,
            bidirectional: true,
        }
    }
}

#[derive(Debug, Error)]
pub enum LoopbackError {
    #[error("{0}")]
    Setup(String),
    #[error(transparent)]
    Client(#[from] ClientError),
}

impl From<CanError> for LoopbackError {
    fn from(error: CanError) -> Self {
        Self::Setup(error.to_string())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Progress {
    /// Frames expected over all directions.
    pub total: u64,
    pub sent: u64,
    pub received: u64,
    pub anomalies: u64,
    pub elapsed: Duration,
    pub remaining: Duration,
}

/// Runs the test and blocks until it ends. `Ok` means it ran: check [`Report::passed`] for the verdict.
pub fn run(
    address: SocketAddr,
    config: &LoopbackConfig,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Report, LoopbackError> {
    // Validates the identifiers before anything is reserved.
    for id in [config.id_a, config.id_b] {
        CanFrame::new(id, FrameFlags::empty(), &[0; 8])?;
    }
    if config.id_a == config.id_b {
        return Err(LoopbackError::Setup("the two test ids must differ".into()));
    }
    if config.count == 0 {
        let text = "the frame count must be positive";
        return Err(LoopbackError::Setup(text.into()));
    }
    let names = [&config.interface_a, &config.interface_b];
    let mut control = Control::connect(address)?;
    let before = adapters(&mut control, names)?;
    let simulated = check_pair(&before)?;

    let (sender, mut receiver, ids) = Control::connect(address)?.open_data(OpenData {
        interfaces: names.map(Clone::clone).to_vec(),
        client: "loopback test".into(),
        exclusive_tx: true,
        ..OpenData::default()
    })?;

    let run_id = (host_time_ns() / 1_000_000) as u8;
    let timeout = Duration::from_millis(config.timeout_ms);
    // Index 0 is A to B, index 1 is B to A.
    let trackers = [1, 2].map(|source| Mutex::new(Tracker::new(source, run_id, timeout)));
    let directions = if config.bidirectional { 2 } else { 1 };
    let total = u64::from(config.count) * directions as u64;
    let start = Instant::now();
    let started_ns = host_time_ns();
    let planned = Duration::from_micros(config.period_us) * config.count;

    let mut foreign_frames = 0;
    let mut tester_dropped = 0;
    let stop = AtomicBool::new(false);
    let sending_s = thread::scope(|scope| -> Result<f64, LoopbackError> {
        let trackers = &trackers[..directions];
        let stop = &stop;
        let ids = &ids;
        let worker = scope.spawn(move || transmit(sender, config, ids, trackers, start, stop));
        let mut next_progress = start;
        let mut finished_at: Option<Instant> = None;
        let outcome: Result<(), ClientError> = loop {
            match receiver.recv(Duration::from_millis(20)) {
                Ok(Some(message)) => match route(&message, config, ids) {
                    Route::Test(index, payload, arrival_ns) if index < directions => {
                        let arrival = arrival_ns.saturating_sub(started_ns);
                        lock(&trackers[index]).receive(payload, Duration::from_nanos(arrival));
                    }
                    Route::Failed(index) if index < directions => {
                        lock(&trackers[index]).tx_failed();
                    }
                    Route::Dropped(count) => tester_dropped = u64::from(count),
                    _ => foreign_frames += 1,
                },
                Ok(None) => {}
                Err(error) => break Err(error),
            }
            let now = Instant::now();
            if cancel.load(Ordering::Relaxed) {
                break Ok(());
            }
            if worker.is_finished() && finished_at.is_none() {
                finished_at = Some(now);
            }
            if now >= next_progress {
                next_progress = now + PROGRESS_INTERVAL;
                progress(snapshot(trackers, total, start.elapsed(), planned));
            }
            // Every frame has had its full timeout, plus time for duplicates to show up.
            if finished_at.is_some_and(|at| now > at + timeout + SETTLE) {
                break Ok(());
            }
        };
        stop.store(true, Ordering::Relaxed);
        let sent = worker
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("sender thread failed")));
        outcome?;
        sent.map_err(ClientError::from)?;
        // Rates cover the sending phase, not the wait at the end.
        let sending = finished_at.unwrap_or_else(Instant::now) - start;
        Ok(sending.as_secs_f64().max(0.001))
    })?;

    let elapsed = start.elapsed();
    progress(snapshot(&trackers[..directions], total, elapsed, planned));
    drop(receiver);
    let after = adapters(&mut control, names)?;
    let reports = trackers
        .into_iter()
        .take(directions)
        .zip([(0, 1), (1, 0)])
        .map(|(tracker, (from, to))| {
            let tracker = tracker.into_inner().unwrap_or_else(PoisonError::into_inner);
            tracker.finish(names[from], names[to], u64::from(config.count))
        })
        .collect::<Vec<_>>();
    let received: u64 = reports.iter().map(|r| r.received).sum();
    let frames_per_s = received as f64 / sending_s;
    let adapters: Vec<_> = before.iter().zip(&after).map(adapter_report).collect();
    let bitrate = adapters[0].bitrate.max(1);
    let mut report = Report {
        version: env!("CARGO_PKG_VERSION").into(),
        started_unix_s: started_ns / 1_000_000_000,
        simulated,
        config: config.clone(),
        elapsed_s: elapsed.as_secs_f64(),
        frames_per_s,
        bus_load: frames_per_s * FRAME_BITS / f64::from(bitrate),
        adapters,
        directions: reports,
        foreign_frames,
        tester_dropped,
        cancelled: cancel.load(Ordering::Relaxed),
        passed: false,
        failures: Vec::new(),
    };
    report.judge();
    Ok(report)
}

fn lock(tracker: &Mutex<Tracker>) -> MutexGuard<'_, Tracker> {
    tracker.lock().unwrap_or_else(PoisonError::into_inner)
}

fn adapters(
    control: &mut Control,
    names: [&String; 2],
) -> Result<[InterfaceInfo; 2], LoopbackError> {
    let status = control.status()?;
    let find = |name: &String| {
        status
            .interfaces
            .iter()
            .find(|item| item.name == *name)
            .cloned()
            .ok_or_else(|| LoopbackError::Setup(format!("no interface named {name}")))
    };
    Ok([find(names[0])?, find(names[1])?])
}

/// Confirms the pair can prove physical transmission. Returns whether it is simulated.
fn check_pair(pair: &[InterfaceInfo; 2]) -> Result<bool, LoopbackError> {
    let fail = |text: String| Err(LoopbackError::Setup(text));
    if pair[0].name == pair[1].name {
        return fail("the test needs two different interfaces".into());
    }
    let mut configs = Vec::new();
    for item in pair {
        let Some(config) = &item.physical else {
            return fail(format!("{} is virtual, the test needs adapters", item.name));
        };
        if item.state != InterfaceState::Active {
            return fail(format!("{} is {}, start it first", item.name, item.state));
        }
        if config.listen_only {
            return fail(format!("{} is listen-only", item.name));
        }
        configs.push(config);
    }
    if configs[0].bitrate != configs[1].bitrate {
        return fail(format!(
            "bitrates differ: {} and {}",
            configs[0].bitrate, configs[1].bitrate
        ));
    }
    if configs[0].backend != configs[1].backend {
        return fail("one adapter is simulated and the other is not".into());
    }
    Ok(configs[0].backend == BackendKind::Sim)
}

#[derive(Debug, PartialEq)]
enum Route<'a> {
    /// A test frame of this direction, received through the opposite adapter, and the broker's arrival time.
    /// The tester's own clock would add its scheduling delays to the measurement.
    Test(usize, &'a [u8], u64),
    Failed(usize),
    Dropped(u32),
    Foreign,
}

fn route<'a>(message: &'a Message, config: &LoopbackConfig, ids: &[u32]) -> Route<'a> {
    match message {
        Message::Frame {
            interface, frame, ..
        } if frame.flags.is_empty() => {
            if *interface == ids[1] && frame.identifier == config.id_a {
                Route::Test(0, frame.payload(), frame.timestamp_ns)
            } else if *interface == ids[0] && frame.identifier == config.id_b {
                Route::Test(1, frame.payload(), frame.timestamp_ns)
            } else {
                Route::Foreign
            }
        }
        Message::Frame { .. } => Route::Foreign,
        Message::TxError { interface, .. } => Route::Failed(usize::from(*interface == ids[1])),
        Message::Dropped { total } => Route::Dropped(*total),
    }
}

fn transmit(
    mut sender: DataSender,
    config: &LoopbackConfig,
    ids: &[u32],
    trackers: &[Mutex<Tracker>],
    start: Instant,
    stop: &AtomicBool,
) -> io::Result<()> {
    let period = Duration::from_micros(config.period_us);
    for index in 0..config.count {
        // Absolute deadlines, so oversleeping does not accumulate.
        let due = period * index;
        if let Some(wait) = due.checked_sub(start.elapsed()) {
            thread::sleep(wait);
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        for ((tracker, interface), id) in trackers.iter().zip(ids).zip([config.id_a, config.id_b]) {
            let stamp = lock(tracker).send(start.elapsed());
            let frame = CanFrame::new(id, FrameFlags::empty(), &stamp.encode())
                .map_err(io::Error::other)?;
            sender.send(*interface, index, frame)?;
        }
    }
    Ok(())
}

fn snapshot(
    trackers: &[Mutex<Tracker>],
    total: u64,
    elapsed: Duration,
    planned: Duration,
) -> Progress {
    let mut progress = Progress {
        total,
        elapsed,
        remaining: planned.saturating_sub(elapsed),
        ..Progress::default()
    };
    for tracker in trackers {
        let tracker = lock(tracker);
        progress.sent += tracker.sent();
        progress.received += tracker.received();
        progress.anomalies += tracker.anomalies();
    }
    progress
}

fn adapter_report((before, after): (&InterfaceInfo, &InterfaceInfo)) -> AdapterReport {
    let physical = after.physical.as_ref();
    let (old, new) = (&before.stats, &after.stats);
    AdapterReport {
        interface: after.name.clone(),
        serial: physical.and_then(|config| config.serial.clone()),
        port: physical.and_then(|config| config.port.clone()),
        bitrate: physical.map_or(0, |config| config.bitrate),
        stats: InterfaceStats {
            rx: new.rx - old.rx,
            tx: new.tx - old.tx,
            errors: new.errors - old.errors,
            overruns: new.overruns - old.overruns,
            tx_failed: new.tx_failed - old.tx_failed,
            bus_off: new.bus_off - old.bus_off,
            dropped: new.dropped - old.dropped,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_copies_and_wrong_sides_never_count_as_received() {
        let config = LoopbackConfig::default();
        let ids = [10, 20];
        let message = |interface, id, flags| Message::Frame {
            interface,
            sequence: 0,
            frame: CanFrame::new(id, flags, &[]).unwrap(),
        };
        let wire = FrameFlags::empty();
        let (forward, reverse) = (message(20, 0x701, wire), message(10, 0x702, wire));
        assert_eq!(route(&forward, &config, &ids), Route::Test(0, &[], 0));
        assert_eq!(route(&reverse, &config, &ids), Route::Test(1, &[], 0));
        for foreign in [
            message(20, 0x701, FrameFlags::LOCAL),
            message(10, 0x701, wire),
            message(20, 0x702, wire),
            message(20, 0x701, FrameFlags::EXTENDED),
        ] {
            let found = route(&foreign, &config, &ids);
            assert_eq!(found, Route::Foreign, "{foreign:?}");
        }
    }
}

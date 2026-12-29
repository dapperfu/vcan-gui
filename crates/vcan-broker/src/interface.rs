//! Purpose: One named interface: its state, its clients and, for hardware, the task that keeps the channel running.
//! Rationale: A single supervisor task owns the adapter, so start, bus-off restart and reconnection cannot race.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};
use vcan_core::{
    CanError, CanFrame, ClockDomain, FrameFlags, InterfaceState, InterfaceStats,
    config::{BackendKind, PhysicalConfig},
    host_time_ns,
    link::{Link, LinkEvent, TxRequest},
};
use vcan_protocol::{control::InterfaceInfo, data::TxErrorReason};

use crate::{Bus, ClientId, sim::SimWires};

/// Time between attempts to reopen an unplugged adapter.
const RECONNECT: Duration = Duration::from_millis(500);
/// Longest wait for an adapter to release its USB interface.
const CLOSE: Duration = Duration::from_secs(3);

type Status = (InterfaceState, Option<String>);

pub struct Interface {
    pub id: u32,
    pub name: String,
    pub bus: Bus,
    wires: SimWires,
    status: watch::Sender<Status>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    physical: Option<PhysicalConfig>,
    stats: InterfaceStats,
    /// The client that holds the interface for exclusive transmission.
    locked_by: Option<ClientId>,
    link: Option<mpsc::Sender<TxRequest>>,
    supervisor: Option<(oneshot::Sender<()>, JoinHandle<()>)>,
}

/// A frame on its way to the adapter. A virtual bus has no outcome to wait for.
pub(crate) struct Submitted {
    frame: CanFrame,
    outcome: Option<oneshot::Receiver<Result<(), CanError>>>,
}

impl Interface {
    pub fn new(
        id: u32,
        name: &str,
        physical: Option<PhysicalConfig>,
        wires: SimWires,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            name: name.to_owned(),
            bus: Bus::new(id),
            wires,
            status: watch::Sender::new((InterfaceState::Down, None)),
            inner: Mutex::new(Inner {
                physical,
                ..Inner::default()
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn state(&self) -> InterfaceState {
        self.status.borrow().0
    }

    pub fn physical(&self) -> Option<PhysicalConfig> {
        self.lock().physical.clone()
    }

    pub fn set_physical(&self, config: PhysicalConfig) {
        self.lock().physical = Some(config);
    }

    pub fn info(&self) -> InterfaceInfo {
        let (state, detail) = self.status.borrow().clone();
        let inner = self.lock();
        InterfaceInfo {
            id: self.id,
            name: self.name.clone(),
            state,
            detail,
            clients: self.bus.len(),
            stats: inner.stats,
            physical: inner.physical.clone(),
        }
    }

    fn set_status(&self, state: InterfaceState, detail: Option<String>) {
        self.status.send_replace((state, detail));
    }

    /// Starts the interface and waits for the outcome. An unplugged adapter is not an error: it starts when it appears.
    pub async fn start(self: &Arc<Self>) -> Result<(), CanError> {
        if self.state().is_running() {
            return Ok(());
        }
        let physical = self.physical();
        if physical.is_none() && !cfg!(target_os = "linux") {
            self.set_status(InterfaceState::Active, None);
            return Ok(());
        }
        let mut status = self.status.subscribe();
        self.set_status(InterfaceState::Starting, None);
        let (stop, stopped) = oneshot::channel();
        let task = match physical {
            Some(config) => tokio::spawn(supervise(self.clone(), config, stopped)),
            None => tokio::spawn(supervise_virtual(self.clone(), stopped)),
        };
        self.lock().supervisor = Some((stop, task));
        let (state, detail) = status
            .wait_for(|(state, _)| *state != InterfaceState::Starting)
            .await
            .map_err(|_| CanError::NotRunning)?
            .clone();
        match state {
            InterfaceState::Fault => Err(CanError::Open(detail.unwrap_or_default())),
            _ => Ok(()),
        }
    }

    pub async fn stop(&self) {
        let supervisor = self.lock().supervisor.take();
        if let Some((stop, task)) = supervisor {
            let _ = stop.send(());
            let _ = task.await;
        }
        self.set_status(InterfaceState::Down, None);
    }

    /// Reserves transmission for one client. Fails if another client holds it.
    pub fn lock_tx(&self, client: ClientId) -> bool {
        *self.lock().locked_by.get_or_insert(client) == client
    }

    pub fn unlock_tx(&self, client: ClientId) {
        let mut inner = self.lock();
        if inner.locked_by == Some(client) {
            inner.locked_by = None;
        }
    }

    /// Transmits a client's frame, then shows it to the other local clients.
    pub async fn transmit(
        &self,
        client: ClientId,
        sequence: u32,
        frame: CanFrame,
    ) -> Result<(), TxErrorReason> {
        let submitted = self.submit(client, frame).await?;
        self.complete(client, sequence, submitted).await
    }

    /// Purpose: Queue a frame without waiting for the adapter, so one client can keep several in flight.
    /// Rationale: Waiting for each USB round trip in turn would hold a client well below the bus speed.
    /// Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md
    pub(crate) async fn submit(
        &self,
        client: ClientId,
        frame: CanFrame,
    ) -> Result<Submitted, TxErrorReason> {
        let link = {
            let inner = self.lock();
            if inner.locked_by.is_some_and(|holder| holder != client) {
                return Err(TxErrorReason::Locked);
            }
            if self.state() != InterfaceState::Active {
                return Err(TxErrorReason::NotRunning);
            }
            if inner.physical.as_ref().is_some_and(|c| c.listen_only) {
                return Err(TxErrorReason::Failed);
            }
            inner.link.clone()
        };
        let mut frame = frame.stamped(host_time_ns(), ClockDomain::Host);
        frame.flags -= FrameFlags::LOCAL | FrameFlags::ESI;
        let outcome = match link {
            None => None,
            Some(link) => {
                let (done, outcome) = oneshot::channel();
                // If the link has just closed, `done` is dropped and the outcome reads as a failure.
                let _ = link.send(TxRequest { frame, done }).await;
                Some(outcome)
            }
        };
        Ok(Submitted { frame, outcome })
    }

    /// Waits for the adapter, then shows the frame to the other local clients.
    pub(crate) async fn complete(
        &self,
        client: ClientId,
        sequence: u32,
        submitted: Submitted,
    ) -> Result<(), TxErrorReason> {
        let Submitted { mut frame, outcome } = submitted;
        let virtual_bus = outcome.is_none();
        if let Some(outcome) = outcome
            && !matches!(outcome.await, Ok(Ok(())))
        {
            self.lock().stats.tx_failed += 1;
            return Err(TxErrorReason::Failed);
        }
        frame.flags |= FrameFlags::LOCAL;
        let lost = self.bus.publish(frame, Some((client, sequence)));
        let mut inner = self.lock();
        inner.stats.tx += 1;
        inner.stats.rx += u64::from(virtual_bus);
        inner.stats.dropped += lost;
        Ok(())
    }

    fn handle(&self, event: LinkEvent) {
        let lost = match &event {
            LinkEvent::Frame(frame) => self.bus.publish(*frame, None),
            _ => 0,
        };
        let stats = &mut self.lock().stats;
        stats.dropped += lost;
        match event {
            LinkEvent::Frame(_) => stats.rx += 1,
            LinkEvent::BusError => stats.errors += 1,
            LinkEvent::Overrun => stats.overruns += 1,
            LinkEvent::BusOff => stats.bus_off += 1,
            LinkEvent::Lost(_) => {}
        }
    }
}

enum Ended {
    Stopped,
    BusOff,
    Lost(String),
}

/// Keeps one adapter running until told to stop.
async fn supervise(
    interface: Arc<Interface>,
    config: PhysicalConfig,
    mut stop: oneshot::Receiver<()>,
) {
    let mut was_active = false;
    loop {
        // Opening is never cancelled halfway, because that could leave the controller running.
        let opened = open_physical(&interface, &config).await;
        let (state, detail, pause) = match opened {
            Ok(link) => {
                was_active = true;
                match run(&interface, link, &mut stop).await {
                    Ended::Stopped => return,
                    Ended::Lost(cause) => (InterfaceState::Disconnected, cause, RECONNECT),
                    Ended::BusOff if config.restart_ms == 0 => {
                        let text = "stopped after bus-off, restart by hand".to_owned();
                        interface.set_status(InterfaceState::BusOff, Some(text));
                        let _ = stop.await;
                        return;
                    }
                    Ended::BusOff => (
                        InterfaceState::BusOff,
                        "restarting after bus-off".to_owned(),
                        Duration::from_millis(config.restart_ms),
                    ),
                }
            }
            Err(error @ CanError::NotPresent(_)) => {
                (InterfaceState::Disconnected, error.to_string(), RECONNECT)
            }
            // A returning adapter can enumerate before its driver is ready, so keep trying.
            Err(error @ CanError::Open(_)) if was_active => {
                (InterfaceState::Disconnected, error.to_string(), RECONNECT)
            }
            Err(error) => {
                interface.set_status(InterfaceState::Fault, Some(error.to_string()));
                return;
            }
        };
        interface.set_status(state, Some(detail));
        tokio::select! {
            _ = &mut stop => return,
            () = sleep(pause) => {}
        }
    }
}

/// Purpose: Open a physical adapter with the backend that this operating system uses.
/// Rationale: Linux keeps the kernel driver and opens SocketCAN. Windows still talks to GS-USB directly.
/// Reference: plans/20261229_182104_linux-socketcan-gui.md
async fn open_physical(interface: &Interface, config: &PhysicalConfig) -> Result<Link, CanError> {
    match config.backend {
        BackendKind::Sim => interface.wires.open(config),
        BackendKind::GsUsb | BackendKind::SocketCan => {
            #[cfg(target_os = "linux")]
            {
                vcan_socketcan::open(config).await
            }
            #[cfg(not(target_os = "linux"))]
            {
                if config.backend == BackendKind::SocketCan {
                    Err(CanError::Open(
                        "SocketCAN is only available on Linux".into(),
                    ))
                } else {
                    vcan_gs_usb::open(config).await
                }
            }
        }
    }
}

/// Purpose: Keep a Linux virtual interface on a kernel `vcan` device.
/// Rationale: Native tools open `vcan0` as a SocketCAN device, so the broker must create and share that device.
/// Reference: plans/20261229_182104_linux-socketcan-gui.md
async fn supervise_virtual(interface: Arc<Interface>, mut stop: oneshot::Receiver<()>) {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = interface;
        let _ = stop;
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let opened = vcan_socketcan::open_virtual(&interface.name).await;
        match opened {
            Ok(link) => match run(&interface, link, &mut stop).await {
                Ended::Stopped => {}
                Ended::Lost(cause) => {
                    interface.set_status(InterfaceState::Disconnected, Some(cause));
                }
                Ended::BusOff => {
                    interface.set_status(InterfaceState::BusOff, None);
                }
            },
            Err(error) => {
                interface.set_status(InterfaceState::Fault, Some(error.to_string()));
            }
        }
    }
}

async fn run(interface: &Interface, link: Link, stop: &mut oneshot::Receiver<()>) -> Ended {
    let Link { tx, mut events } = link;
    interface.lock().link = Some(tx);
    interface.set_status(InterfaceState::Active, None);
    let ended = loop {
        tokio::select! {
            _ = &mut *stop => {
                interface.set_status(InterfaceState::Stopping, None);
                break Ended::Stopped;
            }
            event = events.recv() => match event {
                Some(LinkEvent::Lost(cause)) => break Ended::Lost(cause),
                Some(LinkEvent::BusOff) => {
                    interface.handle(LinkEvent::BusOff);
                    interface.set_status(InterfaceState::BusOff, None);
                    break Ended::BusOff;
                }
                Some(event) => interface.handle(event),
                None => break Ended::Lost("adapter closed unexpectedly".into()),
            },
        }
    };
    // Dropping the last sender closes the channel. Wait until the device is released.
    interface.lock().link = None;
    let _ = timeout(CLOSE, async { while events.recv().await.is_some() {} }).await;
    ended
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;
    use crate::Subscriber;
    use vcan_protocol::data::Message;

    fn sim(name: &str, channel: u8) -> PhysicalConfig {
        PhysicalConfig {
            backend: BackendKind::Sim,
            serial: Some("wire".into()),
            channel,
            restart_ms: 20,
            ..PhysicalConfig::new(name)
        }
    }

    async fn pair(wires: &SimWires) -> (Arc<Interface>, Arc<Interface>) {
        let a = Interface::new(1, "can0", Some(sim("can0", 0)), wires.clone());
        let b = Interface::new(2, "can1", Some(sim("can1", 1)), wires.clone());
        a.start().await.unwrap();
        b.start().await.unwrap();
        (a, b)
    }

    async fn reaches(interface: &Interface, wanted: InterfaceState) {
        let mut status = interface.status.subscribe();
        timeout(Duration::from_secs(5), status.wait_for(|s| s.0 == wanted))
            .await
            .unwrap_or_else(|_| panic!("never reached {wanted}"))
            .unwrap();
    }

    fn listen(interface: &Interface, client: ClientId) -> mpsc::Receiver<Message> {
        let (queue, receiver) = mpsc::channel(16);
        interface.bus.subscribe(Subscriber {
            client,
            queue,
            dropped: Arc::new(AtomicU32::new(0)),
            receive_own: false,
            filters: vec![],
        });
        receiver
    }

    fn frame() -> CanFrame {
        CanFrame::new(0x701, FrameFlags::empty(), &[1]).unwrap()
    }

    async fn next_flags(receiver: &mut mpsc::Receiver<Message>) -> FrameFlags {
        match timeout(Duration::from_secs(5), receiver.recv()).await {
            Ok(Some(Message::Frame { frame, .. })) => frame.flags,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn only_local_copies_carry_the_local_flag() {
        let (a, b) = pair(&SimWires::default()).await;
        let (mut near, mut far) = (listen(&a, 8), listen(&b, 9));
        a.transmit(1, 0, frame()).await.unwrap();
        assert_eq!(next_flags(&mut near).await, FrameFlags::LOCAL);
        assert_eq!(next_flags(&mut far).await, FrameFlags::empty());
        assert_eq!((a.info().stats.tx, a.info().stats.rx), (1, 0));
        assert_eq!((b.info().stats.tx, b.info().stats.rx), (0, 1));
    }

    #[tokio::test]
    async fn restarts_after_bus_off() {
        let wires = SimWires::default();
        let (a, _b) = pair(&wires).await;
        wires.inject("wire", 0, LinkEvent::BusOff);
        reaches(&a, InterfaceState::BusOff).await;
        assert_eq!(
            a.transmit(1, 0, frame()).await,
            Err(TxErrorReason::NotRunning)
        );
        reaches(&a, InterfaceState::Active).await;
        assert_eq!(a.info().stats.bus_off, 1);
        a.transmit(1, 0, frame()).await.unwrap();
    }

    #[tokio::test]
    async fn zero_restart_delay_stays_off_until_restarted() {
        let wires = SimWires::default();
        let config = PhysicalConfig {
            restart_ms: 0,
            ..sim("can0", 0)
        };
        let a = Interface::new(1, "can0", Some(config), wires.clone());
        a.start().await.unwrap();
        wires.inject("wire", 0, LinkEvent::BusOff);
        reaches(&a, InterfaceState::BusOff).await;
        sleep(Duration::from_millis(50)).await;
        assert_eq!(a.state(), InterfaceState::BusOff);
        a.stop().await;
        a.start().await.unwrap();
        assert_eq!(a.state(), InterfaceState::Active);
    }

    #[tokio::test]
    async fn reconnects_when_the_adapter_returns() {
        let wires = SimWires::default();
        let (a, _b) = pair(&wires).await;
        wires.set_plugged("wire", false);
        reaches(&a, InterfaceState::Disconnected).await;
        wires.set_plugged("wire", true);
        reaches(&a, InterfaceState::Active).await;
    }

    #[tokio::test]
    async fn starts_later_if_unplugged_and_stops_while_waiting() {
        let wires = SimWires::default();
        wires.set_plugged("wire", false);
        let a = Interface::new(1, "can0", Some(sim("can0", 0)), wires);
        a.start().await.unwrap();
        assert_eq!(a.state(), InterfaceState::Disconnected);
        a.stop().await;
        assert_eq!(a.state(), InterfaceState::Down);
    }

    #[tokio::test]
    async fn a_fault_is_reported_and_can_be_retried() {
        let bad = Interface::new(1, "can0", Some(sim("can0", 7)), SimWires::default());
        assert!(matches!(bad.start().await, Err(CanError::Open(_))));
        assert_eq!(bad.state(), InterfaceState::Fault);
        bad.set_physical(sim("can0", 0));
        bad.start().await.unwrap();
        assert_eq!(bad.state(), InterfaceState::Active);
    }

    #[tokio::test]
    async fn exclusive_lock_blocks_other_transmitters() {
        let (a, _b) = pair(&SimWires::default()).await;
        assert!(a.lock_tx(1));
        assert!(!a.lock_tx(2));
        assert_eq!(a.transmit(2, 0, frame()).await, Err(TxErrorReason::Locked));
        a.transmit(1, 0, frame()).await.unwrap();
        a.unlock_tx(2);
        assert!(!a.lock_tx(2), "only the holder can release the lock");
        a.unlock_tx(1);
        a.transmit(2, 0, frame()).await.unwrap();
    }

    #[tokio::test]
    async fn stopping_releases_the_adapter() {
        let (a, _b) = pair(&SimWires::default()).await;
        for _ in 0..3 {
            a.stop().await;
            assert_eq!(a.state(), InterfaceState::Down);
            a.start().await.unwrap();
        }
    }
}

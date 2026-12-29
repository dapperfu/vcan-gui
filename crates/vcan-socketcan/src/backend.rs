//! Purpose: Open a SocketCAN interface and translate its traffic into link events.
//! Rationale: The broker stays a SocketCAN participant, so candump and pycan share the same kernel bus.
//! Constraints: Own frames are not received. Kernel RX is published to broker clients and is not written back.
//! Reference: plans/20261229_182104_linux-socketcan-gui.md

use socketcan::{
    CanAnyFrame, CanDataFrame, CanErrorFrame, CanFdFrame, CanRemoteFrame, EmbeddedFrame,
    ExtendedId, Id, SocketOptions, StandardId,
    tokio::CanFdSocket,
};
use vcan_core::{
    CanError, CanFrame, ClockDomain, FrameFlags,
    config::PhysicalConfig,
    device::{self, DeviceInfo},
    host_time_ns,
    link::{Link, LinkEvent, LinkPeer, TxRequest, link},
};

use crate::{
    list,
    manage::{self, prepare_physical, prepare_virtual, stop},
};

const TX_QUEUE: usize = 64;
const RX_QUEUE: usize = 8192;
/// SocketCAN bus-off error class.
const CAN_ERR_BUSOFF: u32 = 0x0000_0040;

/// Opens the adapter named by the binding, configures the kernel interface and starts I/O.
pub async fn open(config: &PhysicalConfig) -> Result<Link, CanError> {
    let devices = list::list()?;
    let wanted = device::resolve(config, &devices)?;
    let kernel_name = wanted
        .kernel_name
        .clone()
        .ok_or_else(|| CanError::NotPresent(config.name.clone()))?;
    let name = prepare_physical(config, &kernel_name).await?;
    start_io(&name).await
}

/// Opens a kernel `vcan` interface, creating it when it does not exist.
pub async fn open_virtual(name: &str) -> Result<Link, CanError> {
    let name = prepare_virtual(name).await?;
    start_io(&name).await
}

async fn start_io(name: &str) -> Result<Link, CanError> {
    let socket = CanFdSocket::open(name).map_err(|error| CanError::Open(error.to_string()))?;
    socket
        .set_recv_own_msgs(false)
        .map_err(|error| CanError::Open(error.to_string()))?;
    socket
        .set_error_filter_accept_all()
        .map_err(|error| CanError::Open(error.to_string()))?;
    let (link, peer) = link(TX_QUEUE, RX_QUEUE);
    tokio::spawn(run(name.to_owned(), socket, peer));
    Ok(link)
}

async fn run(name: String, socket: CanFdSocket, peer: LinkPeer) {
    let LinkPeer { mut tx, events } = peer;
    loop {
        tokio::select! {
            request = tx.recv() => match request {
                Some(request) => send(&socket, request).await,
                None => break,
            },
            received = socket.read_frame() => match received {
                Ok(frame) => {
                    if events.send(event_from(frame)).await.is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let cause = if exists_gone(&name) {
                        format!("{name} disappeared")
                    } else {
                        error.to_string()
                    };
                    let _ = events.send(LinkEvent::Lost(cause)).await;
                    break;
                }
            },
        }
    }
    drop(socket);
    let _ = stop(&name).await;
}

async fn send(socket: &CanFdSocket, request: TxRequest) {
    let TxRequest { frame, done } = request;
    let outcome = match to_any(&frame) {
        Ok(encoded) => socket
            .write_frame(&encoded)
            .await
            .map_err(|error| CanError::Transmit(error.to_string())),
        Err(error) => Err(error),
    };
    let _ = done.send(outcome);
}

fn event_from(frame: CanAnyFrame) -> LinkEvent {
    match frame {
        CanAnyFrame::Error(error) => error_event(error),
        other => match from_any(&other) {
            Ok(frame) => LinkEvent::Frame(frame.stamped(host_time_ns(), ClockDomain::Host)),
            Err(_) => LinkEvent::BusError,
        },
    }
}

fn error_event(error: CanErrorFrame) -> LinkEvent {
    if error.error_bits() & CAN_ERR_BUSOFF != 0 {
        LinkEvent::BusOff
    } else {
        LinkEvent::BusError
    }
}

fn from_any(frame: &CanAnyFrame) -> Result<CanFrame, CanError> {
    let mut flags = FrameFlags::empty();
    if frame.is_extended() {
        flags |= FrameFlags::EXTENDED;
    }
    match frame {
        CanAnyFrame::Remote(remote) => CanFrame::remote(id_of(remote.id()), flags, remote.dlc() as u8),
        CanAnyFrame::Fd(fd) => {
            flags |= FrameFlags::FD;
            if fd.is_brs() {
                flags |= FrameFlags::BRS;
            }
            if fd.is_esi() {
                flags |= FrameFlags::ESI;
            }
            CanFrame::new(id_of(fd.id()), flags, fd.data())
        }
        CanAnyFrame::Normal(data) => CanFrame::new(id_of(data.id()), flags, data.data()),
        CanAnyFrame::Error(_) => Err(CanError::InvalidFrame("error frame")),
    }
}

fn to_any(frame: &CanFrame) -> Result<CanAnyFrame, CanError> {
    frame.validate()?;
    let id = can_id(frame)?;
    if frame.flags.contains(FrameFlags::REMOTE) {
        CanRemoteFrame::new_remote(id, usize::from(frame.length))
            .map(CanAnyFrame::Remote)
            .ok_or(CanError::InvalidFrame("invalid remote frame"))
    } else if frame.flags.contains(FrameFlags::FD) {
        let mut encoded = CanFdFrame::new(id, frame.payload())
            .ok_or(CanError::InvalidFrame("invalid CAN FD frame"))?;
        encoded.set_brs(frame.flags.contains(FrameFlags::BRS));
        encoded.set_esi(frame.flags.contains(FrameFlags::ESI));
        Ok(CanAnyFrame::Fd(encoded))
    } else {
        CanDataFrame::new(id, frame.payload())
            .map(CanAnyFrame::Normal)
            .ok_or(CanError::InvalidFrame("invalid classic frame"))
    }
}

fn can_id(frame: &CanFrame) -> Result<Id, CanError> {
    if frame.flags.contains(FrameFlags::EXTENDED) {
        ExtendedId::new(frame.identifier)
            .map(Id::Extended)
            .ok_or(CanError::InvalidFrame("identifier out of range"))
    } else {
        StandardId::new(frame.identifier as u16)
            .map(Id::Standard)
            .ok_or(CanError::InvalidFrame("identifier out of range"))
    }
}

fn id_of(id: Id) -> u32 {
    match id {
        Id::Standard(id) => u32::from(id.as_raw()),
        Id::Extended(id) => id.as_raw(),
    }
}

fn exists_gone(name: &str) -> bool {
    !list::exists(name)
}

/// Lists adapters. Kept so callers do not depend on the list module.
pub async fn scan() -> Result<Vec<DeviceInfo>, CanError> {
    list::list()
}

pub use manage::{restore, shutdown};

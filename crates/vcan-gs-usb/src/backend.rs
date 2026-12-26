//! Purpose: Run one GS-USB channel and translate its traffic into link events.
//! Constraints: The adapter does not restart after bus-off by itself, so the owner reopens the channel.
//! Constraints: One channel per adapter, because `gsusbio` claims the whole USB interface.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::time::Duration;

use gsusbio::{
    Bitrate, CanFrame as UsbFrame, CanId, CanMode, CanReceiver, CanSender, CanSocket, ReceiveEvent,
};
use tokio::sync::mpsc;
use vcan_core::{
    CanError, CanFrame, ClockDomain, FrameFlags,
    config::PhysicalConfig,
    device::{self, DeviceInfo},
    host_time_ns,
    link::{Link, LinkEvent, LinkPeer, TxRequest, link},
};

use crate::discovery::list_usb;

const RX_QUEUE: usize = 8192;
const TX_QUEUE: usize = 64;
/// How long a frame may wait for the adapter, for example while nothing acknowledges on the bus.
const TX_TIMEOUT: Duration = Duration::from_secs(1);

/// Opens the adapter named by the binding, configures it and starts the CAN controller.
pub async fn open(config: &PhysicalConfig) -> Result<Link, CanError> {
    let found = list_usb().await?;
    let infos: Vec<DeviceInfo> = found.iter().map(|(info, _)| info.clone()).collect();
    let wanted = device::resolve(config, &infos)?;
    let (_, usb) = found
        .iter()
        .find(|(info, _)| info == wanted)
        .ok_or_else(|| CanError::NotPresent(config.name.clone()))?;
    let candidate = CanSocket::scan()
        .await
        .map_err(open_error)?
        .into_iter()
        .find(|item| item.bus_id() == usb.bus_id() && item.address() == usb.device_address())
        .ok_or_else(|| CanError::NotPresent(config.name.clone()))?;

    let mut builder = CanSocket::builder(candidate)
        .channel(config.channel)
        .nominal_bitrate(Bitrate::Custom(config.bitrate))
        .rx_queue_capacity(RX_QUEUE)
        .tx_queue_capacity(TX_QUEUE)
        .command_timeout(TX_TIMEOUT)
        .mode(if config.listen_only {
            CanMode::ListenOnly
        } else {
            CanMode::Normal
        });
    if config.fd {
        builder = builder
            .fd_enabled(true)
            .data_bitrate(Bitrate::Custom(config.data_bitrate));
    }
    let (sender, receiver) = builder.connect().await.map_err(open_error)?.split();
    let (link, LinkPeer { tx, events }) = link(TX_QUEUE, RX_QUEUE);
    tokio::spawn(transmit(sender, tx));
    tokio::spawn(receive(receiver, events));
    Ok(link)
}

fn open_error(error: gsusbio::Error) -> CanError {
    match error {
        gsusbio::Error::Usb(error) => CanError::Open(crate::discovery::explain(error)),
        gsusbio::Error::Disconnected | gsusbio::Error::DeviceNotFound => {
            CanError::NotPresent(error.to_string())
        }
        other => CanError::Open(other.to_string()),
    }
}

async fn transmit(sender: CanSender, mut requests: mpsc::Receiver<TxRequest>) {
    while let Some(TxRequest { frame, done }) = requests.recv().await {
        let outcome = match to_usb(&frame) {
            Ok(frame) => sender
                .send(frame)
                .await
                .map_err(|error| CanError::Transmit(error.to_string())),
            Err(error) => Err(error),
        };
        let _ = done.send(outcome);
    }
    // Closing resets the controller, which also ends the receive stream.
    let _ = sender.close().await;
}

async fn receive(mut receiver: CanReceiver, events: mpsc::Sender<LinkEvent>) {
    let mut lost_before = 0;
    loop {
        let event = match receiver.recv_event().await {
            Ok(Some(ReceiveEvent::Frame(received))) => from_usb(&received.frame)
                .map(|frame| LinkEvent::Frame(frame.stamped(host_time_ns(), ClockDomain::Host))),
            Ok(Some(ReceiveEvent::ErrorFrame { can_id, data, .. })) => classify(can_id, &data),
            Ok(Some(ReceiveEvent::Overflow { .. })) => Some(LinkEvent::Overrun),
            Ok(None) => return,
            Err(error) => {
                let _ = events.send(LinkEvent::Lost(error.to_string())).await;
                return;
            }
        };
        let stats = receiver.stats();
        let lost = stats.rx_dropped + stats.malformed_frames;
        for _ in lost_before..lost {
            if events.send(LinkEvent::Overrun).await.is_err() {
                return;
            }
        }
        lost_before = lost;
        if let Some(event) = event
            && events.send(event).await.is_err()
        {
            return;
        }
    }
}

const ERR_CONTROLLER: u32 = 0x04;
const ERR_BUS_OFF: u32 = 0x40;
const ERR_RESTARTED: u32 = 0x100;
const ERR_CLASSES: u32 = 0x1FF;
const CONTROLLER_RX_OVERFLOW: u8 = 0x01;
const CONTROLLER_ACTIVE: u8 = 0x40;

/// Sorts a SocketCAN-style error frame. Reports of recovery are not errors.
fn classify(can_id: u32, data: &[u8; 8]) -> Option<LinkEvent> {
    let classes = can_id & ERR_CLASSES & !ERR_RESTARTED;
    let controller = data[1];
    if classes & ERR_BUS_OFF != 0 {
        Some(LinkEvent::BusOff)
    } else if classes & ERR_CONTROLLER != 0 && controller & CONTROLLER_RX_OVERFLOW != 0 {
        Some(LinkEvent::Overrun)
    } else if classes == 0 || (classes == ERR_CONTROLLER && controller & !CONTROLLER_ACTIVE == 0) {
        None
    } else {
        Some(LinkEvent::BusError)
    }
}

fn to_usb(frame: &CanFrame) -> Result<UsbFrame, CanError> {
    frame.validate()?;
    let id = if frame.flags.contains(FrameFlags::EXTENDED) {
        CanId::extended(frame.identifier)
    } else {
        CanId::standard(frame.identifier as u16)
    };
    id.and_then(|id| {
        if frame.flags.contains(FrameFlags::REMOTE) {
            UsbFrame::remote(id, frame.length)
        } else if frame.flags.contains(FrameFlags::FD) {
            UsbFrame::fd(id, frame.payload(), frame.flags.contains(FrameFlags::BRS))
        } else {
            UsbFrame::classic(id, frame.payload())
        }
    })
    .map_err(|error| CanError::Transmit(error.to_string()))
}

fn from_usb(frame: &UsbFrame) -> Option<CanFrame> {
    let mut flags = FrameFlags::empty();
    flags.set(FrameFlags::EXTENDED, frame.id().is_extended());
    flags.set(FrameFlags::FD, frame.is_fd());
    flags.set(FrameFlags::BRS, frame.brs());
    flags.set(FrameFlags::ESI, frame.esi() == Some(true));
    let id = frame.id().value();
    if frame.is_remote() {
        CanFrame::remote(id, flags, frame.dlc()).ok()
    } else {
        CanFrame::new(id, flags, frame.data()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_survive_conversion() {
        let ext = FrameFlags::EXTENDED;
        for frame in [
            CanFrame::new(0x701, FrameFlags::empty(), &[1, 2, 3]).unwrap(),
            CanFrame::new(0x1234_5678, ext, &[]).unwrap(),
            CanFrame::remote(0x1234_5678, ext, 4).unwrap(),
            CanFrame::new(1, FrameFlags::FD | FrameFlags::BRS, &[9; 48]).unwrap(),
        ] {
            assert_eq!(from_usb(&to_usb(&frame).unwrap()), Some(frame));
        }
    }

    #[test]
    fn error_frames_are_classified() {
        let controller = |status| [0, status, 0, 0, 0, 0, 0, 0];
        assert_eq!(classify(ERR_BUS_OFF, &[0; 8]), Some(LinkEvent::BusOff));
        assert_eq!(classify(0x08, &[0; 8]), Some(LinkEvent::BusError));
        assert_eq!(classify(0x04, &controller(0x20)), Some(LinkEvent::BusError));
        assert_eq!(classify(0x04, &controller(0x01)), Some(LinkEvent::Overrun));
        assert_eq!(classify(0x04, &controller(0x40)), None, "back to normal");
        assert_eq!(classify(ERR_RESTARTED, &[0; 8]), None);
        assert_eq!(classify(0, &[0; 8]), None);
    }
}

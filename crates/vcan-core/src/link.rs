//! Purpose: The boundary between the broker and a running CAN channel.
//! Rationale: Channels instead of a trait with blocking calls, so a stalled USB transfer cannot block the broker.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use tokio::sync::{mpsc, oneshot};

use crate::{CanError, CanFrame};

/// A frame to transmit, and where to report the outcome.
///
/// Success means the adapter's CAN controller took the frame. It does not prove that
/// another node acknowledged it: tested firmware also reports success on an empty bus.
#[derive(Debug)]
pub struct TxRequest {
    pub frame: CanFrame,
    pub done: oneshot::Sender<Result<(), CanError>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    Frame(CanFrame),
    /// The controller reported an error frame.
    BusError,
    BusOff,
    /// The adapter lost received frames.
    Overrun,
    /// The device is gone. No further events follow.
    Lost(String),
}

/// A running channel. Dropping `tx` closes it, and `events` ends once the device is released.
#[derive(Debug)]
pub struct Link {
    pub tx: mpsc::Sender<TxRequest>,
    pub events: mpsc::Receiver<LinkEvent>,
}

/// The backend's half of a [`Link`].
#[derive(Debug)]
pub struct LinkPeer {
    pub tx: mpsc::Receiver<TxRequest>,
    pub events: mpsc::Sender<LinkEvent>,
}

pub fn link(tx_capacity: usize, event_capacity: usize) -> (Link, LinkPeer) {
    let (tx, tx_peer) = mpsc::channel(tx_capacity);
    let (events_peer, events) = mpsc::channel(event_capacity);
    (
        Link { tx, events },
        LinkPeer {
            tx: tx_peer,
            events: events_peer,
        },
    )
}

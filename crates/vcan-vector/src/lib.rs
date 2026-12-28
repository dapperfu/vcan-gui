//! Purpose: Exchange frames with Vector CAN channels, such as the virtual ones that CANape can open.
//! Rationale: All unsafe code of the workspace is in this crate, behind a safe interface.
//! Constraints: Vector's library is loaded from an existing installation and never shipped.
//! Reference: plans/20261227_213230_vector-virtual-channel-link.md

mod api;
mod event;
mod locate;

use std::{path::PathBuf, time::Duration};

pub use api::{Driver, Port};
use vcan_core::CanFrame;

/// A CAN channel that Vector's driver offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// Position in the driver's list, counted from 1 as Vector's tools do.
    pub number: u8,
    pub name: String,
    /// Exists only in the driver, without hardware.
    pub is_virtual: bool,
    pub fd: bool,
    mask: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    Frame(CanFrame),
    /// Vector's receive queue was full and lost frames.
    Overrun,
}

#[derive(Debug, thiserror::Error)]
pub enum VectorError {
    #[error(
        "Vector's library vxlapi64.dll was not found. Install CANape or give its path with --vector-library"
    )]
    NotInstalled,
    #[error("cannot load {}: {cause}", path.display())]
    Load {
        path: PathBuf,
        cause: libloading::Error,
    },
    #[error("{call} failed: {text} ({status})")]
    Call {
        call: &'static str,
        status: i16,
        text: String,
    },
    #[error("Vector's driver has no CAN channel {0}")]
    NoChannel(u8),
}

/// Longest time that [`Port::receive`] may wait. Longer waits are shortened to it.
pub const LONGEST_WAIT: Duration = Duration::from_secs(60);

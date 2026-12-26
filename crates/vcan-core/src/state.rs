use std::fmt;

use serde::{Deserialize, Serialize};

/// Purpose: Lifecycle state of an interface, as shown to users.
/// Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceState {
    /// Bound to a device, or created, but not running.
    #[default]
    Down,
    Starting,
    Active,
    Stopping,
    BusOff,
    /// Waiting for an unplugged adapter to return.
    Disconnected,
    /// Failed for a reason that needs the user.
    Fault,
}

impl InterfaceState {
    /// True while the broker is running or trying to run the interface.
    pub fn is_running(self) -> bool {
        !matches!(self, Self::Down | Self::Fault)
    }
}

impl fmt::Display for InterfaceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Down => "DOWN",
            Self::Starting => "STARTING",
            Self::Active => "UP",
            Self::Stopping => "STOPPING",
            Self::BusOff => "BUS-OFF",
            Self::Disconnected => "UNPLUGGED",
            Self::Fault => "FAULT",
        })
    }
}

/// Counters since the broker created the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InterfaceStats {
    pub rx: u64,
    pub tx: u64,
    /// CAN error frames reported by the controller.
    pub errors: u64,
    /// Frames lost before the broker saw them.
    pub overruns: u64,
    pub tx_failed: u64,
    pub bus_off: u64,
    /// Frames not delivered to a client whose queue was full.
    pub dropped: u64,
}

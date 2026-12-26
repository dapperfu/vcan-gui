//! CAN frames, configuration and interface state shared by the vcan-rs crates.

pub mod config;
pub mod device;
mod error;
mod frame;
pub mod link;
mod state;

pub use error::CanError;
pub use frame::{CanFrame, ClockDomain, FrameFlags, MAX_DATA_LEN, host_time_ns};
pub use state::{InterfaceState, InterfaceStats};

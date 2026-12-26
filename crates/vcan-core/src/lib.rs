//! CAN frames, configuration and interface state shared by the vcan-rs crates.

mod error;
mod frame;

pub use error::CanError;
pub use frame::{CanFrame, ClockDomain, FrameFlags, MAX_DATA_LEN, host_time_ns};

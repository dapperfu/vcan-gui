//! Loopback testing of two adapters on one physical bus.

mod loopback;
mod payload;
mod report;
mod tracker;

pub use loopback::{LoopbackConfig, LoopbackError, Progress, run};
pub use report::{AdapterReport, Report};
pub use tracker::{DirectionReport, HISTOGRAM_BOUNDS_US, Latency};

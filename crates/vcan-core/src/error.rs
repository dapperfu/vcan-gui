use thiserror::Error;

/// Purpose: One error type for every layer, so the broker can report causes to clients unchanged.
/// Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CanError {
    #[error("invalid frame: {0}")]
    InvalidFrame(&'static str),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("device not connected: {0}")]
    NotPresent(String),
    #[error("ambiguous device: {0}")]
    Ambiguous(String),
    #[error("cannot open device: {0}")]
    Open(String),
    #[error("interface is not running")]
    NotRunning,
    #[error("transmit failed: {0}")]
    Transmit(String),
}

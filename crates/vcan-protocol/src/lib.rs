//! Protocol between the broker and its clients.
//!
//! A connection starts in control mode: one JSON request per line, one JSON
//! reply per line. A successful `open_data` request switches it to the binary
//! messages in [`data`] for the rest of its life.

pub mod control;
pub mod data;

pub const VERSION: u8 = 1;

//! GS-USB adapters: discovery, identity and frame transfer.

mod discovery;

pub use discovery::{list, probe};

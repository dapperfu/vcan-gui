//! GS-USB adapters: discovery, identity and frame transfer.

mod backend;
mod discovery;
mod wire;

pub use backend::open;
pub use discovery::{list, probe};

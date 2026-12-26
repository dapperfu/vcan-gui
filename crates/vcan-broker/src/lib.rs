//! The broker owns every interface and connects clients to them.
//!
//! Nothing here forwards frames between interfaces. Two adapters on one
//! physical bus would otherwise repeat each other's frames forever.

mod broker;
mod bus;
mod interface;
mod server;
pub mod sim;

pub use broker::Broker;
pub use bus::{Bus, ClientId, Subscriber};
pub use interface::Interface;

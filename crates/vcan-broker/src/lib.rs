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

/// True when virtual and physical interfaces can start on this operating system.
/// Purpose: Let tests skip kernel SocketCAN work when CAP_NET_ADMIN is missing.
/// Reference: plans/20261229_182104_linux-socketcan-gui.md
pub fn kernel_ready() -> bool {
    #[cfg(target_os = "linux")]
    {
        vcan_socketcan::can_manage()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

//! Linux SocketCAN: discovery, kernel setup and frame transfer.
//!
//! The broker opens kernel interfaces. It does not detach `gs_usb` or other CAN drivers.
//! The crate is empty on other systems, so that a build of the whole workspace works there.

#![cfg(target_os = "linux")]

mod backend;
mod list;
mod manage;

pub use backend::{open, open_virtual, restore, scan, shutdown};
pub use list::{exists, is_virtual_name, list};
pub use manage::can_manage;

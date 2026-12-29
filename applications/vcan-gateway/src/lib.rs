//! Purpose: Serve broker interfaces to tools that already speak socketcand or gs_usb.
//! Reference: plans/20261226_161353_native-tool-access.md

pub mod adapter;
pub mod attach;
pub mod control;
pub mod gateway;
pub mod gs_usb;
pub mod session;
pub mod socketcand;
pub mod usbip;

//! Purpose: USB adapter identity, and matching a binding to one connected adapter.
//! Rationale: Identical adapters share vendor and product ids, and enumeration order changes, so only serial and port count.
//! Constraints: A missing or ambiguous match is an error. Interfaces are never silently exchanged.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use serde::{Deserialize, Serialize};

use crate::{CanError, config::PhysicalConfig};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub product: Option<String>,
    pub serial: Option<String>,
    /// Physical USB port path, stable while the adapter stays in the same socket.
    pub port: String,
    pub capabilities: Option<Capabilities>,
    /// Why the adapter cannot be opened, for example a missing driver.
    pub problem: Option<String>,
    /// Interface name this adapter is bound to.
    pub bound_to: Option<String>,
    /// Current kernel interface name, when the adapter is a SocketCAN device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_name: Option<String>,
    /// Kernel driver, for example `gs_usb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Capabilities {
    pub channels: u8,
    pub firmware: u32,
    pub hardware: u32,
    pub clock_hz: u32,
    pub fd: bool,
    pub listen_only: bool,
    pub loopback: bool,
    pub one_shot: bool,
    pub hardware_timestamps: bool,
    pub termination: bool,
}

/// Finds the one connected adapter a binding refers to.
pub fn resolve<'a>(
    config: &PhysicalConfig,
    devices: &'a [DeviceInfo],
) -> Result<&'a DeviceInfo, CanError> {
    let wanted = describe(config);
    let mut matches = devices.iter().filter(|device| {
        config
            .serial
            .as_ref()
            .is_none_or(|serial| device.serial.as_ref() == Some(serial))
            && (config.port.as_ref().is_none_or(|port| device.port == *port))
    });
    match (matches.next(), matches.next()) {
        _ if config.serial.is_none() && config.port.is_none() => {
            Err(CanError::Ambiguous(format!("{wanted} has no identity")))
        }
        (Some(device), None) => Ok(device),
        (None, _) => Err(CanError::NotPresent(wanted)),
        (Some(_), Some(_)) => Err(CanError::Ambiguous(format!(
            "several adapters match {wanted}, add its port path"
        ))),
    }
}

fn describe(config: &PhysicalConfig) -> String {
    let mut text = config.name.clone();
    if let Some(serial) = &config.serial {
        text += &format!(" serial {serial}");
    }
    if let Some(port) = &config.port {
        text += &format!(" port {port}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: Option<&str>, port: &str) -> DeviceInfo {
        DeviceInfo {
            serial: serial.map(Into::into),
            port: port.into(),
            ..DeviceInfo::default()
        }
    }

    fn binding(serial: Option<&str>, port: Option<&str>) -> PhysicalConfig {
        PhysicalConfig {
            serial: serial.map(Into::into),
            port: port.map(Into::into),
            ..PhysicalConfig::new("can0")
        }
    }

    #[test]
    fn identity_survives_reversed_enumeration_and_new_ports() {
        let config = binding(Some("A"), None);
        let first = [device(Some("A"), "1"), device(Some("B"), "2")];
        let reversed = [device(Some("B"), "1"), device(Some("A"), "2")];
        assert_eq!(resolve(&config, &first).unwrap().port, "1");
        assert_eq!(resolve(&config, &reversed).unwrap().port, "2");
    }

    #[test]
    fn never_falls_back_to_another_adapter() {
        let others = [device(Some("B"), "1"), device(None, "2")];
        let result = resolve(&binding(Some("A"), None), &others);
        assert!(matches!(result, Err(CanError::NotPresent(_))));
        let wrong_port = resolve(&binding(Some("B"), Some("9")), &others);
        assert!(matches!(wrong_port, Err(CanError::NotPresent(_))));
    }

    #[test]
    fn shared_serials_need_a_port() {
        let twins = [device(Some("A"), "1"), device(Some("A"), "2")];
        let result = resolve(&binding(Some("A"), None), &twins);
        assert!(matches!(result, Err(CanError::Ambiguous(_))));
        let result = resolve(&binding(Some("A"), Some("2")), &twins);
        assert_eq!(result.unwrap().port, "2");
        let result = resolve(&binding(None, None), &twins[..1]);
        assert!(matches!(result, Err(CanError::Ambiguous(_))));
    }
}

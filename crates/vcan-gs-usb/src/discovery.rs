//! Purpose: List GS-USB adapters and read their capabilities.
//! Rationale: Listing never opens an adapter, so it is safe while one is running.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::time::Duration;

use nusb::{
    ErrorKind, Interface,
    transfer::{ControlIn, ControlOut, ControlType, Recipient},
};
use vcan_core::{
    CanError,
    device::{Capabilities, DeviceInfo},
};

/// Vendor and product ids of known GS-USB firmware.
const SUPPORTED: [(u16, u16); 4] = [
    (0x1D50, 0x606F),
    (0x1209, 0x2323),
    (0x1CD2, 0x606F),
    (0x16D0, 0x10B8),
];
/// Serial numbers of the adapters that the gateway simulates for other tools.
const SIMULATED_PREFIX: &str = "vcan-rs-";
const TIMEOUT: Duration = Duration::from_secs(1);

const REQUEST_HOST_FORMAT: u8 = 0;
const REQUEST_BT_CONST: u8 = 4;
const REQUEST_DEVICE_CONFIG: u8 = 5;

pub(crate) const FEATURE_LISTEN_ONLY: u32 = 1 << 0;
const FEATURE_LOOPBACK: u32 = 1 << 1;
const FEATURE_ONE_SHOT: u32 = 1 << 3;
const FEATURE_TIMESTAMP: u32 = 1 << 4;
pub(crate) const FEATURE_FD: u32 = 1 << 8;
const FEATURE_TERMINATION: u32 = 1 << 11;

/// Lists connected adapters without opening them.
pub async fn list() -> Result<Vec<DeviceInfo>, CanError> {
    let found = list_usb().await?;
    Ok(found.into_iter().map(|(info, _)| info).collect())
}

pub(crate) async fn list_usb() -> Result<Vec<(DeviceInfo, nusb::DeviceInfo)>, CanError> {
    let devices = nusb::list_devices()
        .await
        .map_err(|error| CanError::Open(error.to_string()))?;
    let mut found = Vec::new();
    for usb in devices {
        if SUPPORTED.contains(&(usb.vendor_id(), usb.product_id())) {
            let serial = usb.get_serial_number_string().await.ok().flatten();
            if is_simulated(serial.as_deref()) {
                continue;
            }
            let product = usb.get_product_string().await.ok().flatten();
            let info = DeviceInfo {
                vendor_id: usb.vendor_id(),
                product_id: usb.product_id(),
                product,
                serial: serial.filter(|serial| !serial.is_empty()),
                port: port_path(usb.bus_id(), usb.port_chain()),
                ..DeviceInfo::default()
            };
            found.push((info, usb));
        }
    }
    Ok(found)
}

/// A simulated adapter shows one of the broker's own interfaces. Binding it would connect that
/// interface to itself.
fn is_simulated(serial: Option<&str>) -> bool {
    serial.is_some_and(|serial| serial.starts_with(SIMULATED_PREFIX))
}

fn port_path(bus: &str, chain: &[u8]) -> String {
    let ports: Vec<_> = chain.iter().map(u8::to_string).collect();
    format!("{bus}-{}", ports.join("."))
}

/// Opens an idle adapter to read its capabilities. Fills in `capabilities` or `problem`.
///
/// The adapter must not be running, because the USB interface has one owner.
pub async fn probe(device: &mut DeviceInfo) {
    match read_capabilities(device).await {
        Ok(capabilities) => device.capabilities = Some(capabilities),
        Err(problem) => device.problem = Some(problem),
    }
}

async fn read_capabilities(device: &DeviceInfo) -> Result<Capabilities, String> {
    let all = list_usb().await.map_err(|error| error.to_string())?;
    let (_, usb) = all
        .into_iter()
        .find(|(info, _)| info.port == device.port)
        .ok_or("adapter was unplugged")?;
    let handle = usb.open().await.map_err(explain)?;
    let interface = handle
        .detach_and_claim_interface(0)
        .await
        .map_err(explain)?;
    let details = handshake(&interface, 0).await?;
    parse_capabilities(&details).ok_or_else(|| "short USB reply".to_owned())
}

/// Raw replies that describe an adapter.
pub(crate) struct Details {
    config: Vec<u8>,
    /// Feature bits, clock and timing limits.
    pub limits: Vec<u8>,
    pub channels: u8,
    pub features: u32,
}

pub(crate) async fn handshake(interface: &Interface, channel: u8) -> Result<Details, String> {
    // Firmware without the legacy byte-order request stalls it, which is harmless.
    let order = 0x0000_BEEF_u32.to_le_bytes();
    let _ = write(interface, REQUEST_HOST_FORMAT, 0, &order).await;
    let config = read(interface, REQUEST_DEVICE_CONFIG, 0, 12).await?;
    let limits = read(interface, REQUEST_BT_CONST, channel, 40).await?;
    Ok(Details {
        // The adapter reports the highest channel index, not the count.
        channels: config.get(3).ok_or("short USB reply")?.saturating_add(1),
        features: word(&limits, 0).ok_or("short USB reply")?,
        config,
        limits,
    })
}

pub(crate) fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

pub(crate) async fn write(
    interface: &Interface,
    request: u8,
    channel: u8,
    data: &[u8],
) -> Result<(), String> {
    interface
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Interface,
                request,
                value: channel.into(),
                index: 0,
                data,
            },
            TIMEOUT,
        )
        .await
        .map_err(|error| format!("USB request {request} failed: {error}"))
}

pub(crate) async fn read(
    interface: &Interface,
    request: u8,
    channel: u8,
    length: u16,
) -> Result<Vec<u8>, String> {
    interface
        .control_in(
            ControlIn {
                control_type: ControlType::Vendor,
                recipient: Recipient::Interface,
                request,
                value: channel.into(),
                index: 0,
                length,
            },
            TIMEOUT,
        )
        .await
        .map_err(|error| format!("USB request {request} failed: {error}"))
}

fn parse_capabilities(details: &Details) -> Option<Capabilities> {
    let has = |feature| details.features & feature != 0;
    Some(Capabilities {
        channels: details.channels,
        firmware: word(&details.config, 4)?,
        hardware: word(&details.config, 8)?,
        clock_hz: word(&details.limits, 4)?,
        fd: has(FEATURE_FD),
        listen_only: has(FEATURE_LISTEN_ONLY),
        loopback: has(FEATURE_LOOPBACK),
        one_shot: has(FEATURE_ONE_SHOT),
        hardware_timestamps: has(FEATURE_TIMESTAMP),
        termination: has(FEATURE_TERMINATION),
    })
}

/// Turns an open failure into something the user can act on.
pub(crate) fn explain(error: nusb::Error) -> String {
    // Windows denies access to an adapter that is already open.
    const ACCESS_DENIED: u32 = 5;
    match error.kind() {
        _ if cfg!(windows) && error.os_error() == Some(ACCESS_DENIED) => {
            format!("in use by another program ({error})")
        }
        ErrorKind::Busy => format!("in use by another program ({error})"),
        ErrorKind::Unsupported | ErrorKind::NotFound if cfg!(windows) => {
            format!("WinUSB driver is not installed for interface 0, see README ({error})")
        }
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_only_the_gateways_adapters() {
        assert!(is_simulated(Some("vcan-rs-can0")));
        assert!(!is_simulated(Some("0049001D4E56511720373434")));
        assert!(!is_simulated(None));
    }

    #[test]
    fn parses_capabilities() {
        let mut details = Details {
            config: vec![0; 12],
            limits: vec![0; 40],
            channels: 1,
            features: FEATURE_FD | FEATURE_LISTEN_ONLY,
        };
        details.config[4] = 2;
        details.config[8] = 1;
        details.limits[4..8].copy_from_slice(&80_000_000_u32.to_le_bytes());
        let parsed = parse_capabilities(&details).unwrap();
        assert_eq!((parsed.firmware, parsed.hardware), (2, 1));
        assert_eq!(parsed.clock_hz, 80_000_000);
        assert!(parsed.fd && parsed.listen_only);
        assert!(!parsed.loopback && !parsed.termination);
        details.config.truncate(5);
        assert_eq!(parse_capabilities(&details), None);
    }
}

//! Purpose: List kernel CAN adapters without opening them.
//! Rationale: Virtual `vcan` devices have no hardware identity, so they stay off the bind list.
//! Constraints: Identity comes from USB serial, then the port path. A missing serial is not guessed.
//! Reference: plans/20261229_182104_linux-socketcan-gui.md

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use socketcan::nl::{CanCtrlMode, CanInterface};
use vcan_core::{
    CanError,
    device::{Capabilities, DeviceInfo},
};

/// Linux `ARPHRD_CAN`.
const ARPHRD_CAN: u32 = 280;

/// Lists physical SocketCAN adapters. Kernel `vcan` devices are omitted.
pub fn list() -> Result<Vec<DeviceInfo>, CanError> {
    let mut found = Vec::new();
    let entries = fs::read_dir("/sys/class/net").map_err(open_error)?;
    for entry in entries {
        let entry = entry.map_err(open_error)?;
        let path = entry.path();
        if read_u32(&path.join("type"))? != ARPHRD_CAN {
            continue;
        }
        if is_virtual(&path) {
            continue;
        }
        found.push(describe(&path)?);
    }
    found.sort_by(|a, b| a.kernel_name.cmp(&b.kernel_name));
    Ok(found)
}

/// True when the kernel device is a virtual CAN interface.
pub fn is_virtual_name(name: &str) -> bool {
    is_virtual(&PathBuf::from("/sys/class/net").join(name))
}

/// True when a network device of this name exists.
pub fn exists(name: &str) -> bool {
    Path::new("/sys/class/net").join(name).exists()
}

fn is_virtual(path: &Path) -> bool {
    !path.join("device").exists()
}

fn describe(path: &Path) -> Result<DeviceInfo, CanError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| CanError::Open("kernel interface has no name".into()))?
        .to_owned();
    let device = path.join("device");
    let usb = usb_device(&device);
    let serial = usb
        .as_ref()
        .and_then(|usb| read_trim(&usb.join("serial")).ok())
        .filter(|serial| !serial.is_empty());
    let port = usb
        .as_ref()
        .and_then(|usb| usb.file_name()?.to_str().map(str::to_owned))
        .unwrap_or_else(|| name.clone());
    let vendor_id = usb
        .as_ref()
        .and_then(|usb| read_hex(&usb.join("idVendor")).ok())
        .unwrap_or(0);
    let product_id = usb
        .as_ref()
        .and_then(|usb| read_hex(&usb.join("idProduct")).ok())
        .unwrap_or(0);
    let product = usb
        .as_ref()
        .and_then(|usb| read_trim(&usb.join("product")).ok())
        .filter(|product| !product.is_empty());
    let driver = fs::read_link(device.join("driver"))
        .ok()
        .and_then(|target| target.file_name()?.to_str().map(str::to_owned));
    let mut info = DeviceInfo {
        vendor_id,
        product_id,
        product,
        serial,
        port,
        kernel_name: Some(name.clone()),
        driver,
        ..DeviceInfo::default()
    };
    match capabilities(&name) {
        Ok(capabilities) => info.capabilities = Some(capabilities),
        Err(problem) => info.problem = Some(problem),
    }
    Ok(info)
}

fn usb_device(start: &Path) -> Option<PathBuf> {
    let mut current = fs::canonicalize(start).ok()?;
    loop {
        if current.join("idVendor").is_file() && current.join("serial").is_file() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

fn capabilities(name: &str) -> Result<Capabilities, String> {
    let iface = CanInterface::open(name).map_err(|error| error.to_string())?;
    let details = iface.details().map_err(|error| error.to_string())?;
    let supported = details.can.ctrl_mode_supported.unwrap_or(0);
    Ok(Capabilities {
        channels: 1,
        clock_hz: details.can.clock.map(|clock| clock.freq).unwrap_or(0),
        fd: supported & CanCtrlMode::Fd.mask() != 0,
        listen_only: supported & CanCtrlMode::ListenOnly.mask() != 0,
        loopback: supported & CanCtrlMode::Loopback.mask() != 0,
        one_shot: supported & CanCtrlMode::OneShot.mask() != 0,
        hardware_timestamps: false,
        termination: details.can.termination.is_some(),
        ..Capabilities::default()
    })
}

fn read_u32(path: &Path) -> Result<u32, CanError> {
    read_trim(path)?
        .parse()
        .map_err(|error| CanError::Open(format!("{}: {error}", path.display())))
}

fn read_hex(path: &Path) -> Result<u16, CanError> {
    u16::from_str_radix(&read_trim(path)?, 16)
        .map_err(|error| CanError::Open(format!("{}: {error}", path.display())))
}

fn read_trim(path: &Path) -> Result<String, CanError> {
    fs::read_to_string(path)
        .map(|text| text.trim().to_owned())
        .map_err(open_error)
}

fn open_error(error: io::Error) -> CanError {
    CanError::Open(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_physical_adapters_and_skips_vcan() {
        let devices = list().expect("sysfs");
        for device in &devices {
            let name = device.kernel_name.as_deref().expect("kernel name");
            assert!(!is_virtual_name(name), "{name} is virtual");
            assert_eq!(
                read_u32(&PathBuf::from("/sys/class/net").join(name).join("type")).unwrap(),
                ARPHRD_CAN
            );
        }
    }
}

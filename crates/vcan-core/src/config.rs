//! Purpose: Persistent broker settings and device-to-interface bindings.
//! Constraints: Only loopback listen addresses are accepted, because any peer that connects can transmit on a real bus.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::CanError;

pub const DEFAULT_PORT: u16 = 29536;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub broker: BrokerSettings,
    pub physical: Vec<PhysicalConfig>,
    #[serde(rename = "virtual")]
    pub virtual_: Vec<VirtualConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrokerSettings {
    pub listen: SocketAddr,
    /// Frames buffered for each client before new ones are dropped.
    pub queue_capacity: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    #[default]
    GsUsb,
    /// In-memory wire for tests. It is never evidence of physical transmission.
    Sim,
    /// Linux kernel SocketCAN. Windows configs that still say `gs_usb` bind the same way by serial.
    SocketCan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalConfig {
    pub name: String,
    #[serde(default)]
    pub backend: BackendKind,
    /// USB serial number. The preferred identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// USB port path. Used alone, or to separate adapters that share a serial number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    #[serde(default)]
    pub channel: u8,
    #[serde(default = "default_bitrate")]
    pub bitrate: u32,
    #[serde(default)]
    pub fd: bool,
    #[serde(default = "default_data_bitrate")]
    pub data_bitrate: u32,
    #[serde(default)]
    pub listen_only: bool,
    /// Delay before restarting after bus-off. Zero stays off until the interface is restarted by hand.
    #[serde(default = "default_restart_ms")]
    pub restart_ms: u64,
    #[serde(default)]
    pub autostart: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VirtualConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub autostart: bool,
}

fn default_true() -> bool {
    true
}
fn default_bitrate() -> u32 {
    500_000
}
fn default_data_bitrate() -> u32 {
    2_000_000
}
fn default_restart_ms() -> u64 {
    100
}

impl Default for BrokerSettings {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_PORT)),
            queue_capacity: 8192,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            broker: BrokerSettings::default(),
            physical: Vec::new(),
            virtual_: (0..2)
                .map(|index| VirtualConfig {
                    name: format!("vcan{index}"),
                    autostart: true,
                })
                .collect(),
        }
    }
}

impl PhysicalConfig {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            backend: BackendKind::GsUsb,
            serial: None,
            port: None,
            channel: 0,
            bitrate: default_bitrate(),
            fd: false,
            data_bitrate: default_data_bitrate(),
            listen_only: false,
            restart_ms: default_restart_ms(),
            autostart: false,
        }
    }

    pub fn validate(&self) -> Result<(), CanError> {
        validate_name(&self.name)?;
        if self.serial.is_none() && self.port.is_none() {
            return Err(CanError::InvalidConfig(format!(
                "{} needs a USB serial number or port path",
                self.name
            )));
        }
        if self.bitrate == 0 || (self.fd && self.data_bitrate == 0) {
            return Err(CanError::InvalidConfig(format!(
                "{} needs a non-zero bitrate",
                self.name
            )));
        }
        Ok(())
    }

    /// True when both bindings name the same adapter channel.
    pub fn same_device(&self, other: &Self) -> bool {
        self.backend == other.backend
            && self.channel == other.channel
            && self.serial == other.serial
            && (self.port == other.port || self.port.is_none() || other.port.is_none())
    }
}

/// Interface names stay valid as Linux network interface names.
pub fn validate_name(name: &str) -> Result<(), CanError> {
    let valid = (1..=15).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(CanError::InvalidConfig(format!(
            "interface name {name:?} must be 1 to 15 letters, digits, '-' or '_'"
        )))
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), CanError> {
        if !self.broker.listen.ip().is_loopback() {
            return Err(CanError::InvalidConfig(format!(
                "listen address {} is not a loopback address",
                self.broker.listen
            )));
        }
        if self.broker.queue_capacity == 0 {
            return Err(CanError::InvalidConfig(
                "queue_capacity must be positive".into(),
            ));
        }
        let mut names = HashSet::new();
        let all = self
            .physical
            .iter()
            .map(|config| &config.name)
            .chain(self.virtual_.iter().map(|config| &config.name));
        for name in all {
            validate_name(name)?;
            if !names.insert(name) {
                return Err(CanError::InvalidConfig(format!(
                    "interface {name} is defined twice"
                )));
            }
        }
        for (index, config) in self.physical.iter().enumerate() {
            config.validate()?;
            if let Some(other) = self.physical[..index]
                .iter()
                .find(|other| other.same_device(config))
            {
                return Err(CanError::InvalidConfig(format!(
                    "{} and {} are bound to the same device",
                    other.name, config.name
                )));
            }
        }
        Ok(())
    }

    /// Loads settings. A missing file yields the defaults. A damaged file is an error, so bindings are never silently reset.
    pub fn load(path: &Path) -> Result<Self, CanError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(file_error(path, &error)),
        };
        let settings: Self = toml::from_str(&text).map_err(|error| file_error(path, &error))?;
        settings.validate()?;
        Ok(settings)
    }

    /// Writes a temporary file and renames it, so an interrupted save leaves the old file intact.
    pub fn save(&self, path: &Path) -> Result<(), CanError> {
        let text = toml::to_string_pretty(self).map_err(|error| file_error(path, &error))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| file_error(path, &error))?;
        }
        let temporary = path.with_extension("toml.tmp");
        std::fs::write(&temporary, text).map_err(|error| file_error(&temporary, &error))?;
        std::fs::rename(&temporary, path).map_err(|error| file_error(path, &error))
    }
}

fn file_error(path: &Path, error: &dyn std::fmt::Display) -> CanError {
    CanError::InvalidConfig(format!("{}: {error}", path.display()))
}

/// Per-user directory for the configuration and the broker log.
pub fn user_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("vcan-rs")
}

/// Purpose: Open the log of a background program.
/// Rationale: It is appended to, because a second instance that fails to start must not erase the first one's log.
/// Reference: plans/20261226_161353_native-tool-access.md
pub fn open_log(path: &Path) -> io::Result<std::fs::File> {
    /// A log larger than this is set aside.
    const MAX_LOG: u64 = 5 * 1024 * 1024;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::metadata(path).is_ok_and(|data| data.len() > MAX_LOG) {
        // Fails harmlessly while another instance has the file open.
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound(name: &str, serial: &str) -> PhysicalConfig {
        PhysicalConfig {
            serial: Some(serial.into()),
            ..PhysicalConfig::new(name)
        }
    }

    #[test]
    fn defaults_are_valid_and_create_two_virtual_interfaces() {
        let settings = Settings::default();
        settings.validate().unwrap();
        assert_eq!(settings.virtual_.len(), 2);
        assert_eq!(settings.virtual_[0].name, "vcan0");
        assert_eq!(settings.virtual_[1].name, "vcan1");
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = std::env::temp_dir().join(format!("vcan-core-{}.toml", std::process::id()));
        let mut settings = Settings {
            physical: vec![bound("can0", "A"), bound("can1", "B")],
            ..Settings::default()
        };
        settings.virtual_.remove(1);
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.unwrap(), settings);
    }

    #[test]
    fn missing_file_gives_defaults_and_damaged_file_is_an_error() {
        let path = std::env::temp_dir().join(format!("vcan-core-bad-{}.toml", std::process::id()));
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        std::fs::write(&path, "physical = 7").unwrap();
        let loaded = Settings::load(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(loaded.is_err());
    }

    #[test]
    fn rejects_conflicts_and_open_listeners() {
        let mut settings = Settings {
            physical: vec![bound("can0", "A"), bound("can1", "A")],
            ..Settings::default()
        };
        assert!(settings.validate().is_err(), "same device twice");
        settings.physical = vec![bound("vcan0", "A")];
        assert!(settings.validate().is_err(), "duplicate name");
        settings.physical = vec![PhysicalConfig::new("can0")];
        assert!(settings.validate().is_err(), "no device identity");
        settings.physical.clear();
        settings.broker.listen = "0.0.0.0:29536".parse().unwrap();
        assert!(settings.validate().is_err(), "listener open to the network");
    }

    #[test]
    fn interface_names() {
        for name in ["can0", "vcan_12", "bench-a"] {
            assert!(validate_name(name).is_ok());
        }
        for name in ["", "has space", "../x", "sixteen_letters_"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
    }
}

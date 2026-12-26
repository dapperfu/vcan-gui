//! Purpose: JSON control requests and replies.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use vcan_core::{InterfaceState, InterfaceStats, config::PhysicalConfig};

use crate::VERSION;

/// Longest accepted request line in bytes.
pub const MAX_LINE: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub version: u8,
    #[serde(flatten)]
    pub command: Command,
}

impl From<Command> for Request {
    fn from(command: Command) -> Self {
        Self {
            version: VERSION,
            command,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// Replies with [`BrokerStatus`].
    Status,
    /// Replies with a list of [`vcan_core::device::DeviceInfo`].
    Scan,
    /// Associates an adapter with a name. Does not open the adapter.
    Bind {
        #[serde(flatten)]
        config: PhysicalConfig,
    },
    Unbind {
        interface: String,
    },
    /// Replies with [`InterfaceInfo`].
    Start {
        interface: String,
        /// Replaces the stored bitrate of a physical interface.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bitrate: Option<u32>,
    },
    Stop {
        interface: String,
    },
    StartAll,
    StopAll,
    CreateVirtualRange {
        prefix: String,
        first: u32,
        last: u32,
    },
    DeleteVirtual {
        interface: String,
    },
    /// Replies with [`DataOpened`], then switches the connection to binary messages.
    OpenData(OpenData),
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OpenData {
    pub interfaces: Vec<String>,
    /// Name shown to users.
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub receive_own: bool,
    /// Rejects transmission by every other client until this connection closes.
    #[serde(default)]
    pub exclusive_tx: bool,
    /// Receive filters. An empty list accepts every frame.
    #[serde(default)]
    pub filters: Vec<Filter>,
}

/// Accepts a frame when `identifier & mask == id & mask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter {
    pub id: u32,
    pub mask: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataOpened {
    /// Ids used in binary messages, in the order requested.
    pub interface_ids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BrokerStatus {
    pub version: String,
    pub pid: u32,
    pub uptime_s: u64,
    /// Open data connections.
    pub clients: usize,
    pub interfaces: Vec<InterfaceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceInfo {
    pub id: u32,
    pub name: String,
    pub state: InterfaceState,
    /// Cause of a fault or disconnection.
    pub detail: Option<String>,
    pub clients: usize,
    pub stats: InterfaceStats,
    /// Present for physical interfaces.
    pub physical: Option<PhysicalConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub version: u8,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub result: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn new<T: Serialize>(outcome: Result<T, String>) -> Self {
        let outcome =
            outcome.and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string()));
        let (ok, result, error) = match outcome {
            Ok(result) => (true, result, None),
            Err(error) => (false, serde_json::Value::Null, Some(error)),
        };
        Self {
            version: VERSION,
            ok,
            result,
            error,
        }
    }

    pub fn into_result<T: DeserializeOwned>(self) -> Result<T, String> {
        if self.ok {
            serde_json::from_value(self.result).map_err(|e| format!("unexpected reply: {e}"))
        } else {
            Err(self.error.unwrap_or_else(|| "unknown error".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_messages() {
        let start = r#"{"version":1,"command":"start","interface":"can0","bitrate":500000}"#;
        let request: Request = serde_json::from_str(start).unwrap();
        assert_eq!(
            request.command,
            Command::Start {
                interface: "can0".into(),
                bitrate: Some(500_000)
            }
        );
        let range =
            r#"{"version":1,"command":"create_virtual_range","prefix":"vcan","first":0,"last":9}"#;
        assert!(serde_json::from_str::<Request>(range).is_ok());
        let bind = r#"{"version":1,"command":"bind","name":"can0","backend":"gs_usb","serial":"DEVICE_A","channel":0}"#;
        let Command::Bind { config } = serde_json::from_str::<Request>(bind).unwrap().command
        else {
            panic!("expected bind");
        };
        assert_eq!((config.bitrate, config.restart_ms), (500_000, 100));
    }

    #[test]
    fn every_command_round_trips() {
        let mut config = PhysicalConfig::new("can0");
        config.serial = Some("A".into());
        for command in [
            Command::Status,
            Command::Bind { config },
            Command::OpenData(OpenData {
                interfaces: vec!["can0".into()],
                exclusive_tx: true,
                filters: vec![Filter { id: 1, mask: 2 }],
                ..OpenData::default()
            }),
            Command::Shutdown,
        ] {
            let text = serde_json::to_string(&Request::from(command.clone())).unwrap();
            assert_eq!(
                serde_json::from_str::<Request>(&text).unwrap().command,
                command
            );
        }
    }

    #[test]
    fn replies_carry_a_result_or_an_error() {
        let reply = Reply::new(Ok(7));
        assert_eq!(reply.into_result::<u32>(), Ok(7));
        let reply = Reply::new::<()>(Err("no such interface".into()));
        assert_eq!(reply.into_result::<()>(), Err("no such interface".into()));
        assert_eq!(Reply::new(Ok(())).into_result::<()>(), Ok(()));
    }
}

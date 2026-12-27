//! Purpose: Give every existing tool the same interface order and the same CAN FD lengths.
//! Reference: plans/20261226_161353_native-tool-access.md

use vcan_core::{CanError, CanFrame, FrameFlags};
use vcan_protocol::control::InterfaceInfo;

/// Payload length for each CAN FD data length code.
pub const FD_LENGTHS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// Smallest data length code that holds `length` bytes.
pub fn length_code(length: usize) -> Option<u8> {
    FD_LENGTHS
        .iter()
        .position(|&valid| usize::from(valid) >= length)
        .map(|code| code as u8)
}

/// Builds a CAN FD frame, padding the payload with zeros to the next valid length.
pub fn fd_frame(identifier: u32, flags: FrameFlags, payload: &[u8]) -> Result<CanFrame, CanError> {
    let code =
        length_code(payload.len()).ok_or(CanError::InvalidFrame("payload exceeds 64 bytes"))?;
    let mut padded = [0; 64];
    padded[..payload.len()].copy_from_slice(payload);
    let length = usize::from(FD_LENGTHS[usize::from(code)]);
    CanFrame::new(identifier, flags | FrameFlags::FD, &padded[..length])
}

/// Purpose: The order in which tools number the interfaces.
/// Rationale: Tools identify a bus by its position. Physical interfaces come first, so adding virtual ones does not renumber them.
/// Reference: plans/20261226_161353_native-tool-access.md
pub fn ordered(mut interfaces: Vec<InterfaceInfo>) -> Vec<InterfaceInfo> {
    interfaces.sort_by_cached_key(|item| (item.physical.is_none(), natural(&item.name)));
    interfaces
}

/// Splits off a trailing number, so that `vcan2` sorts before `vcan10`.
fn natural(name: &str) -> (String, u64, String) {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = name[stem.len()..].parse().unwrap_or(0);
    (stem.to_owned(), number, name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcan_core::{InterfaceState, InterfaceStats, config::PhysicalConfig};

    fn interface(name: &str, physical: bool) -> InterfaceInfo {
        InterfaceInfo {
            id: 1,
            name: name.into(),
            state: InterfaceState::Active,
            detail: None,
            clients: 0,
            stats: InterfaceStats::default(),
            physical: physical.then(|| PhysicalConfig::new(name)),
        }
    }

    #[test]
    fn physical_first_then_natural_order() {
        let mixed = [
            ("vcan10", false),
            ("vcan2", false),
            ("zcan0", true),
            ("can1", true),
        ];
        let list = mixed.map(|(name, physical)| interface(name, physical));
        let names: Vec<_> = ordered(list.to_vec()).into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["can1", "zcan0", "vcan2", "vcan10"]);
    }

    #[test]
    fn fd_payloads_are_padded_to_a_valid_length() {
        let frame = fd_frame(1, FrameFlags::BRS, &[7; 9]).unwrap();
        assert_eq!(frame.payload(), [7, 7, 7, 7, 7, 7, 7, 7, 7, 0, 0, 0]);
        assert_eq!(frame.flags, FrameFlags::FD | FrameFlags::BRS);
        assert_eq!(
            (length_code(8), length_code(64), length_code(65)),
            (Some(8), Some(15), None)
        );
    }
}

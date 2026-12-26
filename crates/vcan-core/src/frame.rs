use std::time::{SystemTime, UNIX_EPOCH};

use bitflags::bitflags;

use crate::CanError;

pub const MAX_DATA_LEN: usize = 64;
const MAX_STANDARD_ID: u32 = 0x7FF;
const MAX_EXTENDED_ID: u32 = 0x1FFF_FFFF;

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct FrameFlags: u16 {
        const EXTENDED = 1 << 0;
        const REMOTE = 1 << 1;
        const FD = 1 << 2;
        const BRS = 1 << 3;
        const ESI = 1 << 4;
        /// Sent by another broker client on the same interface, not received from the wire.
        const LOCAL = 1 << 5;
    }
}

/// Which clock produced a frame timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ClockDomain {
    #[default]
    None = 0,
    /// Nanoseconds since the Unix epoch, taken by the broker.
    Host = 1,
    /// The adapter's own counter.
    Hardware = 2,
}

impl TryFrom<u8> for ClockDomain {
    type Error = CanError;

    fn try_from(value: u8) -> Result<Self, CanError> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Host),
            2 => Ok(Self::Hardware),
            _ => Err(CanError::InvalidFrame("unknown clock domain")),
        }
    }
}

/// Purpose: The single frame representation used by adapters, virtual buses and clients.
/// Constraints: `length` is a byte count. For a remote frame it is the requested length and the data is zero.
/// Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanFrame {
    pub timestamp_ns: u64,
    pub clock: ClockDomain,
    pub identifier: u32,
    pub flags: FrameFlags,
    pub length: u8,
    pub data: [u8; MAX_DATA_LEN],
}

impl CanFrame {
    /// Builds a frame and validates it. The timestamp is left empty.
    pub fn new(identifier: u32, flags: FrameFlags, payload: &[u8]) -> Result<Self, CanError> {
        if payload.len() > MAX_DATA_LEN {
            return Err(CanError::InvalidFrame("payload exceeds 64 bytes"));
        }
        let mut data = [0; MAX_DATA_LEN];
        data[..payload.len()].copy_from_slice(payload);
        let frame = Self {
            timestamp_ns: 0,
            clock: ClockDomain::None,
            identifier,
            flags,
            length: payload.len() as u8,
            data,
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn remote(identifier: u32, flags: FrameFlags, length: u8) -> Result<Self, CanError> {
        let mut frame = Self::new(identifier, flags | FrameFlags::REMOTE, &[])?;
        frame.length = length;
        frame.validate()?;
        Ok(frame)
    }

    pub fn payload(&self) -> &[u8] {
        if self.flags.contains(FrameFlags::REMOTE) {
            &[]
        } else {
            &self.data[..usize::from(self.length).min(MAX_DATA_LEN)]
        }
    }

    pub fn stamped(mut self, timestamp_ns: u64, clock: ClockDomain) -> Self {
        self.timestamp_ns = timestamp_ns;
        self.clock = clock;
        self
    }

    pub fn validate(&self) -> Result<(), CanError> {
        let max_id = if self.flags.contains(FrameFlags::EXTENDED) {
            MAX_EXTENDED_ID
        } else {
            MAX_STANDARD_ID
        };
        if self.identifier > max_id {
            return Err(CanError::InvalidFrame("identifier out of range"));
        }
        if self.flags.contains(FrameFlags::FD) {
            if self.flags.contains(FrameFlags::REMOTE) {
                return Err(CanError::InvalidFrame("CAN FD has no remote frames"));
            }
            if !matches!(self.length, 0..=8 | 12 | 16 | 20 | 24 | 32 | 48 | 64) {
                return Err(CanError::InvalidFrame("invalid CAN FD length"));
            }
        } else {
            if self.length > 8 {
                return Err(CanError::InvalidFrame(
                    "Classical CAN carries at most 8 bytes",
                ));
            }
            if self.flags.intersects(FrameFlags::BRS | FrameFlags::ESI) {
                return Err(CanError::InvalidFrame("BRS and ESI require CAN FD"));
            }
        }
        Ok(())
    }
}

/// Host wall clock in nanoseconds since the Unix epoch.
pub fn host_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_ranges() {
        let std = FrameFlags::empty();
        let ext = FrameFlags::EXTENDED;
        assert!(CanFrame::new(0x7FF, std, &[]).is_ok());
        assert!(CanFrame::new(0x800, std, &[]).is_err());
        assert!(CanFrame::new(0x1FFF_FFFF, ext, &[]).is_ok());
        assert!(CanFrame::new(0x2000_0000, ext, &[]).is_err());
    }

    #[test]
    fn classical_lengths() {
        for len in 0..=8 {
            assert!(CanFrame::new(1, FrameFlags::empty(), &vec![0; len]).is_ok());
        }
        assert!(CanFrame::new(1, FrameFlags::empty(), &[0; 9]).is_err());
    }

    #[test]
    fn fd_lengths_follow_the_dlc_table() {
        let valid = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];
        for len in 0..=64 {
            let frame = CanFrame::new(1, FrameFlags::FD, &vec![0; len]);
            assert_eq!(frame.is_ok(), valid.contains(&len), "length {len}");
        }
        assert!(CanFrame::new(1, FrameFlags::FD, &[0; 65]).is_err());
    }

    #[test]
    fn flag_combinations() {
        assert!(CanFrame::new(1, FrameFlags::BRS, &[]).is_err());
        assert!(CanFrame::new(1, FrameFlags::FD | FrameFlags::REMOTE, &[]).is_err());
        let remote = CanFrame::remote(1, FrameFlags::empty(), 8).unwrap();
        assert_eq!((remote.length, remote.payload()), (8, &[][..]));
        assert!(CanFrame::remote(1, FrameFlags::empty(), 9).is_err());
    }
}

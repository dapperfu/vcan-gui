//! Purpose: The event layouts of Vector's library, and their conversion to and from `CanFrame`.
//! Assumptions: Layouts and constants follow python-can's copy of `vxlapi.h`, because the header is not on every PC.
//! Reference: plans/20261227_213230_vector-virtual-channel-link.md

use vcan_compat::{FD_LENGTHS, length_code};
use vcan_core::{CanFrame, FrameFlags};

use crate::Received;

const TAG_RX_OK: u16 = 0x400;
const TAG_TX_MSG: u16 = 0x440;
const EXTENDED: u32 = 1 << 31;
const FD: u32 = 1;
const BRS: u32 = 2;
const ESI: u32 = 4;
const REMOTE: u32 = 0x10;
/// The upper half of the chip flags reports a full receive queue.
const OVERFLOW: u16 = 0xFF00;

/// `XLcanRxEvent` with the content of a received frame. Other events have other content of at most the same size.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RxEvent {
    pub size: u32,
    pub tag: u16,
    pub channel: u8,
    pub reserved: u8,
    pub user_handle: u32,
    pub chip_flags: u16,
    pub reserved0: u16,
    pub reserved1: u64,
    pub timestamp: u64,
    pub id: u32,
    pub flags: u32,
    pub crc: u32,
    pub reserved2: [u8; 12],
    pub bits: u16,
    pub dlc: u8,
    pub reserved3: [u8; 5],
    pub data: [u8; 64],
}

/// `XLcanTxEvent` with a frame to send.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TxEvent {
    pub tag: u16,
    pub transaction: u16,
    pub channel: u8,
    pub reserved: [u8; 3],
    pub id: u32,
    pub flags: u32,
    pub dlc: u8,
    pub reserved1: [u8; 7],
    pub data: [u8; 64],
}

const _: () = assert!(size_of::<RxEvent>() == 128 && size_of::<TxEvent>() == 88);

impl RxEvent {
    pub const EMPTY: Self = Self {
        size: size_of::<Self>() as u32,
        tag: 0,
        channel: 0,
        reserved: 0,
        user_handle: 0,
        chip_flags: 0,
        reserved0: 0,
        reserved1: 0,
        timestamp: 0,
        id: 0,
        flags: 0,
        crc: 0,
        reserved2: [0; 12],
        bits: 0,
        dlc: 0,
        reserved3: [0; 5],
        data: [0; 64],
    };

    pub fn overrun(&self) -> bool {
        self.chip_flags & OVERFLOW != 0
    }

    /// The received frame. `None` for other events, such as the confirmation of a frame that this port sent.
    pub fn frame(&self) -> Option<Received> {
        if self.tag != TAG_RX_OK {
            return None;
        }
        let mut flags = FrameFlags::empty();
        flags.set(FrameFlags::EXTENDED, self.id & EXTENDED != 0);
        let id = self.id & !EXTENDED;
        let code = usize::from(self.dlc & 0xF);
        let frame = if self.flags & FD != 0 {
            flags |= FrameFlags::FD;
            flags.set(FrameFlags::BRS, self.flags & BRS != 0);
            flags.set(FrameFlags::ESI, self.flags & ESI != 0);
            CanFrame::new(id, flags, &self.data[..usize::from(FD_LENGTHS[code])])
        } else if self.flags & REMOTE != 0 {
            CanFrame::remote(id, flags, code.min(8) as u8)
        } else {
            CanFrame::new(id, flags, &self.data[..code.min(8)])
        };
        frame.ok().map(Received::Frame)
    }
}

impl From<&CanFrame> for TxEvent {
    fn from(frame: &CanFrame) -> Self {
        let has = |flag| frame.flags.contains(flag);
        let mut flags = 0;
        for (flag, bit) in [
            (FrameFlags::FD, FD),
            (FrameFlags::BRS, BRS),
            (FrameFlags::REMOTE, REMOTE),
        ] {
            if has(flag) {
                flags |= bit;
            }
        }
        let extended = if has(FrameFlags::EXTENDED) {
            EXTENDED
        } else {
            0
        };
        Self {
            tag: TAG_TX_MSG,
            transaction: 0,
            channel: 0,
            reserved: [0; 3],
            id: frame.identifier | extended,
            flags,
            // A valid frame always has a length code.
            dlc: length_code(usize::from(frame.length)).unwrap_or(0),
            reserved1: [0; 7],
            data: frame.data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What another port receives when `frame` is sent.
    fn carried(frame: &CanFrame) -> Option<Received> {
        let sent = TxEvent::from(frame);
        let event = RxEvent {
            tag: TAG_RX_OK,
            id: sent.id,
            flags: sent.flags,
            dlc: sent.dlc,
            data: sent.data,
            ..RxEvent::EMPTY
        };
        event.frame()
    }

    #[test]
    fn every_kind_of_frame_survives() {
        let standard = FrameFlags::empty();
        let extended = FrameFlags::EXTENDED;
        let fast = FrameFlags::FD | FrameFlags::BRS;
        for frame in [
            CanFrame::new(0x7FF, standard, &[1, 2, 3]),
            CanFrame::new(0x7FF, standard, &[]),
            CanFrame::new(0x123, extended, &[9; 8]),
            CanFrame::remote(0x123, standard, 5),
            CanFrame::remote(0x1FFF_FFFF, extended, 0),
            CanFrame::new(0x10, FrameFlags::FD, &[7; 8]),
            CanFrame::new(0x10, fast, &[7; 12]),
            CanFrame::new(0x1FFF_FFFF, fast | extended, &[7; 64]),
        ] {
            let frame = frame.unwrap();
            assert_eq!(carried(&frame), Some(Received::Frame(frame)));
        }
    }

    #[test]
    fn long_classical_codes_mean_eight_bytes() {
        let event = RxEvent {
            tag: TAG_RX_OK,
            dlc: 15,
            ..RxEvent::EMPTY
        };
        assert!(matches!(event.frame(), Some(Received::Frame(frame)) if frame.length == 8));
    }

    #[test]
    fn confirmations_are_not_received_frames() {
        const TAG_TX_OK: u16 = 0x404;
        let event = RxEvent {
            tag: TAG_TX_OK,
            ..RxEvent::EMPTY
        };
        assert_eq!(event.frame(), None);
    }
}

//! Purpose: Binary messages for CAN traffic.
//! Rationale: Fields are written one by one, so no compiler-dependent padding reaches the wire.
//! Constraints: Little-endian. 28-byte header, then 0 to 64 payload bytes.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md
//!
//! | Offset | Size | Field |
//! |---:|---:|---|
//! | 0 | 2 | Magic, `VC` |
//! | 2 | 1 | Protocol version |
//! | 3 | 1 | Message type |
//! | 4 | 4 | Interface id |
//! | 8 | 8 | Timestamp in nanoseconds |
//! | 16 | 4 | CAN identifier, or the value of a notice |
//! | 20 | 2 | Frame flags |
//! | 22 | 1 | Length. A remote frame has a length but no payload |
//! | 23 | 1 | Clock domain |
//! | 24 | 4 | Sequence number chosen by the sender |

use vcan_core::{CanError, CanFrame, ClockDomain, FrameFlags, MAX_DATA_LEN};

use crate::VERSION;

pub const HEADER_LEN: usize = 28;
const MAGIC: [u8; 2] = *b"VC";
const TYPE_FRAME: u8 = 1;
const TYPE_TX_ERROR: u8 = 2;
const TYPE_DROPPED: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Frame {
        interface: u32,
        sequence: u32,
        frame: CanFrame,
    },
    /// The frame a client sent with this sequence number was not transmitted.
    TxError {
        interface: u32,
        sequence: u32,
        reason: TxErrorReason,
    },
    /// Total frames this connection has lost because its queue was full.
    Dropped { total: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TxErrorReason {
    NotRunning = 1,
    /// Another client holds the interface for exclusive transmission.
    Locked = 2,
    /// The adapter refused the frame or timed out.
    Failed = 3,
    UnknownInterface = 4,
}

impl TxErrorReason {
    fn from_code(code: u32) -> Option<Self> {
        [
            Self::NotRunning,
            Self::Locked,
            Self::Failed,
            Self::UnknownInterface,
        ]
        .into_iter()
        .find(|reason| *reason as u32 == code)
    }
}

impl Message {
    pub fn encode(&self, out: &mut Vec<u8>) {
        let empty = CanFrame {
            timestamp_ns: 0,
            clock: ClockDomain::None,
            identifier: 0,
            flags: FrameFlags::empty(),
            length: 0,
            data: [0; MAX_DATA_LEN],
        };
        let (kind, interface, sequence, frame) = match *self {
            Self::Frame {
                interface,
                sequence,
                frame,
            } => (TYPE_FRAME, interface, sequence, frame),
            Self::TxError {
                interface,
                sequence,
                reason,
            } => {
                let frame = CanFrame {
                    identifier: reason as u32,
                    ..empty
                };
                (TYPE_TX_ERROR, interface, sequence, frame)
            }
            Self::Dropped { total } => {
                let frame = CanFrame {
                    identifier: total,
                    ..empty
                };
                (TYPE_DROPPED, 0, 0, frame)
            }
        };
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(kind);
        out.extend_from_slice(&interface.to_le_bytes());
        out.extend_from_slice(&frame.timestamp_ns.to_le_bytes());
        out.extend_from_slice(&frame.identifier.to_le_bytes());
        out.extend_from_slice(&frame.flags.bits().to_le_bytes());
        out.push(frame.length);
        out.push(frame.clock as u8);
        out.extend_from_slice(&sequence.to_le_bytes());
        out.extend_from_slice(frame.payload());
    }

    /// Payload bytes that follow this header. Checks the fixed fields first, so a desynchronized stream is caught early.
    pub fn payload_len(header: &[u8; HEADER_LEN]) -> Result<usize, CanError> {
        if header[..2] != MAGIC {
            return Err(CanError::InvalidFrame("bad magic"));
        }
        if header[2] != VERSION {
            return Err(CanError::InvalidFrame("unsupported protocol version"));
        }
        let flags = u16::from_le_bytes(field(header, 20));
        let length = usize::from(header[22]);
        if length > MAX_DATA_LEN {
            return Err(CanError::InvalidFrame("payload exceeds 64 bytes"));
        }
        let remote = flags & FrameFlags::REMOTE.bits() != 0;
        Ok(if remote { 0 } else { length })
    }

    pub fn decode(header: &[u8; HEADER_LEN], payload: &[u8]) -> Result<Self, CanError> {
        if Self::payload_len(header)? != payload.len() {
            return Err(CanError::InvalidFrame("payload length mismatch"));
        }
        let interface = u32::from_le_bytes(field(header, 4));
        let identifier = u32::from_le_bytes(field(header, 16));
        let sequence = u32::from_le_bytes(field(header, 24));
        match header[3] {
            TYPE_FRAME => {
                let mut data = [0; MAX_DATA_LEN];
                data[..payload.len()].copy_from_slice(payload);
                let frame = CanFrame {
                    timestamp_ns: u64::from_le_bytes(field(header, 8)),
                    clock: ClockDomain::try_from(header[23])?,
                    identifier,
                    flags: FrameFlags::from_bits(u16::from_le_bytes(field(header, 20)))
                        .ok_or(CanError::InvalidFrame("unknown frame flags"))?,
                    length: header[22],
                    data,
                };
                frame.validate()?;
                Ok(Self::Frame {
                    interface,
                    sequence,
                    frame,
                })
            }
            TYPE_TX_ERROR => Ok(Self::TxError {
                interface,
                sequence,
                reason: TxErrorReason::from_code(identifier)
                    .ok_or(CanError::InvalidFrame("unknown error reason"))?,
            }),
            TYPE_DROPPED => Ok(Self::Dropped { total: identifier }),
            _ => Err(CanError::InvalidFrame("unknown message type")),
        }
    }
}

fn field<const N: usize>(header: &[u8; HEADER_LEN], offset: usize) -> [u8; N] {
    std::array::from_fn(|index| header[offset + index])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(message: Message) -> Vec<u8> {
        let mut bytes = Vec::new();
        message.encode(&mut bytes);
        let (header, payload) = bytes.split_first_chunk().unwrap();
        assert_eq!(Message::payload_len(header).unwrap(), payload.len());
        assert_eq!(Message::decode(header, payload).unwrap(), message);
        bytes
    }

    fn frame_message(frame: CanFrame) -> Message {
        Message::Frame {
            interface: 0x0102_0304,
            sequence: 9,
            frame,
        }
    }

    #[test]
    fn layout_is_fixed() {
        let frame = CanFrame::new(0x701, FrameFlags::empty(), &[0xAA, 0xBB])
            .unwrap()
            .stamped(1, ClockDomain::Host);
        let bytes = round_trip(frame_message(frame));
        #[rustfmt::skip]
        assert_eq!(bytes, [
            b'V', b'C', 1, 1, 4, 3, 2, 1, 1, 0, 0, 0, 0, 0, 0, 0,
            0x01, 0x07, 0, 0, 0, 0, 2, 1, 9, 0, 0, 0, 0xAA, 0xBB,
        ]);
    }

    #[test]
    fn all_message_types_round_trip() {
        let ext = FrameFlags::EXTENDED | FrameFlags::FD | FrameFlags::BRS;
        round_trip(frame_message(
            CanFrame::new(0x1ABC_DEF0, ext, &[7; 64]).unwrap(),
        ));
        let remote = CanFrame::remote(5, FrameFlags::empty(), 8).unwrap();
        assert_eq!(round_trip(frame_message(remote)).len(), HEADER_LEN);
        round_trip(Message::Dropped { total: 77 });
        round_trip(Message::TxError {
            interface: 3,
            sequence: 4,
            reason: TxErrorReason::Locked,
        });
    }

    #[test]
    fn rejects_corrupt_headers() {
        let mut bytes = Vec::new();
        let frame = CanFrame::new(1, FrameFlags::empty(), &[]).unwrap();
        frame_message(frame).encode(&mut bytes);
        for (offset, value) in [(0, b'X'), (2, 9), (3, 99), (21, 0xFF), (22, 65), (23, 9)] {
            let mut damaged: [u8; HEADER_LEN] = bytes.clone().try_into().unwrap();
            damaged[offset] = value;
            assert!(Message::decode(&damaged, &[]).is_err(), "offset {offset}");
        }
    }
}

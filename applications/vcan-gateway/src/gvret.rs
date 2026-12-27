//! Purpose: The GVRET binary protocol, as SavvyCAN uses it.
//! Constraints: The protocol has no framing or checksum. A payload byte can look like a command, so the decoder consumes exactly the bytes each command defines.
//! Constraints: GVRET cannot mark remote frames.
//! Reference: plans/20261226_161353_native-tool-access.md

use vcan_compat::fd_frame;
use vcan_core::{CanFrame, FrameFlags};

const START: u8 = 0xF1;
/// Switches a device from text to binary mode. SavvyCAN sends it first.
const BINARY_MODE: u8 = 0xE7;
const EXTENDED: u32 = 1 << 31;
const BRS: u8 = 0x80;

/// Buses one connection can address when it sends.
pub const BUSES: usize = 4;

const FRAME: u8 = 0;
const TIME_SYNC: u8 = 1;
const SETUP_BUSES: u8 = 5;
const GET_BUSES: u8 = 6;
const GET_DEVICE: u8 = 7;
const SET_SINGLE_WIRE: u8 = 8;
const VALIDATE: u8 = 9;
const GET_BUS_COUNT: u8 = 12;
const GET_EXTENDED_BUSES: u8 = 13;
const SETUP_EXTENDED_BUSES: u8 = 14;
const FD_FRAME: u8 = 20;
const SETUP_FD: u8 = 21;
const GET_FD: u8 = 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Frame {
        bus: usize,
        frame: CanFrame,
    },
    /// A frame that CAN cannot carry.
    InvalidFrame,
    TimeSync,
    /// Bitrates the tool wants for buses starting at `first`. `None` leaves a bus alone.
    Setup {
        first: usize,
        bitrates: [Option<u32>; 2],
    },
    GetBuses,
    GetDevice,
    Validate,
    GetBusCount,
    GetExtendedBuses,
    GetFd,
}

/// What a tool is told about one bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BusInfo {
    pub active: bool,
    pub listen_only: bool,
    pub bitrate: u32,
    pub fd: bool,
    pub data_bitrate: u32,
}

/// True when a connection begins the way a GVRET client does. A web page cannot produce this.
pub fn is_greeting(first: u8) -> bool {
    matches!(first, START | BINARY_MODE)
}

#[derive(Default)]
pub struct Decoder {
    buffer: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next complete request. Settings without an effect here are consumed silently.
    pub fn next_request(&mut self) -> Option<Request> {
        loop {
            // Anything between commands is padding, such as the byte that ends each frame.
            let start = self.buffer.iter().position(|&byte| byte == START);
            self.buffer.drain(..start.unwrap_or(self.buffer.len()));
            let body = self.buffer.get(2..)?;
            let command = self.buffer[1];
            let length = match command {
                FRAME | FD_FRAME => 6 + usize::from(body.get(5)? & !BRS),
                SETUP_BUSES => 8,
                SETUP_EXTENDED_BUSES => 12,
                SETUP_FD => 6,
                SET_SINGLE_WIRE => 1,
                // Two start bytes in a row: the second one may begin a command.
                START => {
                    self.buffer.remove(0);
                    continue;
                }
                _ => 0,
            };
            let body = body.get(..length)?;
            let request = match command {
                FRAME | FD_FRAME => Some(frame(command, body)),
                TIME_SYNC => Some(Request::TimeSync),
                SETUP_BUSES => Some(Request::Setup {
                    first: 0,
                    bitrates: [bitrate(&body[..4]), bitrate(&body[4..])],
                }),
                SETUP_EXTENDED_BUSES => Some(Request::Setup {
                    first: 2,
                    bitrates: [bitrate(&body[..4]), None],
                }),
                GET_BUSES => Some(Request::GetBuses),
                GET_DEVICE => Some(Request::GetDevice),
                VALIDATE => Some(Request::Validate),
                GET_BUS_COUNT => Some(Request::GetBusCount),
                GET_EXTENDED_BUSES => Some(Request::GetExtendedBuses),
                GET_FD => Some(Request::GetFd),
                _ => None,
            };
            self.buffer.drain(..2 + length);
            if request.is_some() {
                return request;
            }
        }
    }
}

fn word(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .rev()
        .fold(0, |value, &byte| value << 8 | u32::from(byte))
}

/// Bit 31 marks the value as valid, bit 30 enables the bus, bits 29 and 28 select modes.
fn bitrate(bytes: &[u8]) -> Option<u32> {
    let value = word(bytes);
    (value >> 30 == 0b11).then_some(value & 0x0FFF_FFFF)
}

fn frame(command: u8, body: &[u8]) -> Request {
    let id = word(&body[..4]);
    let mut flags = FrameFlags::empty();
    flags.set(FrameFlags::EXTENDED, id & EXTENDED != 0);
    let id = id & !EXTENDED;
    let frame = if command == FD_FRAME {
        flags.set(FrameFlags::BRS, body[5] & BRS != 0);
        fd_frame(id, flags, &body[6..])
    } else {
        CanFrame::new(id, flags, &body[6..])
    };
    frame.map_or(Request::InvalidFrame, |frame| Request::Frame {
        bus: usize::from(body[4]),
        frame,
    })
}

/// The device clock: microseconds that wrap every 71.6 minutes, which the tool expects.
fn clock(timestamp_ns: u64) -> [u8; 4] {
    ((timestamp_ns / 1000) as u32).to_le_bytes()
}

/// Appends a received frame. Returns false for a remote frame, which GVRET cannot express.
pub fn encode_frame(out: &mut Vec<u8>, bus: u8, frame: &CanFrame) -> bool {
    if frame.flags.contains(FrameFlags::REMOTE) {
        return false;
    }
    let fd = frame.flags.contains(FrameFlags::FD);
    let mut id = frame.identifier;
    if frame.flags.contains(FrameFlags::EXTENDED) {
        id |= EXTENDED;
    }
    out.extend([START, if fd { FD_FRAME } else { FRAME }]);
    out.extend(clock(frame.timestamp_ns));
    out.extend(id.to_le_bytes());
    if fd {
        let brs = frame.flags.contains(FrameFlags::BRS);
        out.extend([frame.length | if brs { BRS } else { 0 }, bus]);
    } else {
        out.push(frame.length | bus << 4);
    }
    out.extend(frame.payload());
    out.push(0);
    true
}

/// Appends the answer to a request. Requests without one append nothing.
pub fn encode_reply(out: &mut Vec<u8>, request: &Request, buses: &[BusInfo], now_ns: u64) {
    let bus = |index: usize| buses.get(index).copied().unwrap_or_default();
    let classic = |out: &mut Vec<u8>, info: BusInfo| {
        out.push(u8::from(info.active) | u8::from(info.listen_only) << 4);
        out.extend(info.bitrate.to_le_bytes());
    };
    match request {
        Request::TimeSync => {
            out.extend([START, TIME_SYNC]);
            out.extend(clock(now_ns));
        }
        Request::GetBuses => {
            out.extend([START, GET_BUSES]);
            classic(out, bus(0));
            classic(out, bus(1));
        }
        // Build number, then EEPROM version, file type, automatic logging and single-wire mode.
        Request::GetDevice => out.extend([START, GET_DEVICE, 1, 0, 0, 0, 0, 0]),
        Request::Validate => out.extend([START, VALIDATE]),
        Request::GetBusCount => out.extend([START, GET_BUS_COUNT, buses.len() as u8]),
        Request::GetExtendedBuses => {
            out.extend([START, GET_EXTENDED_BUSES]);
            classic(out, bus(2));
            // Two LIN buses, which do not exist here.
            classic(out, BusInfo::default());
            classic(out, BusInfo::default());
        }
        Request::GetFd => {
            out.extend([START, GET_FD, buses.len() as u8]);
            for info in buses {
                out.push(if info.fd { 0b11 } else { 0 });
                out.extend(info.data_bitrate.to_le_bytes());
            }
        }
        Request::Frame { .. } | Request::InvalidFrame | Request::Setup { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<Request> {
        let mut decoder = Decoder::default();
        // One byte at a time, because TCP may split a command anywhere.
        let mut requests = Vec::new();
        for &byte in bytes {
            decoder.push(&[byte]);
            requests.extend(std::iter::from_fn(|| decoder.next_request()));
        }
        requests
    }

    #[test]
    fn savvycan_connection_sequence() {
        let bytes = [
            0xE7, 0xE7, 0xF1, 0x0C, 0xF1, 0x06, 0xF1, 0x07, 0xF1, 22, 0xF1, 0x01, 0xF1, 0x09,
        ];
        assert_eq!(
            decode(&bytes),
            [
                Request::GetBusCount,
                Request::GetBuses,
                Request::GetDevice,
                Request::GetFd,
                Request::TimeSync,
                Request::Validate
            ]
        );
    }

    #[test]
    fn frames_from_the_tool() {
        // The payload contains the start byte. It must not be taken for a command.
        let classic = [0xF1, 0, 0x23, 1, 0, 0, 1, 2, 0xF1, 0x09, 0];
        let extended_fd = [0xF1, 20, 0x23, 1, 0, 0x80, 3, 0x81, 0xF1, 0];
        let too_long = [0xF1, 0, 1, 0, 0, 0, 0, 9, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0];
        let id_out_of_range = [0xF1, 0, 0, 8, 0, 0, 0, 0, 0];
        let bytes = [
            &classic[..],
            &extended_fd,
            &too_long,
            &id_out_of_range,
            &[0xF1, 9],
        ]
        .concat();
        let ext = FrameFlags::EXTENDED | FrameFlags::FD | FrameFlags::BRS;
        assert_eq!(
            decode(&bytes),
            [
                Request::Frame {
                    bus: 1,
                    frame: CanFrame::new(0x123, FrameFlags::empty(), &[0xF1, 9]).unwrap()
                },
                Request::Frame {
                    bus: 3,
                    frame: CanFrame::new(0x123, ext, &[0xF1]).unwrap()
                },
                Request::InvalidFrame,
                Request::InvalidFrame,
                Request::Validate,
            ]
        );
    }

    #[test]
    fn settings_from_the_tool() {
        let on = (0xC000_0000_u32 | 500_000).to_le_bytes();
        let off = (0x8000_0000_u32 | 250_000).to_le_bytes();
        let fd = [0xF1, 21, 0, 2, 0xF1, 9, 0, 0];
        let bytes = [&[0xF1, 5][..], &on, &off, &[0], &fd, &[0xF1, 0xF1, 9]].concat();
        assert_eq!(
            decode(&bytes),
            [
                Request::Setup {
                    first: 0,
                    bitrates: [Some(500_000), None]
                },
                Request::Validate
            ]
        );
    }

    #[test]
    fn frames_to_the_tool() {
        let mut out = Vec::new();
        let frame = CanFrame::new(0x123, FrameFlags::EXTENDED, &[9, 8]).unwrap();
        let frame = CanFrame {
            timestamp_ns: 5_000,
            ..frame
        };
        assert!(encode_frame(&mut out, 2, &frame));
        assert_eq!(out, [0xF1, 0, 5, 0, 0, 0, 0x23, 1, 0, 0x80, 0x22, 9, 8, 0]);
        out.clear();
        let frame = fd_frame(1, FrameFlags::BRS, &[7]).unwrap();
        assert!(encode_frame(&mut out, 3, &frame));
        assert_eq!(out, [0xF1, 20, 0, 0, 0, 0, 1, 0, 0, 0, 0x81, 3, 7, 0]);
        let remote = CanFrame::remote(1, FrameFlags::empty(), 8).unwrap();
        assert!(!encode_frame(&mut out, 0, &remote));
    }

    #[test]
    fn replies() {
        let buses = [
            BusInfo {
                active: true,
                bitrate: 500_000,
                ..BusInfo::default()
            },
            BusInfo {
                fd: true,
                data_bitrate: 2_000_000,
                ..BusInfo::default()
            },
        ];
        let reply = |request| {
            let mut out = Vec::new();
            encode_reply(&mut out, &request, &buses, 1_000);
            out
        };
        assert_eq!(reply(Request::GetBusCount), [0xF1, 12, 2]);
        assert_eq!(
            reply(Request::GetBuses),
            [0xF1, 6, 1, 0x20, 0xA1, 7, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(reply(Request::GetExtendedBuses).len(), 17);
        assert_eq!(
            reply(Request::GetFd),
            [0xF1, 22, 2, 0, 0, 0, 0, 0, 3, 0x80, 0x84, 0x1E, 0]
        );
        assert_eq!(reply(Request::TimeSync), [0xF1, 1, 1, 0, 0, 0]);
    }
}

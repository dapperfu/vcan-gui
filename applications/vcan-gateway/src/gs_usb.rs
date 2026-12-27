//! Purpose: The wire format of a gs_usb (candleLight) adapter: descriptors, control replies and frames.
//! Constraints: All values are little-endian. One channel per adapter.
//! Reference: plans/20261226_161353_native-tool-access.md

use vcan_client::protocol::control::InterfaceInfo;
use vcan_compat::{FD_LENGTHS, length_code};
use vcan_core::{CanFrame, FrameFlags};

pub const VENDOR_ID: u16 = 0x1209;
pub const PRODUCT_ID: u16 = 0x2323;
pub const DEVICE_VERSION: u16 = 0x0100;
/// The broker's device scan ignores serial numbers that start like this.
pub const SERIAL_PREFIX: &str = "vcan-rs-";
/// The interface GUID by which Windows tools find candleLight adapters.
const INTERFACE_GUID: &str = "{c15b4308-04d3-11e6-b3ea-6057189e6443}";
/// Vendor request for the Microsoft descriptors. candleLight uses 0x20, which gs_usb may assign later.
pub const MICROSOFT_REQUEST: u8 = 0x40;

pub const ENDPOINT_IN: u32 = 1;
pub const ENDPOINT_OUT: u32 = 2;

pub const CLOCK_HZ: u32 = 48_000_000;

pub mod request {
    pub const HOST_FORMAT: u8 = 0;
    pub const BIT_TIMING: u8 = 1;
    pub const MODE: u8 = 2;
    pub const TIMING_LIMITS: u8 = 4;
    pub const DEVICE_CONFIG: u8 = 5;
    pub const TIMESTAMP: u8 = 6;
    pub const DATA_BIT_TIMING: u8 = 10;
    pub const TIMING_LIMITS_FD: u8 = 11;
    pub const STATE: u8 = 14;
}

pub mod feature {
    pub const LISTEN_ONLY: u32 = 1 << 0;
    pub const HW_TIMESTAMP: u32 = 1 << 4;
    pub const FD: u32 = 1 << 8;
    pub const TIMING_LIMITS_FD: u32 = 1 << 10;
    pub const GET_STATE: u32 = 1 << 13;
}

/// Echo id of a frame that the tool did not send itself.
pub const NO_ECHO: u32 = u32::MAX;

const ID_EXTENDED: u32 = 1 << 31;
const ID_REMOTE: u32 = 1 << 30;
const ID_ERROR: u32 = 1 << 29;
const ERROR_BUS_OFF: u32 = 0x40;
const ERROR_TX_TIMEOUT: u32 = 0x01;

const FLAG_OVERFLOW: u8 = 1 << 0;
const FLAG_FD: u8 = 1 << 1;
const FLAG_BRS: u8 = 1 << 2;
const FLAG_ESI: u8 = 1 << 3;

const HEADER: usize = 12;

pub fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let bytes = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

pub fn device_descriptor() -> Vec<u8> {
    let mut bytes = vec![18, 1, 0x00, 0x02, 0, 0, 0, 64];
    for value in [VENDOR_ID, PRODUCT_ID, DEVICE_VERSION] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend([1, 2, 3, 1]);
    bytes
}

pub fn configuration_descriptor() -> Vec<u8> {
    [
        &[9, 2, 32, 0, 1, 1, 0, 0x80, 50][..],
        &[9, 4, 0, 0, 2, 0xFF, 0xFF, 0xFF, 0],
        &[7, 5, 0x80 | ENDPOINT_IN as u8, 2, 64, 0, 0],
        &[7, 5, ENDPOINT_OUT as u8, 2, 64, 0, 0],
    ]
    .concat()
}

/// String 0xEE tells Windows to ask for the Microsoft descriptors.
pub fn string_descriptor(index: u8, interface: &str) -> Option<Vec<u8>> {
    let mut content = match index {
        0 => return Some(vec![4, 3, 0x09, 0x04]),
        1 => utf16("vcan-rs"),
        2 => utf16(&format!("vcan-rs {interface}")),
        3 => utf16(&format!("{SERIAL_PREFIX}{interface}")),
        0xEE => {
            let mut content = utf16("MSFT100");
            content.extend([MICROSOFT_REQUEST, 0]);
            content
        }
        _ => return None,
    };
    let mut bytes = vec![content.len() as u8 + 2, 3];
    bytes.append(&mut content);
    Some(bytes)
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Purpose: Make Windows bind WinUSB and publish the GUID that tools search for.
/// Rationale: Without these an INF file would have to be installed.
/// Reference: plans/20261226_161353_native-tool-access.md
pub fn microsoft_descriptor(index: u16) -> Option<Vec<u8>> {
    match index {
        // Extended compatible id.
        4 => {
            let mut bytes = words(&[40]);
            bytes.extend([0x00, 0x01, 4, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
            bytes.extend([0, 1]);
            bytes.extend(b"WINUSB\0\0");
            bytes.extend([0; 14]);
            Some(bytes)
        }
        // Extended properties, with one list of strings.
        5 => {
            let name = utf16("DeviceInterfaceGUIDs\0");
            let value = utf16(&format!("{INTERFACE_GUID}\0\0"));
            let size = 4 + 4 + 2 + name.len() + 4 + value.len();
            let mut bytes = words(&[10 + size as u32]);
            bytes.extend([0x00, 0x01, 5, 0, 1, 0]);
            bytes.extend(words(&[size as u32, 7]));
            bytes.extend((name.len() as u16).to_le_bytes());
            bytes.extend(name);
            bytes.extend(words(&[value.len() as u32]));
            bytes.extend(value);
            Some(bytes)
        }
        _ => None,
    }
}

pub fn supports_fd(interface: &InterfaceInfo) -> bool {
    interface.physical.as_ref().is_none_or(|config| config.fd)
}

pub fn device_config() -> Vec<u8> {
    // The fourth byte is the number of channels minus one.
    let mut bytes = vec![0; 4];
    bytes.extend(words(&[2, 1]));
    bytes
}

pub fn timing_limits(fd: bool, extended: bool) -> Vec<u8> {
    let mut features = feature::LISTEN_ONLY | feature::HW_TIMESTAMP | feature::GET_STATE;
    if fd {
        features |= feature::FD | feature::TIMING_LIMITS_FD;
    }
    let mut bytes = words(&[features, CLOCK_HZ, 1, 256, 1, 128, 128, 1, 512, 1]);
    if extended {
        bytes.extend(words(&[1, 32, 1, 16, 16, 1, 32, 1]));
    }
    bytes
}

/// The bitrate that a bit timing request selects.
pub fn bitrate(timing: &[u8]) -> Option<u32> {
    let word = |index: usize| u32_at(timing, index * 4).map(u64::from);
    let quanta = 1 + word(0)? + word(1)? + word(2)?;
    let divider = quanta.checked_mul(word(4)?)?;
    (divider > 0).then(|| (u64::from(CLOCK_HZ) / divider) as u32)
}

/// How a tool wants received frames, from its start request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub fd: bool,
    pub timestamps: bool,
}

fn finish(mut bytes: Vec<u8>, format: Format, time_ns: u64) -> Vec<u8> {
    if format.timestamps {
        bytes.extend(((time_ns / 1000) as u32).to_le_bytes());
    }
    bytes
}

/// Returns `None` for a CAN FD frame when the tool did not enable CAN FD.
pub fn encode_frame(frame: &CanFrame, echo: u32, format: Format) -> Option<Vec<u8>> {
    let has = |flag| frame.flags.contains(flag);
    let fd = has(FrameFlags::FD);
    if fd && !format.fd {
        return None;
    }
    let mut id = frame.identifier;
    if has(FrameFlags::EXTENDED) {
        id |= ID_EXTENDED;
    }
    if has(FrameFlags::REMOTE) {
        id |= ID_REMOTE;
    }
    let mut flags = 0;
    for (from, to) in [
        (FrameFlags::FD, FLAG_FD),
        (FrameFlags::BRS, FLAG_BRS),
        (FrameFlags::ESI, FLAG_ESI),
    ] {
        if has(from) {
            flags |= to;
        }
    }
    let mut bytes = words(&[echo, id]);
    bytes.extend([length_code(usize::from(frame.length))?, 0, flags, 0]);
    bytes.extend(&frame.data[..if fd { 64 } else { 8 }]);
    Some(finish(bytes, format, frame.timestamp_ns))
}

/// An error report, which tools show as a bus error rather than as a frame.
pub fn encode_error(bus_off: bool, format: Format, time_ns: u64) -> Vec<u8> {
    let class = if bus_off {
        ERROR_BUS_OFF
    } else {
        ERROR_TX_TIMEOUT
    };
    let mut bytes = words(&[NO_ECHO, ID_ERROR | class]);
    bytes.extend([8, 0, 0, 0]);
    bytes.extend([0; 8]);
    finish(bytes, format, time_ns)
}

/// Tells the tool that frames before this one were lost.
pub fn mark_overflow(frame: &mut [u8]) {
    if let Some(flags) = frame.get_mut(10) {
        *flags |= FLAG_OVERFLOW;
    }
}

/// Decodes a frame that a tool sends. Returns its echo id and the frame, or `None` when it is not valid.
pub fn decode_frame(bytes: &[u8]) -> Option<(u32, CanFrame)> {
    let echo = u32_at(bytes, 0)?;
    let id = u32_at(bytes, 4)?;
    let &[code, channel, wire_flags, _] = bytes.get(8..HEADER)? else {
        return None;
    };
    if channel != 0 || id & ID_ERROR != 0 {
        return None;
    }
    let mut flags = FrameFlags::empty();
    if id & ID_EXTENDED != 0 {
        flags |= FrameFlags::EXTENDED;
    }
    let identifier = id & 0x1FFF_FFFF;
    let fd = wire_flags & FLAG_FD != 0;
    // A Classical CAN length code above 8 means 8 bytes.
    let length = if fd {
        *FD_LENGTHS.get(usize::from(code))?
    } else {
        code.min(8)
    };
    if id & ID_REMOTE != 0 {
        return Some((echo, CanFrame::remote(identifier, flags, length).ok()?));
    }
    if fd {
        flags |= FrameFlags::FD;
        for (from, to) in [(FLAG_BRS, FrameFlags::BRS), (FLAG_ESI, FrameFlags::ESI)] {
            if wire_flags & from != 0 {
                flags |= to;
            }
        }
    }
    let payload = bytes.get(HEADER..HEADER + usize::from(length))?;
    Some((echo, CanFrame::new(identifier, flags, payload).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: Format = Format {
        fd: true,
        timestamps: true,
    };

    #[test]
    fn descriptors_state_their_own_length() {
        assert_eq!(device_descriptor().len(), 18);
        let configuration = configuration_descriptor();
        assert_eq!(configuration.len(), usize::from(configuration[2]));
        for index in [0, 1, 2, 3, 0xEE] {
            let string = string_descriptor(index, "vcan0").unwrap();
            assert_eq!(string.len(), usize::from(string[0]));
        }
        assert_eq!(string_descriptor(0xEE, "").unwrap().len(), 18);
        for (index, length) in [(4, 40), (5, 146)] {
            let descriptor = microsoft_descriptor(index).unwrap();
            assert_eq!(descriptor.len(), length);
            assert_eq!(u32_at(&descriptor, 0), Some(length as u32));
        }
        assert!(microsoft_descriptor(6).is_none());
    }

    #[test]
    fn replies_have_the_sizes_tools_ask_for() {
        assert_eq!(device_config().len(), 12);
        assert_eq!(timing_limits(true, false).len(), 40);
        assert_eq!(timing_limits(true, true).len(), 72);
        assert_eq!(
            u32_at(&timing_limits(false, false), 0).unwrap() & feature::FD,
            0
        );
    }

    #[test]
    fn bitrate_follows_the_bit_timing() {
        assert_eq!(bitrate(&words(&[0, 4, 3, 3, 12])), Some(500_000));
        assert_eq!(bitrate(&words(&[0, 4, 3, 3, 0])), None);
        assert_eq!(
            bitrate(&words(&[u32::MAX, u32::MAX, u32::MAX, 0, u32::MAX])),
            None
        );
        assert_eq!(bitrate(&[0; 19]), None);
    }

    #[test]
    fn frames_survive_a_round_trip() {
        let fd = FrameFlags::EXTENDED | FrameFlags::FD | FrameFlags::BRS;
        for (frame, length) in [
            (
                CanFrame::new(0x123, FrameFlags::empty(), &[1, 2, 3]).unwrap(),
                24,
            ),
            (CanFrame::remote(0x7FF, FrameFlags::empty(), 4).unwrap(), 24),
            (CanFrame::new(0x1ABC_DEF0, fd, &[7; 48]).unwrap(), 80),
        ] {
            let bytes = encode_frame(&frame, 9, FORMAT).unwrap();
            assert_eq!(bytes.len(), length);
            assert_eq!(decode_frame(&bytes), Some((9, frame)));
        }
    }

    #[test]
    fn fd_frames_need_fd_mode() {
        let frame = CanFrame::new(1, FrameFlags::FD, &[0; 12]).unwrap();
        assert!(
            encode_frame(
                &frame,
                0,
                Format {
                    fd: false,
                    ..FORMAT
                }
            )
            .is_none()
        );
    }

    #[test]
    fn invalid_frames_are_refused() {
        let frame = CanFrame::new(0x123, FrameFlags::empty(), &[1; 8]).unwrap();
        let good = encode_frame(
            &frame,
            0,
            Format {
                timestamps: false,
                ..FORMAT
            },
        )
        .unwrap();
        assert!(decode_frame(&good[..19]).is_none(), "truncated");
        let mut other_channel = good.clone();
        other_channel[9] = 1;
        assert!(decode_frame(&other_channel).is_none());
        let mut wide_id = good;
        wide_id[5] = 0x08;
        assert!(decode_frame(&wide_id).is_none(), "standard id above 0x7FF");
    }
}

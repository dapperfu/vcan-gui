//! Purpose: GS-USB message layouts, bit timing and error classification, free of any I/O.
//! Constraints: All fields are little-endian. The layouts match the Linux `gs_usb` driver.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use vcan_core::{CanError, CanFrame, FrameFlags, link::LinkEvent};

/// Echo id of a frame that came from the bus. Any other id returns one of our own frames.
const RECEIVED: u32 = u32::MAX;
const HEADER: usize = 12;

const ID_EXTENDED: u32 = 0x8000_0000;
const ID_REMOTE: u32 = 0x4000_0000;
const ID_ERROR: u32 = 0x2000_0000;
const ID_MASK: u32 = 0x1FFF_FFFF;

const FLAG_OVERFLOW: u8 = 1 << 0;
const FLAG_FD: u8 = 1 << 1;
const FLAG_BRS: u8 = 1 << 2;
const FLAG_ESI: u8 = 1 << 3;

const DLC_LENGTHS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

pub(crate) fn encode(frame: &CanFrame, echo: u32, channel: u8) -> Result<Vec<u8>, CanError> {
    frame.validate()?;
    let has = |flag| frame.flags.contains(flag);
    let mut id = frame.identifier;
    if has(FrameFlags::EXTENDED) {
        id |= ID_EXTENDED;
    }
    if has(FrameFlags::REMOTE) {
        id |= ID_REMOTE;
    }
    let dlc = DLC_LENGTHS
        .iter()
        .position(|length| *length == frame.length)
        .ok_or(CanError::InvalidFrame("length has no DLC"))?;
    let mut flags = 0;
    if has(FrameFlags::FD) {
        flags |= FLAG_FD;
    }
    if has(FrameFlags::BRS) {
        flags |= FLAG_BRS;
    }
    let mut bytes = Vec::with_capacity(HEADER + 64);
    bytes.extend_from_slice(&echo.to_le_bytes());
    bytes.extend_from_slice(&id.to_le_bytes());
    bytes.extend_from_slice(&[dlc as u8, channel, flags, 0]);
    // The data field has a fixed size: 8 bytes, or 64 for CAN FD.
    let size = if has(FrameFlags::FD) { 64 } else { 8 };
    bytes.extend_from_slice(&frame.data[..size]);
    Ok(bytes)
}

#[derive(Debug, PartialEq)]
pub(crate) enum Input {
    /// The CAN controller took the frame with this echo id, which frees its buffer.
    Echo(u32),
    Events(Vec<LinkEvent>),
}

/// Decodes one message from the adapter. A malformed message counts as a lost frame.
pub(crate) fn decode(bytes: &[u8], channel: u8) -> Input {
    let lost = || Input::Events(vec![LinkEvent::Overrun]);
    let Some((header, body)) = bytes.split_first_chunk::<HEADER>() else {
        return lost();
    };
    let [e0, e1, e2, e3, i0, i1, i2, i3, dlc, source, flags, _] = *header;
    let (echo, id) = (
        u32::from_le_bytes([e0, e1, e2, e3]),
        u32::from_le_bytes([i0, i1, i2, i3]),
    );
    if source != channel {
        return Input::Events(Vec::new());
    }
    if echo != RECEIVED {
        return Input::Echo(echo);
    }
    let mut events = Vec::new();
    if flags & FLAG_OVERFLOW != 0 {
        events.push(LinkEvent::Overrun);
    }
    if id & ID_ERROR != 0 {
        let mut data = [0; 8];
        for (to, from) in data.iter_mut().zip(body) {
            *to = *from;
        }
        events.extend(classify(id, &data));
    } else {
        events.push(received(id, dlc, flags, body).map_or(LinkEvent::Overrun, LinkEvent::Frame));
    }
    Input::Events(events)
}

fn received(id: u32, dlc: u8, flags: u8, body: &[u8]) -> Option<CanFrame> {
    let fd = flags & FLAG_FD != 0;
    let mut found = FrameFlags::empty();
    found.set(FrameFlags::EXTENDED, id & ID_EXTENDED != 0);
    found.set(FrameFlags::FD, fd);
    found.set(FrameFlags::BRS, fd && flags & FLAG_BRS != 0);
    found.set(FrameFlags::ESI, fd && flags & FLAG_ESI != 0);
    let length = if fd {
        *DLC_LENGTHS.get(usize::from(dlc))?
    } else {
        // A Classical CAN DLC above 8 is legal on the wire and means 8 bytes.
        dlc.min(8)
    };
    if id & ID_REMOTE != 0 {
        CanFrame::remote(id & ID_MASK, found, length).ok()
    } else {
        CanFrame::new(id & ID_MASK, found, body.get(..usize::from(length))?).ok()
    }
}

const ERR_CONTROLLER: u32 = 0x04;
const ERR_BUS_OFF: u32 = 0x40;
const ERR_RESTARTED: u32 = 0x100;
const ERR_CLASSES: u32 = 0x1FF;
const CONTROLLER_RX_OVERFLOW: u8 = 0x01;
const CONTROLLER_ACTIVE: u8 = 0x40;

/// Sorts a SocketCAN-style error frame. Reports of recovery are not errors.
fn classify(can_id: u32, data: &[u8; 8]) -> Option<LinkEvent> {
    let classes = can_id & ERR_CLASSES & !ERR_RESTARTED;
    let controller = data[1];
    if classes & ERR_BUS_OFF != 0 {
        Some(LinkEvent::BusOff)
    } else if classes & ERR_CONTROLLER != 0 && controller & CONTROLLER_RX_OVERFLOW != 0 {
        Some(LinkEvent::Overrun)
    } else if classes == 0 || (classes == ERR_CONTROLLER && controller & !CONTROLLER_ACTIVE == 0) {
        None
    } else {
        Some(LinkEvent::BusError)
    }
}

/// Timing limits of one controller phase, as reported by the adapter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub clock: u32,
    pub seg1: (u32, u32),
    pub seg2: (u32, u32),
    pub sjw_max: u32,
    /// Smallest, largest and step.
    pub prescaler: (u32, u32, u32),
}

impl Limits {
    /// Reads eight limit words that start at `at`.
    pub fn parse(clock: u32, bytes: &[u8], at: usize) -> Option<Self> {
        let word = |index: usize| {
            let start = at + index * 4;
            let bytes = bytes.get(start..start + 4)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        };
        Some(Self {
            clock,
            seg1: (word(0)?, word(1)?),
            seg2: (word(2)?, word(3)?),
            sjw_max: word(4)?,
            prescaler: (word(5)?, word(6)?, word(7)?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Timing {
    seg1: u32,
    seg2: u32,
    sjw: u32,
    prescaler: u32,
}

impl Timing {
    /// Finds the timing that hits the bitrate exactly and comes closest to the recommended sample point.
    pub fn find(limits: &Limits, bitrate: u32) -> Option<Self> {
        // CiA recommendations, in per mille of the bit time.
        let target = match bitrate {
            800_001.. => 750,
            500_001.. => 800,
            _ => 875,
        };
        let (first, last, step) = limits.prescaler;
        let mut best: Option<(u32, Self)> = None;
        for prescaler in (first.max(1)..=last).step_by(step.max(1) as usize) {
            let Some(divisor) = prescaler.checked_mul(bitrate).filter(|d| *d > 0) else {
                break;
            };
            if divisor > limits.clock {
                break;
            }
            if !limits.clock.is_multiple_of(divisor) {
                continue;
            }
            let quanta = limits.clock / divisor;
            for seg2 in limits.seg2.0.max(1)..=limits.seg2.1.min(quanta.saturating_sub(2)) {
                let seg1 = quanta - 1 - seg2;
                if seg1 < limits.seg1.0 || seg1 > limits.seg1.1 {
                    continue;
                }
                let sample = (u64::from(1 + seg1) * 1000 / u64::from(quanta)) as u32;
                let error = sample.abs_diff(target);
                if best.is_none_or(|(least, _)| error < least) {
                    let sjw = (seg2 / 2).clamp(1, limits.sjw_max.max(1));
                    best = Some((
                        error,
                        Self {
                            seg1,
                            seg2,
                            sjw,
                            prescaler,
                        },
                    ));
                }
            }
        }
        best.map(|(_, timing)| timing)
    }

    pub fn encode(self) -> Vec<u8> {
        let propagation = self.seg1 / 2;
        [
            propagation,
            self.seg1 - propagation,
            self.seg2,
            self.sjw,
            self.prescaler,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn as_received(frame: &CanFrame) -> Vec<u8> {
        encode(frame, RECEIVED, 0).unwrap()
    }

    #[test]
    fn layout_matches_the_driver() {
        let frame = CanFrame::new(0x123, FrameFlags::EXTENDED, &[0xAA, 0xBB]).unwrap();
        let bytes = encode(&frame, 7, 1).unwrap();
        #[rustfmt::skip]
        assert_eq!(bytes, [
            7, 0, 0, 0, 0x23, 0x01, 0, 0x80, 2, 1, 0, 0, 0xAA, 0xBB, 0, 0, 0, 0, 0, 0,
        ]);
        assert_eq!(decode(&bytes, 1), Input::Echo(7));
        assert_eq!(decode(&bytes, 0), Input::Events(vec![]), "other channel");
    }

    #[test]
    fn frames_survive_conversion() {
        let ext = FrameFlags::EXTENDED;
        for frame in [
            CanFrame::new(0x701, FrameFlags::empty(), &[1, 2, 3]).unwrap(),
            CanFrame::new(0x1234_5678, ext, &[]).unwrap(),
            CanFrame::remote(0x1234_5678, ext, 4).unwrap(),
            CanFrame::new(1, FrameFlags::FD | FrameFlags::BRS, &[9; 48]).unwrap(),
        ] {
            let expected = Input::Events(vec![LinkEvent::Frame(frame)]);
            assert_eq!(decode(&as_received(&frame), 0), expected);
        }
    }

    #[test]
    fn malformed_input_counts_as_lost() {
        let frame = CanFrame::new(1, FrameFlags::empty(), &[1; 8]).unwrap();
        let bytes = as_received(&frame);
        let lost = || Input::Events(vec![LinkEvent::Overrun]);
        assert_eq!(decode(&[], 0), lost());
        assert_eq!(decode(&bytes[..11], 0), lost());
        assert_eq!(decode(&bytes[..15], 0), lost());
        let mut long_dlc = bytes.clone();
        long_dlc[8] = 15;
        let expected = Input::Events(vec![LinkEvent::Frame(frame)]);
        assert_eq!(decode(&long_dlc, 0), expected);
    }

    #[test]
    fn error_frames_are_classified() {
        let controller = |status| [0, status, 0, 0, 0, 0, 0, 0];
        assert_eq!(classify(ERR_BUS_OFF, &[0; 8]), Some(LinkEvent::BusOff));
        assert_eq!(classify(0x08, &[0; 8]), Some(LinkEvent::BusError));
        assert_eq!(classify(0x04, &controller(0x20)), Some(LinkEvent::BusError));
        assert_eq!(classify(0x04, &controller(0x01)), Some(LinkEvent::Overrun));
        assert_eq!(classify(0x04, &controller(0x40)), None, "back to normal");
        assert_eq!(classify(ERR_RESTARTED, &[0; 8]), None);
        assert_eq!(classify(0, &[0; 8]), None);
    }

    #[test]
    fn timing_is_exact_and_within_limits() {
        let bxcan = Limits {
            clock: 48_000_000,
            seg1: (1, 16),
            seg2: (1, 8),
            sjw_max: 4,
            prescaler: (1, 1024, 1),
        };
        let fdcan = Limits {
            clock: 170_000_000,
            seg1: (1, 256),
            seg2: (1, 128),
            sjw_max: 128,
            prescaler: (1, 512, 1),
        };
        for limits in [bxcan, fdcan] {
            for bitrate in [125_000, 250_000, 500_000, 1_000_000] {
                let t = Timing::find(&limits, bitrate).unwrap();
                let quanta = 1 + t.seg1 + t.seg2;
                assert_eq!(quanta * t.prescaler * bitrate, limits.clock);
                assert!(t.seg1 <= limits.seg1.1 && t.seg2 <= limits.seg2.1);
                assert!(t.sjw >= 1 && t.sjw <= limits.sjw_max && t.sjw <= t.seg2);
                let sample = (1 + t.seg1) * 1000 / quanta;
                let target = if bitrate == 1_000_000 { 750 } else { 875 };
                assert!(sample.abs_diff(target) <= 15, "{bitrate}: {sample}");
            }
            assert_eq!(Timing::find(&limits, 499_999), None);
            assert_eq!(Timing::find(&limits, 0), None);
        }
    }
}

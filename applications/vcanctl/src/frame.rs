//! Purpose: Text form of CAN frames.
//! Rationale: The can-utils notation, because CAN users already know it.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use vcan_core::{CanFrame, FrameFlags};

/// Parses `123#DEADBEEF`, `12345678#00` (extended), `123#R4` (remote) or `123##1AABB` (CAN FD, the digit holds BRS and ESI).
pub fn parse(text: &str) -> Result<CanFrame, String> {
    let (id, rest) = text
        .split_once('#')
        .ok_or("write the frame as ID#DATA, for example 123#DEADBEEF")?;
    let mut flags = match id.len() {
        3 => FrameFlags::empty(),
        8 => FrameFlags::EXTENDED,
        _ => return Err("an identifier has 3 hex digits, or 8 if it is extended".into()),
    };
    let id = u32::from_str_radix(id, 16).map_err(|_| "the identifier is not hexadecimal")?;
    let frame = if let Some(length) = rest.strip_prefix(['R', 'r']) {
        let length = match length {
            "" => 0,
            digits => digits.parse().map_err(|_| "invalid remote frame length")?,
        };
        CanFrame::remote(id, flags, length)
    } else if let Some(fd) = rest.strip_prefix('#') {
        let digit = fd.chars().next().and_then(|c| c.to_digit(16));
        let digit = digit.ok_or("CAN FD needs a flags digit after ##")?;
        flags |= FrameFlags::FD;
        flags.set(FrameFlags::BRS, digit & 1 != 0);
        flags.set(FrameFlags::ESI, digit & 2 != 0);
        CanFrame::new(id, flags, &bytes(&fd[1..])?)
    } else {
        CanFrame::new(id, flags, &bytes(rest)?)
    };
    frame.map_err(|error| error.to_string())
}

fn bytes(text: &str) -> Result<Vec<u8>, String> {
    let digits: Vec<u8> = text
        .chars()
        .filter(|c| *c != '.')
        .map(|c| c.to_digit(16).map(|digit| digit as u8))
        .collect::<Option<_>>()
        .ok_or("the data is not hexadecimal")?;
    if !digits.len().is_multiple_of(2) {
        return Err("the data has half a byte".into());
    }
    Ok(digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair[1])
        .collect())
}

pub fn format(frame: &CanFrame) -> String {
    let id = if frame.flags.contains(FrameFlags::EXTENDED) {
        format!("{:08X}", frame.identifier)
    } else {
        format!("{:03X}", frame.identifier)
    };
    let data: String = frame.payload().iter().map(|b| format!("{b:02X}")).collect();
    if frame.flags.contains(FrameFlags::REMOTE) {
        format!("{id}#R{}", frame.length)
    } else if frame.flags.contains(FrameFlags::FD) {
        let brs = u8::from(frame.flags.contains(FrameFlags::BRS));
        let esi = u8::from(frame.flags.contains(FrameFlags::ESI));
        format!("{id}##{}{data}", brs | esi << 1)
    } else {
        format!("{id}#{data}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips() {
        for text in [
            "123#DEADBEEF",
            "7FF#",
            "12345678#00",
            "123#R4",
            "123##1AABB",
            "00000001##0",
        ] {
            assert_eq!(format(&parse(text).unwrap()), text);
        }
        assert_eq!(format(&parse("123#de.ad").unwrap()), "123#DEAD");
    }

    #[test]
    fn rejects_malformed_text() {
        for text in [
            "123",
            "12#00",
            "800#00",
            "123#0",
            "123#XX",
            "123#001122334455667788",
            "123##",
            "123#R9",
            "123#é",
            "123##é",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}

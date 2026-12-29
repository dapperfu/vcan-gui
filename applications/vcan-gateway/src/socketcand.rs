//! Purpose: The socketcand text protocol in raw mode.
//! Constraints: Text outside `<...>` ends the connection. Otherwise a web page could send CAN frames by hiding commands in an HTTP request body.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{fmt::Write, net::SocketAddr};

use vcan_compat::fd_frame;
use vcan_core::{CanFrame, FrameFlags};

pub const GREETING: &str = "< hi >";
pub const OK: &str = "< ok >";
pub const ECHO: &str = "< echo >";

/// Longest command. `fdsend` with 64 bytes needs about 230 characters.
const MAX_COMMAND: usize = 1024;
const EXTENDED: u32 = 1 << 31;
const REMOTE: u32 = 1 << 30;
const FD_BRS: u8 = 1;
const FD_ESI: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Open(String),
    RawMode,
    /// The default mode, in which only subscribed frames are delivered.
    BroadcastMode,
    Send(CanFrame),
    Echo,
    /// Not part of socketcand. Answered with the state of the gateway.
    GatewayStatus,
    /// Not part of socketcand. Ends the gateway.
    GatewayStop,
    Unsupported(String),
}

/// The peer does not speak socketcand.
#[derive(Debug, PartialEq, Eq)]
pub struct NotSocketcand;

#[derive(Default)]
pub struct Decoder {
    buffer: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    pub fn next_request(&mut self) -> Result<Option<Request>, NotSocketcand> {
        let blank = self
            .buffer
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace());
        let blank = blank.count();
        self.buffer.drain(..blank);
        if self.buffer.first().is_some_and(|&byte| byte != b'<') {
            return Err(NotSocketcand);
        }
        let Some(end) = self.buffer.iter().position(|&byte| byte == b'>') else {
            let fits = self.buffer.len() <= MAX_COMMAND;
            return if fits { Ok(None) } else { Err(NotSocketcand) };
        };
        let command: Vec<u8> = self.buffer.drain(..=end).collect();
        let text = std::str::from_utf8(&command[1..end]).map_err(|_| NotSocketcand)?;
        Ok(Some(parse(text)))
    }
}

fn parse(text: &str) -> Request {
    let words: Vec<_> = text.split_ascii_whitespace().collect();
    let request = match words.as_slice() {
        ["open", name] => Some(Request::Open((*name).to_owned())),
        ["rawmode"] => Some(Request::RawMode),
        ["bcmmode"] => Some(Request::BroadcastMode),
        ["echo"] => Some(Request::Echo),
        ["vcan-rs", "status"] => Some(Request::GatewayStatus),
        ["vcan-rs", "stop"] => Some(Request::GatewayStop),
        ["send", id, length, data @ ..] => classic(id, length, data).map(Request::Send),
        ["fdsend", id, flags, length, data @ ..] => fd(id, flags, length, data).map(Request::Send),
        _ => None,
    };
    request.unwrap_or_else(|| Request::Unsupported(text.trim().to_owned()))
}

/// Purpose: Read an identifier and its format.
/// Rationale: The protocol marks an extended identifier by its 8 digits. SavvyCAN sets bit 31 instead, and prints the result as a negative 64-bit number.
/// Reference: plans/20261226_161353_native-tool-access.md
fn identifier(text: &str) -> Option<(u32, FrameFlags)> {
    let value = u64::from_str_radix(text, 16).ok()?;
    let value = match value >> 32 {
        0 | 0xFFFF_FFFF => value as u32,
        _ => return None,
    };
    let id = value & !(EXTENDED | REMOTE);
    let extended = text.len() == 8 || value & EXTENDED != 0 || id > 0x7FF;
    let mut flags = FrameFlags::empty();
    flags.set(FrameFlags::EXTENDED, extended);
    flags.set(FrameFlags::REMOTE, value & REMOTE != 0);
    Some((id, flags))
}

fn bytes(length: &str, data: &[&str]) -> Option<Vec<u8>> {
    let length: usize = length.parse().ok()?;
    let data: Option<Vec<u8>> = data
        .iter()
        .map(|byte| u8::from_str_radix(byte, 16).ok())
        .collect();
    data.filter(|data| data.len() == length)
}

fn classic(id: &str, length: &str, data: &[&str]) -> Option<CanFrame> {
    let (id, flags) = identifier(id)?;
    if flags.contains(FrameFlags::REMOTE) {
        return CanFrame::remote(id, flags, length.parse().ok()?).ok();
    }
    CanFrame::new(id, flags, &bytes(length, data)?).ok()
}

fn fd(id: &str, bits: &str, length: &str, data: &[&str]) -> Option<CanFrame> {
    let (id, mut flags) = identifier(id)?;
    let bits = u8::from_str_radix(bits, 16).ok()?;
    flags.set(FrameFlags::BRS, bits & FD_BRS != 0);
    fd_frame(id, flags, &bytes(length, data)?).ok()
}

/// Appends a received frame. Returns false for a remote frame, which the protocol cannot express.
pub fn encode_frame(out: &mut String, frame: &CanFrame) -> bool {
    if frame.flags.contains(FrameFlags::REMOTE) {
        return false;
    }
    let digits = if frame.flags.contains(FrameFlags::EXTENDED) {
        8
    } else {
        3
    };
    let seconds = frame.timestamp_ns / 1_000_000_000;
    let micros = frame.timestamp_ns / 1000 % 1_000_000;
    // Writing to a string cannot fail.
    let _ = if frame.flags.contains(FrameFlags::FD) {
        let mut bits = 0;
        if frame.flags.contains(FrameFlags::BRS) {
            bits |= FD_BRS;
        }
        if frame.flags.contains(FrameFlags::ESI) {
            bits |= FD_ESI;
        }
        write!(
            out,
            "< fdframe {:0digits$X} {bits:02X} {seconds}.{micros:06} ",
            frame.identifier
        )
    } else {
        write!(
            out,
            "< frame {:0digits$X} {seconds}.{micros:06} ",
            frame.identifier
        )
    };
    for byte in frame.payload() {
        let _ = write!(out, "{byte:02X}");
    }
    // An empty frame keeps both spaces, as in socketcand. python-can fails without them.
    out.push_str(" >");
    true
}

/// Name of this server in a tool's list.
const SERVER: &str = "vcan-rs";

/// Purpose: The text that a user pastes into a tool to connect to an interface.
/// Rationale: SavvyCAN builds the same text from a beacon, so a pasted and a discovered connection are equal.
/// Constraints: SavvyCAN drops the last character before it reads the port, so the closing bracket is required.
/// Reference: plans/20261226_161353_native-tool-access.md
pub fn connection(interface: &str, address: SocketAddr) -> String {
    format!("{interface}@{SERVER} (can://{address})")
}

/// Longest announcement. python-can reads at most 1024 bytes, and on Windows its search fails on a longer one.
const MAX_BEACON: usize = 1024;

/// Purpose: The announcements that put the interfaces in a tool's list of servers.
/// Rationale: python-can stops at the first announcement, so it finds only the interfaces named there.
/// Constraints: Interfaces that do not fit follow in further announcements, which python-can does not see.
pub fn beacons<'a>(
    interfaces: impl IntoIterator<Item = &'a str>,
    address: SocketAddr,
) -> Vec<String> {
    const END: &str = "</CANBeacon>";
    let start = format!(
        "<CANBeacon name=\"{SERVER}\" type=\"SocketCAN\" description=\"vcan-rs interfaces\">\
         <URL>can://{address}</URL>"
    );
    let mut beacons: Vec<String> = Vec::new();
    for interface in interfaces {
        let bus = format!("<Bus name=\"{interface}\"/>");
        match beacons.last_mut() {
            Some(last) if last.len() + bus.len() + END.len() <= MAX_BEACON => last.push_str(&bus),
            _ => beacons.push(format!("{start}{bus}")),
        }
    }
    for beacon in &mut beacons {
        beacon.push_str(END);
    }
    beacons
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(text: &str) -> Result<Vec<Request>, NotSocketcand> {
        let mut decoder = Decoder::default();
        let mut requests = Vec::new();
        for byte in text.bytes() {
            decoder.push(&[byte]);
            while let Some(request) = decoder.next_request()? {
                requests.push(request);
            }
        }
        Ok(requests)
    }

    fn sent(text: &str) -> CanFrame {
        match decode(text).unwrap().remove(0) {
            Request::Send(frame) => frame,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn commands() {
        let requests =
            decode("< open vcan0 >< rawmode >\r\n<echo>< bcmmode >< subscribe 0 0 123 >");
        assert_eq!(
            requests.unwrap(),
            [
                Request::Open("vcan0".into()),
                Request::RawMode,
                Request::Echo,
                Request::BroadcastMode,
                Request::Unsupported("subscribe 0 0 123".into()),
            ]
        );
    }

    #[test]
    fn sent_frames() {
        let std = FrameFlags::empty();
        let ext = FrameFlags::EXTENDED;
        assert_eq!(
            sent("< send 123 2 1 f1 >"),
            CanFrame::new(0x123, std, &[1, 0xF1]).unwrap()
        );
        assert_eq!(
            sent("< send 00000123 0 >"),
            CanFrame::new(0x123, ext, &[]).unwrap()
        );
        // SavvyCAN's spelling of extended identifier 0x123.
        let savvy = CanFrame::new(0x123, ext, &[5]).unwrap();
        assert_eq!(sent("< send ffffffff80000123 1 5 >"), savvy);
        assert_eq!(sent("< send 80000123 1 5 >"), savvy);
        assert_eq!(
            sent("< send 40000123 4 >"),
            CanFrame::remote(0x123, ext, 4).unwrap()
        );
        let fd = sent("< fdsend 7 01 9 1 2 3 4 5 6 7 8 9 >");
        assert_eq!(
            (fd.length, fd.flags),
            (12, FrameFlags::FD | FrameFlags::BRS)
        );
    }

    #[test]
    fn malformed_frames_are_reported() {
        for text in [
            "< send 123 3 1 2 >",
            "< send 123 9 1 2 3 4 5 6 7 8 9 >",
            "< send 3FFFFFFF0 0 >",
            "< send xyz 0 >",
            "< send 123 1 100 >",
        ] {
            assert!(
                matches!(decode(text).unwrap()[0], Request::Unsupported(_)),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_web_requests_and_endless_commands() {
        let web = "POST / HTTP/1.1\r\nHost: x\r\n\r\n< open can0 >< send 1 0 >";
        assert_eq!(decode(web), Err(NotSocketcand));
        assert_eq!(
            decode(&format!("<{}", "a".repeat(MAX_COMMAND))),
            Err(NotSocketcand)
        );
    }

    #[test]
    fn received_frames() {
        let encode = |frame: CanFrame| {
            let mut out = String::new();
            assert!(encode_frame(
                &mut out,
                &CanFrame {
                    timestamp_ns: 23_424_242_999,
                    ..frame
                }
            ));
            out
        };
        let frame = CanFrame::new(0x23, FrameFlags::empty(), &[0x1A, 2]).unwrap();
        assert_eq!(encode(frame), "< frame 023 23.424242 1A02 >");
        let frame = CanFrame::new(0x23, FrameFlags::EXTENDED, &[]).unwrap();
        assert_eq!(encode(frame), "< frame 00000023 23.424242  >");
        let frame = fd_frame(0x23, FrameFlags::BRS, &[1]).unwrap();
        assert_eq!(encode(frame), "< fdframe 023 01 23.424242 01 >");
    }

    #[test]
    fn a_connection_is_the_text_that_savvycan_builds() {
        let address = SocketAddr::from(([127, 0, 0, 1], 29537));
        let expected = "vcan0@vcan-rs (can://127.0.0.1:29537)";
        assert_eq!(connection("vcan0", address), expected);
    }

    #[test]
    fn one_beacon_names_every_interface() {
        let address = SocketAddr::from(([127, 0, 0, 1], 29537));
        let expected = "<CANBeacon name=\"vcan-rs\" type=\"SocketCAN\" description=\"vcan-rs interfaces\">\
                        <URL>can://127.0.0.1:29537</URL>\
                        <Bus name=\"can0\"/><Bus name=\"can1\"/><Bus name=\"vcan0\"/></CANBeacon>";
        assert_eq!(beacons(["can0", "can1", "vcan0"], address), [expected]);
        assert!(beacons([], address).is_empty());
    }

    #[test]
    fn long_beacons_are_split() {
        let address = SocketAddr::from(([127, 0, 0, 1], 29537));
        // The longest name that the broker accepts has 15 characters.
        let names: Vec<_> = (0..100)
            .map(|number| format!("interface-{number:05}"))
            .collect();
        let beacons = beacons(names.iter().map(String::as_str), address);
        assert!(beacons.len() > 1);
        let mut found = Vec::new();
        for beacon in &beacons {
            assert!(beacon.len() <= MAX_BEACON, "{}", beacon.len());
            assert!(beacon.starts_with("<CANBeacon ") && beacon.ends_with("</CANBeacon>"));
            let buses = beacon.split("<Bus name=\"").skip(1);
            found.extend(buses.map(|bus| bus.split('"').next().unwrap()));
        }
        assert_eq!(found, names);
    }
}

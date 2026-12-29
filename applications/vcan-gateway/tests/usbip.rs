//! End-to-end tests of the simulated adapters. The client sends the USB requests that Windows and the gs_usb tools send.

mod common;

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

use common::{WAIT, connect, peer, received, skip_without_kernel, start};
use vcan_client::{Control, protocol::control::Command};
use vcan_core::{CanFrame, FrameFlags};
use vcan_gateway::gateway::Config;

const STALLED: i32 = -32;
const UNLINKED: i32 = -104;
const VENDOR_IN: u8 = 0xC1;
const VENDOR_OUT: u8 = 0x41;

struct Reply {
    command: u32,
    sequence: u32,
    status: i32,
    data: Vec<u8>,
}

struct Usb {
    stream: TcpStream,
    sequence: u32,
}

fn server(config: Config) -> TcpStream {
    connect(SocketAddr::from(([127, 0, 0, 1], config.usbip_port)))
}

fn import(stream: &mut TcpStream, name: &str) -> u32 {
    let mut request = vec![1, 0x11, 0x80, 3, 0, 0, 0, 0];
    request.extend(name.as_bytes());
    request.resize(40, 0);
    stream.write_all(&request).unwrap();
    let mut head = [0; 8];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head[..4], [1, 0x11, 0, 3]);
    head[7].into()
}

impl Usb {
    fn plug(config: Config, name: &str) -> Self {
        let mut stream = server(config);
        assert_eq!(import(&mut stream, name), 0);
        let mut device = [0; 312];
        stream.read_exact(&mut device).unwrap();
        assert_eq!(device[256..256 + name.len()], *name.as_bytes());
        assert_eq!(device[300..304], [0x12, 0x09, 0x23, 0x23]);
        Self {
            stream,
            sequence: 0,
        }
    }

    fn submit(
        &mut self,
        reads: bool,
        endpoint: u32,
        length: usize,
        setup: [u8; 8],
        data: &[u8],
    ) -> u32 {
        self.sequence += 1;
        let mut bytes = Vec::new();
        for value in [
            1,
            self.sequence,
            0x10001,
            u32::from(reads),
            endpoint,
            0,
            length as u32,
            0,
            0,
            0,
        ] {
            bytes.extend(value.to_be_bytes());
        }
        bytes.extend(setup);
        bytes.extend(data);
        self.stream.write_all(&bytes).unwrap();
        self.sequence
    }

    fn reply(&mut self) -> Reply {
        let mut head = [0; 48];
        self.stream.read_exact(&mut head).unwrap();
        let word =
            |index: usize| u32::from_be_bytes(head[index * 4..index * 4 + 4].try_into().unwrap());
        Reply {
            command: word(0),
            sequence: word(1),
            status: word(5) as i32,
            data: vec![0; word(6) as usize],
        }
    }

    fn control_in(
        &mut self,
        kind: u8,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
    ) -> Result<Vec<u8>, i32> {
        let ([v0, v1], [i0, i1], [l0, l1]) = (
            value.to_le_bytes(),
            index.to_le_bytes(),
            length.to_le_bytes(),
        );
        let setup = [kind, request, v0, v1, i0, i1, l0, l1];
        let sequence = self.submit(true, 0, length.into(), setup, &[]);
        let mut reply = self.reply();
        assert_eq!((reply.command, reply.sequence), (3, sequence));
        self.stream.read_exact(&mut reply.data).unwrap();
        if reply.status == 0 {
            Ok(reply.data)
        } else {
            Err(reply.status)
        }
    }

    fn control_out(&mut self, request: u8, data: &[u32]) -> i32 {
        let data: Vec<u8> = data.iter().flat_map(|value| value.to_le_bytes()).collect();
        let setup = [VENDOR_OUT, request, 0, 0, 0, 0, data.len() as u8, 0];
        self.submit(false, 0, data.len(), setup, &data);
        self.reply().status
    }

    /// Starts the channel the way CANgaroo does.
    fn start(&mut self, flags: u32) {
        assert_eq!(self.control_out(2, &[0, 0]), 0);
        assert_eq!(self.control_out(1, &[0, 4, 3, 3, 12]), 0);
        assert_eq!(self.control_out(2, &[1, flags]), 0);
    }

    fn write(&mut self, packet: &[u8]) {
        let sequence = self.submit(false, 2, packet.len(), [0; 8], packet);
        let reply = self.reply();
        assert_eq!(
            (reply.sequence, reply.status, reply.data.len()),
            (sequence, 0, packet.len())
        );
    }

    fn read(&mut self) -> Vec<u8> {
        self.submit(true, 1, 128, [0; 8], &[]);
        self.finish_read()
    }

    fn finish_read(&mut self) -> Vec<u8> {
        let mut reply = self.reply();
        assert_eq!(reply.status, 0);
        self.stream.read_exact(&mut reply.data).unwrap();
        reply.data
    }
}

const TIMESTAMPS: u32 = 1 << 4;
const FD: u32 = 1 << 8;

#[test]
fn every_interface_is_listed() {
    if skip_without_kernel() {
        return;
    }
    let mut stream = server(start());
    stream.write_all(&[1, 0x11, 0x80, 5, 0, 0, 0, 0]).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes[..12], [1, 0x11, 0, 5, 0, 0, 0, 0, 0, 0, 0, 10]);
    assert_eq!(bytes.len(), 12 + 10 * (312 + 4));
    assert!(bytes[12 + 256..].starts_with(b"vcan0\0"));
}

#[test]
fn windows_finds_a_winusb_device() {
    if skip_without_kernel() {
        return;
    }
    let mut usb = Usb::plug(start(), "vcan3");
    let device = usb.control_in(0x80, 6, 0x0100, 0, 64).unwrap();
    assert_eq!(
        (device.len(), &device[8..12]),
        (18, &[0x09, 0x12, 0x23, 0x23][..])
    );
    // Windows reads the first 9 bytes to learn the full length.
    assert_eq!(usb.control_in(0x80, 6, 0x0200, 0, 9).unwrap().len(), 9);
    assert_eq!(usb.control_in(0x80, 6, 0x0200, 0, 255).unwrap().len(), 32);
    let text = |bytes: Vec<u8>| -> String {
        bytes[2..]
            .chunks(2)
            .map(|pair| char::from(pair[0]))
            .collect()
    };
    assert_eq!(
        text(usb.control_in(0x80, 6, 0x0302, 0x0409, 255).unwrap()),
        "vcan-rs vcan3"
    );
    assert_eq!(
        text(usb.control_in(0x80, 6, 0x0303, 0x0409, 255).unwrap()),
        "vcan-rs-vcan3"
    );
    let microsoft = usb.control_in(0x80, 6, 0x03EE, 0, 18).unwrap();
    let code = microsoft[16];
    assert_eq!(
        usb.control_in(0xC0, code, 0, 4, 40).unwrap()[18..24],
        *b"WINUSB"
    );
    let properties = usb.control_in(0xC1, code, 0, 5, 1024).unwrap();
    assert!(text(properties[16..].to_vec()).contains("{c15b4308-04d3-11e6-b3ea-6057189e6443}"));
    // A full-speed device has no qualifier.
    assert_eq!(usb.control_in(0x80, 6, 0x0600, 0, 10), Err(STALLED));
}

#[test]
fn frames_pass_both_ways_and_own_frames_are_echoed() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let mut usb = Usb::plug(config, "vcan1");
    usb.start(TIMESTAMPS);
    let (mut sender, mut receiver, id) = peer(config, "vcan1");

    let mut packet = vec![
        7, 0, 0, 0, 0x23, 1, 0, 0, 2, 0, 0, 0, 0xAA, 0xBB, 0, 0, 0, 0, 0, 0,
    ];
    usb.write(&packet);
    let frame = received(&mut receiver);
    assert_eq!(
        (frame.identifier, frame.payload()),
        (0x123, &[0xAA, 0xBB][..])
    );
    let echo = usb.read();
    assert_eq!((echo.len(), &echo[..20]), (24, &packet[..]));

    // The read waits for the frame.
    usb.submit(true, 1, 128, [0; 8], &[]);
    let frame = CanFrame::new(0x1ABCDEF0, FrameFlags::EXTENDED, &[9]).unwrap();
    sender.send(id, 1, frame).unwrap();
    let data = usb.finish_read();
    assert_eq!(
        data[..13],
        [
            0xFF, 0xFF, 0xFF, 0xFF, 0xF0, 0xDE, 0xBC, 0x9A, 1, 0, 0, 0, 9
        ]
    );

    // After a stop, nothing is sent any more.
    assert_eq!(usb.control_out(2, &[0, 0]), 0);
    packet[4] = 0x24;
    usb.write(&packet);
    assert!(receiver.recv(Duration::from_millis(300)).unwrap().is_none());
}

#[test]
fn fd_frames_need_a_tool_that_enabled_fd() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let (mut sender, _receiver, id) = peer(config, "vcan1");
    let fd = CanFrame::new(1, FrameFlags::FD | FrameFlags::BRS, &[5; 64]).unwrap();
    let classic = CanFrame::new(2, FrameFlags::empty(), &[]).unwrap();

    let mut usb = Usb::plug(config, "vcan1");
    usb.start(TIMESTAMPS | FD);
    sender.send(id, 1, fd).unwrap();
    let data = usb.read();
    assert_eq!((data.len(), data[8], data[10]), (80, 15, 6));

    usb.start(0);
    sender.send(id, 2, fd).unwrap();
    sender.send(id, 3, classic).unwrap();
    let data = usb.read();
    assert_eq!((data.len(), data[4]), (20, 2));
}

#[test]
fn stopped_interface_reads_as_bus_off() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let stop = Command::Stop {
        interface: "vcan1".into(),
    };
    Control::connect(config.broker)
        .unwrap()
        .request::<()>(stop)
        .unwrap();
    let mut usb = Usb::plug(config, "vcan1");
    assert_eq!(usb.control_in(VENDOR_IN, 14, 0, 0, 12).unwrap()[0], 3);
    usb.start(0);
    let error = usb.read();
    assert_eq!(error[4..8], [0x40, 0, 0, 0x20]);
    // The failed frame is not echoed, and the report is not repeated.
    usb.write(&[
        7, 0, 0, 0, 0x23, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ]);
    usb.stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    usb.submit(true, 1, 128, [0; 8], &[]);
    assert!(usb.stream.read(&mut [0]).is_err());
}

#[test]
fn an_adapter_is_plugged_in_once() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let usb = Usb::plug(config, "vcan1");
    assert_eq!(import(&mut server(config), "vcan1"), 2);
    assert_eq!(import(&mut server(config), "missing"), 4);
    drop(usb);
    let deadline = Instant::now() + WAIT;
    while import(&mut server(config), "vcan1") != 0 {
        assert!(Instant::now() < deadline, "adapter still in use");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn waiting_reads_can_be_cancelled() {
    if skip_without_kernel() {
        return;
    }
    let mut usb = Usb::plug(start(), "vcan1");
    let waiting = usb.submit(true, 1, 128, [0; 8], &[]);
    for expected in [UNLINKED, 0] {
        let mut bytes = Vec::new();
        for value in [2, 99, 0x10001, 0, 0, waiting] {
            bytes.extend(value.to_be_bytes());
        }
        bytes.resize(48, 0);
        usb.stream.write_all(&bytes).unwrap();
        let reply = usb.reply();
        assert_eq!(
            (reply.command, reply.sequence, reply.status),
            (4, 99, expected)
        );
    }
}

#[test]
fn unsupported_requests_stall() {
    if skip_without_kernel() {
        return;
    }
    let mut usb = Usb::plug(start(), "vcan1");
    assert_eq!(usb.control_in(VENDOR_IN, 99, 0, 0, 4), Err(STALLED));
    assert_eq!(
        usb.control_in(VENDOR_IN, 4, 1, 0, 40),
        Err(STALLED),
        "second channel"
    );
    assert_eq!(usb.control_out(1, &[0, 4, 3, 3, 0]), STALLED);
    assert_eq!(usb.control_out(2, &[]), STALLED);
    assert_eq!(usb.control_in(VENDOR_IN, 4, 0, 0, 40).unwrap().len(), 40);
}

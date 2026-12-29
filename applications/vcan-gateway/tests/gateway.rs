//! End-to-end tests over TCP: real broker, real gateway, and clients that behave like the tools.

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

fn expect(stream: &mut TcpStream, expected: &[u8]) {
    let mut bytes = vec![0; expected.len()];
    stream.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, expected);
}

/// Connects like SavvyCAN, which waits for each answer and accepts it only when it arrives alone.
fn open(config: Config, interface: &str) -> TcpStream {
    let mut tool = connect(SocketAddr::from(([127, 0, 0, 1], config.socketcand_port)));
    expect(&mut tool, b"< hi >");
    tool.write_all(format!("< open {interface} >").as_bytes())
        .unwrap();
    expect(&mut tool, b"< ok >");
    tool.write_all(b"< rawmode >").unwrap();
    expect(&mut tool, b"< ok >");
    tool
}

#[test]
fn opening_a_stopped_interface_does_not_start_it() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let stop = Command::Stop {
        interface: "vcan0".into(),
    };
    Control::connect(config.broker)
        .unwrap()
        .request::<()>(stop)
        .unwrap();
    let _tool = open(config, "vcan0");
    let status = Control::connect(config.broker).unwrap().status().unwrap();
    let vcan0 = status
        .interfaces
        .iter()
        .find(|item| item.name == "vcan0")
        .unwrap();
    assert!(!vcan0.state.is_running());
}

#[test]
fn socketcand_carries_frames_both_ways() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let mut tool = open(config, "vcan7");
    let (mut sender, mut receiver, id) = peer(config, "vcan7");

    tool.write_all(b"< send ffffffff80000123 2 1 f1 >").unwrap();
    let expected = CanFrame::new(0x123, FrameFlags::EXTENDED, &[1, 0xF1]).unwrap();
    let frame = received(&mut receiver);
    assert_eq!(
        (frame.identifier, frame.payload()),
        (0x123, expected.payload())
    );
    assert!(frame.flags.contains(FrameFlags::EXTENDED));

    let frame = CanFrame::new(0x7A, FrameFlags::empty(), &[0xAB]).unwrap();
    sender.send(id, 1, frame).unwrap();
    expect(&mut tool, b"< frame 07A ");
    let mut rest = [0; 64];
    let count = tool.read(&mut rest).unwrap();
    assert!(rest[..count].ends_with(b" AB >"), "{:?}", &rest[..count]);
}

#[test]
fn web_requests_cannot_send_frames() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let (_sender, mut receiver, _) = peer(config, "vcan0");
    let mut stream = connect(SocketAddr::from(([127, 0, 0, 1], config.socketcand_port)));
    stream
        .write_all(b"POST / HTTP/1.1\r\n\r\n< open vcan0 >< send 1 0 >")
        .unwrap();
    // The server closes the connection. A reset counts as closed.
    let _ = stream.read_to_end(&mut Vec::new());
    assert!(receiver.recv(Duration::from_millis(500)).unwrap().is_none());
}

#[test]
fn a_tool_that_leaves_is_forgotten() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let tool = open(config, "vcan0");
    let clients = || {
        Control::connect(config.broker)
            .unwrap()
            .status()
            .unwrap()
            .clients
    };
    assert_eq!(clients(), 1);
    drop(tool);
    let deadline = Instant::now() + WAIT;
    while clients() != 0 {
        assert!(Instant::now() < deadline, "client still connected");
        thread::sleep(Duration::from_millis(50));
    }
}

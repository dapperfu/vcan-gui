//! End-to-end tests over TCP: real broker, real gateway, and clients that behave like the tools.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use vcan_broker::Broker;
use vcan_client::{
    Control, DataReceiver, DataSender,
    protocol::{
        control::{Command, OpenData},
        data::Message,
    },
};
use vcan_core::{CanFrame, FrameFlags, config::Settings};
use vcan_gateway::gateway::{Config, run};

const WAIT: Duration = Duration::from_secs(5);

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

/// A broker with `vcan0` to `vcan9` and a gateway in front of it.
fn start() -> Config {
    let (address, ready) = std::sync::mpsc::channel();
    thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let broker = Broker::new(Settings::default(), None);
            broker.autostart().await;
            address.send(listener.local_addr().unwrap()).unwrap();
            broker.serve(listener, 1024).await.unwrap();
        });
    });
    let config = Config {
        broker: ready.recv().unwrap(),
        gvret_port: free_port(),
        socketcand_port: free_port(),
        announce: false,
    };
    thread::spawn(move || run(config).unwrap());
    config
}

fn connect(address: SocketAddr) -> TcpStream {
    let deadline = Instant::now() + WAIT;
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_millis(200)) {
            Ok(stream) => {
                stream.set_read_timeout(Some(WAIT)).unwrap();
                return stream;
            }
            Err(error) => assert!(Instant::now() < deadline, "{error}"),
        }
    }
}

fn gvret(config: Config, group: u8) -> TcpStream {
    connect(SocketAddr::from((
        [127, 0, 0, 1 + group],
        config.gvret_port,
    )))
}

fn peer(config: Config, interface: &str) -> (DataSender, DataReceiver, u32) {
    let request = OpenData {
        interfaces: vec![interface.into()],
        ..OpenData::default()
    };
    let (sender, receiver, ids) = Control::connect(config.broker)
        .unwrap()
        .open_data(request)
        .unwrap();
    (sender, receiver, ids[0])
}

fn received(receiver: &mut DataReceiver) -> CanFrame {
    match receiver.recv(WAIT).unwrap() {
        Some(Message::Frame { frame, .. }) => frame,
        other => panic!("{other:?}"),
    }
}

fn expect(stream: &mut TcpStream, expected: &[u8]) {
    let mut bytes = vec![0; expected.len()];
    stream.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, expected);
}

/// Connects like SavvyCAN and returns after the last reply.
fn greet(stream: &mut TcpStream, buses: u8) -> Vec<u8> {
    stream
        .write_all(&[0xE7, 0xE7, 0xF1, 12, 0xF1, 6, 0xF1, 9])
        .unwrap();
    expect(stream, &[0xF1, 12, buses]);
    let mut parameters = vec![0; 12];
    stream.read_exact(&mut parameters).unwrap();
    expect(stream, &[0xF1, 9]);
    parameters
}

#[test]
fn gvret_carries_frames_both_ways() {
    let config = start();
    let mut tool = gvret(config, 0);
    let parameters = greet(&mut tool, 4);
    assert_eq!(parameters[..3], [0xF1, 6, 1], "vcan0 is active");
    let (mut sender, mut receiver, id) = peer(config, "vcan2");

    tool.write_all(&[0xF1, 0, 0x23, 1, 0, 0, 2, 3, 0xF1, 9, 7, 0])
        .unwrap();
    let frame = received(&mut receiver);
    assert_eq!(
        (frame.identifier, frame.payload()),
        (0x123, &[0xF1, 9, 7][..])
    );

    // A remote frame is skipped and must not disturb the frame after it.
    let remote = CanFrame::remote(5, FrameFlags::empty(), 8).unwrap();
    sender.send(id, 1, remote).unwrap();
    let fd = CanFrame::new(0x1ABCDE, FrameFlags::EXTENDED | FrameFlags::FD, &[1; 12]).unwrap();
    sender.send(id, 2, fd).unwrap();
    let mut head = [0; 12];
    tool.read_exact(&mut head).unwrap();
    assert_eq!(
        (&head[..2], &head[6..]),
        (&[0xF1, 20][..], &[0xDE, 0xBC, 0x1A, 0x80, 12, 2][..])
    );
    expect(&mut tool, &[1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0]);
}

#[test]
fn gvret_groups_cover_every_interface() {
    let config = start();
    let mut tool = gvret(config, 2);
    // vcan8 and vcan9 remain after two groups of four.
    greet(&mut tool, 2);
    let (_sender, mut receiver, _) = peer(config, "vcan9");
    tool.write_all(&[0xF1, 0, 1, 0, 0, 0, 1, 0, 0]).unwrap();
    assert_eq!(received(&mut receiver).identifier, 1);
}

#[test]
fn stopped_interface_is_shown_as_off_and_stays_off() {
    let config = start();
    let stop = Command::Stop {
        interface: "vcan0".into(),
    };
    Control::connect(config.broker)
        .unwrap()
        .request::<()>(stop)
        .unwrap();
    let mut tool = gvret(config, 0);
    assert_eq!(greet(&mut tool, 4)[2], 0);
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
    let config = start();
    let mut tool = connect(SocketAddr::from(([127, 0, 0, 1], config.socketcand_port)));
    // SavvyCAN waits for each answer, and accepts it only when it arrives alone.
    expect(&mut tool, b"< hi >");
    tool.write_all(b"< open vcan7 >").unwrap();
    expect(&mut tool, b"< ok >");
    tool.write_all(b"< rawmode >").unwrap();
    expect(&mut tool, b"< ok >");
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
    let config = start();
    let (_sender, mut receiver, _) = peer(config, "vcan0");
    let web =
        b"POST / HTTP/1.1\r\n\r\n< open vcan0 >< send 1 0 >\xF1\x00\x01\x00\x00\x00\x00\x00\x00";
    let socketcand = SocketAddr::from(([127, 0, 0, 1], config.socketcand_port));
    for mut stream in [connect(socketcand), gvret(config, 0)] {
        stream.write_all(web).unwrap();
        // The server closes the connection. A reset counts as closed.
        let _ = stream.read_to_end(&mut Vec::new());
    }
    assert!(receiver.recv(Duration::from_millis(500)).unwrap().is_none());
}

#[test]
fn a_tool_that_leaves_is_forgotten() {
    let config = start();
    let mut tool = gvret(config, 0);
    greet(&mut tool, 4);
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

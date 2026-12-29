//! End-to-end tests over TCP: real broker, real client, simulated wire.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    sync::Arc,
    time::Duration,
};

use vcan_broker::Broker;
use vcan_client::{ClientError, Control, DataReceiver, DataSender, protocol};
use vcan_core::{
    CanFrame, FrameFlags, InterfaceState,
    config::{BackendKind, PhysicalConfig, Settings},
};
use vcan_protocol::{
    control::{Command, OpenData},
    data::{Message, TxErrorReason},
};

const WAIT: Duration = Duration::from_secs(5);

fn broker(queue: usize) -> SocketAddr {
    let (address, ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let broker: Arc<Broker> = Broker::new(Settings::default(), None);
            broker.autostart().await;
            address.send(listener.local_addr().unwrap()).unwrap();
            broker.serve(listener, queue).await.unwrap();
        });
    });
    ready.recv().unwrap()
}

fn join(address: SocketAddr, request: OpenData) -> (DataSender, DataReceiver, Vec<u32>) {
    Control::connect(address)
        .unwrap()
        .open_data(request)
        .unwrap()
}

fn on(names: &[&str]) -> OpenData {
    OpenData {
        interfaces: names.iter().map(|name| (*name).to_owned()).collect(),
        ..OpenData::default()
    }
}

fn frame(id: u32) -> CanFrame {
    CanFrame::new(id, FrameFlags::empty(), &[1, 2, 3]).unwrap()
}

fn next_id(receiver: &mut DataReceiver) -> (u32, u32) {
    match receiver.recv(WAIT).unwrap() {
        Some(Message::Frame {
            interface, frame, ..
        }) => (interface, frame.identifier),
        other => panic!("unexpected {other:?}"),
    }
}

fn bind_sim(control: &mut Control, name: &str, channel: u8) {
    let config = PhysicalConfig {
        backend: BackendKind::Sim,
        serial: Some("wire".into()),
        channel,
        ..PhysicalConfig::new(name)
    };
    control.request::<()>(Command::Bind { config }).unwrap();
    let interface = name.to_owned();
    let start = Command::Start {
        interface,
        bitrate: None,
    };
    let info: protocol::control::InterfaceInfo = control.request(start).unwrap();
    assert_eq!(info.state, InterfaceState::Active);
}

fn skip_without_kernel() -> bool {
    if vcan_broker::kernel_ready() {
        false
    } else {
        eprintln!("skipping: Linux virtual interfaces need CAP_NET_ADMIN");
        true
    }
}

#[test]
fn virtual_interfaces_are_shared_and_isolated() {
    if skip_without_kernel() {
        return;
    }
    let address = broker(64);
    let (mut a, _keep, ids) = join(address, on(&["vcan0", "vcan1"]));
    let (_b, mut on_0, _) = join(address, on(&["vcan0"]));
    let (_c, mut on_1, _) = join(address, on(&["vcan1"]));
    let (_d, mut also_0, _) = join(address, on(&["vcan0"]));
    a.send(ids[0], 1, frame(0x10)).unwrap();
    a.send(ids[1], 2, frame(0x11)).unwrap();
    assert_eq!(next_id(&mut on_0), (ids[0], 0x10));
    assert_eq!(next_id(&mut also_0), (ids[0], 0x10));
    assert_eq!(next_id(&mut on_1), (ids[1], 0x11), "vcan1 never saw 0x10");
    let status = Control::connect(address).unwrap().status().unwrap();
    assert_eq!((status.clients, status.interfaces.len()), (4, 2));
}

#[test]
fn a_client_may_send_and_leave() {
    if skip_without_kernel() {
        return;
    }
    let address = broker(4096);
    let (_keep, mut receiver, _) = join(address, on(&["vcan0"]));
    let (mut sender, closing, ids) = join(address, on(&["vcan0"]));
    for sequence in 0..500 {
        sender.send(ids[0], sequence, frame(sequence)).unwrap();
    }
    drop((sender, closing));
    for sequence in 0..500 {
        assert_eq!(next_id(&mut receiver).1, sequence);
    }
}

#[test]
fn a_slow_client_is_told_how_many_frames_it_lost() {
    if skip_without_kernel() {
        return;
    }
    let address = broker(8);
    let (_slow, mut slow, _) = join(address, on(&["vcan0"]));
    let (mut sender, _keep, ids) = join(address, on(&["vcan0"]));
    // More than the socket buffers and the queue can hold while nobody reads.
    let sent = 200_000;
    for sequence in 0..sent {
        sender.send(ids[0], sequence, frame(1)).unwrap();
    }
    let (mut received, mut lost) = (0, 0);
    while received + lost < sent {
        match slow.recv(WAIT).unwrap() {
            Some(Message::Frame { .. }) => received += 1,
            Some(Message::Dropped { total }) => lost = total,
            other => panic!("unexpected {other:?} after {received} received, {lost} lost"),
        }
    }
    assert!(lost > 0);
    assert_eq!(received + lost, sent);
}

#[test]
fn exclusive_transmission_rejects_others_until_released() {
    if skip_without_kernel() {
        return;
    }
    let address = broker(64);
    let mut control = Control::connect(address).unwrap();
    bind_sim(&mut control, "can0", 0);
    bind_sim(&mut control, "can1", 1);
    let exclusive = OpenData {
        exclusive_tx: true,
        ..on(&["can0", "can1"])
    };
    let (holder, holder_rx, _) = join(address, exclusive.clone());
    let second = Control::connect(address)
        .unwrap()
        .open_data(exclusive.clone());
    assert!(matches!(second, Err(ClientError::Rejected(_))));

    let (mut other, mut other_rx, ids) = join(address, on(&["can0"]));
    other.send(ids[0], 7, frame(1)).unwrap();
    let expected = Message::TxError {
        interface: ids[0],
        sequence: 7,
        reason: TxErrorReason::Locked,
    };
    assert_eq!(other_rx.recv(WAIT).unwrap(), Some(expected));

    drop((holder, holder_rx));
    let deadline = std::time::Instant::now() + WAIT;
    while Control::connect(address)
        .unwrap()
        .open_data(exclusive.clone())
        .is_err()
    {
        assert!(std::time::Instant::now() < deadline, "lock never released");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn http_requests_cannot_carry_commands() {
    if skip_without_kernel() {
        return;
    }
    let address = broker(64);
    let mut stream = TcpStream::connect(address).unwrap();
    let body = r#"{"version":1,"command":"shutdown"}"#;
    let request = format!("POST / HTTP/1.1\r\nHost: x\r\n\r\n{body}\n");
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert!(!answer.contains(r#""ok":true"#), "{answer}");
    assert!(Control::connect(address).unwrap().status().is_ok());
}

#[test]
fn failed_commands_keep_the_connection_open() {
    if skip_without_kernel() {
        return;
    }
    let address = broker(64);
    let mut control = Control::connect(address).unwrap();
    let missing = Command::Stop {
        interface: "can7".into(),
    };
    assert!(matches!(
        control.request::<()>(missing),
        Err(ClientError::Rejected(_))
    ));
    assert!(control.status().is_ok());
    vcan_client::shutdown(address).unwrap();
    assert!(Control::connect(address).is_err());
}

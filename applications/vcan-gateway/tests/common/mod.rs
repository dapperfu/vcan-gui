//! A real broker with a gateway in front of it, and a broker client to compare with.

// Each test program uses only some of these.
#![allow(dead_code)]

use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use vcan_broker::Broker;
use vcan_client::{
    Control, DataReceiver, DataSender,
    protocol::{control::OpenData, data::Message},
};
use vcan_core::{CanFrame, config::Settings};
use vcan_gateway::gateway::{Config, run};

pub const WAIT: Duration = Duration::from_secs(5);

pub fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

/// True when the test should return because Linux cannot create kernel `vcan` devices.
pub fn skip_without_kernel() -> bool {
    if vcan_broker::kernel_ready() {
        false
    } else {
        eprintln!("skipping: Linux virtual interfaces need CAP_NET_ADMIN");
        true
    }
}

/// A broker with `vcan0` to `vcan9`.
pub fn start_broker() -> SocketAddr {
    let (address, ready) = std::sync::mpsc::channel();
    thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let broker = Broker::new(Settings::default(), None);
            broker.create_range("vcan", 2, 9).await.unwrap();
            broker.autostart().await;
            address.send(listener.local_addr().unwrap()).unwrap();
            broker.serve(listener, 1024).await.unwrap();
        });
    });
    ready.recv().unwrap()
}

/// A broker with a gateway in front of it.
pub fn start() -> Config {
    let config = Config {
        broker: start_broker(),
        socketcand_port: free_port(),
        usbip_port: free_port(),
        announce: false,
    };
    thread::spawn(move || run(config).unwrap());
    config
}

pub fn connect(address: SocketAddr) -> TcpStream {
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

pub fn peer(config: Config, interface: &str) -> (DataSender, DataReceiver, u32) {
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

pub fn received(receiver: &mut DataReceiver) -> CanFrame {
    match receiver.recv(WAIT).unwrap() {
        Some(Message::Frame { frame, .. }) => frame,
        other => panic!("{other:?}"),
    }
}

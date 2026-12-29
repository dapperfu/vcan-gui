//! Purpose: Prove the Linux broker shares kernel `vcan` and hardware CAN with native tools.
//! Reference: plans/20261229_182104_linux-socketcan-gui.md

#![cfg(target_os = "linux")]

use std::{
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use vcan_broker::Broker;
use vcan_core::{
    CanFrame, FrameFlags,
    config::{BackendKind, PhysicalConfig, Settings, VirtualConfig},
};

fn skip() -> bool {
    if vcan_broker::kernel_ready() {
        false
    } else {
        eprintln!("skipping: Linux SocketCAN tests need CAP_NET_ADMIN");
        true
    }
}

fn frame(id: u32, data: &[u8]) -> CanFrame {
    CanFrame::new(id, FrameFlags::empty(), data).unwrap()
}

#[tokio::test]
async fn candump_sees_broker_tx_and_the_broker_sees_cansend() {
    if skip() {
        return;
    }
    let name = format!("vb{}", std::process::id() % 10_000);
    let settings = Settings {
        physical: Vec::new(),
        virtual_: vec![VirtualConfig {
            name: name.clone(),
            autostart: true,
        }],
        ..Settings::default()
    };
    let broker: Arc<Broker> = Broker::new(settings, None);
    broker.autostart().await;
    let interface = broker.get(&name).unwrap();
    assert!(interface.state().is_running(), "{:?}", interface.info());

    let dump = Command::new("candump")
        .args(["-L", "-n", "1", &name])
        .stdout(Stdio::piped())
        .spawn()
        .expect("candump");
    tokio::time::sleep(Duration::from_millis(200)).await;
    interface
        .transmit(1, 0, frame(0x123, &[0xDE, 0xAD, 0xBE, 0xEF]))
        .await
        .unwrap();
    let output = dump.wait_with_output().expect("candump");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("123#DEADBEEF") || text.contains("123#deadbeef"),
        "candump missed broker TX: {text}"
    );

    let mut events = {
        let (queue, receiver) = tokio::sync::mpsc::channel(8);
        interface.bus.subscribe(vcan_broker::Subscriber {
            client: 2,
            queue,
            dropped: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            receive_own: false,
            filters: vec![],
        });
        receiver
    };
    let send = Command::new("cansend")
        .args([&name, "321#01"])
        .status()
        .expect("cansend");
    assert!(send.success());
    let message = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("rx timeout")
        .expect("rx");
    match message {
        vcan_protocol::data::Message::Frame { frame, .. } => {
            assert_eq!(frame.identifier, 0x321);
            assert_eq!(frame.payload(), &[0x01]);
        }
        other => panic!("unexpected {other:?}"),
    }

    broker.stop_all().await;
    broker.release_kernel().await;
}

#[tokio::test]
async fn two_adapters_exchange_frames_when_the_bus_is_wired() {
    if skip() {
        return;
    }
    let devices = match broker_scan().await {
        Ok(devices) if devices.len() >= 2 => devices,
        _ => {
            eprintln!("skipping: two CAN adapters are not present");
            return;
        }
    };
    let settings = Settings {
        physical: vec![
            bind("can0", &devices[0]),
            bind("can1", &devices[1]),
        ],
        virtual_: Vec::new(),
        ..Settings::default()
    };
    let broker: Arc<Broker> = Broker::new(settings, None);
    broker.start("can0", Some(500_000)).await.expect("start can0");
    broker.start("can1", Some(500_000)).await.expect("start can1");

    let can1 = broker.get("can1").unwrap();
    let (queue, mut receiver) = tokio::sync::mpsc::channel(32);
    can1.bus.subscribe(vcan_broker::Subscriber {
        client: 3,
        queue,
        dropped: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        receive_own: false,
        filters: vec![],
    });
    broker
        .get("can0")
        .unwrap()
        .transmit(1, 0, frame(0x701, &[0x11, 0x22]))
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut saw = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), receiver.recv()).await {
            Ok(Some(vcan_protocol::data::Message::Frame { frame, .. }))
                if frame.identifier == 0x701 && frame.payload() == [0x11, 0x22] =>
            {
                saw = true;
                break;
            }
            Ok(Some(_)) => {}
            _ => {}
        }
    }
    broker.stop_all().await;
    broker.release_kernel().await;
    assert!(
        saw,
        "can0 and can1 started, but the probe frame did not arrive. Wire the two adapters to the same bus."
    );
}

fn bind(name: &str, device: &vcan_core::device::DeviceInfo) -> PhysicalConfig {
    PhysicalConfig {
        backend: BackendKind::SocketCan,
        serial: device.serial.clone(),
        port: device.serial.is_none().then(|| device.port.clone()),
        bitrate: 500_000,
        ..PhysicalConfig::new(name)
    }
}

async fn broker_scan() -> Result<Vec<vcan_core::device::DeviceInfo>, String> {
    let broker = Broker::new(
        Settings {
            physical: Vec::new(),
            virtual_: Vec::new(),
            ..Settings::default()
        },
        None,
    );
    broker.scan().await
}

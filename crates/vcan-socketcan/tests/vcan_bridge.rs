//! Purpose: Prove a kernel `vcan` device carries frames both ways through the SocketCAN link.
//! Reference: plans/20261229_182104_linux-socketcan-gui.md

#![cfg(target_os = "linux")]

use std::{
    process::{Command, Stdio},
    time::Duration,
};

use tokio::sync::oneshot;
use vcan_core::{
    CanFrame, FrameFlags,
    link::{LinkEvent, TxRequest},
};
use vcan_socketcan::{can_manage, open_virtual, restore};

fn skip() -> bool {
    if can_manage() {
        false
    } else {
        eprintln!("skipping: kernel vcan needs CAP_NET_ADMIN");
        true
    }
}

fn name() -> String {
    format!("vt{}", std::process::id() % 10_000)
}

#[tokio::test]
async fn candump_sees_link_tx_and_the_link_sees_cansend() {
    if skip() {
        return;
    }
    let name = name();
    let mut link = open_virtual(&name).await.expect("open vcan");
    let dump = Command::new("candump")
        .args(["-L", "-n", "1", &name])
        .stdout(Stdio::piped())
        .spawn()
        .expect("candump");
    tokio::time::sleep(Duration::from_millis(200)).await;

    let frame = CanFrame::new(0x123, FrameFlags::empty(), &[0xDE, 0xAD]).unwrap();
    let (done, outcome) = oneshot::channel();
    link.tx
        .send(TxRequest { frame, done })
        .await
        .expect("queue tx");
    outcome.await.expect("tx outcome").expect("tx");

    let output = dump.wait_with_output();
    // candump -n 1 exits after one frame. Give it a moment if wait is slow.
    let output = match output {
        Ok(output) => output,
        Err(error) => panic!("candump: {error}"),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("123#DEAD") || text.contains("123#dead"),
        "candump missed the link frame: {text}"
    );

    let send = Command::new("cansend")
        .args([&name, "321#01"])
        .status()
        .expect("cansend");
    assert!(send.success());
    let received = tokio::time::timeout(Duration::from_secs(2), link.events.recv())
        .await
        .expect("rx timeout")
        .expect("rx");
    match received {
        LinkEvent::Frame(frame) => {
            assert_eq!(frame.identifier, 0x321);
            assert_eq!(frame.payload(), &[0x01]);
        }
        other => panic!("unexpected {other:?}"),
    }

    drop(link);
    restore(&name).await.expect("restore");
    assert!(!vcan_socketcan::exists(&name));
}

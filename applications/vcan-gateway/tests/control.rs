//! End-to-end tests of starting, inspecting and stopping a gateway.

mod common;

use std::{net::SocketAddr, process::Command, thread, time::Duration};

use common::{free_port, skip_without_kernel, start, start_broker};
use vcan_gateway::{
    control::{self, Ports},
    gateway::{Config, run},
};

#[test]
fn a_running_gateway_reports_its_state_and_stops_on_request() {
    if skip_without_kernel() {
        return;
    }
    let broker = start_broker();
    let config = Config {
        broker,
        socketcand_port: free_port(),
        usbip_port: free_port(),
        announce: false,
    };
    let port = config.socketcand_port;
    assert_eq!(control::status(port).unwrap(), None);
    let gateway = thread::spawn(move || run(config));
    let status = loop {
        if let Some(status) = control::status(port).unwrap() {
            break status;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        (status.broker, status.usbip_port),
        (broker, config.usbip_port)
    );
    assert!(status.attached.is_empty());

    // The port stays open here, because the test process does not end.
    let _ = thread::spawn(move || control::stop(port));
    gateway.join().unwrap().unwrap();
}

#[test]
fn a_gateway_for_another_broker_is_not_reused() {
    if skip_without_kernel() {
        return;
    }
    let config = start();
    let ports = Ports {
        socketcand_port: config.socketcand_port,
        usbip_port: config.usbip_port,
    };
    common::connect(SocketAddr::from(([127, 0, 0, 1], config.socketcand_port)));
    assert_eq!(
        control::start(config.broker, ports).unwrap().broker,
        config.broker
    );
    let other = "127.0.0.1:1".parse().unwrap();
    let error = control::start(other, ports).unwrap_err().to_string();
    assert!(error.contains(&config.broker.to_string()), "{error}");
}

#[test]
fn the_program_ends_when_told_to_stop() {
    if skip_without_kernel() {
        return;
    }
    let port = free_port().to_string();
    let program = env!("CARGO_BIN_EXE_vcan-gateway");
    let ports = [
        "--socketcand-port",
        &port,
        "--usbip-port",
        &free_port().to_string(),
    ]
    .map(str::to_owned);
    let mut gateway = Command::new(program)
        .args(["--broker", &start_broker().to_string(), "--no-announce"])
        .args(&ports)
        .spawn()
        .unwrap();
    while control::status(port.parse().unwrap()).unwrap().is_none() {
        assert!(gateway.try_wait().unwrap().is_none(), "ended early");
        thread::sleep(Duration::from_millis(20));
    }
    let stopped = Command::new(program).args(&ports).arg("stop").status();
    assert!(stopped.unwrap().success());
    assert!(gateway.wait().unwrap().success());
}

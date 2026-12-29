//! Runs the loopback test against a simulated wire, clean and faulty.

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use vcan_broker::{
    Broker,
    sim::{Faults, SimWires},
};
use vcan_core::config::{BackendKind, PhysicalConfig, Settings};
use vcan_diagnostics::{DirectionReport, LoopbackConfig, LoopbackError, Report, run};

fn skip_without_kernel() -> bool {
    if vcan_broker::kernel_ready() {
        false
    } else {
        eprintln!("skipping: Linux virtual interfaces need CAP_NET_ADMIN");
        true
    }
}

fn bench() -> (SocketAddr, SimWires) {
    let sim = |name: &str, channel| PhysicalConfig {
        backend: BackendKind::Sim,
        serial: Some("wire".into()),
        channel,
        autostart: true,
        ..PhysicalConfig::new(name)
    };
    let settings = Settings {
        physical: vec![sim("can0", 0), sim("can1", 1)],
        ..Settings::default()
    };
    let (sender, ready) = mpsc::channel();
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let broker: Arc<Broker> = Broker::new(settings, None);
            broker.autostart().await;
            let address = listener.local_addr().unwrap();
            sender.send((address, broker.wires.clone())).unwrap();
            broker.serve(listener, 8192).await.unwrap();
        });
    });
    ready.recv().unwrap()
}

fn quick() -> LoopbackConfig {
    LoopbackConfig {
        count: 500,
        period_us: 200,
        timeout_ms: 1000,
        ..LoopbackConfig::default()
    }
}

fn execute(address: SocketAddr, config: &LoopbackConfig) -> Result<Report, LoopbackError> {
    run(address, config, &AtomicBool::new(false), |_| {})
}

#[test]
fn a_clean_wire_passes_and_is_labelled_simulated() {
    if skip_without_kernel() {
        return;
    }
    let (address, _) = bench();
    let report = execute(address, &quick()).unwrap();
    assert!(report.passed, "{:?}", report.failures);
    assert!(report.simulated);
    assert_eq!(report.directions.len(), 2);
    assert!(report.directions.iter().all(|d| d.received == 500));
    assert_eq!(report.adapters[0].stats.tx, 500);
    assert!(report.to_junit().contains("failures=\"0\""));
    assert!(report.to_junit().contains("simulated"));
    assert_eq!(report.to_csv().lines().count(), 3);

    let one_way = LoopbackConfig {
        bidirectional: false,
        ..quick()
    };
    let report = execute(address, &one_way).unwrap();
    assert!(report.passed && report.directions.len() == 1);
}

/// Runs with a fault on every 100th of 1000 frames and returns the total of one counter.
fn faulty(faults: Faults, counter: fn(&DirectionReport) -> u64) -> u64 {
    let (address, wires) = bench();
    wires.set_faults(faults);
    let report = execute(address, &quick()).unwrap();
    assert!(!report.passed && !report.failures.is_empty());
    assert!(!report.to_junit().contains("failures=\"0\""));
    report.directions.iter().map(counter).sum()
}

#[test]
fn lost_frames_fail_the_test() {
    if skip_without_kernel() {
        return;
    }
    let faults = Faults {
        drop_every: 100,
        ..Faults::default()
    };
    assert_eq!(faulty(faults, |d| d.missing), 10);
}

#[test]
fn repeated_frames_fail_the_test() {
    if skip_without_kernel() {
        return;
    }
    let faults = Faults {
        duplicate_every: 100,
        ..Faults::default()
    };
    assert_eq!(faulty(faults, |d| d.duplicates), 10);
}

#[test]
fn damaged_frames_fail_the_test() {
    if skip_without_kernel() {
        return;
    }
    let faults = Faults {
        corrupt_every: 100,
        ..Faults::default()
    };
    assert_eq!(faulty(faults, |d| d.corrupted), 10);
}

#[test]
fn refuses_pairs_that_prove_nothing() {
    if skip_without_kernel() {
        return;
    }
    let (address, _) = bench();
    for (a, b) in [("vcan0", "vcan1"), ("can0", "can0"), ("can0", "can9")] {
        let config = LoopbackConfig {
            interface_a: a.into(),
            interface_b: b.into(),
            ..quick()
        };
        let result = execute(address, &config);
        assert!(matches!(result, Err(LoopbackError::Setup(_))), "{a} {b}");
    }
}

#[test]
fn cancelling_stops_early_and_never_passes() {
    if skip_without_kernel() {
        return;
    }
    let (address, _) = bench();
    let cancel = AtomicBool::new(false);
    let config = LoopbackConfig {
        count: 1_000_000,
        ..quick()
    };
    let report = run(address, &config, &cancel, |progress| {
        if progress.elapsed > Duration::from_millis(200) {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert!(report.cancelled && !report.passed);
    assert!(report.elapsed_s < 10.0);
}

#[test]
fn a_frame_lost_in_an_adapter_does_not_delay_the_others() {
    if skip_without_kernel() {
        return;
    }
    let (address, wires) = bench();
    wires.set_faults(Faults {
        swallow_every: 300,
        ..Faults::default()
    });
    let config = LoopbackConfig {
        timeout_ms: 500,
        ..quick()
    };
    let report = execute(address, &config).unwrap();
    let total = |counter: fn(&DirectionReport) -> u64| -> u64 {
        report.directions.iter().map(counter).sum()
    };
    assert_eq!((total(|d| d.missing), total(|d| d.late)), (3, 0));
}

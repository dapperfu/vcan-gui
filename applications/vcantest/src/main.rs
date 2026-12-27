//! Purpose: Run hardware tests from the command line or CI.
//! Constraints: Exit code 0 means passed, 1 means the test ran and failed, 2 means it could not run.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    error::Error,
    io::{self, IsTerminal, Write},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::atomic::AtomicBool,
    time::Duration,
};

use clap::{Args, Parser, Subcommand};
use vcan_client::Control;
use vcan_core::config::BrokerSettings;
use vcan_diagnostics::{LoopbackConfig, Progress, Report, run};

/// Test CAN adapters.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Broker address
    #[arg(long, global = true, default_value_t = BrokerSettings::default().listen)]
    broker: SocketAddr,
    #[command(subcommand)]
    test: Test,
}

#[derive(Subcommand)]
enum Test {
    /// Exchange verified frames between two adapters on the same isolated bus
    Loopback(Loopback),
}

#[derive(Args)]
struct Loopback {
    #[arg(long, default_value = "can0")]
    interface_a: String,
    #[arg(long, default_value = "can1")]
    interface_b: String,
    /// Fail unless both interfaces run at this bitrate
    #[arg(long)]
    bitrate: Option<u32>,
    /// Frames in each direction
    #[arg(long, default_value_t = 10_000)]
    count: u32,
    /// Run for this long instead of a fixed count, for example 30s, 10m or 8h
    #[arg(long, value_parser = parse_duration, conflicts_with = "count")]
    duration: Option<Duration>,
    /// Time between frames in each direction
    #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u64).range(1..))]
    period_us: u64,
    /// A frame that takes longer counts as late
    #[arg(long, default_value_t = 100)]
    timeout_ms: u64,
    /// Identifier sent by interface A
    #[arg(long, default_value = "0x701", value_parser = parse_id)]
    id_a: u32,
    /// Identifier sent by interface B
    #[arg(long, default_value = "0x702", value_parser = parse_id)]
    id_b: u32,
    /// Send in both directions at once
    #[arg(long)]
    bidirectional: bool,
    /// Write a report. The extension selects JSON, CSV or JUnit XML. May be repeated
    #[arg(long)]
    report: Vec<PathBuf>,
}

fn parse_id(text: &str) -> Result<u32, String> {
    let digits = text.trim_start_matches("0x");
    u32::from_str_radix(digits, 16).map_err(|error| error.to_string())
}

fn parse_duration(text: &str) -> Result<Duration, String> {
    let wrong = || "write a duration as 30s, 10m or 8h".to_owned();
    let (split, unit) = text.char_indices().last().ok_or_else(wrong)?;
    let scale = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        _ => return Err(wrong()),
    };
    let number: u64 = text[..split].parse().map_err(|_| wrong())?;
    let seconds = number.checked_mul(scale).ok_or_else(wrong)?;
    Ok(Duration::from_secs(seconds))
}

fn main() -> ExitCode {
    let Arguments {
        broker,
        test: Test::Loopback(options),
    } = Arguments::parse();
    match loopback(broker, options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("vcantest: {error}");
            ExitCode::from(2)
        }
    }
}

fn loopback(address: SocketAddr, options: Loopback) -> Result<bool, Box<dyn Error>> {
    let count = match options.duration {
        Some(duration) => u32::try_from(duration.as_micros() / u128::from(options.period_us))?,
        None => options.count,
    };
    let config = LoopbackConfig {
        interface_a: options.interface_a,
        interface_b: options.interface_b,
        count,
        period_us: options.period_us,
        timeout_ms: options.timeout_ms,
        id_a: options.id_a,
        id_b: options.id_b,
        bidirectional: options.bidirectional,
    };
    if let Some(wanted) = options.bitrate {
        check_bitrate(address, &config, wanted)?;
    }
    let terminal = io::stderr().is_terminal();
    let report = run(address, &config, &AtomicBool::new(false), |progress| {
        if terminal {
            show(&progress);
        }
    })?;
    if terminal {
        eprintln!();
    }
    print(&report);
    for path in &options.report {
        report
            .save(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(report.passed)
}

fn check_bitrate(
    address: SocketAddr,
    config: &LoopbackConfig,
    wanted: u32,
) -> Result<(), Box<dyn Error>> {
    let status = Control::connect(address)?.status()?;
    for item in &status.interfaces {
        let tested = item.name == config.interface_a || item.name == config.interface_b;
        let bitrate = item.physical.as_ref().map(|physical| physical.bitrate);
        if tested && bitrate.is_some_and(|bitrate| bitrate != wanted) {
            return Err(format!("{} does not run at {wanted} bit/s", item.name).into());
        }
    }
    Ok(())
}

fn show(progress: &Progress) {
    eprint!(
        "\r{} of {} received, {} anomalies, {} s left   ",
        progress.received,
        progress.total,
        progress.anomalies,
        progress.remaining.as_secs()
    );
    let _ = io::stderr().flush();
}

fn print(report: &Report) {
    if report.simulated {
        println!("SIMULATED WIRE: this is not a hardware result");
    }
    for d in &report.directions {
        println!(
            "{} to {}: {} of {} received, {} missing, {} duplicate, {} corrupted, {} out of order, {} late",
            d.from,
            d.to,
            d.received,
            d.requested,
            d.missing,
            d.duplicates,
            d.corrupted,
            d.out_of_order,
            d.late
        );
        if let Some(latency) = d.latency_us {
            println!(
                "  host-observed latency in us: min {}, mean {:.0}, p50 {}, p95 {}, p99 {}, p99.9 {}, max {}",
                latency.min,
                latency.mean,
                latency.p50,
                latency.p95,
                latency.p99,
                latency.p99_9,
                latency.max
            );
        }
    }
    println!(
        "{:.0} frames/s, about {:.0}% bus load, {:.1} s",
        report.frames_per_s,
        report.bus_load * 100.0,
        report.elapsed_s
    );
    for failure in &report.failures {
        println!("  {failure}");
    }
    println!("{}", if report.passed { "PASS" } else { "FAIL" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_ids() {
        assert_eq!(parse_duration("8h"), Ok(Duration::from_secs(28_800)));
        assert_eq!(parse_duration("30s"), Ok(Duration::from_secs(30)));
        for text in ["", "h", "8", "8d", "-1s", "8é"] {
            assert!(parse_duration(text).is_err(), "{text:?}");
        }
        assert_eq!((parse_id("0x701"), parse_id("7ff")), (Ok(0x701), Ok(0x7FF)));
        assert!(parse_id("xyz").is_err());
    }
}

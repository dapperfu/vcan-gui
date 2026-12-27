//! Purpose: The program that makes broker interfaces available to existing CAN tools.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{error::Error, net::SocketAddr, process::ExitCode};

use clap::Parser;
use tracing::error;
use tracing_subscriber::EnvFilter;
use vcan_client::ensure_running;
use vcan_core::config::BrokerSettings;
use vcan_gateway::gateway::{self, Config};

/// Makes CAN interfaces available to SavvyCAN and other existing tools.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Broker address
    #[arg(long, default_value_t = BrokerSettings::default().listen)]
    broker: SocketAddr,
    /// Port for GVRET. SavvyCAN always uses 23
    #[arg(long, default_value_t = 23)]
    gvret_port: u16,
    /// Port for socketcand
    #[arg(long, default_value_t = 29537)]
    socketcand_port: u16,
    /// Port for USB/IP, which carries the simulated gs_usb adapters
    #[arg(long, default_value_t = 3240)]
    usbip_port: u16,
    /// Do not announce the servers to tools on this computer
    #[arg(long)]
    no_announce: bool,
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    match run(Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Arguments) -> Result<(), Box<dyn Error>> {
    ensure_running(arguments.broker, None)?;
    gateway::run(Config {
        broker: arguments.broker,
        gvret_port: arguments.gvret_port,
        socketcand_port: arguments.socketcand_port,
        usbip_port: arguments.usbip_port,
        announce: !arguments.no_announce,
    })?;
    Ok(())
}

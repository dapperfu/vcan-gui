//! Purpose: The program that makes broker interfaces available to existing CAN tools.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{error::Error, io, net::SocketAddr, path::PathBuf, process::ExitCode, sync::Mutex};

use clap::{Args, Parser, Subcommand};
use tracing::error;
use tracing_subscriber::EnvFilter;
use vcan_client::ensure_running;
use vcan_core::config::{BrokerSettings, open_log, user_dir};
use vcan_gateway::{
    attach,
    control::{self, Ports},
    gateway::{self, Config},
};

/// Makes CAN interfaces available to SavvyCAN, CANgaroo and other existing tools.
///
/// Without a command it runs until it is stopped.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Broker address
    #[arg(long, default_value_t = BrokerSettings::default().listen)]
    broker: SocketAddr,
    #[command(flatten)]
    ports: Ports,
    /// Do not announce the servers to tools on this computer
    #[arg(long)]
    no_announce: bool,
    /// Log to a file instead of the console [default file: vcan-gateway.log in the user's vcan-rs directory]
    #[arg(long)]
    log_file: Option<Option<PathBuf>>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Plug in simulated gs_usb adapters. Needs a running gateway and the usbip-win2 driver
    Attach(Selection),
    /// Unplug simulated gs_usb adapters
    Detach(Selection),
    /// Stop the running gateway
    Stop,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct Selection {
    /// Interface names, for example can0 vcan0
    interfaces: Vec<String>,
    /// Every interface of the broker
    #[arg(long)]
    all: bool,
}

/// Applies `action` to each selected interface. One failure does not keep the others from being tried.
fn for_each(
    selection: Selection,
    broker: SocketAddr,
    done: &str,
    action: impl Fn(&str) -> io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    let names = if selection.all {
        let list = gateway::interfaces(broker)?;
        list.into_iter().map(|item| item.name).collect()
    } else {
        selection.interfaces
    };
    let mut failures = 0;
    for name in &names {
        match action(name) {
            Ok(()) => println!("{name} {done}"),
            Err(error) => {
                error!("{name}: {error}");
                failures += 1;
            }
        }
    }
    if failures > 0 {
        return Err(format!("{failures} of {} interfaces failed", names.len()).into());
    }
    Ok(())
}

fn main() -> ExitCode {
    let arguments = Arguments::parse();
    if let Err(error) = start_log(arguments.log_file.as_ref()) {
        eprintln!("cannot open the log: {error}");
        return ExitCode::FAILURE;
    }
    match run(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn start_log(file: Option<&Option<PathBuf>>) -> io::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    match file {
        Some(path) => {
            let path = path
                .clone()
                .unwrap_or_else(|| user_dir().join("vcan-gateway.log"));
            let writer = Mutex::new(open_log(&path)?);
            log.with_ansi(false).with_writer(writer).init();
        }
        None => log.with_writer(io::stderr).init(),
    }
    Ok(())
}

fn run(arguments: Arguments) -> Result<(), Box<dyn Error>> {
    let ports = arguments.ports;
    let port = ports.usbip_port;
    match arguments.action {
        Some(Action::Attach(selection)) => {
            return for_each(selection, arguments.broker, "attached", |name| {
                attach::attach(port, name)
            });
        }
        Some(Action::Detach(selection)) => {
            return for_each(selection, arguments.broker, "detached", |name| {
                attach::detach(port, name)
            });
        }
        Some(Action::Stop) => return Ok(control::stop(ports.socketcand_port)?),
        None => {}
    }
    ensure_running(arguments.broker, None)?;
    gateway::run(Config {
        broker: arguments.broker,
        gvret_port: ports.gvret_port,
        socketcand_port: ports.socketcand_port,
        usbip_port: port,
        announce: !arguments.no_announce,
    })?;
    Ok(())
}

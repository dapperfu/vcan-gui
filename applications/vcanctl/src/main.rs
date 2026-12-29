//! Purpose: Manage the broker and its interfaces, and send or watch CAN frames from the command line.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

mod frame;

use std::{
    error::Error,
    io::{self, Write},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

use clap::{Args, Parser, Subcommand};
use vcan_client::protocol::{
    control::{BrokerStatus, Command, InterfaceInfo, OpenData},
    data::{Message, TxErrorReason},
};
use vcan_client::{Control, ensure_running, shutdown};
use vcan_core::{
    CanFrame,
    config::{BackendKind, BrokerSettings, PhysicalConfig},
    device::DeviceInfo,
};

/// Manage CAN interfaces.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Broker address
    #[arg(long, global = true, default_value_t = BrokerSettings::default().listen)]
    broker: SocketAddr,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Start the broker if it is not running
    Up {
        /// Configuration file for a newly started broker
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Stop the broker and every interface
    Down,
    /// Show the interfaces
    Status {
        #[arg(long)]
        json: bool,
    },
    /// List connected CAN adapters
    Scan {
        #[arg(long)]
        json: bool,
    },
    /// Give an adapter an interface name
    Bind(Binding),
    /// Remove an adapter's interface name
    Unbind { interface: String },
    /// Start an interface
    Start {
        interface: String,
        /// Change the stored bitrate first
        #[arg(long)]
        bitrate: Option<u32>,
    },
    /// Stop an interface
    Stop { interface: String },
    /// Start every interface
    StartAll,
    /// Stop every interface
    StopAll,
    /// Create virtual interfaces, for example: add-virtual vcan 0 9
    AddVirtual {
        prefix: String,
        first: u32,
        last: u32,
    },
    /// Delete a virtual interface
    DeleteVirtual { interface: String },
    /// Print frames until interrupted
    Dump {
        #[arg(required = true)]
        interfaces: Vec<String>,
        /// Stop after this many frames
        #[arg(long)]
        count: Option<u64>,
    },
    /// Send one frame, written as ID#DATA, for example 123#DEADBEEF
    Send { interface: String, frame: String },
}

#[derive(Args)]
struct Binding {
    /// Interface name, for example can0
    interface: String,
    /// USB serial number
    #[arg(long, required_unless_present = "port")]
    serial: Option<String>,
    /// USB port path, for adapters without a unique serial number
    #[arg(long)]
    port: Option<String>,
    #[arg(long, default_value_t = 0)]
    channel: u8,
    #[arg(long, default_value_t = 500_000)]
    bitrate: u32,
    /// Enable CAN FD
    #[arg(long)]
    fd: bool,
    #[arg(long, default_value_t = 2_000_000)]
    data_bitrate: u32,
    #[arg(long)]
    listen_only: bool,
    /// Restart delay after bus-off in milliseconds, 0 to stay off
    #[arg(long, default_value_t = 100)]
    restart_ms: u64,
    /// Start the interface together with the broker
    #[arg(long)]
    autostart: bool,
    /// Bind one end of a simulated wire named by --serial, using channel 0 or 1
    #[arg(long)]
    simulated: bool,
}

fn main() -> ExitCode {
    match run(Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("vcanctl: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Arguments) -> Result<(), Box<dyn Error>> {
    let address = arguments.broker;
    let command = match arguments.action {
        Action::Up { config } => {
            // The broker does not share this program's working directory for long.
            let config = config.map(std::path::absolute).transpose()?;
            ensure_running(address, config.as_deref())?;
            return Ok(());
        }
        Action::Down => return Ok(shutdown(address)?),
        Action::Status { json } => {
            let status = Control::connect(address)?.status()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print_status(&status);
            }
            return Ok(());
        }
        Action::Scan { json } => {
            let devices: Vec<DeviceInfo> = Control::connect(address)?.request(Command::Scan)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&devices)?);
            } else {
                devices.iter().for_each(print_device);
            }
            return Ok(());
        }
        Action::Start { interface, bitrate } => {
            let command = Command::Start { interface, bitrate };
            let info: InterfaceInfo = Control::connect(address)?.request(command)?;
            println!("{} {}", info.name, info.state);
            return Ok(());
        }
        Action::Dump { interfaces, count } => return dump(address, interfaces, count),
        Action::Send { interface, frame } => return send(address, interface, &frame),
        Action::Bind(binding) => Command::Bind {
            config: binding.into(),
        },
        Action::Unbind { interface } => Command::Unbind { interface },
        Action::Stop { interface } => Command::Stop { interface },
        Action::StartAll => Command::StartAll,
        Action::StopAll => Command::StopAll,
        Action::AddVirtual {
            prefix,
            first,
            last,
        } => Command::CreateVirtualRange {
            prefix,
            first,
            last,
        },
        Action::DeleteVirtual { interface } => Command::DeleteVirtual { interface },
    };
    Ok(Control::connect(address)?.request(command)?)
}

impl From<Binding> for PhysicalConfig {
    fn from(binding: Binding) -> Self {
        Self {
            name: binding.interface,
            backend: if binding.simulated {
                BackendKind::Sim
            } else if cfg!(target_os = "linux") {
                BackendKind::SocketCan
            } else {
                BackendKind::GsUsb
            },
            serial: binding.serial,
            port: binding.port,
            channel: binding.channel,
            bitrate: binding.bitrate,
            fd: binding.fd,
            data_bitrate: binding.data_bitrate,
            listen_only: binding.listen_only,
            restart_ms: binding.restart_ms,
            autostart: binding.autostart,
        }
    }
}

fn print_status(status: &BrokerStatus) {
    println!(
        "{:<15} {:<10} {:>8} {:>10} {:>10} {:>7} {:>8}  DEVICE",
        "INTERFACE", "STATE", "BITRATE", "RX", "TX", "ERRORS", "DROPPED"
    );
    for item in &status.interfaces {
        let (bitrate, device) = match &item.physical {
            Some(config) => (
                config.bitrate.to_string(),
                config.serial.clone().or(config.port.clone()),
            ),
            None => ("-".into(), None),
        };
        println!(
            "{:<15} {:<10} {bitrate:>8} {:>10} {:>10} {:>7} {:>8}  {}{}",
            item.name,
            item.state,
            item.stats.rx,
            item.stats.tx,
            item.stats.errors,
            item.stats.dropped,
            device.unwrap_or_default(),
            item.detail
                .as_ref()
                .map(|text| format!(" ({text})"))
                .unwrap_or_default(),
        );
    }
}

fn print_device(device: &DeviceInfo) {
    println!(
        "{} [{:04x}:{:04x}]",
        device.product.as_deref().unwrap_or("GS-USB adapter"),
        device.vendor_id,
        device.product_id
    );
    println!("  serial   {}", device.serial.as_deref().unwrap_or("none"));
    println!("  port     {}", device.port);
    if let Some(name) = &device.kernel_name {
        println!("  kernel   {name}");
    }
    if let Some(driver) = &device.driver {
        println!("  driver   {driver}");
    }
    println!("  bound to {}", device.bound_to.as_deref().unwrap_or("-"));
    if let Some(found) = &device.capabilities {
        println!(
            "  channels {}, clock {} MHz, CAN FD {}",
            found.channels,
            found.clock_hz / 1_000_000,
            if found.fd { "yes" } else { "no" }
        );
    }
    if let Some(problem) = &device.problem {
        println!("  problem  {problem}");
    }
}

fn dump(
    address: SocketAddr,
    interfaces: Vec<String>,
    count: Option<u64>,
) -> Result<(), Box<dyn Error>> {
    let request = OpenData {
        interfaces: interfaces.clone(),
        client: "vcanctl dump".into(),
        ..OpenData::default()
    };
    let (_sender, mut receiver, ids) = Control::connect(address)?.open_data(request)?;
    let mut out = io::stdout().lock();
    let mut left = count.unwrap_or(u64::MAX);
    while left > 0 {
        match receiver.recv(Duration::from_secs(1))? {
            Some(Message::Frame {
                interface, frame, ..
            }) => {
                let name = ids
                    .iter()
                    .position(|id| *id == interface)
                    .map_or("?", |index| &interfaces[index]);
                let written = writeln!(
                    out,
                    "({}.{:06}) {name} {}",
                    frame.timestamp_ns / 1_000_000_000,
                    frame.timestamp_ns / 1_000 % 1_000_000,
                    frame::format(&frame)
                );
                match written {
                    // The reader of a pipe has seen enough.
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                    other => other?,
                }
                left -= 1;
            }
            Some(Message::Dropped { total }) => eprintln!("vcanctl: {total} frames lost so far"),
            Some(Message::TxError { .. }) | None => {}
        }
    }
    Ok(())
}

fn send(address: SocketAddr, interface: String, text: &str) -> Result<(), Box<dyn Error>> {
    const SEQUENCE: u32 = 1;
    let frame: CanFrame = frame::parse(text)?;
    let request = OpenData {
        interfaces: vec![interface.clone()],
        client: "vcanctl send".into(),
        // The echo of our own frame confirms that it was accepted.
        receive_own: true,
        ..OpenData::default()
    };
    let (mut sender, mut receiver, ids) = Control::connect(address)?.open_data(request)?;
    sender.send(ids[0], SEQUENCE, frame)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match receiver.recv(left)? {
            Some(Message::Frame {
                sequence: SEQUENCE, ..
            }) => return Ok(()),
            Some(Message::TxError { reason, .. }) => {
                let cause = match reason {
                    TxErrorReason::NotRunning => "is not running",
                    TxErrorReason::Locked => "is reserved by another client",
                    TxErrorReason::Failed => "did not accept the frame",
                    TxErrorReason::UnknownInterface => "is unknown",
                };
                return Err(format!("{interface} {cause}").into());
            }
            _ => {}
        }
    }
    Err(format!("{interface} did not confirm the frame").into())
}

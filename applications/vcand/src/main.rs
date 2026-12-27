//! Purpose: The per-user broker process.
//! Constraints: The log is appended to, because a second instance that fails to start must not erase the first one's log.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    error::Error,
    fs::{File, OpenOptions},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Mutex,
};

use clap::Parser;
use tokio::net::TcpListener;
use tracing::error;
use tracing_subscriber::EnvFilter;
use vcan_broker::Broker;
use vcan_core::config::{Settings, user_dir};

/// A log larger than this is set aside when the broker starts.
const MAX_LOG: u64 = 5 * 1024 * 1024;

/// CAN broker: owns the CAN interfaces and shares them between programs.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Configuration file [default: config.toml in the user's vcan-rs directory]
    #[arg(long)]
    config: Option<PathBuf>,
    /// Loopback address to serve, instead of the configured one
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Log to a file instead of the console [default file: vcand.log in the user's vcan-rs directory]
    #[arg(long)]
    log_file: Option<Option<PathBuf>>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments = Arguments::parse();
    if let Err(error) = start_log(arguments.log_file.as_ref()) {
        eprintln!("cannot open the log: {error}");
        return ExitCode::FAILURE;
    }
    match run(arguments).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(arguments: Arguments) -> Result<(), Box<dyn Error>> {
    let path = arguments
        .config
        .unwrap_or_else(|| user_dir().join("config.toml"));
    let settings = Settings::load(&path)?;
    let address = arguments.listen.unwrap_or(settings.broker.listen);
    if !address.ip().is_loopback() {
        return Err(format!("{address} is not a loopback address").into());
    }
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}, is a broker running? {error}"))?;
    let queue = settings.broker.queue_capacity;
    let broker = Broker::new(settings, Some(path));
    broker.autostart().await;
    let signalled = broker.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signalled.request_shutdown();
        }
    });
    broker.serve(listener, queue).await?;
    Ok(())
}

fn start_log(file: Option<&Option<PathBuf>>) -> Result<(), Box<dyn Error>> {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,nusb=off"));
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    match file {
        Some(path) => {
            let path = path.clone().unwrap_or_else(|| user_dir().join("vcand.log"));
            let writer = Mutex::new(open_log(&path)?);
            log.with_ansi(false).with_writer(writer).init();
        }
        None => log.with_writer(std::io::stderr).init(),
    }
    Ok(())
}

fn open_log(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::metadata(path).is_ok_and(|data| data.len() > MAX_LOG) {
        // Fails harmlessly while another broker has the file open.
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

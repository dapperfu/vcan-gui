//! Purpose: Start the per-user broker on demand, and stop it.
//! Constraints: The broker must outlive the program that started it, so it gets its own process group and no console.
//! Constraints: On a busy machine a broker at normal priority loses received frames, because the adapter's small buffer overflows. It therefore runs at high priority.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    thread,
    time::{Duration, Instant},
};

use vcan_protocol::control::Command;

use crate::{ClientError, Control};

const STARTUP: Duration = Duration::from_secs(10);
const SHUTDOWN: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(50);

/// Connects to the broker, starting the `vcand` beside this program if none answers.
pub fn ensure_running(address: SocketAddr, config: Option<&Path>) -> Result<Control, ClientError> {
    if let Ok(control) = Control::connect(address) {
        return Ok(control);
    }
    let program = broker_program()?;
    let mut process = Process::new(&program);
    process
        .arg("--listen")
        .arg(address.to_string())
        .arg("--log-file")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(config) = config {
        process.arg("--config").arg(config);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
        process.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | HIGH_PRIORITY_CLASS);
    }
    let mut child = process.spawn()?;
    let deadline = Instant::now() + STARTUP;
    loop {
        if let Ok(control) = Control::connect(address) {
            return Ok(control);
        }
        if let Some(status) = child.try_wait()? {
            let text = format!("{} exited with {status}, see its log", program.display());
            return Err(ClientError::Rejected(text));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        thread::sleep(POLL);
    }
}

fn broker_program() -> io::Result<PathBuf> {
    let name = format!("vcand{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::current_exe()?.with_file_name(name);
    if path.is_file() {
        Ok(path)
    } else {
        let text = format!("{} does not exist", path.display());
        Err(io::Error::new(io::ErrorKind::NotFound, text))
    }
}

/// Stops the broker and waits until it has released its port.
pub fn shutdown(address: SocketAddr) -> Result<(), ClientError> {
    Control::connect(address)?.request::<()>(Command::Shutdown)?;
    let deadline = Instant::now() + SHUTDOWN;
    while Control::connect(address).is_ok() {
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        thread::sleep(POLL);
    }
    Ok(())
}

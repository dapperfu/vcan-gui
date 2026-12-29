//! Purpose: Start the per-user broker and its helpers on demand, and stop the broker.
//! Constraints: They must outlive the program that started them, so they get their own process group and no console.
//! Constraints: On a busy machine a broker at normal priority loses received frames, because the adapter's small buffer overflows. A gateway at normal priority delays each frame. They therefore run at high priority.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    ffi::OsStr,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command as Process, Stdio},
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
    let listen = address.to_string();
    let mut arguments: Vec<&OsStr> = ["--listen", &listen, "--log-file"].map(OsStr::new).into();
    if let Some(config) = config {
        arguments.extend([OsStr::new("--config"), config.as_os_str()]);
    }
    let mut child = spawn_beside("vcand", arguments)?;
    let deadline = Instant::now() + STARTUP;
    loop {
        if let Ok(control) = Control::connect(address) {
            return Ok(control);
        }
        if let Some(status) = child.try_wait()? {
            let text = format!("vcand exited with {status}, see its log");
            return Err(ClientError::Rejected(text));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        thread::sleep(POLL);
    }
}

/// Starts a program from the folder of this one, in the background.
pub fn spawn_beside(
    name: &str,
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> io::Result<Child> {
    let mut process = Process::new(beside(name)?);
    process
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
        process.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | HIGH_PRIORITY_CLASS);
    }
    /*
     * Purpose: Keep the broker alive after the GUI or CLI exits.
     * Rationale: A child in the caller's process group would receive the same hangup.
     * Reference: plans/20261229_182104_linux-socketcan-gui.md
     */
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    process.spawn()
}

fn beside(name: &str) -> io::Result<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::current_exe()?.with_file_name(file);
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

//! Purpose: Plug simulated adapters into this computer with the usbip-win2 command-line program.
//! Rationale: Its driver has no other supported interface.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    env, fs, io,
    path::PathBuf,
    process::{Command, Output},
};

const HOST: &str = "127.0.0.1";
const PROGRAM: &str = "usbip.exe";

/// Whether the usbip-win2 program is installed.
pub fn is_installed() -> bool {
    program().is_ok()
}

/// Finds the program on the search path, then in its default folder.
fn program() -> io::Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let default = env::var_os("ProgramFiles").map(|folder| PathBuf::from(folder).join("USBip"));
    env::split_paths(&path)
        .chain(default)
        .map(|folder| folder.join(PROGRAM))
        .find(|file| fs::metadata(file).is_ok_and(|data| data.is_file()))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "usbip.exe not found. Simulated adapters need the usbip-win2 driver: https://github.com/vadimgrn/usbip-win2",
            )
        })
}

/// Keeps a console from flashing up when the caller is a window.
fn quiet(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn run(port: u16, arguments: &[&str]) -> io::Result<String> {
    let Output {
        status,
        stdout,
        stderr,
    } = quiet(&mut Command::new(program()?))
        .args(["-t", &port.to_string()])
        .args(arguments)
        .output()?;
    let text = String::from_utf8_lossy(&stdout).into_owned();
    if status.success() {
        return Ok(text);
    }
    let detail = String::from_utf8_lossy(&stderr);
    Err(io::Error::other(format!(
        "usbip {}: {} {}",
        arguments[0],
        detail.trim(),
        text.trim()
    )))
}

/// Plugs in the adapter of one interface, unless it is plugged in already. The gateway must be running.
pub fn attach(port: u16, interface: &str) -> io::Result<()> {
    if find(port, interface)?.is_some() {
        return Ok(());
    }
    // Without `--once` the driver would keep trying in the background after a failure.
    run(port, &["attach", "-r", HOST, "-b", interface, "--once"]).map(|_| ())
}

/// Unplugs the adapter of one interface, if it is plugged in.
pub fn detach(port: u16, interface: &str) -> io::Result<()> {
    match find(port, interface)? {
        Some(hub_port) => run(port, &["detach", "-p", &hub_port.to_string()]).map(|_| ()),
        None => Ok(()),
    }
}

fn find(port: u16, interface: &str) -> io::Result<Option<u8>> {
    let list = run(port, &["port"])?;
    Ok(hub_port(&list, port, interface))
}

/// Finds the hub port of an adapter in the output of `usbip port`.
///
/// It is a number because usbip prints `08` but refuses to read it back as
/// anything but octal.
fn hub_port(list: &str, port: u16, interface: &str) -> Option<u8> {
    let url = format!("-> usbip://{HOST}:{port}/{interface}");
    let mut current = None;
    for line in list.lines().map(str::trim) {
        if let Some((number, _)) = line
            .strip_prefix("Port ")
            .and_then(|rest| rest.split_once(':'))
        {
            current = number.parse().ok();
        } else if line == url {
            return current;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Follows the format in usbip-win2's `port.cpp`.
    const LIST: &str = "Imported USB devices\r
====================\r
Port 08: device in use at Full Speed(12Mbps)\r
         Generic : candleLight (1209:2323)\r
           -> usbip://127.0.0.1:3240/vcan10\r
           -> remote bus/dev: 001/011\r
Port 02: device in use at Full Speed(12Mbps)\r
         Generic : candleLight (1209:2323)\r
           -> usbip://127.0.0.1:3240/vcan1\r
           -> remote bus/dev: 001/002\r
";

    #[test]
    fn hub_port_belongs_to_the_exact_interface() {
        assert_eq!(hub_port(LIST, 3240, "vcan1"), Some(2));
        assert_eq!(hub_port(LIST, 3240, "vcan10"), Some(8));
        assert_eq!(hub_port(LIST, 3240, "vcan"), None);
        assert_eq!(hub_port(LIST, 3241, "vcan1"), None);
    }
}

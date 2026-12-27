//! Purpose: Start, inspect and stop a gateway from another program.
//! Rationale: The commands use the socketcand port, because it is the only one that a running gateway always has.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

use clap::Args;
use vcan_client::{ClientError, spawn_beside};

use crate::socketcand::{GREETING, OK};

const TIMEOUT: Duration = Duration::from_secs(2);
const STARTUP: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);
const STATUS_WORDS: [&str; 2] = ["vcan-rs", "gateway"];

/// Where the gateway serves tools.
#[derive(Debug, Clone, Copy, Args)]
pub struct Ports {
    /// Port for GVRET. SavvyCAN always uses 23
    #[arg(long, default_value_t = 23)]
    pub gvret_port: u16,
    /// Port for socketcand
    #[arg(long, default_value_t = 29537)]
    pub socketcand_port: u16,
    /// Port for USB/IP, which carries the simulated gs_usb adapters
    #[arg(long, default_value_t = 3240)]
    pub usbip_port: u16,
}

/// The state of a running gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub broker: SocketAddr,
    pub usbip_port: u16,
    /// Interfaces whose simulated adapter is plugged in.
    pub attached: Vec<String>,
}

impl Status {
    pub fn encode(&self) -> String {
        let [first, second] = STATUS_WORDS;
        let mut text = format!("< {first} {second} {} {} ", self.broker, self.usbip_port);
        for name in &self.attached {
            text.push_str(name);
            text.push(' ');
        }
        text.push('>');
        text
    }

    fn decode(text: &str) -> Option<Self> {
        let text = text.strip_prefix('<')?.strip_suffix('>')?;
        let mut words = text.split_ascii_whitespace();
        for expected in STATUS_WORDS {
            if words.next()? != expected {
                return None;
            }
        }
        Some(Self {
            broker: words.next()?.parse().ok()?,
            usbip_port: words.next()?.parse().ok()?,
            attached: words.map(str::to_owned).collect(),
        })
    }
}

/// Reads one `<...>` answer.
fn answer(stream: &mut TcpStream) -> io::Result<String> {
    // Longer than a status with every interface name.
    const LIMIT: usize = 1 << 16;
    let mut text = Vec::new();
    let mut byte = [0];
    while byte != *b">" {
        stream.read_exact(&mut byte)?;
        text.extend(byte);
        if text.len() > LIMIT {
            return Err(foreign());
        }
    }
    String::from_utf8(text).map_err(|_| foreign())
}

fn foreign() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the port is used by an older gateway or another program. Close it, then try again",
    )
}

/// `None` when nothing listens on the port.
fn request(port: u16, command: &str) -> io::Result<Option<String>> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    // Windows takes 2 s to refuse a loopback connection unless the wait is limited.
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(300)) else {
        return Ok(None);
    };
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    if answer(&mut stream)? != GREETING {
        return Err(foreign());
    }
    stream.write_all(command.as_bytes())?;
    answer(&mut stream).map(Some)
}

/// The state of the gateway, or `None` when none is running.
pub fn status(port: u16) -> io::Result<Option<Status>> {
    match request(port, "< vcan-rs status >")? {
        Some(text) => Status::decode(&text).map(Some).ok_or_else(foreign),
        None => Ok(None),
    }
}

/// Stops the gateway and waits until its port is free. Its simulated adapters are unplugged.
pub fn stop(port: u16) -> io::Result<()> {
    match request(port, "< vcan-rs stop >")? {
        None => return Ok(()),
        Some(text) if text == OK => {}
        Some(_) => return Err(foreign()),
    }
    let deadline = Instant::now() + STARTUP;
    while !matches!(status(port), Ok(None)) {
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        thread::sleep(POLL);
    }
    Ok(())
}

/// Purpose: Start the `vcan-gateway` beside this program, unless one is running for the same broker.
/// Constraints: It outlives the program that started it, so its log goes to a file.
/// Reference: plans/20261226_161353_native-tool-access.md
pub fn start(broker: SocketAddr, ports: Ports) -> Result<Status, ClientError> {
    let own = |status: Status| {
        if status.broker == broker {
            return Ok(status);
        }
        Err(ClientError::Rejected(format!(
            "a gateway is already running for the broker at {}. Stop it first",
            status.broker
        )))
    };
    let port = ports.socketcand_port;
    if let Some(running) = status(port).map_err(rejected)? {
        return own(running);
    }
    let arguments = [
        ("--broker", broker.to_string()),
        ("--gvret-port", ports.gvret_port.to_string()),
        ("--socketcand-port", port.to_string()),
        ("--usbip-port", ports.usbip_port.to_string()),
    ];
    let arguments = arguments
        .iter()
        .flat_map(|(name, value)| [*name, value.as_str()])
        .chain(["--log-file"]);
    let mut child = spawn_beside("vcan-gateway", arguments).map_err(rejected)?;
    let deadline = Instant::now() + STARTUP;
    loop {
        if let Ok(Some(running)) = status(port) {
            return own(running);
        }
        if let Some(code) = child.try_wait()? {
            let text = format!("vcan-gateway exited with {code}, see its log");
            return Err(ClientError::Rejected(text));
        }
        if Instant::now() >= deadline {
            let text = "vcan-gateway did not answer in time, see its log";
            return Err(ClientError::Rejected(text.into()));
        }
        thread::sleep(POLL);
    }
}

/// These failures do not concern the broker, so they must not be reported as such.
fn rejected(error: io::Error) -> ClientError {
    ClientError::Rejected(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_survives_the_wire() {
        for attached in [vec![], vec!["can0".to_owned(), "vcan0".to_owned()]] {
            let status = Status {
                broker: "127.0.0.1:29600".parse().unwrap(),
                usbip_port: 3240,
                attached,
            };
            assert_eq!(Status::decode(&status.encode()), Some(status));
        }
        assert_eq!(Status::decode("< error unsupported command >"), None);
    }
}

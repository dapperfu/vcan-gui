//! Purpose: Accept tools on loopback and connect each one to the broker.
//! Constraints: Only loopback addresses are used, because a connected tool can transmit on a real bus.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use tracing::{debug, info, warn};
use vcan_client::{ClientError, Control, protocol::control::InterfaceInfo};
use vcan_compat::ordered;
use vcan_core::{InterfaceState, host_time_ns};

use crate::{
    control::Status,
    gvret,
    session::{Event, Skipped, check_bitrate, hang_up, join},
    socketcand, usbip,
};

/// How often new interfaces are noticed and servers are announced. SavvyCAN expects an announcement at least every 3 s.
const REFRESH: Duration = Duration::from_secs(2);
/// UDP ports on which SavvyCAN listens for servers.
const GVRET_ANNOUNCE: u16 = 17222;
const SOCKETCAND_ANNOUNCE: u16 = 42000;
/// The content of a GVRET announcement. Receivers use only its source address.
const GVRET_BEACON: [u8; 4] = [0x1C, 0xEF, 0xAC, 0xED];

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub broker: SocketAddr,
    /// SavvyCAN always connects to port 23.
    pub gvret_port: u16,
    pub socketcand_port: u16,
    pub usbip_port: u16,
    pub announce: bool,
}

/// The broker's interfaces in the order tools number them.
pub fn interfaces(broker: SocketAddr) -> Result<Vec<InterfaceInfo>, ClientError> {
    Ok(ordered(Control::connect(broker)?.status()?.interfaces))
}

/// Loopback address that serves a group of [`gvret::BUSES`] interfaces.
pub fn group_address(group: usize) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(Ipv4Addr::LOCALHOST) + group as u32)
}

/// What a connection needs to answer the window.
#[derive(Clone)]
struct Office {
    broker: SocketAddr,
    usbip_port: u16,
    attached: usbip::Attached,
    stop: mpsc::Sender<()>,
}

/// Serves tools until one of them asks the gateway to stop. The caller then ends the process, which closes every connection.
pub fn run(config: Config) -> io::Result<()> {
    let (stop, stopped) = mpsc::channel();
    let attached = usbip::Attached::default();
    let office = Office {
        broker: config.broker,
        usbip_port: config.usbip_port,
        attached: attached.clone(),
        stop,
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, config.socketcand_port));
    let listener = TcpListener::bind(address).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot serve socketcand on {address}: {error}"),
        )
    })?;
    info!(%address, "serving socketcand");
    accept(listener, "socketcand", move |stream| {
        socketcand_client(&office, stream)
    });

    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, config.usbip_port));
    match TcpListener::bind(address) {
        Ok(listener) => {
            info!(%address, "serving gs_usb adapters");
            accept(listener, "usbip", move |stream| {
                usbip::client(config.broker, &attached, stream)
            });
        }
        // Another USB/IP server may run on this computer. The network protocols still work.
        Err(error) => warn!(%address, %error, "cannot serve gs_usb adapters"),
    }

    let mut groups = BTreeSet::new();
    let mut reachable = true;
    loop {
        match interfaces(config.broker) {
            Ok(list) => {
                reachable = true;
                for (group, members) in list.chunks(gvret::BUSES).enumerate() {
                    if groups.insert(group) {
                        serve_group(config, group, members);
                    }
                }
                if config.announce {
                    announce(config, &list);
                }
            }
            Err(error) if reachable => {
                warn!(%error, "waiting for the broker");
                reachable = false;
            }
            Err(_) => {}
        }
        match stopped.recv_timeout(REFRESH) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => {
                info!("stopped on request");
                return Ok(());
            }
        }
    }
}

fn serve_group(config: Config, group: usize, members: &[InterfaceInfo]) {
    let address = SocketAddr::from((group_address(group), config.gvret_port));
    let names: Vec<_> = members.iter().map(|item| item.name.as_str()).collect();
    match TcpListener::bind(address) {
        Ok(listener) => {
            info!(%address, interfaces = ?names, "serving GVRET");
            accept(listener, "gvret", move |stream| {
                gvret_client(config.broker, group, stream)
            });
        }
        // The other groups and protocols still work.
        Err(error) => warn!(%address, %error, "cannot serve GVRET"),
    }
}

/// Runs `serve` on a new thread for each connection.
fn accept(
    listener: TcpListener,
    protocol: &'static str,
    serve: impl Fn(TcpStream) -> io::Result<()> + Send + Sync + 'static,
) {
    let serve = Arc::new(serve);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let serve = serve.clone();
            thread::spawn(move || match serve(stream) {
                // The window connects every second to ask for the state, which must not fill the log.
                Ok(()) => debug!(protocol, "tool disconnected"),
                Err(error) => info!(protocol, %error, "tool connection ended"),
            });
        }
    });
}

/// Tells tools on this computer where the servers are.
fn announce(config: Config, list: &[InterfaceInfo]) {
    let send = |from: Ipv4Addr, port: u16, content: &[u8]| {
        // Nobody may be listening, which is not a fault.
        if let Ok(socket) = UdpSocket::bind((from, 0)) {
            let _ = socket.send_to(content, (Ipv4Addr::LOCALHOST, port));
        }
    };
    for group in 0..list.len().div_ceil(gvret::BUSES) {
        send(group_address(group), GVRET_ANNOUNCE, &GVRET_BEACON);
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, config.socketcand_port));
    let names = list.iter().map(|item| item.name.as_str());
    for beacon in socketcand::beacons(names, address) {
        send(Ipv4Addr::LOCALHOST, SOCKETCAND_ANNOUNCE, beacon.as_bytes());
    }
}

fn other(error: ClientError) -> io::Error {
    match error {
        ClientError::Io(error) => error,
        error => io::Error::other(error),
    }
}

/// Lets the reading and the forwarding thread share one connection without mixing their output.
#[derive(Clone)]
struct Output(Arc<Mutex<TcpStream>>);

impl Output {
    fn new(stream: &TcpStream) -> io::Result<Self> {
        Ok(Self(Arc::new(Mutex::new(stream.try_clone()?))))
    }

    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(bytes)
    }
}

/// Stops the forwarding thread when the tool's connection ends.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn bus_info(item: &InterfaceInfo) -> gvret::BusInfo {
    let physical = item.physical.as_ref();
    gvret::BusInfo {
        // A stopped interface is shown as off. It is not started, because that could put an adapter on a live bus.
        active: item.state == InterfaceState::Active,
        listen_only: physical.is_some_and(|config| config.listen_only),
        // A virtual bus has no bitrate. Tools expect a plausible one.
        bitrate: physical.map_or(500_000, |config| config.bitrate),
        fd: physical.is_none_or(|config| config.fd),
        data_bitrate: physical.map_or(2_000_000, |config| config.data_bitrate),
    }
}

fn gvret_client(broker: SocketAddr, group: usize, mut stream: TcpStream) -> io::Result<()> {
    const TOOL: &str = "GVRET tool";
    stream.set_nodelay(true)?;
    let mut chunk = [0; 4096];
    let mut count = stream.read(&mut chunk)?;
    if !chunk[..count]
        .first()
        .is_some_and(|&first| gvret::is_greeting(first))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a GVRET client",
        ));
    }
    let members = || -> io::Result<Vec<InterfaceInfo>> {
        let list = interfaces(broker).map_err(other)?;
        Ok(list
            .chunks(gvret::BUSES)
            .nth(group)
            .unwrap_or_default()
            .to_vec())
    };
    // Fixed for this connection, so its bus numbers keep their meaning when interfaces are added.
    let names: Vec<String> = members()?.into_iter().map(|item| item.name).collect();
    if names.is_empty() {
        return Err(io::Error::other("no interfaces in this group"));
    }
    let buses = || -> io::Result<Vec<InterfaceInfo>> {
        let list = interfaces(broker).map_err(other)?;
        let find = |name: &String| list.iter().find(|item| item.name == *name).cloned();
        Ok(names.iter().filter_map(find).collect())
    };

    let (mut transmitter, receiver) = join(broker, TOOL, &names, false).map_err(other)?;
    let output = Output::new(&stream)?;
    let stop = StopOnDrop(Arc::default());
    let frames = output.clone();
    let closing = stream.try_clone()?;
    let mut bytes = Vec::new();
    let mut remote = Skipped::new(TOOL, "remote frames");
    receiver.forward(
        stop.0.clone(),
        move |event| {
            let Event::Frame { bus, frame, .. } = event else {
                return Ok(());
            };
            bytes.clear();
            if gvret::encode_frame(&mut bytes, bus as u8, &frame) {
                frames.send(&bytes)?;
            } else {
                remote.note();
            }
            Ok(())
        },
        move || hang_up(&closing),
    );

    let mut decoder = gvret::Decoder::default();
    let mut answer = Vec::new();
    while count > 0 {
        decoder.push(&chunk[..count]);
        while let Some(request) = decoder.next_request() {
            answer.clear();
            match request {
                gvret::Request::Frame { bus, frame } => {
                    transmitter.send(bus, frame)?;
                }
                gvret::Request::InvalidFrame => debug!("tool sent an invalid frame"),
                gvret::Request::Setup { first, bitrates } => {
                    let list = buses()?;
                    for (item, wanted) in list.iter().skip(first).zip(bitrates) {
                        if let Some(wanted) = wanted {
                            check_bitrate(TOOL, item, wanted);
                        }
                    }
                }
                request => {
                    let list: Vec<_> = buses()?.iter().map(bus_info).collect();
                    gvret::encode_reply(&mut answer, &request, &list, host_time_ns());
                    output.send(&answer)?;
                }
            }
        }
        count = stream.read(&mut chunk)?;
    }
    Ok(())
}

fn socketcand_client(office: &Office, mut stream: TcpStream) -> io::Result<()> {
    const TOOL: &str = "socketcand tool";
    stream.set_nodelay(true)?;
    let output = Output::new(&stream)?;
    output.send(socketcand::GREETING.as_bytes())?;
    let mut decoder = socketcand::Decoder::default();
    let mut transmitter = None;
    let raw = Arc::new(AtomicBool::new(false));
    let stop = StopOnDrop(Arc::default());
    let mut chunk = [0; 4096];
    loop {
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Ok(());
        }
        decoder.push(&chunk[..count]);
        loop {
            let request = decoder.next_request().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "not a socketcand client")
            })?;
            let Some(request) = request else { break };
            match request {
                socketcand::Request::Open(name) if transmitter.is_none() => {
                    let joined = join(office.broker, TOOL, std::slice::from_ref(&name), false);
                    let (sender, receiver) = match joined {
                        Ok(pair) => pair,
                        Err(error) => {
                            output.send(b"< error could not open bus >")?;
                            return Err(other(error));
                        }
                    };
                    transmitter = Some(sender);
                    let (frames, raw) = (output.clone(), raw.clone());
                    let closing = stream.try_clone()?;
                    let mut text = String::new();
                    let mut remote = Skipped::new(TOOL, "remote frames");
                    receiver.forward(
                        stop.0.clone(),
                        move |event| {
                            let Event::Frame { frame, .. } = event else {
                                return Ok(());
                            };
                            text.clear();
                            if !raw.load(Ordering::Acquire) {
                                return Ok(());
                            }
                            if socketcand::encode_frame(&mut text, &frame) {
                                frames.send(text.as_bytes())?;
                            } else {
                                remote.note();
                            }
                            Ok(())
                        },
                        move || hang_up(&closing),
                    );
                    output.send(socketcand::OK.as_bytes())?;
                }
                socketcand::Request::RawMode if transmitter.is_some() => {
                    // The tool must see the confirmation before the first frame.
                    output.send(socketcand::OK.as_bytes())?;
                    raw.store(true, Ordering::Release);
                }
                socketcand::Request::BroadcastMode if transmitter.is_some() => {
                    raw.store(false, Ordering::Release);
                    output.send(socketcand::OK.as_bytes())?;
                }
                socketcand::Request::Echo => output.send(socketcand::ECHO.as_bytes())?,
                socketcand::Request::GatewayStatus => {
                    let status = Status {
                        broker: office.broker,
                        usbip_port: office.usbip_port,
                        attached: office.attached.names(),
                    };
                    output.send(status.encode().as_bytes())?;
                }
                socketcand::Request::GatewayStop => {
                    output.send(socketcand::OK.as_bytes())?;
                    // Fails only when the gateway is stopping already.
                    let _ = office.stop.send(());
                    return Ok(());
                }
                socketcand::Request::Send(frame) => match &mut transmitter {
                    Some(transmitter) => {
                        transmitter.send(0, frame)?;
                    }
                    None => output.send(b"< error no bus open >")?,
                },
                request => {
                    debug!(?request, "unsupported command");
                    output.send(b"< error unsupported command >")?;
                }
            }
        }
    }
}

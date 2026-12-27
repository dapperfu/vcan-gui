//! Purpose: Do all broker and file work away from the drawing thread.
//! Rationale: Starting an adapter or scanning USB can take seconds. Status polling has its own thread, so counters stay live meanwhile.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use eframe::egui;
use vcan_client::{ClientError, Control, ensure_running, shutdown};
use vcan_core::device::DeviceInfo;
use vcan_diagnostics::{LoopbackConfig, Progress, Report};
use vcan_gateway::{
    attach,
    control::{self, Ports, Status},
};
use vcan_protocol::control::{BrokerStatus, Command};

use crate::{target::Target, view::Action};

const POLL: Duration = Duration::from_millis(200);
const GATEWAY_POLL: Duration = Duration::from_secs(1);
const MESSAGES: usize = 200;

/// Everything the window shows, copied once per redraw.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// `None` while no broker answers.
    pub broker: Option<BrokerStatus>,
    /// `None` until the first scan.
    pub devices: Option<Vec<DeviceInfo>>,
    /// What the worker is doing now.
    pub busy: Option<String>,
    /// Newest last.
    pub messages: Vec<Note>,
    pub loopback: Loopback,
    pub target: Target,
    pub gateway: Gateway,
    /// Where the gateway serves socketcand.
    pub socketcand_port: u16,
    /// Whether the driver for simulated adapters is installed.
    pub adapter_driver: bool,
}

#[derive(Debug, Clone, Default)]
pub enum Gateway {
    #[default]
    Stopped,
    Running(Status),
    /// Its port answers, but not like a gateway that this program can control.
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub text: String,
    pub failed: bool,
}

#[derive(Debug, Clone, Default)]
pub enum Loopback {
    #[default]
    Idle,
    Running(Progress),
    Finished(Arc<Report>),
    Failed(String),
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    cancel: AtomicBool,
    ports: Ports,
    context: egui::Context,
}

impl Shared {
    fn target(&self) -> Target {
        self.lock().target.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Snapshot> {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut Snapshot)) {
        change(&mut self.lock());
        self.context.request_repaint();
    }

    fn note(&self, text: String, failed: bool) {
        self.update(|snapshot| {
            snapshot.messages.push(Note { text, failed });
            let extra = snapshot.messages.len().saturating_sub(MESSAGES);
            snapshot.messages.drain(..extra);
        });
    }
}

pub struct Worker {
    shared: Arc<Shared>,
    jobs: mpsc::Sender<Action>,
}

impl Worker {
    pub fn new(target: Target, ports: Ports, context: egui::Context) -> Self {
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(Snapshot {
                target,
                socketcand_port: ports.socketcand_port,
                ..Snapshot::default()
            }),
            cancel: AtomicBool::new(false),
            ports,
            context,
        });
        let (jobs, queue) = mpsc::channel();
        let poller = Arc::clone(&shared);
        thread::spawn(move || poll(&poller));
        let poller = Arc::clone(&shared);
        thread::spawn(move || {
            loop {
                look_at_gateway(&poller);
                thread::sleep(GATEWAY_POLL);
            }
        });
        let worker = Arc::clone(&shared);
        thread::spawn(move || {
            for action in queue {
                work(&worker, action);
            }
        });
        Self { shared, jobs }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().clone()
    }

    /// Shows a problem that no action caused.
    pub fn report(&self, problem: String) {
        self.shared.note(problem, true);
    }

    pub fn perform(&self, action: Action) {
        let shared = Arc::clone(&self.shared);
        match action {
            Action::CancelLoopback => shared.cancel.store(true, Ordering::Relaxed),
            Action::RunLoopback(config) => {
                shared.cancel.store(false, Ordering::Relaxed);
                shared.update(|s| s.loopback = Loopback::Running(Progress::default()));
                thread::spawn(move || run_loopback(&shared, &config));
            }
            Action::Copy(text) => {
                shared.context.copy_text(text.clone());
                shared.note(Action::Copy(text).label(), false);
            }
            Action::Export(report) => {
                thread::spawn(move || export(&shared, &report));
            }
            Action::ChooseConfig => {
                let jobs = self.jobs.clone();
                thread::spawn(move || {
                    let chosen = rfd::FileDialog::new()
                        .set_title("Open broker configuration")
                        .add_filter("Configuration", &["toml"])
                        .pick_file();
                    if let Some(path) = chosen {
                        let _ = jobs.send(Action::OpenConfig(Some(path)));
                    }
                });
            }
            // The queue closes only when the program ends.
            other => drop(self.jobs.send(other)),
        }
    }
}

fn poll(shared: &Shared) {
    let mut control = None;
    let mut address = shared.target().address;
    loop {
        let wanted = shared.target().address;
        if wanted != address {
            address = wanted;
            control = None;
        }
        if control.is_none() {
            control = Control::connect(address).ok();
        }
        let status = control.as_mut().and_then(|open| open.status().ok());
        if status.is_none() {
            control = None;
        }
        shared.update(|snapshot| {
            // The target can change while this thread waits for an answer.
            if snapshot.target.address == address {
                snapshot.broker = status;
            }
        });
        thread::sleep(POLL);
    }
}

fn look_at_gateway(shared: &Shared) {
    let gateway = match control::status(shared.ports.socketcand_port) {
        Ok(Some(status)) => Gateway::Running(status),
        Ok(None) => Gateway::Stopped,
        Err(error) => Gateway::Unknown(error.to_string()),
    };
    let adapter_driver = attach::is_installed();
    shared.update(|snapshot| {
        snapshot.gateway = gateway;
        snapshot.adapter_driver = adapter_driver;
    });
}

fn work(shared: &Shared, action: Action) {
    let label = action.label();
    shared.update(|snapshot| snapshot.busy = Some(label.clone()));
    let outcome = execute(shared, &action);
    shared.update(|snapshot| snapshot.busy = None);
    match outcome {
        Ok(()) => {
            shared.note(label, false);
            if let Some(next) = follow_up(&action) {
                work(shared, next);
            }
        }
        Err(error) => shared.note(format!("{label}: {error}"), true),
    }
}

/// Purpose: Offer every interface over socketcand as soon as the broker runs.
/// Rationale: Interfaces are opened by name, so one running gateway also serves those added later.
/// Constraints: A restart is left out, because the gateway survives it and the user may have stopped the gateway.
/// Reference: plans/20261226_161353_native-tool-access.md
fn follow_up(action: &Action) -> Option<Action> {
    match action {
        Action::StartBroker | Action::OpenConfig(_) => Some(Action::StartGateway),
        _ => None,
    }
}

/// Changes the simulated adapters. One failure does not keep the others from being tried.
fn adapters(
    shared: &Shared,
    names: &[String],
    change: impl Fn(u16, &str) -> std::io::Result<()>,
) -> Result<(), ClientError> {
    // The gateway may have been started with other ports than this program uses.
    let port = match control::status(shared.ports.socketcand_port) {
        Ok(Some(status)) => status.usbip_port,
        _ => return Err(ClientError::Rejected("the gateway is not running".into())),
    };
    let failures: Vec<String> = names
        .iter()
        .filter_map(|name| {
            let error = change(port, name).err()?;
            Some(format!("{name}: {error}"))
        })
        .collect();
    look_at_gateway(shared);
    if failures.is_empty() {
        return Ok(());
    }
    Err(ClientError::Rejected(failures.join("; ")))
}

fn execute(shared: &Shared, action: &Action) -> Result<(), ClientError> {
    let Target { address, config } = shared.target();
    match action {
        Action::StartBroker => {
            ensure_running(address, config.as_deref())?;
        }
        Action::StopBroker => shutdown(address)?,
        Action::RestartBroker => {
            shutdown(address)?;
            ensure_running(address, config.as_deref())?;
        }
        Action::OpenConfig(config) => {
            let target = Target::open(config.clone()).map_err(ClientError::Rejected)?;
            shared.update(|snapshot| {
                snapshot.target = target.clone();
                snapshot.broker = None;
                snapshot.devices = None;
            });
            if let Err(error) = target.remember() {
                shared.note(format!("Cannot remember the configuration: {error}"), true);
            }
            ensure_running(target.address, target.config.as_deref())?;
            scan(shared)?;
        }
        Action::StartGateway => {
            control::start(address, shared.ports)?;
            look_at_gateway(shared);
        }
        Action::StopGateway => {
            control::stop(shared.ports.socketcand_port)
                .map_err(|error| ClientError::Rejected(error.to_string()))?;
            look_at_gateway(shared);
        }
        Action::Attach(names) => adapters(shared, names, attach::attach)?,
        Action::Detach(names) => adapters(shared, names, attach::detach)?,
        Action::Scan => scan(shared)?,
        Action::Send(command) => {
            let _: serde_json::Value = Control::connect(address)?.request(command.clone())?;
            // The device list shows which interface each adapter is bound to.
            if matches!(command, Command::Bind { .. } | Command::Unbind { .. }) {
                scan(shared)?;
            }
        }
        // Handled in `perform`, because they must not hold up the queue.
        Action::RunLoopback(_)
        | Action::CancelLoopback
        | Action::Copy(_)
        | Action::Export(_)
        | Action::ChooseConfig => {}
    }
    Ok(())
}

fn scan(shared: &Shared) -> Result<(), ClientError> {
    let devices = Control::connect(shared.target().address)?.request(Command::Scan)?;
    shared.update(|snapshot| snapshot.devices = Some(devices));
    Ok(())
}

fn run_loopback(shared: &Shared, config: &LoopbackConfig) {
    let outcome = vcan_diagnostics::run(
        shared.target().address,
        config,
        &shared.cancel,
        |progress| {
            shared.update(|snapshot| snapshot.loopback = Loopback::Running(progress));
        },
    );
    let (text, failed, loopback) = match outcome {
        Ok(report) => {
            let verdict = if report.passed { "passed" } else { "failed" };
            let text = format!("Loopback test {verdict}");
            (text, !report.passed, Loopback::Finished(Arc::new(report)))
        }
        Err(error) => {
            let text = format!("Loopback test could not run: {error}");
            (text, true, Loopback::Failed(error.to_string()))
        }
    };
    shared.update(|snapshot| snapshot.loopback = loopback);
    shared.note(text, failed);
}

fn export(shared: &Shared, report: &Report) {
    let chosen = rfd::FileDialog::new()
        .set_title("Export loopback report")
        .set_file_name("loopback.json")
        .add_filter("JSON", &["json"])
        .add_filter("CSV", &["csv"])
        .add_filter("JUnit XML", &["xml"])
        .save_file();
    let Some(path) = chosen else { return };
    match report.save(&path) {
        Ok(()) => shared.note(format!("Saved {}", path.display()), false),
        Err(error) => shared.note(format!("Cannot save {}: {error}", path.display()), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateway_starts_with_the_broker_but_not_after_it_was_stopped() {
        for action in [Action::StartBroker, Action::OpenConfig(None)] {
            assert!(matches!(follow_up(&action), Some(Action::StartGateway)));
        }
        for action in [
            Action::StartGateway,
            Action::StopGateway,
            Action::RestartBroker,
        ] {
            assert!(follow_up(&action).is_none());
        }
    }
}

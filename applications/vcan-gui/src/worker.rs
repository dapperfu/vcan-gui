//! Purpose: Do all broker and file work away from the drawing thread.
//! Rationale: Starting an adapter or scanning USB can take seconds. Status polling has its own thread, so counters stay live meanwhile.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    net::SocketAddr,
    path::PathBuf,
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
use vcan_protocol::control::{BrokerStatus, Command};

use crate::view::Action;

const POLL: Duration = Duration::from_millis(200);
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
    address: SocketAddr,
    config: Option<PathBuf>,
    context: egui::Context,
}

impl Shared {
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
    pub fn new(address: SocketAddr, config: Option<PathBuf>, context: egui::Context) -> Self {
        let shared = Arc::new(Shared {
            snapshot: Mutex::default(),
            cancel: AtomicBool::new(false),
            address,
            config,
            context,
        });
        let (jobs, queue) = mpsc::channel();
        let poller = Arc::clone(&shared);
        thread::spawn(move || poll(&poller));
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

    pub fn perform(&self, action: Action) {
        let shared = Arc::clone(&self.shared);
        match action {
            Action::CancelLoopback => shared.cancel.store(true, Ordering::Relaxed),
            Action::RunLoopback(config) => {
                shared.cancel.store(false, Ordering::Relaxed);
                shared.update(|s| s.loopback = Loopback::Running(Progress::default()));
                thread::spawn(move || run_loopback(&shared, &config));
            }
            Action::Export(report) => {
                thread::spawn(move || export(&shared, &report));
            }
            // The queue closes only when the program ends.
            other => drop(self.jobs.send(other)),
        }
    }
}

fn poll(shared: &Shared) {
    let mut control = None;
    loop {
        if control.is_none() {
            control = Control::connect(shared.address).ok();
        }
        let status = control.as_mut().and_then(|open| open.status().ok());
        if status.is_none() {
            control = None;
        }
        shared.update(|snapshot| snapshot.broker = status);
        thread::sleep(POLL);
    }
}

fn work(shared: &Shared, action: Action) {
    let label = action.label();
    shared.update(|snapshot| snapshot.busy = Some(label.clone()));
    let outcome = execute(shared, &action);
    shared.update(|snapshot| snapshot.busy = None);
    match outcome {
        Ok(()) => shared.note(label, false),
        Err(error) => shared.note(format!("{label}: {error}"), true),
    }
}

fn execute(shared: &Shared, action: &Action) -> Result<(), ClientError> {
    match action {
        Action::StartBroker => {
            ensure_running(shared.address, shared.config.as_deref())?;
        }
        Action::StopBroker => shutdown(shared.address)?,
        Action::RestartBroker => {
            shutdown(shared.address)?;
            ensure_running(shared.address, shared.config.as_deref())?;
        }
        Action::Scan => scan(shared)?,
        Action::Send(command) => {
            let _: serde_json::Value =
                Control::connect(shared.address)?.request(command.clone())?;
            // The device list shows which interface each adapter is bound to.
            if matches!(command, Command::Bind { .. } | Command::Unbind { .. }) {
                scan(shared)?;
            }
        }
        // Handled in `perform`, because they must not hold up the queue.
        Action::RunLoopback(_) | Action::CancelLoopback | Action::Export(_) => {}
    }
    Ok(())
}

fn scan(shared: &Shared) -> Result<(), ClientError> {
    let devices = Control::connect(shared.address)?.request(Command::Scan)?;
    shared.update(|snapshot| snapshot.devices = Some(devices));
    Ok(())
}

fn run_loopback(shared: &Shared, config: &LoopbackConfig) {
    let outcome = vcan_diagnostics::run(shared.address, config, &shared.cancel, |progress| {
        shared.update(|snapshot| snapshot.loopback = Loopback::Running(progress));
    });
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

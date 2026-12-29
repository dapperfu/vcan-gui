//! Purpose: Draw the window and turn clicks into actions.
//! Rationale: Drawing does no I/O, so it never blocks and can be tested without a broker or a screen.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use eframe::egui::{
    self, Align, Button, Color32, ComboBox, DragValue, Grid, Layout, ProgressBar, RichText,
    ScrollArea, TextEdit, ThemePreference, Ui,
};
use vcan_core::{InterfaceState, config::PhysicalConfig, device::DeviceInfo};
use vcan_diagnostics::{DirectionReport, HISTOGRAM_BOUNDS_US, LoopbackConfig, Progress, Report};
use vcan_gateway::socketcand;
use vcan_protocol::control::{BrokerStatus, Command, InterfaceInfo};

use crate::worker::{Gateway, Loopback, Snapshot};

const GREEN: Color32 = Color32::from_rgb(0x2E, 0x9E, 0x4F);
const AMBER: Color32 = Color32::from_rgb(0xC9, 0x82, 0x0A);
const RED: Color32 = Color32::from_rgb(0xD0, 0x3B, 0x3B);
const BITRATES: [u32; 9] = [
    10_000, 20_000, 50_000, 100_000, 125_000, 250_000, 500_000, 800_000, 1_000_000,
];

/// Something the user asked for.
#[derive(Debug, Clone)]
pub enum Action {
    StartBroker,
    StopBroker,
    RestartBroker,
    Scan,
    Send(Command),
    RunLoopback(LoopbackConfig),
    CancelLoopback,
    Export(Arc<Report>),
    /// Asks for a file, then opens it.
    ChooseConfig,
    /// `None` is the default file.
    OpenConfig(Option<PathBuf>),
    StartGateway,
    StopGateway,
    /// Plug in the simulated adapters of these interfaces.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Attach(Vec<String>),
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Detach(Vec<String>),
    /// Put this text on the clipboard.
    Copy(String),
}

impl Action {
    /// Wording for the status line and the log.
    pub fn label(&self) -> String {
        match self {
            Self::StartBroker => "Start broker".into(),
            Self::StopBroker => "Stop broker".into(),
            Self::RestartBroker => "Restart broker".into(),
            Self::Scan => scan_label().into(),
            Self::RunLoopback(_) => "Run loopback test".into(),
            Self::CancelLoopback => "Cancel loopback test".into(),
            Self::Export(_) => "Export report".into(),
            Self::ChooseConfig => "Choose configuration".into(),
            Self::OpenConfig(Some(path)) => format!("Open {}", path.display()),
            Self::OpenConfig(None) => "Use the default configuration".into(),
            Self::StartGateway => "Start gateway".into(),
            Self::StopGateway => "Stop gateway".into(),
            Self::Attach(names) => format!("Attach {}", names.join(", ")),
            Self::Detach(names) => format!("Detach {}", names.join(", ")),
            Self::Copy(text) => format!("Copy {text}"),
            Self::Send(command) => match command {
                Command::Bind { config } => format!("Bind {}", config.name),
                Command::Unbind { interface } => format!("Unbind {interface}"),
                Command::Start { interface, .. } => format!("Start {interface}"),
                Command::Stop { interface } => format!("Stop {interface}"),
                Command::StartAll => "Start all interfaces".into(),
                Command::StopAll => "Stop all interfaces".into(),
                Command::CreateVirtualRange {
                    prefix,
                    first,
                    last,
                } if first == last => format!("Add {prefix}{first}"),
                Command::CreateVirtualRange {
                    prefix,
                    first,
                    last,
                } => format!("Add {prefix}{first} to {prefix}{last}"),
                Command::DeleteVirtual { interface } => format!("Delete {interface}"),
                other => format!("{other:?}"),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Dashboard,
    Devices,
    Tools,
    Loopback,
    Log,
}

/// Choices the user has made in the window but not yet sent.
#[derive(Default)]
pub struct View {
    tab: Tab,
    binding: Option<Binding>,
    adding: Option<Range>,
    loopback: LoopbackForm,
}

struct Binding {
    config: PhysicalConfig,
    device: DeviceInfo,
}

struct Range {
    prefix: String,
    first: u32,
    last: u32,
}

struct LoopbackForm {
    config: LoopbackConfig,
    id_a: String,
    id_b: String,
}

impl Default for LoopbackForm {
    fn default() -> Self {
        let config = LoopbackConfig::default();
        Self {
            id_a: format!("{:X}", config.id_a),
            id_b: format!("{:X}", config.id_b),
            config,
        }
    }
}

impl LoopbackForm {
    /// The configuration to run, or what is wrong with the form.
    fn checked(&self) -> Result<LoopbackConfig, &'static str> {
        let id = |text: &str| u32::from_str_radix(text.trim().trim_start_matches("0x"), 16);
        let (Ok(id_a), Ok(id_b)) = (id(&self.id_a), id(&self.id_b)) else {
            return Err("Test IDs must be hexadecimal numbers.");
        };
        if self.config.interface_a == self.config.interface_b {
            return Err("Choose two different interfaces.");
        }
        Ok(LoopbackConfig {
            id_a,
            id_b,
            ..self.config.clone()
        })
    }
}

impl View {
    pub fn show(&mut self, ui: &mut Ui, snapshot: &Snapshot) -> Vec<Action> {
        let mut actions = Vec::new();
        egui::Panel::top("broker").show(ui, |ui| {
            ui.add_space(6.0);
            broker_bar(ui, snapshot, &mut actions);
            ui.add_space(4.0);
            config_bar(ui, snapshot, &mut actions);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for (tab, name) in [
                    (Tab::Dashboard, "Dashboard"),
                    (Tab::Devices, devices_tab()),
                    (Tab::Tools, "CAN tools"),
                    (Tab::Loopback, "Loopback test"),
                    (Tab::Log, "Log"),
                ] {
                    ui.selectable_value(&mut self.tab, tab, name);
                }
            });
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(3.0);
            status_line(ui, snapshot);
            ui.add_space(3.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ScrollArea::both()
                .auto_shrink(false)
                .show(ui, |ui| match self.tab {
                    Tab::Log => log(ui, snapshot),
                    // The gateway can outlive the broker, and must then still be stoppable.
                    Tab::Tools => tools(ui, snapshot, &mut actions),
                    _ if snapshot.broker.is_none() => {
                        ui.label("The broker is not running. Start it to see the interfaces.");
                    }
                    Tab::Dashboard => self.dashboard(ui, snapshot, &mut actions),
                    Tab::Devices => self.devices(ui, snapshot, &mut actions),
                    Tab::Loopback => self.loopback(ui, snapshot, &mut actions),
                });
        });
        self.bind_window(ui, &mut actions);
        self.add_window(ui, &mut actions);
        actions
    }

    fn dashboard(&mut self, ui: &mut Ui, snapshot: &Snapshot, actions: &mut Vec<Action>) {
        let Some(broker) = &snapshot.broker else {
            return;
        };
        ui.horizontal(|ui| {
            if ui.button("Start all").clicked() {
                actions.push(Action::Send(Command::StartAll));
            }
            if ui.button("Stop all").clicked() {
                actions.push(Action::Send(Command::StopAll));
            }
            if ui.button("Add virtual interface…").clicked() {
                let next = next_free(broker, "vcan");
                self.adding = Some(Range {
                    prefix: "vcan".into(),
                    first: next,
                    last: next,
                });
            }
        });
        let (physical, virtual_): (Vec<_>, Vec<_>) = broker
            .interfaces
            .iter()
            .partition(|item| item.physical.is_some());

        let server = socketcand_server(snapshot);
        ui.add_space(8.0);
        ui.heading("Physical interfaces");
        if physical.is_empty() {
            ui.horizontal(|ui| {
                ui.label("No adapter is bound to an interface name yet.");
                if ui.button(show_devices_label()).clicked() {
                    self.tab = Tab::Devices;
                }
            });
        } else {
            interface_table(ui, "physical", &physical, server, actions);
        }
        ui.add_space(12.0);
        ui.heading("Virtual interfaces");
        if virtual_.is_empty() {
            ui.label("None.");
        } else {
            interface_table(ui, "virtual", &virtual_, server, actions);
        }
    }

    fn devices(&mut self, ui: &mut Ui, snapshot: &Snapshot, actions: &mut Vec<Action>) {
        if ui.button(scan_label()).clicked() {
            actions.push(Action::Scan);
        }
        ui.add_space(8.0);
        let devices = match &snapshot.devices {
            None => return,
            Some(devices) if devices.is_empty() => {
                ui.label(no_adapter_label());
                return;
            }
            Some(devices) => devices,
        };
        table(ui, "devices").show(ui, |ui| {
            header(ui, device_columns());
            for device in devices {
                ui.label(device.product.as_deref().unwrap_or("GS-USB adapter"));
                ui.monospace(device.serial.as_deref().unwrap_or("none"));
                ui.label(device.bound_to.as_deref().unwrap_or("not bound"));
                match &device.bound_to {
                    Some(name) => {
                        if ui.button("Unbind").clicked() {
                            actions.push(Action::Send(Command::Unbind {
                                interface: name.clone(),
                            }));
                        }
                    }
                    None => {
                        if ui.button("Bind…").clicked() {
                            self.binding = Some(Binding::new(device, snapshot, devices));
                        }
                    }
                }
                match (&device.problem, capabilities(device)) {
                    (Some(problem), _) => ui.colored_label(RED, problem),
                    (None, Some(text)) => ui.label(text),
                    (None, None) => ui.weak("in use"),
                };
                ui.monospace(format!(
                    "{:04X}:{:04X}",
                    device.vendor_id, device.product_id
                ));
                ui.monospace(&device.port);
                #[cfg(target_os = "linux")]
                {
                    ui.monospace(device.kernel_name.as_deref().unwrap_or("-"));
                    ui.label(device.driver.as_deref().unwrap_or("-"));
                }
                ui.end_row();
            }
        });
    }

    fn bind_window(&mut self, ui: &Ui, actions: &mut Vec<Action>) {
        let Some(binding) = &mut self.binding else {
            return;
        };
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("bind")).show(ui.ctx(), |ui| {
            ui.set_width(380.0);
            ui.heading("Bind adapter");
            ui.label("Binding only assigns a name. Start the interface afterwards.");
            ui.add_space(8.0);
            binding.form(ui);
            ui.add_space(8.0);
            let problem = binding.config.validate().err();
            if let Some(problem) = &problem {
                ui.colored_label(RED, problem.to_string());
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(problem.is_none(), Button::new("Bind"))
                    .clicked()
                {
                    actions.push(Action::Send(Command::Bind {
                        config: binding.config.clone(),
                    }));
                    done = true;
                }
                done |= ui.button("Cancel").clicked();
            });
        });
        if done || modal.should_close() {
            self.binding = None;
        }
    }

    fn add_window(&mut self, ui: &Ui, actions: &mut Vec<Action>) {
        let Some(range) = &mut self.adding else {
            return;
        };
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("add")).show(ui.ctx(), |ui| {
            ui.set_width(300.0);
            ui.heading("Add virtual interfaces");
            ui.add_space(8.0);
            Grid::new("add form").num_columns(2).show(ui, |ui| {
                field(ui, "Prefix", |ui| {
                    ui.add(TextEdit::singleline(&mut range.prefix).desired_width(120.0))
                });
                ui.end_row();
                field(ui, "First number", |ui| {
                    ui.add(DragValue::new(&mut range.first))
                });
                ui.end_row();
                range.last = range.last.max(range.first);
                field(ui, "Last number", |ui| {
                    ui.add(DragValue::new(&mut range.last).range(range.first..=u32::MAX))
                });
                ui.end_row();
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Add").clicked() {
                    actions.push(Action::Send(Command::CreateVirtualRange {
                        prefix: range.prefix.clone(),
                        first: range.first,
                        last: range.last,
                    }));
                    done = true;
                }
                done |= ui.button("Cancel").clicked();
            });
        });
        if done || modal.should_close() {
            self.adding = None;
        }
    }

    fn loopback(&mut self, ui: &mut Ui, snapshot: &Snapshot, actions: &mut Vec<Action>) {
        let physical: Vec<&str> = snapshot
            .broker
            .iter()
            .flat_map(|broker| &broker.interfaces)
            .filter(|item| item.physical.is_some())
            .map(|item| item.name.as_str())
            .collect();
        let running = matches!(snapshot.loopback, Loopback::Running(_));
        ui.label(
            "Sends numbered, checksummed frames from each adapter to the other. Both must be \
             running and wired to the same bus.",
        );
        ui.colored_label(
            AMBER,
            "This transmits on the real bus. Use it only where both test IDs are free.",
        );
        ui.add_space(8.0);
        let form = &mut self.loopback;
        ui.add_enabled_ui(!running, |ui| form.show(ui, &physical));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if running {
                if ui.button("Cancel test").clicked() {
                    actions.push(Action::CancelLoopback);
                }
                return;
            }
            let checked = self.loopback.checked();
            if ui
                .add_enabled(checked.is_ok(), Button::new("Run test"))
                .clicked()
                && let Ok(config) = checked.clone()
            {
                actions.push(Action::RunLoopback(config));
            }
            if let Err(problem) = checked {
                ui.colored_label(RED, problem);
            }
        });
        ui.add_space(8.0);
        match &snapshot.loopback {
            Loopback::Idle => {}
            Loopback::Running(progress) => show_progress(ui, progress),
            Loopback::Failed(error) => {
                ui.colored_label(RED, format!("The test could not run: {error}"));
            }
            Loopback::Finished(report) => {
                show_report(ui, report);
                ui.add_space(8.0);
                if ui.button("Export report…").clicked() {
                    actions.push(Action::Export(Arc::clone(report)));
                }
            }
        }
    }
}

impl Binding {
    fn new(device: &DeviceInfo, snapshot: &Snapshot, devices: &[DeviceInfo]) -> Self {
        let next = snapshot
            .broker
            .as_ref()
            .map_or(0, |broker| next_free(broker, "can"));
        let mut config = PhysicalConfig::new(format!("can{next}"));
        #[cfg(target_os = "linux")]
        {
            config.backend = vcan_core::config::BackendKind::SocketCan;
        }
        config.serial.clone_from(&device.serial);
        // The port path is needed only when the serial number does not tell adapters apart.
        let twins = devices.iter().filter(|other| other.serial == device.serial);
        if device.serial.is_none() || twins.count() > 1 {
            config.port = Some(device.port.clone());
        }
        config.autostart = true;
        Self {
            config,
            device: device.clone(),
        }
    }

    fn form(&mut self, ui: &mut Ui) {
        let able = self.device.capabilities.clone().unwrap_or_default();
        let config = &mut self.config;
        Grid::new("bind form").num_columns(2).show(ui, |ui| {
            ui.label("Adapter");
            ui.label(self.device.product.as_deref().unwrap_or("GS-USB adapter"));
            ui.end_row();
            ui.label("Serial");
            ui.monospace(self.device.serial.as_deref().unwrap_or("none"));
            ui.end_row();
            field(ui, "Interface name", |ui| {
                ui.add(TextEdit::singleline(&mut config.name).desired_width(120.0))
            });
            ui.end_row();
            if able.channels > 1 {
                field(ui, "Channel", |ui| {
                    ui.add(DragValue::new(&mut config.channel).range(0..=able.channels - 1))
                });
                ui.end_row();
            }
            field(ui, "Bitrate", |ui| {
                bitrate(ui, "bitrate", &mut config.bitrate, &BITRATES)
            });
            ui.end_row();
            if able.fd {
                field(ui, "CAN FD", |ui| ui.checkbox(&mut config.fd, ""));
                ui.end_row();
                if config.fd {
                    let rates = [1_000_000, 2_000_000, 4_000_000, 5_000_000, 8_000_000];
                    field(ui, "Data bitrate", |ui| {
                        bitrate(ui, "data bitrate", &mut config.data_bitrate, &rates)
                    });
                    ui.end_row();
                }
            }
            if able.listen_only {
                ui.label("Listen only");
                ui.checkbox(&mut config.listen_only, "never transmits or acknowledges");
                ui.end_row();
            }
            field(ui, "Restart after bus-off", |ui| {
                ui.add(DragValue::new(&mut config.restart_ms).suffix(" ms"))
                    .on_hover_text("0 stays off until you restart the interface")
            });
            ui.end_row();
            field(ui, "Start with the broker", |ui| {
                ui.checkbox(&mut config.autostart, "")
            });
            ui.end_row();
        });
    }
}

impl LoopbackForm {
    fn show(&mut self, ui: &mut Ui, physical: &[&str]) {
        let config = &mut self.config;
        Grid::new("loopback form").num_columns(4).show(ui, |ui| {
            for (label, name, id) in [
                ("Interface A", &mut config.interface_a, &mut self.id_a),
                ("Interface B", &mut config.interface_b, &mut self.id_b),
            ] {
                field(ui, label, |ui| {
                    ComboBox::from_id_salt(label)
                        .selected_text(name.as_str())
                        .show_ui(ui, |ui| {
                            for option in physical {
                                ui.selectable_value(name, (*option).to_owned(), *option);
                            }
                        })
                        .response
                });
                field(ui, "sends ID (hex)", |ui| {
                    ui.add(TextEdit::singleline(id).desired_width(80.0))
                });
                ui.end_row();
            }
            field(ui, "Frames each way", |ui| {
                ui.add(
                    DragValue::new(&mut config.count)
                        .range(1..=100_000_000)
                        .speed(100),
                )
            });
            field(ui, "Period", |ui| {
                ui.add(
                    DragValue::new(&mut config.period_us)
                        .range(1..=1_000_000)
                        .suffix(" µs"),
                )
            });
            ui.end_row();
            field(ui, "Late after", |ui| {
                ui.add(
                    DragValue::new(&mut config.timeout_ms)
                        .range(1..=10_000)
                        .suffix(" ms"),
                )
            });
            field(ui, "Both directions", |ui| {
                ui.checkbox(&mut config.bidirectional, "")
            });
            ui.end_row();
        });
        let total = Duration::from_micros(config.period_us.saturating_mul(config.count.into()));
        ui.weak(format!("Takes about {}.", minutes(total)));
    }
}

/// A label and its input, linked so that screen readers name the input.
fn field(ui: &mut Ui, label: &str, input: impl FnOnce(&mut Ui) -> egui::Response) {
    let label = ui.label(label).id;
    input(ui).labelled_by(label);
}

fn bitrate(ui: &mut Ui, id: &str, value: &mut u32, options: &[u32]) -> egui::Response {
    ComboBox::from_id_salt(id)
        .selected_text(format!("{} kbit/s", *value / 1000))
        .show_ui(ui, |ui| {
            for option in options {
                ui.selectable_value(value, *option, format!("{} kbit/s", option / 1000));
            }
        })
        .response
}

/// A stopped broker would end a running test and disconnect every client.
fn idle(snapshot: &Snapshot) -> bool {
    snapshot.busy.is_none() && !matches!(snapshot.loopback, Loopback::Running(_))
}

fn config_bar(ui: &mut Ui, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    let target = &snapshot.target;
    ui.horizontal(|ui| {
        ui.label(format!("Broker {}", target.address));
        ui.separator();
        // Buttons first, so that a long path cannot push them out of the window.
        ui.label("Configuration");
        let open = ui
            .add_enabled(idle(snapshot), Button::new("Open…"))
            .on_hover_text(
                "Switches to the broker of another file and starts it if it is not running. \
                 Interfaces set to start with the broker go on the bus.",
            );
        if open.clicked() {
            actions.push(Action::ChooseConfig);
        }
        if target.config.is_some() {
            let default = ui.add_enabled(idle(snapshot), Button::new("Use default"));
            if default.clicked() {
                actions.push(Action::OpenConfig(None));
            }
        }
        let name = match &target.config {
            Some(path) => path.display().to_string(),
            None => "default".into(),
        };
        ui.add(egui::Label::new(RichText::new(&name).weak()).truncate())
            .on_hover_text("Used when this window starts the broker");
    });
}

fn tools(ui: &mut Ui, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    ui.label("The gateway gives CANgaroo, SavvyCAN, python-can and other tools access to the interfaces.");
    ui.colored_label(
        AMBER,
        "A tool can transmit on every running interface, including real buses.",
    );
    ui.add_space(8.0);
    let ready = snapshot.busy.is_none();
    let status = match &snapshot.gateway {
        Gateway::Stopped => {
            ui.horizontal(|ui| {
                dotted(ui, Color32::GRAY, "Gateway stopped");
                let start = ui
                    .add_enabled(
                        ready && snapshot.broker.is_some(),
                        Button::new("Start gateway"),
                    )
                    .on_disabled_hover_text("Start the broker first");
                if start.clicked() {
                    actions.push(Action::StartGateway);
                }
            });
            return;
        }
        Gateway::Unknown(problem) => {
            dotted(ui, RED, "Gateway cannot be controlled");
            ui.label(problem);
            return;
        }
        Gateway::Running(status) => status,
    };
    ui.horizontal(|ui| {
        dotted(ui, GREEN, "Gateway running");
        let stop = ui
            .add_enabled(ready, Button::new("Stop gateway"))
            .on_hover_text("Disconnects every tool and unplugs the simulated adapters");
        if stop.clicked() {
            actions.push(Action::StopGateway);
        }
    });
    if status.broker != snapshot.target.address {
        ui.colored_label(
            AMBER,
            format!(
                "It serves another broker, at {}. Stop it, then start it again to serve this one.",
                status.broker
            ),
        );
        return;
    }
    let Some(broker) = &snapshot.broker else {
        ui.label("It waits for the broker.");
        return;
    };

    ui.add_space(12.0);
    #[cfg(target_os = "linux")]
    {
        let _ = broker;
        ui.heading("SocketCAN");
        ui.label("Started interfaces are already SocketCAN devices. candump, python-can with interface=\"socketcan\", and other Linux CAN tools can open them by name.");
        ui.weak("The gateway still offers the same interfaces over socketcand.");
    }
    #[cfg(not(target_os = "linux"))]
    {
        ui.heading("Simulated USB adapters");
        ui.label("Tools for candleLight (gs_usb) adapters, such as CANgaroo, find each attached interface as a USB adapter.");
        if !snapshot.adapter_driver {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(AMBER, "The usbip-win2 driver is not installed. Get it from");
                ui.hyperlink("https://github.com/vadimgrn/usbip-win2");
            });
            return;
        }
        let (attached, detached): (Vec<_>, Vec<_>) = broker
            .interfaces
            .iter()
            .map(|item| item.name.clone())
            .partition(|name| status.attached.contains(name));
        ui.horizontal(|ui| {
            for (label, names, action) in [
                ("Attach all", detached, Action::Attach as fn(_) -> _),
                ("Detach all", attached, Action::Detach),
            ] {
                let button = ui.add_enabled(ready && !names.is_empty(), Button::new(label));
                if button.clicked() {
                    actions.push(action(names));
                }
            }
        });
        ui.add_space(4.0);
        table(ui, "adapters").show(ui, |ui| {
            header(ui, &["Interface", "State", "USB adapter", ""]);
            for item in &broker.interfaces {
                ui.strong(&item.name);
                dotted(ui, state_color(item.state), &item.state.to_string());
                let plugged = status.attached.contains(&item.name);
                let (text, label, action) = if plugged {
                    ("attached", "Detach", Action::Detach as fn(_) -> _)
                } else {
                    ("not attached", "Attach", Action::Attach as fn(_) -> _)
                };
                ui.label(text);
                if ui.add_enabled(ready, Button::new(label)).clicked() {
                    actions.push(action(vec![item.name.clone()]));
                }
                ui.end_row();
            }
        });
        ui.weak("A stopped interface appears in a tool as bus-off. Let the tool search for devices again after a change.");
    }
}

fn broker_bar(ui: &mut Ui, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        let idle = idle(snapshot);
        match &snapshot.broker {
            Some(broker) => {
                dotted(ui, GREEN, "Broker running");
                ui.separator();
                let active = broker
                    .interfaces
                    .iter()
                    .filter(|item| item.state == InterfaceState::Active);
                ui.label(format!("{} interfaces up", active.count()));
                ui.separator();
                ui.label(format!("{} clients", broker.clients));
                ui.separator();
                ui.label(format!(
                    "up {}",
                    minutes(Duration::from_secs(broker.uptime_s))
                ));
                ui.separator();
                if ui.add_enabled(idle, Button::new("Stop broker")).clicked() {
                    actions.push(Action::StopBroker);
                }
                if ui
                    .add_enabled(idle, Button::new("Restart broker"))
                    .clicked()
                {
                    actions.push(Action::RestartBroker);
                }
            }
            None => {
                dotted(ui, RED, "Broker stopped");
                ui.separator();
                if ui.add_enabled(idle, Button::new("Start broker")).clicked() {
                    actions.push(Action::StartBroker);
                }
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            theme_choice(ui);
        });
    });
}

fn theme_choice(ui: &mut Ui) {
    let mut theme = ui.ctx().options(|options| options.theme_preference);
    let before = theme;
    // Right to left, so the last one is leftmost.
    for (choice, name) in [
        (ThemePreference::Dark, "Dark"),
        (ThemePreference::Light, "Light"),
        (ThemePreference::System, "System"),
    ] {
        ui.selectable_value(&mut theme, choice, name);
    }
    ui.weak("Theme");
    if theme != before {
        ui.ctx().set_theme(theme);
    }
}

fn status_line(ui: &mut Ui, snapshot: &Snapshot) {
    ui.horizontal(|ui| {
        if let Some(busy) = &snapshot.busy {
            ui.spinner();
            ui.label(format!("{busy}…"));
            let starts = [Action::StartBroker, Action::StartGateway];
            if starts.iter().any(|action| action.label() == *busy) {
                ui.weak("The first start of newly built programs can take minutes while Windows holds them back.");
            }
        } else if let Some(note) = snapshot.messages.last() {
            if note.failed {
                ui.colored_label(RED, &note.text);
            } else {
                ui.label(format!("{}: done", note.text));
            }
        } else {
            ui.label("Ready");
        }
    });
}

fn log(ui: &mut Ui, snapshot: &Snapshot) {
    if snapshot.messages.is_empty() {
        ui.label("Nothing has happened yet.");
    }
    for note in snapshot.messages.iter().rev() {
        if note.failed {
            ui.colored_label(RED, &note.text);
        } else {
            ui.label(&note.text);
        }
    }
}

fn table(ui: &Ui, id: &str) -> Grid {
    Grid::new(id.to_owned())
        .striped(true)
        .spacing([18.0, 6.0])
        .min_row_height(ui.spacing().interact_size.y)
}

fn header(ui: &mut Ui, names: &[&str]) {
    for name in names {
        ui.strong(*name);
    }
    ui.end_row();
}

fn number(ui: &mut Ui, value: u64, bad: bool) {
    let text = RichText::new(grouped(value)).monospace();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(if bad && value > 0 {
            text.color(RED)
        } else {
            text
        });
    });
}

fn interface_table(
    ui: &mut Ui,
    id: &str,
    interfaces: &[&InterfaceInfo],
    server: Option<SocketAddr>,
    actions: &mut Vec<Action>,
) {
    let physical = interfaces.iter().any(|item| item.physical.is_some());
    table(ui, id).show(ui, |ui| {
        let mut names = vec!["Interface", "State", "Clients", "RX", "TX", "Dropped"];
        if physical {
            names.extend(["Errors", "TX failed", "Bitrate", "Adapter"]);
        }
        names.push("");
        header(ui, &names);
        for item in interfaces {
            ui.strong(&item.name);
            let state = dotted(ui, state_color(item.state), &item.state.to_string());
            if let Some(detail) = &item.detail {
                state.on_hover_text(detail);
            }
            number(ui, item.clients as u64, false);
            number(ui, item.stats.rx, false);
            number(ui, item.stats.tx, false);
            number(ui, item.stats.dropped, true);
            if let Some(config) = &item.physical {
                number(ui, item.stats.errors, true);
                number(ui, item.stats.tx_failed, true);
                ui.label(format!("{} kbit/s", config.bitrate / 1000));
                let identity = config.serial.as_ref().or(config.port.as_ref());
                ui.monospace(identity.map_or("", String::as_str));
            }
            interface_buttons(ui, item, server, actions);
            ui.end_row();
            if let Some(detail) = &item.detail {
                ui.label("");
                ui.colored_label(state_color(item.state), detail);
                ui.end_row();
            }
        }
    });
}

/// `None` unless a gateway serves the broker that this window shows.
fn socketcand_server(snapshot: &Snapshot) -> Option<SocketAddr> {
    match &snapshot.gateway {
        Gateway::Running(status) if status.broker == snapshot.target.address => Some(
            SocketAddr::from((Ipv4Addr::LOCALHOST, snapshot.socketcand_port)),
        ),
        _ => None,
    }
}

/// Purpose: Copy what a tool needs to connect to this interface over socketcand.
/// Reference: plans/20261226_161353_native-tool-access.md
fn copy_button(
    ui: &mut Ui,
    interface: &str,
    server: Option<SocketAddr>,
    actions: &mut Vec<Action>,
) {
    let text = server.map(|address| socketcand::connection(interface, address));
    let button = ui
        .add_enabled(text.is_some(), Button::new("Copy socketcand"))
        .on_disabled_hover_text("Start the gateway under CAN tools first");
    if let Some(text) = text
        && button.on_hover_text(&text).clicked()
    {
        actions.push(Action::Copy(text));
    }
}

fn interface_buttons(
    ui: &mut Ui,
    item: &InterfaceInfo,
    server: Option<SocketAddr>,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        let interface = item.name.clone();
        if item.state.is_running() {
            if ui.button("Stop").clicked() {
                actions.push(Action::Send(Command::Stop { interface }));
            }
        } else if ui.button("Start").clicked() {
            actions.push(Action::Send(Command::Start {
                interface,
                bitrate: None,
            }));
        }
        let interface = item.name.clone();
        let stopped = !item.state.is_running();
        let (label, command) = if item.physical.is_some() {
            ("Unbind", Command::Unbind { interface })
        } else {
            ("Delete", Command::DeleteVirtual { interface })
        };
        let button = ui
            .add_enabled(stopped, Button::new(label))
            .on_disabled_hover_text("Stop the interface first");
        if button.clicked() {
            actions.push(Action::Send(command));
        }
        copy_button(ui, &item.name, server, actions);
    });
}

/// A colored dot and text. Painted, because the built-in font has no such character.
fn dotted(ui: &mut Ui, color: Color32, text: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.5, color);
        ui.colored_label(color, text)
    })
    .inner
}

fn state_color(state: InterfaceState) -> Color32 {
    match state {
        InterfaceState::Active => GREEN,
        InterfaceState::Down => Color32::GRAY,
        InterfaceState::Starting | InterfaceState::Stopping | InterfaceState::Disconnected => AMBER,
        InterfaceState::BusOff | InterfaceState::Fault => RED,
    }
}

/// Lowest number not yet used with a prefix.
fn next_free(broker: &BrokerStatus, prefix: &str) -> u32 {
    let used = |number: &u32| {
        let name = format!("{prefix}{number}");
        broker.interfaces.iter().any(|item| item.name == name)
    };
    (0..).find(|number| !used(number)).unwrap_or(0)
}

fn capabilities(device: &DeviceInfo) -> Option<String> {
    let able = device.capabilities.as_ref()?;
    let mut parts = vec![format!("{} MHz", able.clock_hz / 1_000_000)];
    if able.channels > 1 {
        parts.push(format!("{} channels", able.channels));
    }
    for (has, name) in [
        (true, if able.fd { "CAN FD" } else { "Classical CAN" }),
        (able.listen_only, "listen-only"),
        (able.hardware_timestamps, "timestamps"),
        (able.termination, "switchable termination"),
    ] {
        if has {
            parts.push(name.into());
        }
    }
    Some(parts.join(", "))
}

fn show_progress(ui: &mut Ui, progress: &Progress) {
    let done = progress.received as f32 / progress.total.max(1) as f32;
    ui.add(
        ProgressBar::new(done)
            .show_percentage()
            .desired_width(480.0),
    );
    ui.label(format!(
        "{} of {} received, {} anomalies, {} elapsed, {} left",
        grouped(progress.received),
        grouped(progress.total),
        progress.anomalies,
        minutes(progress.elapsed),
        minutes(progress.remaining),
    ));
}

fn show_report(ui: &mut Ui, report: &Report) {
    let (color, verdict) = if report.passed {
        (GREEN, "PASS")
    } else {
        (RED, "FAIL")
    };
    ui.label(RichText::new(verdict).color(color).strong().size(22.0));
    if report.simulated {
        ui.colored_label(AMBER, "Simulated wire: this is not a hardware result.");
    }
    for failure in &report.failures {
        ui.colored_label(RED, failure);
    }
    ui.label(format!(
        "{:.0} frames/s, about {:.0}% bus load, {:.1} s",
        report.frames_per_s,
        report.bus_load * 100.0,
        report.elapsed_s
    ));
    ui.add_space(6.0);
    table(ui, "report").show(ui, |ui| {
        ui.strong("Measurement");
        for d in &report.directions {
            ui.strong(format!("{} to {}", d.from, d.to));
        }
        ui.end_row();
        type Counter = fn(&DirectionReport) -> u64;
        let counters: [(&str, Counter, bool); 9] = [
            ("Frames requested", |d| d.requested, false),
            ("Frames received", |d| d.received, false),
            ("Missing", |d| d.missing, true),
            ("Duplicate", |d| d.duplicates, true),
            ("Corrupted", |d| d.corrupted, true),
            ("Out of order", |d| d.out_of_order, true),
            ("Late", |d| d.late, true),
            ("Stale", |d| d.stale, true),
            ("Failed to transmit", |d| d.tx_failed, true),
        ];
        for (name, counter, bad) in counters {
            ui.label(name);
            for d in &report.directions {
                number(ui, counter(d), bad);
            }
            ui.end_row();
        }
        type Figure = fn(&vcan_diagnostics::Latency) -> u64;
        let figures: [(&str, Figure); 7] = [
            ("Latency min, µs", |l| l.min),
            ("Latency mean, µs", |l| l.mean.round() as u64),
            ("Latency P50, µs", |l| l.p50),
            ("Latency P95, µs", |l| l.p95),
            ("Latency P99, µs", |l| l.p99),
            ("Latency P99.9, µs", |l| l.p99_9),
            ("Latency max, µs", |l| l.max),
        ];
        for (name, figure) in figures {
            ui.label(name);
            for d in &report.directions {
                match &d.latency_us {
                    Some(latency) => number(ui, figure(latency), false),
                    None => drop(ui.label("none")),
                }
            }
            ui.end_row();
        }
    });
    ui.weak("Latency is measured by this computer and includes both USB transfers.");
    for d in &report.directions {
        ui.add_space(8.0);
        ui.strong(format!("Latency distribution, {} to {}", d.from, d.to));
        histogram(ui, d);
    }
}

/// Purpose: Name the devices tab for the adapters this operating system lists.
/// Reference: plans/20261229_182104_linux-socketcan-gui.md
fn devices_tab() -> &'static str {
    if cfg!(target_os = "linux") {
        "CAN devices"
    } else {
        "USB devices"
    }
}

fn scan_label() -> &'static str {
    if cfg!(target_os = "linux") {
        "Scan CAN devices"
    } else {
        "Scan USB devices"
    }
}

fn show_devices_label() -> &'static str {
    if cfg!(target_os = "linux") {
        "Show CAN devices"
    } else {
        "Show USB devices"
    }
}

fn no_adapter_label() -> &'static str {
    if cfg!(target_os = "linux") {
        "No CAN adapter is connected."
    } else {
        "No GS-USB adapter is connected."
    }
}

fn device_columns() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    {
        &[
            "Adapter",
            "Serial",
            "Interface",
            "",
            "Capabilities",
            "USB ID",
            "Port",
            "Kernel",
            "Driver",
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        &[
            "Adapter",
            "Serial",
            "Interface",
            "",
            "Capabilities",
            "USB ID",
            "Port",
        ]
    }
}

fn histogram(ui: &mut Ui, direction: &DirectionReport) {
    let most = direction.latency_histogram.iter().max().copied();
    let most = most.unwrap_or(0).max(1);
    Grid::new(format!("histogram {}", direction.from)).show(ui, |ui| {
        for (index, count) in direction.latency_histogram.iter().enumerate() {
            let range = match (index.checked_sub(1), HISTOGRAM_BOUNDS_US.get(index)) {
                (None, Some(high)) => format!("up to {} µs", grouped(*high)),
                (Some(low), Some(high)) => {
                    let low = HISTOGRAM_BOUNDS_US[low];
                    format!("{} to {} µs", grouped(low), grouped(*high))
                }
                (_, None) => "longer".into(),
            };
            ui.label(range);
            let size = egui::vec2(300.0 * *count as f32 / most as f32, 10.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(300.0, 14.0), egui::Sense::hover());
            let bar = egui::Rect::from_min_size(rect.min + egui::vec2(0.0, 2.0), size);
            let color = ui.visuals().selection.bg_fill;
            ui.painter().rect_filled(bar, 2.0, color);
            number(ui, *count, false);
            ui.end_row();
        }
    });
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn minutes(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use vcan_core::{InterfaceStats, device::Capabilities};

    struct Window {
        view: View,
        snapshot: Snapshot,
        actions: Vec<Action>,
    }

    fn window(tab: Tab, snapshot: Snapshot) -> Harness<'static, Window> {
        let state = Window {
            view: View {
                tab,
                ..View::default()
            },
            snapshot,
            actions: Vec::new(),
        };
        Harness::builder()
            .with_size([1100.0, 900.0])
            .build_ui_state(
                |ui, window: &mut Window| {
                    window
                        .actions
                        .extend(window.view.show(ui, &window.snapshot));
                },
                state,
            )
    }

    fn click(harness: &mut Harness<'_, Window>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    /// Clicks and returns the commands sent, as text.
    fn sent(harness: &mut Harness<'_, Window>, label: &str) -> Vec<String> {
        click(harness, label);
        let actions = std::mem::take(&mut harness.state_mut().actions);
        actions.iter().map(Action::label).collect()
    }

    fn interface(name: &str, state: InterfaceState, physical: bool) -> InterfaceInfo {
        InterfaceInfo {
            id: 0,
            name: name.into(),
            state,
            detail: None,
            clients: 0,
            stats: InterfaceStats {
                rx: 12_482,
                ..InterfaceStats::default()
            },
            physical: physical.then(|| PhysicalConfig {
                serial: Some("A".into()),
                ..PhysicalConfig::new(name)
            }),
        }
    }

    fn running(interfaces: Vec<InterfaceInfo>) -> Snapshot {
        Snapshot {
            broker: Some(BrokerStatus {
                interfaces,
                ..BrokerStatus::default()
            }),
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_stopped_broker_can_be_started() {
        let mut harness = window(Tab::Dashboard, Snapshot::default());
        assert!(harness.query_by_label("Start all").is_none());
        assert_eq!(sent(&mut harness, "Start broker"), ["Start broker"]);
    }

    #[test]
    fn the_dashboard_shows_counters_and_controls_one_interface() {
        let snapshot = running(vec![interface("can0", InterfaceState::Active, true)]);
        let mut harness = window(Tab::Dashboard, snapshot);
        assert!(harness.query_by_label("12,482").is_some());
        assert_eq!(sent(&mut harness, "Unbind"), Vec::<String>::new());
        assert_eq!(sent(&mut harness, "Stop"), ["Stop can0"]);

        let snapshot = running(vec![interface("vcan3", InterfaceState::Down, false)]);
        let mut harness = window(Tab::Dashboard, snapshot);
        assert_eq!(sent(&mut harness, "Start"), ["Start vcan3"]);
        assert_eq!(sent(&mut harness, "Delete"), ["Delete vcan3"]);
    }

    #[test]
    fn a_fault_shows_its_cause() {
        let mut failed = interface("can0", InterfaceState::Fault, true);
        failed.detail = Some("in use by another program".into());
        let harness = window(Tab::Dashboard, running(vec![failed]));
        assert!(
            harness
                .query_by_label("in use by another program")
                .is_some()
        );
    }

    #[test]
    fn binding_uses_the_next_free_name_and_the_serial() {
        let mut snapshot = running(vec![interface("can0", InterfaceState::Down, true)]);
        snapshot.devices = Some(vec![DeviceInfo {
            serial: Some("B".into()),
            port: "1-2".into(),
            capabilities: Some(Capabilities::default()),
            ..DeviceInfo::default()
        }]);
        let mut harness = window(Tab::Devices, snapshot);
        click(&mut harness, "Bind…");
        click(&mut harness, "Bind");
        let Some(Action::Send(Command::Bind { config })) = harness.state_mut().actions.pop() else {
            panic!("expected a bind command");
        };
        assert_eq!(config.name, "can1");
        assert_eq!((config.serial.as_deref(), config.port), (Some("B"), None));
        assert_eq!((config.bitrate, config.autostart), (500_000, true));
        assert!(harness.query_by_label("Bind adapter").is_none(), "closed");
    }

    #[test]
    fn adapters_that_share_a_serial_are_bound_by_port() {
        let device = |port: &str| DeviceInfo {
            serial: Some("same".into()),
            port: port.into(),
            ..DeviceInfo::default()
        };
        let devices = [device("1-1"), device("1-2")];
        let binding = Binding::new(&devices[1], &Snapshot::default(), &devices);
        assert_eq!(binding.config.port.as_deref(), Some("1-2"));
    }

    #[test]
    fn the_broker_cannot_be_stopped_during_a_test() {
        let mut snapshot = running(Vec::new());
        snapshot.loopback = Loopback::Running(Progress::default());
        let mut harness = window(Tab::Loopback, snapshot);
        assert_eq!(sent(&mut harness, "Stop broker"), Vec::<String>::new());
        assert_eq!(sent(&mut harness, "Cancel test"), ["Cancel loopback test"]);
    }

    fn gateway(attached: &[&str]) -> Snapshot {
        let mut snapshot = running(vec![
            interface("can0", InterfaceState::Active, true),
            interface("vcan0", InterfaceState::Active, false),
        ]);
        snapshot.adapter_driver = true;
        snapshot.gateway = Gateway::Running(vcan_gateway::control::Status {
            broker: snapshot.target.address,
            usbip_port: 3240,
            attached: attached.iter().map(|&name| name.to_owned()).collect(),
        });
        snapshot
    }

    #[test]
    fn the_gateway_is_started_and_stopped() {
        let mut harness = window(Tab::Tools, Snapshot::default());
        assert_eq!(sent(&mut harness, "Start gateway"), Vec::<String>::new());
        let mut harness = window(Tab::Tools, running(Vec::new()));
        assert_eq!(sent(&mut harness, "Start gateway"), ["Start gateway"]);
        let mut harness = window(Tab::Tools, gateway(&[]));
        assert_eq!(sent(&mut harness, "Stop gateway"), ["Stop gateway"]);
        // It must be stoppable after the broker went away.
        let mut orphan = gateway(&[]);
        orphan.broker = None;
        let mut harness = window(Tab::Tools, orphan);
        assert_eq!(sent(&mut harness, "Stop gateway"), ["Stop gateway"]);
    }

    #[test]
    fn the_socketcand_connection_is_copied_only_while_it_works() {
        let mut snapshot = gateway(&[]);
        snapshot.socketcand_port = 29537;
        snapshot.broker.as_mut().unwrap().interfaces.truncate(1);
        let mut stopped = snapshot.clone();
        stopped.gateway = Gateway::Stopped;
        let mut other = snapshot.clone();
        other.target.address = "127.0.0.1:1".parse().unwrap();
        let mut harness = window(Tab::Dashboard, snapshot);
        let copied = ["Copy can0@vcan-rs (can://127.0.0.1:29537)"];
        assert_eq!(sent(&mut harness, "Copy socketcand"), copied);
        for snapshot in [stopped, other] {
            let mut harness = window(Tab::Dashboard, snapshot);
            let nothing = Vec::<String>::new();
            assert_eq!(sent(&mut harness, "Copy socketcand"), nothing);
        }
    }

    #[test]
    fn a_slow_first_start_is_explained() {
        for (action, explained) in [(Action::StartGateway, true), (Action::Scan, false)] {
            let mut snapshot = running(Vec::new());
            snapshot.busy = Some(action.label());
            let harness = window(Tab::Tools, snapshot);
            let hint = harness.query_by_label_contains("The first start");
            assert_eq!(hint.is_some(), explained);
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn adapters_are_attached_one_by_one_or_together() {
        let mut harness = window(Tab::Tools, gateway(&[]));
        assert_eq!(sent(&mut harness, "Attach all"), ["Attach can0, vcan0"]);
        assert_eq!(sent(&mut harness, "Detach all"), Vec::<String>::new());
        let mut harness = window(Tab::Tools, gateway(&["can0"]));
        assert_eq!(sent(&mut harness, "Attach"), ["Attach vcan0"]);
        assert_eq!(sent(&mut harness, "Detach"), ["Detach can0"]);
        assert_eq!(sent(&mut harness, "Attach all"), ["Attach vcan0"]);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn adapters_of_another_broker_or_without_a_driver_are_not_offered() {
        let mut other = gateway(&[]);
        other.target.address = "127.0.0.1:1".parse().unwrap();
        let mut bare = gateway(&[]);
        bare.adapter_driver = false;
        for snapshot in [other, bare] {
            let harness = window(Tab::Tools, snapshot);
            assert!(harness.query_by_label("Attach all").is_none());
            assert!(harness.query_by_label("Stop gateway").is_some());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_tools_keep_the_gateway_and_explain_socketcan() {
        let mut harness = window(Tab::Tools, gateway(&[]));
        assert_eq!(sent(&mut harness, "Stop gateway"), ["Stop gateway"]);
        assert!(
            harness
                .query_by_label_contains("already SocketCAN devices")
                .is_some()
        );
        assert!(harness.query_by_label("Attach all").is_none());
        let harness = window(Tab::Devices, {
            let mut snapshot = running(Vec::new());
            snapshot.devices = Some(Vec::new());
            snapshot
        });
        assert!(harness.query_by_label("CAN devices").is_some());
        assert!(harness.query_by_label("Scan CAN devices").is_some());
    }

    #[test]
    fn the_configuration_can_be_changed() {
        let mut harness = window(Tab::Dashboard, Snapshot::default());
        assert!(harness.query_by_label("Use default").is_none());
        assert_eq!(sent(&mut harness, "Open…"), ["Choose configuration"]);
        let mut snapshot = Snapshot::default();
        snapshot.target.config = Some("bench.toml".into());
        let mut harness = window(Tab::Dashboard, snapshot);
        assert!(harness.query_by_label("bench.toml").is_some());
        let expected = ["Use the default configuration"];
        assert_eq!(sent(&mut harness, "Use default"), expected);
    }

    #[test]
    fn the_loopback_form_is_checked_before_it_runs() {
        let mut form = LoopbackForm::default();
        let config = form.checked().unwrap();
        assert_eq!((config.id_a, config.id_b), (0x701, 0x702));
        form.id_a = "0x123".into();
        assert_eq!(form.checked().unwrap().id_a, 0x123);
        form.id_a = "xyz".into();
        assert!(form.checked().is_err());
        form = LoopbackForm::default();
        form.config.interface_b = "can0".into();
        assert!(form.checked().is_err());
    }

    #[test]
    fn numbers_are_readable() {
        assert_eq!(
            (grouped(0), grouped(1_234_567)),
            ("0".into(), "1,234,567".into())
        );
        assert_eq!(minutes(Duration::from_secs(100)), "1 min 40 s");
    }
}

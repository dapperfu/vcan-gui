//! Purpose: Discover, bind, start, stop and test CAN interfaces from a window.
//! Rationale: The window only shows the broker's state and sends it commands, so closing it changes nothing.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

// A release build opens no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod icon;
mod summary;
mod target;
mod tray;
mod view;
mod worker;

use std::{net::SocketAddr, path::PathBuf};

use clap::Parser;
use eframe::egui;
use vcan_gateway::control::Ports;

use icon::Health;
use target::Target;
use tray::Tray;
use view::{Action, View};
use worker::Worker;

/// Virtual CAN Manager
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Broker address [default: the one in the configuration file]
    #[arg(long)]
    broker: Option<SocketAddr>,
    /// Configuration file for a broker started by this program [default: the one last opened in the window]
    #[arg(long)]
    config: Option<PathBuf>,
    #[command(flatten)]
    ports: Ports,
}

/// Size of the window icon. Windows scales it for the title bar and the taskbar.
const ICON: u32 = 64;

struct Manager {
    view: View,
    worker: Worker,
    /// `None` when Windows offers no tray. The window then minimises to the taskbar.
    tray: Option<Tray>,
}

impl eframe::App for Manager {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(tray) = &mut self.tray {
            tray.update(context, self.worker.snapshot().broker.as_ref());
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snapshot = self.worker.snapshot();
        for action in self.view.show(ui, &snapshot) {
            self.worker.perform(action);
        }
    }
}

fn main() -> eframe::Result {
    let arguments = Arguments::parse();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(egui::IconData {
                rgba: icon::draw(ICON, Health::Running),
                width: ICON,
                height: ICON,
            })
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([720.0, 420.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Virtual CAN Manager",
        options,
        Box::new(move |creation| {
            let (target, problem) = Target::initial(arguments.broker, arguments.config);
            let worker = Worker::new(target, arguments.ports, creation.egui_ctx.clone());
            match problem {
                // Starting another broker instead would hide the mistake.
                Some(problem) => worker.report(problem),
                None => {
                    worker.perform(Action::StartBroker);
                    worker.perform(Action::Scan);
                }
            }
            let tray = Tray::new(&creation.egui_ctx)
                .map_err(|e| worker.report(format!("Add tray icon: {e}")))
                .ok();
            Ok(Box::new(Manager {
                view: View::default(),
                worker,
                tray,
            }))
        }),
    )
}

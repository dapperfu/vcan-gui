//! Purpose: Discover, bind, start, stop and test CAN interfaces from a window.
//! Rationale: The window only shows the broker's state and sends it commands, so closing it changes nothing.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

// A release build opens no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod view;
mod worker;

use std::{net::SocketAddr, path::PathBuf};

use clap::Parser;
use eframe::egui;
use vcan_core::config::BrokerSettings;

use view::{Action, View};
use worker::Worker;

/// Virtual CAN Manager
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Broker address
    #[arg(long, default_value_t = BrokerSettings::default().listen)]
    broker: SocketAddr,
    /// Configuration file for a broker started by this program
    #[arg(long)]
    config: Option<PathBuf>,
}

struct Manager {
    view: View,
    worker: Worker,
}

impl eframe::App for Manager {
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
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([720.0, 420.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Virtual CAN Manager",
        options,
        Box::new(move |creation| {
            let worker = Worker::new(
                arguments.broker,
                arguments.config,
                creation.egui_ctx.clone(),
            );
            worker.perform(Action::StartBroker);
            worker.perform(Action::Scan);
            Ok(Box::new(Manager {
                view: View::default(),
                worker,
            }))
        }),
    )
}

//! Purpose: Keep the window reachable from the tray while it is minimised.
//! Rationale: The bus keeps running without the window, so it needs no place on the taskbar.
//! Constraints: Must be created on the thread that runs the window, because Windows sends the clicks there.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    sync::{Arc, mpsc},
    time::Instant,
};

use eframe::egui::{Context, ViewportCommand};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use vcan_protocol::control::BrokerStatus;

use crate::{
    icon::{self, Health},
    summary::{self, Traffic},
};

/// Size of a tray icon at 100% scaling.
const ICON: f32 = 16.0;

enum Event {
    Open,
    Exit,
}

pub struct Tray {
    icon: TrayIcon,
    events: mpsc::Receiver<Event>,
    traffic: Traffic,
    /// What the tray shows now, to send Windows only changes.
    shown: (String, Health, u32),
}

impl Tray {
    pub fn new(context: &Context) -> Result<Self, Box<dyn std::error::Error>> {
        let open = MenuItem::new("Open", true, None);
        let exit = MenuItem::new("Exit (the broker keeps running)", true, None);
        let menu = Menu::with_items(&[&open, &PredefinedMenuItem::separator(), &exit])?;

        let (sender, events) = mpsc::channel();
        let (clicks, repaint) = (sender.clone(), context.clone());
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = clicks.send(Event::Open);
                repaint.request_repaint();
            }
        }));
        let (open, exit, repaint) = (open.id().clone(), exit.id().clone(), context.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if event.id == open {
                let _ = sender.send(Event::Open);
            } else if event.id == exit {
                let _ = sender.send(Event::Exit);
            }
            repaint.request_repaint();
        })));

        let shown = (
            summary::text(None, &Traffic::default()),
            Health::Stopped,
            ICON as u32,
        );
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(&shown.0)
            .with_icon(image(shown.1, shown.2)?)
            .build()?;
        Ok(Self {
            icon,
            events,
            traffic: Traffic::default(),
            shown,
        })
    }

    /// Follows the broker and the mouse. Runs while the window is hidden too.
    pub fn update(&mut self, context: &Context, broker: Option<&BrokerStatus>) {
        let (minimized, scale) = context.input(|input| {
            let window = input.viewport();
            (
                window.minimized == Some(true),
                window.native_pixels_per_point.unwrap_or(1.0),
            )
        });
        if minimized {
            context.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        for event in self.events.try_iter() {
            match event {
                Event::Open => {
                    context.send_viewport_cmd(ViewportCommand::Visible(true));
                    context.send_viewport_cmd(ViewportCommand::Minimized(false));
                    context.send_viewport_cmd(ViewportCommand::Focus);
                }
                Event::Exit => context.send_viewport_cmd(ViewportCommand::Close),
            }
        }

        self.traffic.update(broker, Instant::now());
        let text = summary::text(broker, &self.traffic);
        // A change that Windows refuses, for example while the taskbar restarts, is sent again later.
        if text != self.shown.0 && self.icon.set_tooltip(Some(&text)).is_ok() {
            self.shown.0 = text;
        }
        let health = match broker {
            None => Health::Stopped,
            Some(broker) if broker.interfaces.iter().any(summary::has_problem) => Health::Problem,
            Some(_) => Health::Running,
        };
        let size = (ICON * scale).round() as u32;
        if (health, size) != (self.shown.1, self.shown.2)
            && let Ok(image) = image(health, size)
            && self.icon.set_icon(Some(image)).is_ok()
        {
            (self.shown.1, self.shown.2) = (health, size);
        }
    }
}

fn image(health: Health, size: u32) -> Result<Icon, tray_icon::BadIcon> {
    Icon::from_rgba(icon::draw(size, health), size, size)
}

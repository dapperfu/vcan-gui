//! Purpose: The interface registry and the control operations that change it.
//! Rationale: Every change holds the settings lock, so concurrent clients see one consistent order and the saved file matches what runs.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

use tokio::sync::{Mutex, Notify};
use tracing::{info, warn};
use vcan_core::{
    config::{BackendKind, PhysicalConfig, Settings, VirtualConfig},
    device::{self, Capabilities, DeviceInfo},
};
use vcan_protocol::control::{BrokerStatus, InterfaceInfo};

use crate::{ClientId, Interface, sim::SimWires};

/// Most virtual interfaces one request may create.
const MAX_RANGE: u32 = 256;

pub struct Broker {
    settings: Mutex<Settings>,
    /// Where changes are saved. `None` keeps them in memory.
    path: Option<PathBuf>,
    interfaces: RwLock<BTreeMap<String, Arc<Interface>>>,
    capabilities: Mutex<HashMap<String, Capabilities>>,
    next_interface: AtomicU32,
    next_client: AtomicU64,
    pub(crate) clients: AtomicUsize,
    pub(crate) shutdown: Notify,
    started: Instant,
    pub wires: SimWires,
}

impl Broker {
    pub fn new(settings: Settings, path: Option<PathBuf>) -> Arc<Self> {
        let broker = Self {
            path,
            interfaces: RwLock::default(),
            capabilities: Mutex::default(),
            next_interface: AtomicU32::new(1),
            next_client: AtomicU64::new(1),
            clients: AtomicUsize::new(0),
            shutdown: Notify::new(),
            started: Instant::now(),
            wires: SimWires::default(),
            settings: Mutex::new(settings.clone()),
        };
        for config in settings.physical {
            broker.add(&config.name.clone(), Some(config));
        }
        for config in settings.virtual_ {
            broker.add(&config.name, None);
        }
        Arc::new(broker)
    }

    fn add(&self, name: &str, physical: Option<PhysicalConfig>) -> Arc<Interface> {
        let id = self.next_interface.fetch_add(1, Ordering::Relaxed);
        let interface = Interface::new(id, name, physical, self.wires.clone());
        self.interfaces
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), interface.clone());
        interface
    }

    fn remove(&self, name: &str) {
        self.interfaces
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
    }

    /// Makes [`Broker::serve`] stop every interface and return.
    pub fn request_shutdown(&self) {
        self.shutdown.notify_one();
    }

    fn all(&self) -> Vec<Arc<Interface>> {
        self.interfaces
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    pub fn get(&self, name: &str) -> Result<Arc<Interface>, String> {
        self.interfaces
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
            .ok_or_else(|| format!("no interface named {name}"))
    }

    pub(crate) fn new_client(&self) -> ClientId {
        self.next_client.fetch_add(1, Ordering::Relaxed)
    }

    /// Validates and saves changed settings before they take effect.
    fn commit(&self, current: &mut Settings, changed: Settings) -> Result<(), String> {
        changed.validate().map_err(|error| error.to_string())?;
        if let Some(path) = &self.path {
            changed.save(path).map_err(|error| error.to_string())?;
        }
        *current = changed;
        Ok(())
    }

    /// Starts every interface marked for automatic start. Failures are logged and shown in the interface state.
    pub async fn autostart(&self) {
        let settings = self.settings.lock().await;
        let physical = settings.physical.iter().map(|c| (&c.name, c.autostart));
        let virtual_ = settings.virtual_.iter().map(|c| (&c.name, c.autostart));
        for (name, _) in physical.chain(virtual_).filter(|(_, wanted)| *wanted) {
            if let Ok(interface) = self.get(name)
                && let Err(error) = interface.start().await
            {
                warn!(interface = %name, %error, "automatic start failed");
            }
        }
    }

    pub fn status(&self) -> BrokerStatus {
        BrokerStatus {
            version: env!("CARGO_PKG_VERSION").into(),
            pid: std::process::id(),
            uptime_s: self.started.elapsed().as_secs(),
            clients: self.clients.load(Ordering::Relaxed),
            interfaces: self.all().iter().map(|item| item.info()).collect(),
        }
    }

    pub async fn scan(&self) -> Result<Vec<DeviceInfo>, String> {
        // Held throughout, so no interface opens an adapter while it is being probed.
        let settings = self.settings.lock().await;
        let mut cache = self.capabilities.lock().await;
        let mut devices = scan_devices().await?;
        for config in &settings.physical {
            if config.backend == BackendKind::Sim {
                continue;
            }
            let port = device::resolve(config, &devices).map(|found| found.port.clone());
            if let Ok(port) = port
                && let Some(found) = devices.iter_mut().find(|item| item.port == port)
            {
                found.bound_to = Some(config.name.clone());
            }
        }
        for found in &mut devices {
            let key = format!("{:?}@{}", found.serial, found.port);
            let running = found
                .bound_to
                .as_ref()
                .and_then(|name| self.get(name).ok())
                .is_some_and(|interface| interface.state().is_running());
            if running {
                found.capabilities = cache.get(&key).cloned();
            } else {
                probe_device(found).await;
                if let Some(capabilities) = &found.capabilities {
                    cache.insert(key, capabilities.clone());
                }
            }
        }
        Ok(devices)
    }

    pub async fn bind(&self, config: PhysicalConfig) -> Result<(), String> {
        let mut settings = self.settings.lock().await;
        let name = config.name.clone();
        let existing = self.get(&name).ok();
        if let Some(interface) = &existing {
            if interface.physical().is_none() {
                return Err(format!("{name} is a virtual interface"));
            }
            if interface.state().is_running() {
                return Err(format!("stop {name} before binding it again"));
            }
        }
        let mut changed = settings.clone();
        changed.physical.retain(|item| item.name != name);
        changed.physical.push(config.clone());
        changed.physical.sort_by(|a, b| a.name.cmp(&b.name));
        self.commit(&mut settings, changed)?;
        info!(interface = %name, serial = ?config.serial, port = ?config.port, "bound");
        match existing {
            Some(interface) => interface.set_physical(config),
            None => {
                self.add(&name, Some(config));
            }
        }
        Ok(())
    }

    pub async fn unbind(&self, name: &str) -> Result<(), String> {
        let mut settings = self.settings.lock().await;
        let interface = self.get(name)?;
        if interface.physical().is_none() {
            return Err(format!("{name} is a virtual interface"));
        }
        let mut changed = settings.clone();
        changed.physical.retain(|item| item.name != name);
        self.commit(&mut settings, changed)?;
        interface.stop().await;
        restore_kernel(name).await;
        self.remove(name);
        info!(interface = %name, "unbound");
        Ok(())
    }

    pub async fn create_range(&self, prefix: &str, first: u32, last: u32) -> Result<(), String> {
        if first > last || last - first >= MAX_RANGE {
            return Err(format!("a range holds 1 to {MAX_RANGE} interfaces"));
        }
        let mut settings = self.settings.lock().await;
        let mut changed = settings.clone();
        let mut created = Vec::new();
        for index in first..=last {
            let name = format!("{prefix}{index}");
            match self.get(&name) {
                Ok(interface) if interface.physical().is_some() => {
                    return Err(format!("{name} is a physical interface"));
                }
                Ok(_) => {}
                Err(_) => {
                    changed.virtual_.push(VirtualConfig {
                        name: name.clone(),
                        autostart: true,
                    });
                    created.push(name);
                }
            }
        }
        self.commit(&mut settings, changed)?;
        for name in created {
            let interface = self.add(&name, None);
            interface.start().await.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub async fn delete_virtual(&self, name: &str) -> Result<(), String> {
        let mut settings = self.settings.lock().await;
        let interface = self.get(name)?;
        if interface.physical().is_some() {
            return Err(format!("{name} is a physical interface, unbind it instead"));
        }
        let mut changed = settings.clone();
        changed.virtual_.retain(|item| item.name != name);
        self.commit(&mut settings, changed)?;
        interface.stop().await;
        restore_kernel(name).await;
        self.remove(name);
        Ok(())
    }

    pub async fn start(&self, name: &str, bitrate: Option<u32>) -> Result<InterfaceInfo, String> {
        let mut settings = self.settings.lock().await;
        let interface = self.get(name)?;
        if let Some(bitrate) = bitrate {
            let mut config = interface
                .physical()
                .ok_or_else(|| format!("{name} is virtual and has no bitrate"))?;
            if config.bitrate != bitrate {
                if interface.state().is_running() {
                    return Err(format!("{name} is running at {} bit/s", config.bitrate));
                }
                config.bitrate = bitrate;
                let mut changed = settings.clone();
                for item in changed.physical.iter_mut().filter(|c| c.name == name) {
                    item.bitrate = bitrate;
                }
                self.commit(&mut settings, changed)?;
                interface.set_physical(config);
            }
        }
        interface
            .start()
            .await
            .map_err(|error| format!("{name}: {error}"))?;
        info!(interface = %name, state = %interface.state(), "started");
        Ok(interface.info())
    }

    pub async fn stop(&self, name: &str) -> Result<(), String> {
        let _settings = self.settings.lock().await;
        self.get(name)?.stop().await;
        info!(interface = %name, "stopped");
        Ok(())
    }

    /// Starts everything, and reports all failures together.
    pub async fn start_all(&self) -> Result<(), String> {
        let _settings = self.settings.lock().await;
        let mut failures = Vec::new();
        for interface in self.all() {
            if let Err(error) = interface.start().await {
                failures.push(format!("{}: {error}", interface.name));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    pub async fn stop_all(&self) {
        let _settings = self.settings.lock().await;
        for interface in self.all() {
            interface.stop().await;
        }
    }

    /// Restores kernel names and deletes `vcan` devices this broker created.
    /// Purpose: Undo Linux SocketCAN names and created virtual devices when the broker exits.
    /// Rationale: Stop keeps the bound name, so only unbind and shutdown restore the kernel.
    /// Reference: plans/20261229_182104_linux-socketcan-gui.md
    pub async fn release_kernel(&self) {
        #[cfg(target_os = "linux")]
        if let Err(error) = vcan_socketcan::shutdown().await {
            warn!(%error, "could not release SocketCAN interfaces");
        }
    }
}

/// Purpose: List adapters with the backend this operating system uses.
/// Reference: plans/20261229_182104_linux-socketcan-gui.md
async fn scan_devices() -> Result<Vec<DeviceInfo>, String> {
    #[cfg(target_os = "linux")]
    {
        vcan_socketcan::scan().await.map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        vcan_gs_usb::list().await.map_err(|e| e.to_string())
    }
}

async fn probe_device(found: &mut DeviceInfo) {
    #[cfg(not(target_os = "linux"))]
    vcan_gs_usb::probe(found).await;
    #[cfg(target_os = "linux")]
    let _ = found;
}

async fn restore_kernel(name: &str) {
    #[cfg(target_os = "linux")]
    if let Err(error) = vcan_socketcan::restore(name).await {
        warn!(interface = %name, %error, "could not restore the kernel interface");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = name;
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcan_core::InterfaceState;

    fn sim(name: &str, channel: u8) -> PhysicalConfig {
        PhysicalConfig {
            backend: BackendKind::Sim,
            serial: Some("wire".into()),
            channel,
            autostart: true,
            ..PhysicalConfig::new(name)
        }
    }

    #[tokio::test]
    async fn bindings_and_virtual_interfaces_survive_a_restart() {
        if !crate::kernel_ready() {
            eprintln!("skipping: Linux virtual interfaces need CAP_NET_ADMIN");
            return;
        }
        let path = std::env::temp_dir().join(format!("vcan-broker-{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let broker = Broker::new(Settings::load(&path).unwrap(), Some(path.clone()));
        broker.bind(sim("can0", 0)).await.unwrap();
        broker.bind(sim("can1", 1)).await.unwrap();
        broker.start("can0", Some(250_000)).await.unwrap();
        broker.delete_virtual("vcan1").await.unwrap();
        broker.create_range("vcan", 9, 11).await.unwrap();
        let before = broker.status();
        broker.stop_all().await;

        let restarted = Broker::new(Settings::load(&path).unwrap(), Some(path.clone()));
        std::fs::remove_file(&path).unwrap();
        restarted.autostart().await;
        let after = restarted.status();
        let names = |status: &BrokerStatus| -> Vec<_> {
            status.interfaces.iter().map(|i| i.name.clone()).collect()
        };
        assert_eq!(names(&before), names(&after));
        assert!(!names(&after).contains(&"vcan1".to_owned()));
        let can0 = restarted.get("can0").unwrap().info();
        assert_eq!(can0.state, InterfaceState::Active);
        assert_eq!(can0.physical.unwrap().bitrate, 250_000);
    }

    #[tokio::test]
    async fn refuses_conflicting_changes() {
        let broker = Broker::new(Settings::default(), None);
        broker.bind(sim("can0", 0)).await.unwrap();
        assert!(broker.bind(sim("can1", 0)).await.is_err(), "same device");
        assert!(broker.bind(sim("vcan0", 1)).await.is_err(), "virtual name");
        assert!(broker.delete_virtual("can0").await.is_err());
        assert!(broker.unbind("vcan0").await.is_err());
        assert!(broker.create_range("vcan", 0, 9999).await.is_err());
        assert!(broker.start("vcan0", Some(500_000)).await.is_err());
        broker.start("can0", None).await.unwrap();
        assert!(broker.bind(sim("can0", 1)).await.is_err(), "running");
        assert!(
            broker.start("can0", Some(125_000)).await.is_err(),
            "running"
        );
        broker.unbind("can0").await.unwrap();
        assert!(broker.get("can0").is_err());
    }
}

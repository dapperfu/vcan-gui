//! Purpose: Create, rename, configure and remove kernel CAN interfaces.
//! Rationale: Native tools open the bound name, so the broker must own that name while the interface runs.
//! Constraints: These calls need CAP_NET_ADMIN. A missing capability is reported, never ignored.
//! Reference: plans/20261229_182104_linux-socketcan-gui.md

use std::{
    collections::BTreeMap,
    io,
    sync::{Mutex, MutexGuard, PoisonError},
};

use futures::TryStreamExt;
use rtnetlink::{LinkUnspec, LinkVcan, packet_route::link::LinkAttribute};
use socketcan::nl::{CanCtrlMode, CanInterface, Mtu};
use vcan_core::{CanError, config::PhysicalConfig};

use crate::list::{exists, is_virtual_name};

/// CAP_NET_ADMIN is bit 12 of the capability mask.
const CAP_NET_ADMIN: u32 = 12;

#[derive(Clone, Debug)]
struct Held {
    original: String,
    current: String,
    created: bool,
}

static HELD: Mutex<BTreeMap<String, Held>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<String, Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Prepares a physical adapter: down, rename to the bound name, set timing, up.
pub async fn prepare_physical(config: &PhysicalConfig, kernel_name: &str) -> Result<String, CanError> {
    require_admin()?;
    let original = held()
        .get(&config.name)
        .map(|item| item.original.clone())
        .unwrap_or_else(|| kernel_name.to_owned());
    if exists(&config.name) && config.name != kernel_name && !held().contains_key(&config.name) {
        return Err(CanError::Open(format!(
            "{} is already used by another network interface",
            config.name
        )));
    }
    let current = if exists(kernel_name) {
        kernel_name.to_owned()
    } else {
        config.name.clone()
    };
    bring_down(&current).await?;
    if current != config.name {
        rename(&current, &config.name).await?;
    }
    configure_physical(&config.name, config).await?;
    bring_up(&config.name).await?;
    held().insert(
        config.name.clone(),
        Held {
            original,
            current: config.name.clone(),
            created: false,
        },
    );
    Ok(config.name.clone())
}

/// Creates a kernel `vcan` when needed and brings it up.
pub async fn prepare_virtual(name: &str) -> Result<String, CanError> {
    require_admin()?;
    let created = if let Some(existing) = held().get(name) {
        existing.created
    } else if exists(name) {
        if !is_virtual_name(name) {
            return Err(CanError::Open(format!(
                "{name} exists and is not a virtual CAN interface"
            )));
        }
        false
    } else {
        create_vcan(name).await?;
        true
    };
    bring_up(name).await?;
    held().insert(
        name.to_owned(),
        Held {
            original: name.to_owned(),
            current: name.to_owned(),
            created,
        },
    );
    Ok(name.to_owned())
}

/// Brings the interface down and keeps the bound name.
pub async fn stop(name: &str) -> Result<(), CanError> {
    let current = held()
        .get(name)
        .map(|item| item.current.clone())
        .unwrap_or_else(|| name.to_owned());
    if exists(&current) {
        bring_down(&current).await?;
    }
    Ok(())
}

/// Restores the original kernel name after unbind.
pub async fn restore(name: &str) -> Result<(), CanError> {
    let Some(item) = held().remove(name) else {
        return Ok(());
    };
    if item.created {
        if exists(&item.current) {
            delete(&item.current).await?;
        }
        return Ok(());
    }
    if exists(&item.current) {
        bring_down(&item.current).await?;
        if item.current != item.original && !exists(&item.original) {
            rename(&item.current, &item.original).await?;
        }
    }
    Ok(())
}

/// Restores every held interface and deletes `vcan` devices this process created.
pub async fn shutdown() -> Result<(), CanError> {
    let names: Vec<String> = held().keys().cloned().collect();
    for name in names {
        restore(&name).await?;
    }
    Ok(())
}

async fn configure_physical(name: &str, config: &PhysicalConfig) -> Result<(), CanError> {
    let name = name.to_owned();
    let config = config.clone();
    tokio::task::spawn_blocking(move || {
        let iface = CanInterface::open(&name).map_err(nl_error)?;
        iface
            .set_bitrate(config.bitrate, None)
            .map_err(nl_error)?;
        iface
            .set_ctrlmode(CanCtrlMode::Fd, config.fd)
            .map_err(nl_error)?;
        if config.fd {
            iface
                .set_data_bitrate(config.data_bitrate, None)
                .map_err(nl_error)?;
            iface.set_mtu(Mtu::Fd).map_err(nl_error)?;
        } else {
            iface.set_mtu(Mtu::Standard).map_err(nl_error)?;
        }
        iface
            .set_ctrlmode(CanCtrlMode::ListenOnly, config.listen_only)
            .map_err(nl_error)?;
        /*
         * Purpose: Ask the kernel to restart after bus-off when the adapter allows it.
         * Rationale: Some drivers, including gs_usb, reject restart-ms. The broker still restarts from its own timer.
         * Reference: plans/20261229_182104_linux-socketcan-gui.md
         */
        let _ = iface.set_restart_ms(config.restart_ms as u32);
        Ok(())
    })
    .await
    .map_err(|error| CanError::Open(error.to_string()))?
}

async fn create_vcan(name: &str) -> Result<(), CanError> {
    let (connection, handle, _) = rtnetlink::new_connection().map_err(io_open)?;
    tokio::spawn(connection);
    handle
        .link()
        .add(LinkVcan::new(name).build())
        .execute()
        .await
        .map_err(|error| map_netlink(name, error))?;
    Ok(())
}

async fn delete(name: &str) -> Result<(), CanError> {
    let (connection, handle, _) = rtnetlink::new_connection().map_err(io_open)?;
    tokio::spawn(connection);
    let index = index_of(&handle, name).await?;
    handle
        .link()
        .del(index)
        .execute()
        .await
        .map_err(|error| map_netlink(name, error))?;
    Ok(())
}

async fn rename(from: &str, to: &str) -> Result<(), CanError> {
    let (connection, handle, _) = rtnetlink::new_connection().map_err(io_open)?;
    tokio::spawn(connection);
    let index = index_of(&handle, from).await?;
    let mut message = rtnetlink::packet_route::link::LinkMessage::default();
    message.header.index = index;
    message
        .attributes
        .push(LinkAttribute::IfName(to.to_owned()));
    handle
        .link()
        .change(message)
        .execute()
        .await
        .map_err(|error| map_netlink(from, error))?;
    Ok(())
}

async fn bring_up(name: &str) -> Result<(), CanError> {
    set_up(name, true).await
}

async fn bring_down(name: &str) -> Result<(), CanError> {
    set_up(name, false).await
}

async fn set_up(name: &str, up: bool) -> Result<(), CanError> {
    /*
     * Purpose: Bring a CAN interface up or down and wait for the kernel ACK.
     * Rationale: Physical gs_usb links emit extra netlink messages, and the SocketCAN helper then reports a missing ACK even when the change succeeded.
     * Reference: plans/20261229_182104_linux-socketcan-gui.md
     */
    let (connection, handle, _) = rtnetlink::new_connection().map_err(io_open)?;
    tokio::spawn(connection);
    let index = index_of(&handle, name).await?;
    let message = if up {
        LinkUnspec::new_with_index(index).up().build()
    } else {
        LinkUnspec::new_with_index(index).down().build()
    };
    handle
        .link()
        .change(message)
        .execute()
        .await
        .map_err(|error| map_netlink(name, error))?;
    Ok(())
}

async fn index_of(handle: &rtnetlink::Handle, name: &str) -> Result<u32, CanError> {
    let mut links = handle.link().get().execute();
    while let Some(link) = links.try_next().await.map_err(|error| map_netlink(name, error))? {
        let matches = link.attributes.iter().any(|attribute| {
            matches!(attribute, LinkAttribute::IfName(found) if found == name)
        });
        if matches {
            return Ok(link.header.index);
        }
    }
    Err(CanError::NotPresent(name.to_owned()))
}

fn require_admin() -> Result<(), CanError> {
    if has_net_admin() {
        Ok(())
    } else {
        Err(CanError::Open(
            "cannot manage SocketCAN interfaces: the broker needs CAP_NET_ADMIN (setcap cap_net_admin+ep on vcand, or run it as root)"
                .into(),
        ))
    }
}

/// True when this process can create, rename and bring up kernel CAN interfaces.
pub fn can_manage() -> bool {
    has_net_admin()
}

fn has_net_admin() -> bool {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return false;
    };
    let Some(line) = status.lines().find(|line| line.starts_with("CapEff:")) else {
        return false;
    };
    let Some(hex) = line.split_whitespace().nth(1) else {
        return false;
    };
    u64::from_str_radix(hex, 16)
        .map(|mask| mask & (1 << CAP_NET_ADMIN) != 0)
        .unwrap_or(false)
}

fn map_netlink(name: &str, error: rtnetlink::Error) -> CanError {
    let text = error.to_string();
    if text.contains("Operation not permitted") || text.contains("EPERM") {
        return CanError::Open(
            "cannot manage SocketCAN interfaces: the broker needs CAP_NET_ADMIN (setcap cap_net_admin+ep on vcand, or run it as root)"
                .into(),
        );
    }
    if text.contains("not supported") || text.contains("Unknown device type") {
        return CanError::Open(format!(
            "cannot create {name}: load the vcan kernel module ({text})"
        ));
    }
    CanError::Open(format!("{name}: {text}"))
}

fn nl_error(error: impl std::fmt::Display) -> CanError {
    let text = error.to_string();
    if text.contains("Operation not permitted") || text.contains("EPERM") {
        CanError::Open(
            "cannot manage SocketCAN interfaces: the broker needs CAP_NET_ADMIN (setcap cap_net_admin+ep on vcand, or run it as root)"
                .into(),
        )
    } else {
        CanError::Open(text)
    }
}

fn io_open(error: io::Error) -> CanError {
    CanError::Open(error.to_string())
}

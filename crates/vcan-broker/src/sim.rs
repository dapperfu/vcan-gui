//! Purpose: An in-memory CAN wire for testing lifecycle and loopback logic without hardware.
//! Constraints: Never evidence of physical transmission. Reports made with it are labelled simulated.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::sync::mpsc;
use vcan_core::{
    CanError, CanFrame, ClockDomain,
    config::PhysicalConfig,
    host_time_ns,
    link::{Link, LinkEvent, link},
};

/// Time until a swallowed frame is reported, as with real adapters.
const SILENCE: Duration = Duration::from_secs(1);

/// Damage applied to every nth frame on the wire. Zero disables a fault.
#[derive(Debug, Clone, Copy, Default)]
pub struct Faults {
    pub drop_every: u64,
    pub duplicate_every: u64,
    pub corrupt_every: u64,
    /// Loses the frame inside the adapter, so its sender learns of it only after [`SILENCE`].
    pub swallow_every: u64,
}

/// Simulated adapters. A binding's serial names the wire, and channels 0 and 1 are its two ends.
#[derive(Clone, Default)]
pub struct SimWires {
    inner: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    ends: HashMap<(String, u8), mpsc::Sender<LinkEvent>>,
    unplugged: Vec<String>,
    faults: Faults,
    carried: u64,
}

impl SimWires {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_faults(&self, faults: Faults) {
        self.lock().faults = faults;
    }

    /// Raises an event, such as bus-off, at one end of a wire.
    pub fn inject(&self, wire: &str, channel: u8, event: LinkEvent) {
        if let Some(end) = self.lock().ends.get(&(wire.to_owned(), channel)) {
            let _ = end.try_send(event);
        }
    }

    pub fn set_plugged(&self, wire: &str, plugged: bool) {
        let mut state = self.lock();
        state.unplugged.retain(|name| name != wire);
        if !plugged {
            state.unplugged.push(wire.to_owned());
            for channel in 0..2 {
                if let Some(end) = state.ends.remove(&(wire.to_owned(), channel)) {
                    let _ = end.try_send(LinkEvent::Lost("unplugged".into()));
                }
            }
        }
    }

    pub fn open(&self, config: &PhysicalConfig) -> Result<Link, CanError> {
        let wire = config.serial.clone().unwrap_or_default();
        let channel = config.channel;
        if channel > 1 {
            return Err(CanError::Open(
                "a simulated wire has channels 0 and 1".into(),
            ));
        }
        let (link, mut peer) = link(64, 65536);
        let mut state = self.lock();
        if state.unplugged.contains(&wire) {
            return Err(CanError::NotPresent(format!("simulated wire {wire}")));
        }
        let key = (wire.clone(), channel);
        if state.ends.contains_key(&key) {
            return Err(CanError::Open("simulated channel is in use".into()));
        }
        state.ends.insert(key.clone(), peer.events.clone());
        drop(state);

        let wires = self.clone();
        tokio::spawn(async move {
            while let Some(request) = peer.tx.recv().await {
                if wires.swallows() {
                    tokio::spawn(async move {
                        tokio::time::sleep(SILENCE).await;
                        let error = CanError::Transmit("the adapter lost the frame".into());
                        let _ = request.done.send(Err(error));
                    });
                    continue;
                }
                let outcome = wires.carry(&wire, 1 - channel, request.frame);
                let _ = request.done.send(outcome);
            }
            let mut state = wires.lock();
            if state
                .ends
                .get(&key)
                .is_some_and(|end| end.same_channel(&peer.events))
            {
                state.ends.remove(&key);
            }
        });
        Ok(link)
    }

    fn swallows(&self) -> bool {
        let mut state = self.lock();
        let every = state.faults.swallow_every;
        let swallowed = every != 0 && (state.carried + 1).is_multiple_of(every);
        state.carried += u64::from(swallowed);
        swallowed
    }

    fn carry(&self, wire: &str, to: u8, mut frame: CanFrame) -> Result<(), CanError> {
        let mut state = self.lock();
        state.carried += 1;
        let hit = |every: u64| every != 0 && state.carried.is_multiple_of(every);
        let (lose, repeat, damage) = (
            hit(state.faults.drop_every),
            hit(state.faults.duplicate_every),
            hit(state.faults.corrupt_every),
        );
        let end = state
            .ends
            .get(&(wire.to_owned(), to))
            .ok_or_else(|| CanError::Transmit("nothing acknowledged the frame".into()))?;
        if lose {
            return Ok(());
        }
        if damage {
            frame.data[0] ^= 0x01;
        }
        let event = LinkEvent::Frame(frame.stamped(host_time_ns(), ClockDomain::Host));
        for _ in 0..=u8::from(repeat) {
            let _ = end.try_send(event.clone());
        }
        Ok(())
    }
}

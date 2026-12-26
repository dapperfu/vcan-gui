//! Purpose: Deliver each frame on an interface to every subscribed client.
//! Rationale: Delivery never waits. A full queue loses the newest frame and counts it, so one slow client cannot delay the others.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicU32, Ordering},
};

use tokio::sync::mpsc;
use vcan_core::CanFrame;
use vcan_protocol::{control::Filter, data::Message};

pub type ClientId = u64;

pub struct Subscriber {
    pub client: ClientId,
    pub queue: mpsc::Sender<Message>,
    /// Frames this client has lost, across all its interfaces.
    pub dropped: Arc<AtomicU32>,
    pub receive_own: bool,
    pub filters: Vec<Filter>,
}

impl Subscriber {
    fn accepts(&self, frame: &CanFrame) -> bool {
        self.filters.is_empty()
            || self
                .filters
                .iter()
                .any(|filter| frame.identifier & filter.mask == filter.id & filter.mask)
    }
}

/// The subscribers of one interface.
pub struct Bus {
    interface: u32,
    subscribers: Mutex<Vec<Subscriber>>,
}

impl Bus {
    pub fn new(interface: u32) -> Self {
        Self {
            interface,
            subscribers: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Subscriber>> {
        self.subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn subscribe(&self, subscriber: Subscriber) {
        self.lock().push(subscriber);
    }

    pub fn unsubscribe(&self, client: ClientId) {
        self.lock().retain(|subscriber| subscriber.client != client);
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Delivers a frame and returns how many clients lost it.
    ///
    /// `origin` is the sending client and its sequence number. That client
    /// gets the frame only if it asked for its own frames.
    pub fn publish(&self, frame: CanFrame, origin: Option<(ClientId, u32)>) -> u64 {
        let mut lost = 0;
        for subscriber in self.lock().iter() {
            let own = origin.filter(|(client, _)| *client == subscriber.client);
            if (own.is_some() && !subscriber.receive_own) || !subscriber.accepts(&frame) {
                continue;
            }
            let message = Message::Frame {
                interface: self.interface,
                sequence: own.map_or(0, |(_, sequence)| sequence),
                frame,
            };
            if let Err(mpsc::error::TrySendError::Full(_)) = subscriber.queue.try_send(message) {
                subscriber.dropped.fetch_add(1, Ordering::Relaxed);
                lost += 1;
            }
        }
        lost
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcan_core::FrameFlags;

    fn frame(id: u32) -> CanFrame {
        CanFrame::new(id, FrameFlags::empty(), &[]).unwrap()
    }

    fn join(bus: &Bus, client: ClientId, capacity: usize) -> mpsc::Receiver<Message> {
        join_with(bus, client, capacity, false, vec![]).0
    }

    fn join_with(
        bus: &Bus,
        client: ClientId,
        capacity: usize,
        receive_own: bool,
        filters: Vec<Filter>,
    ) -> (mpsc::Receiver<Message>, Arc<AtomicU32>) {
        let (queue, receiver) = mpsc::channel(capacity);
        let dropped = Arc::new(AtomicU32::new(0));
        bus.subscribe(Subscriber {
            client,
            queue,
            dropped: dropped.clone(),
            receive_own,
            filters,
        });
        (receiver, dropped)
    }

    fn ids(receiver: &mut mpsc::Receiver<Message>) -> Vec<u32> {
        std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|message| match message {
                Message::Frame { frame, .. } => frame.identifier,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[test]
    fn reaches_everyone_but_the_sender() {
        let bus = Bus::new(1);
        let (mut a, mut b) = (join(&bus, 1, 8), join(&bus, 2, 8));
        let (mut own, _) = join_with(&bus, 3, 8, true, vec![]);
        bus.publish(frame(10), Some((1, 5)));
        bus.publish(frame(11), Some((3, 6)));
        assert_eq!(ids(&mut a), [11]);
        assert_eq!(ids(&mut b), [10, 11]);
        assert_eq!(ids(&mut own), [10, 11]);
        bus.unsubscribe(2);
        bus.publish(frame(12), None);
        assert_eq!((bus.len(), ids(&mut b)), (2, vec![]));
    }

    #[test]
    fn slow_client_loses_the_newest_frames_and_others_lose_none() {
        let bus = Bus::new(1);
        let (mut slow, dropped) = join_with(&bus, 1, 2, false, vec![]);
        let mut fast = join(&bus, 2, 8);
        let lost: u64 = (0..5).map(|id| bus.publish(frame(id), None)).sum();
        assert_eq!((lost, dropped.load(Ordering::Relaxed)), (3, 3));
        assert_eq!(ids(&mut slow), [0, 1]);
        assert_eq!(ids(&mut fast), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn filters_select_identifiers() {
        let bus = Bus::new(1);
        let filters = vec![
            Filter {
                id: 0x100,
                mask: 0x700,
            },
            Filter { id: 5, mask: !0 },
        ];
        let (mut client, _) = join_with(&bus, 1, 8, false, filters);
        for id in [0x100, 0x1FF, 0x200, 5, 6] {
            bus.publish(frame(id), None);
        }
        assert_eq!(ids(&mut client), [0x100, 0x1FF, 5]);
    }
}

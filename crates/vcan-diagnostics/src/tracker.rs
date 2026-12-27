//! Purpose: Account for every frame sent in one direction.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::payload::Stamp;

/// Upper bounds of the latency histogram buckets in microseconds. A last bucket holds everything slower.
pub const HISTOGRAM_BOUNDS_US: [u64; 10] = [
    250, 500, 750, 1000, 1500, 2000, 5000, 10_000, 20_000, 50_000,
];

/// Follows the frames of one direction, from the sender's timestamps to the receiver's.
#[derive(Debug)]
pub struct Tracker {
    source: u8,
    run: u8,
    timeout: Duration,
    /// Send time of each sequence number, relative to the test start.
    sent: Vec<Duration>,
    seen: Vec<bool>,
    highest: Option<u32>,
    latencies_us: Vec<u64>,
    duplicates: u64,
    corrupted: u64,
    out_of_order: u64,
    late: u64,
    stale: u64,
    tx_failed: u64,
}

impl Tracker {
    pub fn new(source: u8, run: u8, timeout: Duration) -> Self {
        Self {
            source,
            run,
            timeout,
            sent: Vec::new(),
            seen: Vec::new(),
            highest: None,
            latencies_us: Vec::new(),
            duplicates: 0,
            corrupted: 0,
            out_of_order: 0,
            late: 0,
            stale: 0,
            tx_failed: 0,
        }
    }

    /// Records the next frame as sent and returns its payload.
    pub fn send(&mut self, now: Duration) -> Stamp {
        let sequence = self.sent.len() as u32;
        self.sent.push(now);
        self.seen.push(false);
        Stamp {
            source: self.source,
            run: self.run,
            sequence,
        }
    }

    pub fn tx_failed(&mut self) {
        self.tx_failed += 1;
    }

    pub fn receive(&mut self, payload: &[u8], now: Duration) {
        let Some(stamp) = Stamp::decode(payload) else {
            self.corrupted += 1;
            return;
        };
        let index = stamp.sequence as usize;
        if stamp.source != self.source || stamp.run != self.run || index >= self.sent.len() {
            self.stale += 1;
            return;
        }
        if self.seen[index] {
            self.duplicates += 1;
            return;
        }
        self.seen[index] = true;
        if self.highest.is_some_and(|highest| stamp.sequence < highest) {
            self.out_of_order += 1;
        }
        self.highest = self.highest.max(Some(stamp.sequence));
        let latency = now.saturating_sub(self.sent[index]);
        if latency > self.timeout {
            self.late += 1;
        }
        self.latencies_us.push(latency.as_micros() as u64);
    }

    pub fn sent(&self) -> u64 {
        self.sent.len() as u64
    }

    pub fn received(&self) -> u64 {
        self.latencies_us.len() as u64
    }

    /// Damaged, repeated, reordered, late or stale frames so far.
    pub fn anomalies(&self) -> u64 {
        self.duplicates + self.corrupted + self.out_of_order + self.late + self.stale
    }

    pub fn finish(self, from: &str, to: &str, requested: u64) -> DirectionReport {
        let (sent, received) = (self.sent(), self.received());
        let mut histogram = vec![0; HISTOGRAM_BOUNDS_US.len() + 1];
        for latency in &self.latencies_us {
            histogram[HISTOGRAM_BOUNDS_US.partition_point(|bound| bound < latency)] += 1;
        }
        let mut report = DirectionReport {
            from: from.to_owned(),
            to: to.to_owned(),
            requested,
            sent,
            received,
            missing: sent - received,
            duplicates: self.duplicates,
            corrupted: self.corrupted,
            out_of_order: self.out_of_order,
            late: self.late,
            stale: self.stale,
            tx_failed: self.tx_failed,
            latency_us: Latency::from_samples(self.latencies_us),
            latency_histogram: histogram,
            passed: false,
        };
        report.passed = requested > 0 && sent == requested && report.problems().is_empty();
        report
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectionReport {
    pub from: String,
    pub to: String,
    pub requested: u64,
    pub sent: u64,
    /// Distinct intact frames that arrived through the opposite adapter.
    pub received: u64,
    pub missing: u64,
    pub duplicates: u64,
    pub corrupted: u64,
    pub out_of_order: u64,
    /// Received, but after the receive timeout.
    pub late: u64,
    /// Intact test frames that belong to another run or source.
    pub stale: u64,
    pub tx_failed: u64,
    /// Host-observed, from the tester's send call to the broker's receive time. Includes both USB transfers, not only the bus.
    pub latency_us: Option<Latency>,
    pub latency_histogram: Vec<u64>,
    pub passed: bool,
}

impl DirectionReport {
    /// The non-zero counters that make this direction fail.
    pub fn problems(&self) -> Vec<(&'static str, u64)> {
        [
            ("not sent", self.requested.saturating_sub(self.sent)),
            ("missing", self.missing),
            ("duplicate", self.duplicates),
            ("corrupted", self.corrupted),
            ("out of order", self.out_of_order),
            ("late", self.late),
            ("stale", self.stale),
            ("failed to transmit", self.tx_failed),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect()
    }
}

/// Latency summary in microseconds. Percentiles use the nearest-rank method.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Latency {
    pub min: u64,
    pub mean: f64,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub p99_9: u64,
    pub max: u64,
}

impl Latency {
    fn from_samples(mut samples: Vec<u64>) -> Option<Self> {
        samples.sort_unstable();
        let (min, max) = (*samples.first()?, *samples.last()?);
        // Per mille, to keep the rank an exact integer.
        let rank = |per_mille: usize| samples[(samples.len() * per_mille).div_ceil(1000) - 1];
        Some(Self {
            min,
            mean: samples.iter().sum::<u64>() as f64 / samples.len() as f64,
            p50: rank(500),
            p95: rank(950),
            p99: rank(990),
            p99_9: rank(999),
            max,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn sent(count: usize) -> (Tracker, Vec<[u8; 8]>) {
        let mut tracker = Tracker::new(1, 9, 100 * MS);
        let payloads = (0..count).map(|_| tracker.send(MS).encode()).collect();
        (tracker, payloads)
    }

    #[test]
    fn a_clean_run_passes() {
        let (mut tracker, payloads) = sent(3);
        for payload in &payloads {
            tracker.receive(payload, 2 * MS);
        }
        let report = tracker.finish("a", "b", 3);
        assert!(report.passed);
        assert_eq!(report.latency_us.unwrap().max, 1000);
        assert_eq!(report.latency_histogram[3], 3, "bounds are inclusive");
    }

    #[test]
    fn each_fault_is_counted_and_fails_the_run() {
        type Fault = fn(&mut Tracker, &[[u8; 8]]);
        let cases: [(&str, Fault); 7] = [
            ("missing", |t, p| t.receive(&p[0], 2 * MS)),
            ("duplicate", |t, p| {
                for payload in [&p[0], &p[1], &p[1]] {
                    t.receive(payload, 2 * MS);
                }
            }),
            ("corrupted", |t, p| {
                let mut bad = p[0];
                bad[3] ^= 1;
                t.receive(&bad, 2 * MS);
            }),
            ("out of order", |t, p| {
                t.receive(&p[1], 2 * MS);
                t.receive(&p[0], 2 * MS);
            }),
            ("late", |t, p| t.receive(&p[0], 102 * MS)),
            ("stale", |t, _| {
                let other_run = Tracker::new(1, 8, MS).send(MS);
                t.receive(&other_run.encode(), 2 * MS);
            }),
            ("failed to transmit", |t, _| t.tx_failed()),
        ];
        for (name, fault) in cases {
            let (mut tracker, payloads) = sent(2);
            fault(&mut tracker, &payloads);
            let report = tracker.finish("a", "b", 2);
            assert!(!report.passed, "{name}");
            assert!(report.problems().iter().any(|(n, _)| *n == name), "{name}");
        }
    }

    #[test]
    fn an_incomplete_or_empty_run_fails() {
        assert!(!sent(0).0.finish("a", "b", 0).passed);
        let (mut tracker, payloads) = sent(1);
        tracker.receive(&payloads[0], 2 * MS);
        assert!(!tracker.finish("a", "b", 2).passed);
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let latency = Latency::from_samples((1..=1000).rev().collect()).unwrap();
        assert_eq!((latency.p50, latency.p95, latency.p99), (500, 950, 990));
        assert_eq!((latency.p99_9, latency.max, latency.min), (999, 1000, 1));
        assert_eq!(Latency::from_samples(vec![]), None);
        assert_eq!(Latency::from_samples(vec![7]).unwrap().p50, 7);
    }
}

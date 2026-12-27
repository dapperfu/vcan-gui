//! Purpose: Loopback results, exported as JSON, CSV or JUnit XML.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md

use std::{fmt::Write as _, io, path::Path};

use serde::{Deserialize, Serialize};
use vcan_core::InterfaceStats;

use crate::{DirectionReport, LoopbackConfig};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub version: String,
    /// Seconds since the Unix epoch.
    pub started_unix_s: u64,
    /// True when no hardware was involved. Such a report is not evidence of physical transmission.
    pub simulated: bool,
    pub config: LoopbackConfig,
    pub adapters: Vec<AdapterReport>,
    pub elapsed_s: f64,
    pub frames_per_s: f64,
    /// Fraction of the bus occupied, estimated without stuff bits.
    pub bus_load: f64,
    pub directions: Vec<DirectionReport>,
    /// Frames on the test interfaces that were not part of the test.
    pub foreign_frames: u64,
    /// Frames the broker could not queue for the tester.
    pub tester_dropped: u64,
    pub cancelled: bool,
    pub passed: bool,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterReport {
    pub interface: String,
    pub serial: Option<String>,
    pub port: Option<String>,
    pub bitrate: u32,
    /// Counter changes during the test.
    pub stats: InterfaceStats,
}

impl Report {
    /// Sets `passed` and `failures` from the measurements.
    pub(crate) fn judge(&mut self) {
        let mut failures = Vec::new();
        for direction in &self.directions {
            for (name, count) in direction.problems() {
                failures.push(format!(
                    "{} to {}: {count} {name}",
                    direction.from, direction.to
                ));
            }
        }
        for adapter in &self.adapters {
            for (name, count) in [
                ("controller errors", adapter.stats.errors),
                ("receive overruns", adapter.stats.overruns),
                ("bus-off events", adapter.stats.bus_off),
            ] {
                if count > 0 {
                    failures.push(format!("{}: {count} {name}", adapter.interface));
                }
            }
        }
        if self.tester_dropped > 0 {
            failures.push(format!("tester lost {} frames", self.tester_dropped));
        }
        if self.cancelled {
            failures.push("cancelled".into());
        }
        self.passed = failures.is_empty() && self.directions.iter().all(|d| d.passed);
        self.failures = failures;
    }

    /// Writes the format named by the extension: `.json`, `.csv` or `.xml` (JUnit).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let extension = path.extension().and_then(|text| text.to_str());
        let text = match extension {
            Some("json") => serde_json::to_string_pretty(self)?,
            Some("csv") => self.to_csv(),
            Some("xml") => self.to_junit(),
            _ => {
                let text = "report name must end in .json, .csv or .xml";
                return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
            }
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text)
    }

    pub fn to_csv(&self) -> String {
        let mut text = String::from(
            "from,to,simulated,requested,sent,received,missing,duplicates,corrupted,\
             out_of_order,late,stale,tx_failed,latency_min_us,latency_mean_us,latency_p50_us,\
             latency_p95_us,latency_p99_us,latency_p99_9_us,latency_max_us,passed\n",
        );
        for d in &self.directions {
            let counts = [
                d.requested,
                d.sent,
                d.received,
                d.missing,
                d.duplicates,
                d.corrupted,
                d.out_of_order,
                d.late,
                d.stale,
                d.tx_failed,
            ]
            .map(|count| count.to_string())
            .join(",");
            let latency = d.latency_us.map_or(",,,,,,".to_owned(), |l| {
                format!(
                    "{},{:.1},{},{},{},{},{}",
                    l.min, l.mean, l.p50, l.p95, l.p99, l.p99_9, l.max
                )
            });
            let _ = writeln!(
                text,
                "{},{},{},{counts},{latency},{}",
                d.from, d.to, self.simulated, d.passed
            );
        }
        text
    }

    /// One test case per direction, plus one for the adapters and the tester.
    pub fn to_junit(&self) -> String {
        let suite = if self.simulated {
            "vcan-loopback-simulated"
        } else {
            "vcan-loopback"
        };
        let mut cases: Vec<(String, Vec<String>)> = Vec::new();
        for d in &self.directions {
            let prefix = format!("{} to {}", d.from, d.to);
            let own = self.failures.iter().filter(|f| f.starts_with(&prefix));
            cases.push((prefix.clone(), own.cloned().collect()));
        }
        let rest = self
            .failures
            .iter()
            .filter(|f| !cases.iter().any(|(name, _)| f.starts_with(name)));
        cases.push(("bus health".into(), rest.cloned().collect()));
        let failed = cases.iter().filter(|(_, f)| !f.is_empty()).count();
        let mut text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <testsuite name=\"{suite}\" tests=\"{}\" failures=\"{failed}\" time=\"{:.3}\">\n",
            cases.len(),
            self.elapsed_s
        );
        for (name, failures) in cases {
            let _ = write!(
                text,
                "  <testcase classname=\"{suite}\" name=\"{}\" time=\"{:.3}\"",
                escape(&name),
                self.elapsed_s
            );
            if failures.is_empty() {
                text += "/>\n";
            } else {
                let message = escape(&failures.join("; "));
                let _ = writeln!(
                    text,
                    ">\n    <failure message=\"{message}\"/>\n  </testcase>"
                );
            }
        }
        text + "</testsuite>\n"
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

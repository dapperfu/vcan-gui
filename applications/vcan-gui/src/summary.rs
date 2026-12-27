//! Purpose: Say in a few lines which channels are active and how busy they are.
//! Rationale: Windows shows at most 127 characters beside a tray icon, so idle channels share one line and busy ones get their own.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use vcan_core::InterfaceState;
use vcan_protocol::control::{BrokerStatus, InterfaceInfo};

/// The tooltip field of Windows holds 128 UTF-16 units with the closing zero.
const LIMIT: usize = 127;
/// Room kept for a last line such as "+12 more".
const MORE: usize = 9;
/// Longest line of idle channels while others are busy.
const IDLE: usize = 44;
const PERIOD: Duration = Duration::from_secs(1);

/// Frames received and sent.
type Frames = (u64, u64);

/// Turns the counters of the broker into frames per second.
#[derive(Default)]
pub struct Traffic {
    measured: Option<Instant>,
    counts: HashMap<String, Frames>,
    rates: HashMap<String, Frames>,
}

impl Traffic {
    /// Takes a new measurement once per second and otherwise does nothing.
    pub fn update(&mut self, broker: Option<&BrokerStatus>, now: Instant) {
        let elapsed = self.measured.map(|then| now.duration_since(then));
        if elapsed.is_some_and(|elapsed| elapsed < PERIOD) {
            return;
        }
        let seconds = elapsed.map_or(1.0, |elapsed| elapsed.as_secs_f64());
        let counts: HashMap<_, _> = broker
            .iter()
            .flat_map(|broker| &broker.interfaces)
            .map(|item| (item.name.clone(), (item.stats.rx, item.stats.tx)))
            .collect();
        self.rates = counts
            .iter()
            .filter_map(|(name, new)| {
                let old = self.counts.get(name)?;
                // The counters start again when the broker restarts.
                let rate =
                    |new: u64, old: u64| (new.saturating_sub(old) as f64 / seconds).round() as u64;
                Some((name.clone(), (rate(new.0, old.0), rate(new.1, old.1))))
            })
            .collect();
        self.counts = counts;
        self.measured = Some(now);
    }

    fn of(&self, name: &str) -> Frames {
        self.rates.get(name).copied().unwrap_or_default()
    }
}

/// True for an interface that should be running but is not.
pub fn has_problem(item: &InterfaceInfo) -> bool {
    matches!(
        item.state,
        InterfaceState::BusOff | InterfaceState::Disconnected | InterfaceState::Fault
    )
}

/// The text beside the tray icon.
pub fn text(broker: Option<&BrokerStatus>, traffic: &Traffic) -> String {
    let Some(broker) = broker else {
        return "Virtual CAN Manager\nThe broker is not running".into();
    };
    let mut lines: Vec<String> = broker
        .interfaces
        .iter()
        .filter(|item| has_problem(item))
        .map(|item| format!("{} {}", item.name, item.state))
        .collect();
    let active = broker
        .interfaces
        .iter()
        .filter(|item| item.state == InterfaceState::Active);
    let (idle, busy): (Vec<_>, Vec<_>) = active.partition(|item| traffic.of(&item.name) == (0, 0));
    lines.extend(busy.iter().map(|item| {
        let (rx, tx) = traffic.of(&item.name);
        let mut line = format!("{} {} / {}", item.name, short(rx), short(tx));
        let stats = &item.stats;
        for (count, name) in [
            (stats.errors + stats.tx_failed, "errors"),
            (stats.dropped + stats.overruns, "lost"),
        ] {
            if count > 0 {
                line += &format!(", {} {name}", short(count));
            }
        }
        line
    }));

    let title = match (busy.is_empty(), idle.is_empty()) {
        (true, true) => "No active CAN channel",
        (true, false) => "CAN: no traffic",
        (false, _) => "CAN frames/s, RX / TX",
    };
    let idle = (!idle.is_empty()).then(|| {
        let names: Vec<_> = idle.iter().map(|item| item.name.as_str()).collect();
        let room = if lines.is_empty() {
            LIMIT - title.len() - 1
        } else {
            IDLE
        };
        clip(&format!("Idle: {}", ranges(&names)), room)
    });
    fit(title, &lines, idle)
}

/// Joins as many lines as fit and counts the rest.
fn fit(title: &str, lines: &[String], last: Option<String>) -> String {
    let size = |line: &str| line.encode_utf16().count() + 1;
    let mut room = LIMIT - size(title) - last.as_deref().map_or(0, size);
    let mut text = title.to_owned();
    for (index, line) in lines.iter().enumerate() {
        let needed = if index + 1 == lines.len() { 0 } else { MORE };
        if size(line) + needed > room {
            text += &format!("\n+{} more", lines.len() - index);
            break;
        }
        room -= size(line);
        text += &format!("\n{line}");
    }
    if let Some(last) = last {
        text += &format!("\n{last}");
    }
    clip(&text, LIMIT)
}

/// Shortens a text to a number of UTF-16 units.
fn clip(text: &str, limit: usize) -> String {
    if text.encode_utf16().count() <= limit {
        return text.to_owned();
    }
    let mut used = 1;
    let mut short: String = text
        .chars()
        .take_while(|letter| {
            used += letter.len_utf16();
            used <= limit
        })
        .collect();
    short.push('…');
    short
}

/// Writes `vcan0, vcan1, vcan2` as `vcan0-2`.
fn ranges(names: &[&str]) -> String {
    let split = |name: &str| {
        let prefix = name.trim_end_matches(|letter: char| letter.is_ascii_digit());
        let number = name[prefix.len()..].parse::<u32>().ok();
        (prefix.to_owned(), number)
    };
    let mut groups: Vec<(&str, String, Option<u32>, u32)> = Vec::new();
    for name in names {
        let (prefix, number) = split(name);
        match groups.last_mut() {
            Some((_, group, Some(end), extra))
                if *group == prefix && end.checked_add(1) == number =>
            {
                *end += 1;
                *extra += 1;
            }
            _ => groups.push((name, prefix, number, 0)),
        }
    }
    let written: Vec<_> = groups
        .into_iter()
        .map(|(first, _, end, extra)| match end {
            Some(end) if extra > 0 => format!("{first}-{end}"),
            _ => first.to_owned(),
        })
        .collect();
    written.join(", ")
}

fn short(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..100_000 => format!("{:.1}k", count as f64 / 1e3),
        100_000..1_000_000 => format!("{}k", count / 1_000),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcan_core::InterfaceStats;

    fn interface(name: &str, state: InterfaceState, rx: u64, tx: u64) -> InterfaceInfo {
        InterfaceInfo {
            id: 0,
            name: name.into(),
            state,
            detail: None,
            clients: 0,
            stats: InterfaceStats {
                rx,
                tx,
                ..InterfaceStats::default()
            },
            physical: None,
        }
    }

    fn broker(interfaces: Vec<InterfaceInfo>) -> BrokerStatus {
        BrokerStatus {
            version: String::new(),
            pid: 0,
            uptime_s: 0,
            clients: 0,
            interfaces,
        }
    }

    /// Measures twice, two seconds apart, with counters starting at zero.
    fn after_two_seconds(end: &BrokerStatus) -> String {
        let mut start = end.clone();
        for item in &mut start.interfaces {
            item.stats = InterfaceStats::default();
        }
        let mut traffic = Traffic::default();
        let now = Instant::now();
        traffic.update(Some(&start), now);
        traffic.update(Some(end), now + Duration::from_secs(2));
        text(Some(end), &traffic)
    }

    #[test]
    fn lists_busy_idle_and_failed_channels() {
        let mut lossy = interface("vcan0", InterfaceState::Active, 20, 0);
        lossy.stats.dropped = 3;
        let status = broker(vec![
            interface("can0", InterfaceState::Active, 2468, 112),
            interface("can1", InterfaceState::Fault, 0, 0),
            lossy,
            interface("vcan1", InterfaceState::Active, 0, 0),
            interface("vcan2", InterfaceState::Active, 0, 0),
            interface("vcan3", InterfaceState::Down, 0, 0),
        ]);
        assert_eq!(
            after_two_seconds(&status),
            "CAN frames/s, RX / TX\ncan1 FAULT\ncan0 1.2k / 56\nvcan0 10 / 0, 3 lost\nIdle: vcan1-2"
        );
    }

    #[test]
    fn says_when_nothing_is_active() {
        let traffic = Traffic::default();
        assert_eq!(
            text(None, &traffic),
            "Virtual CAN Manager\nThe broker is not running"
        );
        let down = broker(vec![interface("can0", InterfaceState::Down, 5, 5)]);
        assert_eq!(text(Some(&down), &traffic), "No active CAN channel");
    }

    #[test]
    fn many_busy_channels_stay_within_the_limit() {
        for count in 1..40 {
            let mut interfaces: Vec<_> = (0..count)
                .map(|n| interface(&format!("vcan{n}"), InterfaceState::Active, 246_912, 9_999))
                .collect();
            interfaces.push(interface("a-long-idle-name", InterfaceState::Active, 0, 0));
            let text = after_two_seconds(&broker(interfaces));
            assert!(text.encode_utf16().count() <= LIMIT, "{text}");
            let shown = text.matches("vcan").count();
            assert!(shown >= count.min(4), "{text}");
            if shown < count {
                assert!(text.contains(&format!("+{} more", count - shown)), "{text}");
            }
            assert!(text.ends_with("Idle: a-long-idle-name"), "{text}");
        }
    }

    #[test]
    fn restarted_counters_are_not_traffic() {
        let old = broker(vec![interface("vcan0", InterfaceState::Active, 900, 900)]);
        let new = broker(vec![interface("vcan0", InterfaceState::Active, 0, 0)]);
        let mut traffic = Traffic::default();
        let now = Instant::now();
        traffic.update(Some(&old), now);
        traffic.update(Some(&new), now + PERIOD);
        assert_eq!(text(Some(&new), &traffic), "CAN: no traffic\nIdle: vcan0");
    }

    #[test]
    fn joins_neighbouring_names() {
        let names = ["can0", "can1", "vcan0", "vcan2", "vcan3", "vcan4", "bench"];
        assert_eq!(ranges(&names), "can0-1, vcan0, vcan2-4, bench");
    }

    #[test]
    fn clips_between_letters() {
        assert_eq!(clip("abcdef", 6), "abcdef");
        assert_eq!(clip("abcdefg", 6), "abcde…");
        assert_eq!(clip("ab😀cd", 4), "ab…");
    }
}

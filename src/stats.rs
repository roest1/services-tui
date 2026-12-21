//! What a running unit or container uses: CPU, memory, tasks and disk, read
//! every few seconds while the cursor rests on it, with the last two minutes
//! drawn as a line of bars.
//!
//! The CPU figure is worked out here, from two readings of the time it has had
//! on a CPU, because both systemd and podman give that total and neither says
//! what it is using now. 100% is one CPU, as in `top`.

use crate::cmd::{Cmd, Job, Manager};
use crate::draw::{bytes, colour, BLU};
use crate::units::props_of;
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How often it is read while the cursor is on it. Never through sudo: neither
/// command needs it, and a server's security log gets a line for each.
pub const EACH: Duration = Duration::from_secs(2);
/// Two minutes of it.
const KEPT: usize = 60;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    /// Time on a CPU since it started, in nanoseconds.
    pub cpu: Option<u64>,
    pub memory: Option<u64>,
    /// The most memory it has used. systemd 255 and later say so.
    pub peak: Option<u64>,
    pub tasks: Option<u64>,
    pub read: Option<u64>,
    pub written: Option<u64>,
}

impl Sample {
    fn any(&self) -> bool {
        self.cpu.is_some() || self.memory.is_some() || self.tasks.is_some()
    }
}

/// The readings of one unit or container, oldest first.
#[derive(Debug, Default)]
pub struct History {
    samples: VecDeque<(Instant, Sample)>,
}

impl History {
    pub fn add(&mut self, at: Instant, s: Sample) {
        if !s.any() {
            return;
        }
        if self.samples.len() == KEPT + 1 {
            self.samples.pop_front();
        }
        self.samples.push_back((at, s));
    }

    pub fn last(&self) -> Option<&Sample> {
        self.samples.back().map(|(_, s)| s)
    }

    /// The share of one CPU between each reading and the one before it.
    pub fn cpu(&self) -> Vec<f64> {
        let pairs = self.samples.iter().zip(self.samples.iter().skip(1));
        pairs
            .filter_map(|((t0, a), (t1, b))| {
                let wall = t1.duration_since(*t0).as_nanos() as f64;
                // A count that went down is a unit that was started again.
                let used = b.cpu?.checked_sub(a.cpu?)? as f64;
                (wall > 0.0).then(|| used / wall * 100.0)
            })
            .collect()
    }

    /// From the second reading on, so its bars stand under the CPU's.
    fn memory(&self) -> Vec<f64> {
        let of = |(_, s): &(Instant, Sample)| s.memory.map(|m| m as f64);
        self.samples.iter().skip(1).filter_map(of).collect()
    }

    /// Facts for the pane, by name, each `cells` wide at most with its name.
    pub fn lines(&self, cells: usize) -> Vec<(&'static str, String)> {
        let Some(last) = self.last() else {
            return Vec::new();
        };
        // Name, value and a gap before the bars.
        let room = cells.saturating_sub(9 + 9 + 1).min(40);
        let fact = |name, value: String, bars: String| {
            (name, format!("{value:<9} {bars}").trim_end().to_string())
        };
        let mut out = Vec::new();
        let cpu = self.cpu();
        if let Some(now) = cpu.last() {
            // 0 to one CPU, or more when it uses more than one.
            let top = cpu.iter().copied().fold(100.0, f64::max);
            out.push(fact("cpu", percent(*now), bars(&cpu, 0.0, top, room)));
        }
        if let Some(m) = last.memory {
            let seen = self.memory();
            let high = seen.iter().copied().fold(0.0, f64::max);
            let least = seen.iter().copied().fold(high, f64::min);
            // From half the most at least, so a few kilobytes either way is no
            // climb. All within 1% is a flat line, which would otherwise be a
            // row of full bars, as if it were at a limit.
            let low = match high - least <= high * 0.01 {
                true => high,
                false => least.min(high / 2.0),
            };
            out.push(fact("memory", bytes(m), bars(&seen, low, high, room)));
            // systemd 255 and later have it for nearly every unit, and nearly
            // always a few kilobytes above what it uses now.
            if let Some(p) = last.peak.filter(|&p| bytes(p) != bytes(m)) {
                out.push(("peak", bytes(p)));
            }
        }
        let (read, written) = (last.read.unwrap_or(0), last.written.unwrap_or(0));
        if read > 0 || written > 0 {
            out.push((
                "disk",
                format!("read {}, wrote {}", bytes(read), bytes(written)),
            ));
        }
        out
    }
}

/// Readings of the one thing under the cursor, taken every few seconds for as
/// long as it rests there and is running.
pub struct Watch<K> {
    key: Option<K>,
    pub history: History,
    job: Option<(K, Instant, Job<Sample>)>,
    asked: Option<Instant>,
}

impl<K> Default for Watch<K> {
    fn default() -> Self {
        Self {
            key: None,
            history: History::default(),
            job: None,
            asked: None,
        }
    }
}

impl<K: Clone + PartialEq + Send + 'static> Watch<K> {
    /// `on` is what to read, and how; `None` when nothing is to be read. True
    /// when a reading came in.
    pub fn tick(&mut self, on: Option<(K, Cmd)>, read: fn(&str) -> Sample) -> bool {
        let key = on.as_ref().map(|(k, _)| k.clone());
        if key != self.key {
            *self = Self {
                key,
                ..Self::default()
            };
        }
        if let Some((k, started, job)) = &self.job {
            let Some(got) = job.take() else {
                return false;
            };
            // Read somewhere between the two: half way is the best guess.
            let at = *started + started.elapsed() / 2;
            if Some(k) == self.key.as_ref() {
                self.history.add(at, got.unwrap_or_default());
            }
            self.job = None;
            return true;
        }
        let Some((k, cmd)) = on else {
            return false;
        };
        if self.asked.is_none_or(|t| t.elapsed() >= EACH) {
            self.asked = Some(Instant::now());
            let job = Job::new(move || read(&cmd.run().stdout));
            self.job = Some((k, Instant::now(), job));
        }
        false
    }

    pub fn of(&self, key: &K) -> Option<&History> {
        (self.key.as_ref() == Some(key)).then_some(&self.history)
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
}

/// `12%`, and `0.4%` for one that does little.
pub fn percent(p: f64) -> String {
    if p < 9.95 {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

/// The last `room` values as bars from `low` to `high`. All the same is a flat
/// line at the bottom: nothing is rising.
pub fn bars(values: &[f64], low: f64, high: f64, room: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.len() < 2 || room == 0 {
        return String::new();
    }
    let span = high - low;
    let line: String = values[values.len().saturating_sub(room)..]
        .iter()
        .map(|v| {
            let level = match span > high.abs() * 0.01 {
                true => ((v - low) / span * 7.0).round().clamp(0.0, 7.0) as usize,
                false => 0,
            };
            BARS[level]
        })
        .collect();
    colour(BLU, &line)
}

/// A number from `systemctl show`. `[not set]`, and the largest number there
/// is, are how it says it does not count this one.
fn number(v: Option<&String>) -> Option<u64> {
    v?.parse::<u64>().ok().filter(|&n| n < u64::MAX)
}

pub fn unit_cmd(manager: Manager, name: &str) -> Cmd {
    let props = "CPUUsageNSec,MemoryCurrent,MemoryPeak,TasksCurrent,IOReadBytes,IOWriteBytes";
    Cmd::systemctl(manager, ["show", "-p", props, "--", name])
}

pub fn of_unit(show: &str) -> Sample {
    let p = props_of(show);
    Sample {
        cpu: number(p.get("CPUUsageNSec")),
        memory: number(p.get("MemoryCurrent")),
        peak: number(p.get("MemoryPeak")),
        tasks: number(p.get("TasksCurrent")),
        read: number(p.get("IOReadBytes")),
        written: number(p.get("IOWriteBytes")),
    }
}

pub fn container_cmd(id: &str) -> Cmd {
    Cmd::new(["podman", "stats", "--no-stream", "--format", "json", id])
}

/// `podman stats` says it in words: `38.641631ms` and `274.4kB / 16.87GB`.
pub fn of_container(json: &str) -> Sample {
    let all: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    let Some(v) = all.first() else {
        return Sample::default();
    };
    let text = |k: &str| v[k].as_str().unwrap_or_default();
    let pair = |k: &str| {
        let (a, b) = text(k).split_once(" / ").unwrap_or_default();
        (size(a), size(b))
    };
    let (read, written) = pair("block_io");
    Sample {
        cpu: duration(text("cpu_time")),
        memory: size(text("mem_usage").split(" / ").next().unwrap_or_default()),
        tasks: text("pids").parse().ok(),
        read,
        written,
        ..Sample::default()
    }
}

/// A Go duration, `1h2m3.5s` or `120µs`, in nanoseconds.
pub fn duration(s: &str) -> Option<u64> {
    let mut total = 0.0;
    let mut rest = s.trim();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let n: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let scale = match &rest[..unit] {
            "h" => 3.6e12,
            "m" => 6e10,
            "s" => 1e9,
            "ms" => 1e6,
            "µs" | "us" => 1e3,
            "ns" => 1.0,
            _ => return None,
        };
        total += n * scale;
        rest = &rest[unit..];
    }
    Some(total as u64)
}

/// `274.4kB`, `16.87GB`, `0B`: powers of 1000, as podman writes them. And
/// `38.2MiB`, powers of 1024, as Docker writes them and the library they share
/// can.
pub fn size(s: &str) -> Option<u64> {
    let s = s.trim();
    let at = s.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let n: f64 = s[..at].parse().ok()?;
    let scale = match s[at..].trim() {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "PB" => 1e15,
        "KiB" => 1024.0,
        "MiB" => 1048576.0,
        "GiB" => 1073741824.0,
        "TiB" => 1099511627776.0,
        "PiB" => 1125899906842624.0,
        _ => return None,
    };
    Some((n * scale) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_core::width::unstyled;

    #[test]
    fn podman_says_it_in_words() {
        assert_eq!(duration("38.641631ms"), Some(38_641_631));
        assert_eq!(duration("1m2.5s"), Some(62_500_000_000));
        assert_eq!(duration("120µs"), Some(120_000));
        assert_eq!(duration(""), None);
        assert_eq!(size("274.4kB"), Some(274_400));
        assert_eq!(size("0B"), Some(0));
        assert_eq!(size("1.5GB"), Some(1_500_000_000));
        assert_eq!(size("2MiB"), Some(2 << 20));
        assert_eq!(size("1.5 KiB"), Some(1536));
        assert_eq!(size("3 furlongs"), None);
        let json = r#"[{"id":"988b","name":"web","cpu_time":"2s","mem_usage":"2MB / 16.87GB",
                        "block_io":"1kB / 0B","pids":"2"}]"#;
        let s = of_container(json);
        assert_eq!(
            (s.cpu, s.memory, s.tasks, s.read, s.written),
            (
                Some(2_000_000_000),
                Some(2_000_000),
                Some(2),
                Some(1000),
                Some(0)
            )
        );
        assert_eq!(of_container("[]"), Sample::default());
    }

    #[test]
    fn what_systemd_does_not_count_is_not_shown() {
        let s = of_unit(
            "CPUUsageNSec=5000\nMemoryCurrent=[not set]\nTasksCurrent=18446744073709551615",
        );
        assert_eq!((s.cpu, s.memory, s.tasks), (Some(5000), None, None));
    }

    #[test]
    fn the_cpu_is_worked_out_between_two_readings() {
        let t = Instant::now();
        let mut h = History::default();
        let at = |cpu| Sample {
            cpu: Some(cpu),
            memory: Some(1 << 20),
            ..Sample::default()
        };
        h.add(t, at(1_000_000_000));
        assert!(h.cpu().is_empty());
        assert_eq!(h.lines(80), [("memory", "1.0 MB".into())]);
        h.add(t + Duration::from_secs(2), at(1_240_000_000));
        assert_eq!(h.cpu(), [12.0]);
        // Started again: the count begins at nothing.
        h.add(t + Duration::from_secs(4), at(10));
        assert_eq!(h.cpu(), [12.0]);
        let lines: Vec<String> = h.lines(80).iter().map(|l| unstyled(&l.1).into()).collect();
        // The same memory all along: a flat line.
        assert_eq!(lines, ["12%", "1.0 MB    ▁▁"]);
        h.add(t + Duration::from_secs(6), Sample::default());
        assert_eq!(h.samples.len(), 3);
    }

    #[test]
    fn memory_climbs_and_its_peak_is_said_when_it_differs() {
        let t = Instant::now();
        let mut h = History::default();
        let at = |memory, peak| Sample {
            memory: Some(memory),
            peak: Some(peak),
            ..Sample::default()
        };
        // What systemd 255 says of a steady service: a peak a page above now.
        for i in 0..3 {
            h.add(t + Duration::from_secs(i), at(48_000_000, 48_004_096));
        }
        let lines: Vec<String> = h.lines(80).iter().map(|l| unstyled(&l.1).into()).collect();
        assert_eq!(lines, ["48 MB     ▁▁"]);
        h.add(t + Duration::from_secs(3), at(96_000_000, 120_000_000));
        let lines: Vec<String> = h.lines(80).iter().map(|l| unstyled(&l.1).into()).collect();
        assert_eq!(lines, ["96 MB     ▁▁█", "120 MB"]);
    }

    #[test]
    fn bars_rise_with_what_they_show() {
        let got = unstyled(&bars(&[0.0, 50.0, 100.0], 0.0, 100.0, 10)).into_owned();
        assert_eq!(got, "▁▅█");
        assert_eq!(unstyled(&bars(&[5.0, 5.0], 5.0, 5.0, 10)), "▁▁");
        assert_eq!(unstyled(&bars(&[1.0, 2.0, 3.0], 0.0, 3.0, 2)), "▆█");
        assert_eq!(bars(&[1.0], 0.0, 1.0, 10), "");
        assert_eq!(
            [percent(0.42), percent(12.04), percent(250.0)],
            ["0.4%", "12%", "250%"]
        );
    }
}

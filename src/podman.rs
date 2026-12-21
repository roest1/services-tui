//! What `podman` knows about your own containers, in the groups the unit list
//! has: what is failing, what is running, and the rest.
//!
//! Only yours: `podman` as you, never through sudo. A container that systemd
//! runs (Quadlet, or `podman generate systemd`) says which unit it is, and that
//! unit is what starts and stops it.

use crate::cmd::{Cmd, Manager};
use crate::units::props_of;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Failing,
    Running,
    Stopped,
}

impl Group {
    pub const ALL: [Group; 3] = [Self::Failing, Self::Running, Self::Stopped];

    pub fn name(self) -> &'static str {
        match self {
            Self::Failing => "failing",
            Self::Running => "running",
            Self::Stopped => "not running",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    /// `running`, `exited`, `created`, `paused`, and so on.
    pub state: String,
    /// What `podman ps` says, such as `Up 3 hours (healthy)`.
    pub status: String,
    pub exit_code: i64,
    pub started: Option<i64>,
    pub exited: Option<i64>,
    pub restarts: u64,
    /// The systemd unit that runs it.
    pub unit: Option<String>,
    /// Its unit is the system's, though the container is yours: one that
    /// `podman generate systemd` wrote, put in `/etc` with `User=`.
    pub system_unit: bool,
    pub pod: String,
    pub ports: Vec<String>,
    /// `podman stop` ended it, so how it ended is no failure.
    pub stopped_by_user: bool,
    pub oom_killed: bool,
    /// It is being started again right now, over and over.
    pub looping: bool,
}

impl Container {
    pub fn unhealthy(&self) -> bool {
        self.status.contains("(unhealthy)")
    }

    /// The systemd that runs its unit.
    pub fn manager(&self) -> Manager {
        match self.system_unit || unsafe { libc::geteuid() } == 0 {
            true => Manager::System,
            false => Manager::User,
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "running" | "paused" | "stopping")
    }

    pub fn group(&self) -> Group {
        let failed = self.state == "exited" && self.exit_code != 0 && !self.stopped_by_user;
        if failed || self.oom_killed || self.looping || self.unhealthy() {
            Group::Failing
        } else if self.running() {
            Group::Running
        } else {
            Group::Stopped
        }
    }

    /// Since when it is in this state.
    pub fn since(&self) -> Option<i64> {
        match self.running() {
            true => self.started,
            false => self.exited,
        }
    }
}

fn array(json: &str) -> Vec<Value> {
    serde_json::from_str(json).unwrap_or_default()
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

/// Before 1970 is how podman says never.
fn time(v: &Value) -> Option<i64> {
    v.as_i64().filter(|&t| t > 0)
}

/// `podman ps --all --format json`.
pub fn containers(json: &str) -> Vec<Container> {
    array(json)
        .iter()
        // A pod's own container, which holds its namespaces and runs nothing.
        .filter(|v| !v["IsInfra"].as_bool().unwrap_or(false))
        .map(|v| Container {
            id: text(v, "Id"),
            name: v["Names"][0].as_str().unwrap_or_default().to_string(),
            image: text(v, "Image"),
            state: text(v, "State"),
            status: text(v, "Status"),
            exit_code: v["ExitCode"].as_i64().unwrap_or(0),
            started: time(&v["StartedAt"]),
            exited: time(&v["ExitedAt"]),
            restarts: v["Restarts"].as_u64().unwrap_or(0),
            unit: v["Labels"]["PODMAN_SYSTEMD_UNIT"]
                .as_str()
                .map(String::from),
            pod: text(v, "PodName"),
            ports: ports(&v["Ports"]),
            ..Container::default()
        })
        .collect()
}

/// `8080->80/tcp`, as `podman ps` writes it.
fn ports(v: &Value) -> Vec<String> {
    let Some(all) = v.as_array() else {
        return Vec::new();
    };
    all.iter()
        .map(|p| {
            let n = |k: &str| p[k].as_u64().unwrap_or(0);
            let (host, inside, range) = (n("host_port"), n("container_port"), n("range").max(1));
            let proto = p["protocol"].as_str().unwrap_or("tcp");
            let ip = p["host_ip"].as_str().filter(|ip| !ip.is_empty());
            let ip = ip.map(|ip| format!("{ip}:")).unwrap_or_default();
            match range {
                1 => format!("{ip}{host}->{inside}/{proto}"),
                r => format!(
                    "{ip}{host}-{}->{inside}-{}/{proto}",
                    host + r - 1,
                    inside + r - 1
                ),
            }
        })
        .collect()
}

/// What `podman ps` does not say: whether it was stopped on purpose, or for
/// want of memory.
pub fn with_inspect(all: &mut [Container]) {
    let ids: Vec<String> = all
        .iter()
        .filter(|c| worth_inspecting(c))
        .map(|c| c.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let args = ["container", "inspect", "--format", "json"].map(String::from);
    let argv = ["podman".to_string()].into_iter().chain(args).chain(ids);
    let o = Cmd::new(argv).run();
    inspected(all, &o.stdout);
}

/// The ones that ended with an error, and those podman restarted: one that
/// was looping and ended well when stopped would be looping for another minute.
fn worth_inspecting(c: &Container) -> bool {
    c.state == "exited" && (c.exit_code != 0 || c.restarts > 0)
}

pub fn inspected(all: &mut [Container], json: &str) {
    for v in array(json) {
        let id = text(&v, "Id");
        if let Some(c) = all.iter_mut().find(|c| c.id == id) {
            let state = &v["State"];
            c.stopped_by_user = state["StoppedByUser"].as_bool().unwrap_or(false);
            c.oom_killed = state["OOMKilled"].as_bool().unwrap_or(false);
        }
    }
}

pub fn list_cmd() -> Cmd {
    Cmd::new(["podman", "ps", "--all", "--format", "json"])
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub containers: Vec<Container>,
    /// What podman said, when it said no.
    pub error: Option<String>,
}

pub fn snapshot() -> Snapshot {
    let o = list_cmd().run();
    if !o.ok {
        return Snapshot {
            containers: Vec::new(),
            error: Some(o.stderr),
        };
    }
    let mut containers = containers(&o.stdout);
    with_inspect(&mut containers);
    with_managers(&mut containers);
    Snapshot {
        containers,
        error: None,
    }
}

/// One container, asked again: `Ok(None)` once it is gone, and `Err` when
/// podman did not answer, which says nothing about whether it is there.
pub fn one(id: &str) -> Result<Option<Container>, String> {
    let filter = format!("id={id}");
    let o = Cmd::new([
        "podman", "ps", "--all", "--format", "json", "--filter", &filter,
    ])
    .run();
    if !o.ok {
        return Err(o.stderr);
    }
    let Some(mut found) = containers(&o.stdout).into_iter().find(|c| c.id == id) else {
        return Ok(None);
    };
    with_inspect(std::slice::from_mut(&mut found));
    Ok(Some(found))
}

/// Units your own systemd has answered for. One it does not know is asked
/// again each time: it may be installed later, and there are few of them.
static YOURS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Which systemd runs each one's unit: yours, unless it does not know the
/// unit. Asked, because a system unit with `User=` runs a container that is
/// yours, and `systemctl --user` would find nothing to start or stop.
fn with_managers(all: &mut [Container]) {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let mut yours = YOURS.lock().unwrap_or_else(|e| e.into_inner());
    let asked: BTreeSet<String> = all
        .iter()
        .filter_map(|c| c.unit.clone())
        .filter(|u| !yours.contains(u))
        .collect();
    if asked.is_empty() {
        return;
    }
    let args = ["show", "-p", "Id,LoadState", "--"].map(String::from);
    let o = Cmd::systemctl(Manager::User, args.into_iter().chain(asked)).run();
    // No answer, as with no user bus, says nothing: each stays your own.
    if !o.ok {
        return;
    }
    let (known, unknown) = load_states(&o.stdout);
    yours.extend(known);
    for c in all.iter_mut() {
        c.system_unit = c.unit.as_ref().is_some_and(|u| unknown.contains(u));
    }
}

/// `systemctl show -p Id,LoadState` of several units: those systemd knows, and
/// those it does not.
fn load_states(show: &str) -> (Vec<String>, Vec<String>) {
    let mut out = (Vec::new(), Vec::new());
    for p in show.split("\n\n").map(props_of) {
        let (Some(id), Some(load)) = (p.get("Id"), p.get("LoadState")) else {
            continue;
        };
        match load.as_str() {
            "not-found" => out.1.push(id.clone()),
            _ => out.0.push(id.clone()),
        }
    }
    out
}

/// Whether `podman` is on PATH, found as a shell would and without running it.
pub fn installed() -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|d| {
        std::fs::metadata(d.join("podman"))
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// Why a container is not running, in words, where that is known.
pub fn why(c: &Container) -> Option<String> {
    if c.oom_killed {
        return Some("It used more memory than it may, and was ended.".into());
    }
    if c.unhealthy() {
        return Some("Its health check fails.".into());
    }
    if c.state != "exited" || c.exit_code == 0 {
        return None;
    }
    if c.stopped_by_user {
        return Some(match c.exit_code {
            137 => "It was stopped, and did not end when asked: it was killed.".into(),
            _ => "It was stopped.".into(),
        });
    }
    Some(match c.exit_code {
        125 => "podman could not start it. Run it again by hand to see why.".into(),
        126 => "Its command could not be run: it is not executable.".into(),
        127 => "Its command is not in the image.".into(),
        137 => "It was killed, by signal 9.".into(),
        139 => "It crashed: signal 11, a segmentation fault.".into(),
        143 => "It was ended by signal 15, TERM.".into(),
        // Linux has signals 1 to 64. Above that it is a status, as 255 is
        // from `exit(-1)`.
        n @ 129..=192 => format!("It was ended by signal {}.", n - 128),
        n => format!("Its program ended with an error, status {n}."),
    })
}

/// One line of `podman logs --timestamps`.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Seconds since 1970.
    pub at: i64,
    pub text: String,
}

pub fn logs_cmd(id: &str, tail: usize) -> Cmd {
    let n = tail.to_string();
    Cmd::new(["podman", "logs", "--timestamps", "--tail", &n, id])
}

/// Its stdout and stderr, which podman gives back on its own two, in the order
/// they were written. By time and not by the text: Go leaves the zeros off the
/// end of a fraction, so `52Z` would sort after `52.9Z`, and the offset is
/// local and changes with the clocks.
pub fn lines(stdout: &str, stderr: &str) -> Vec<Line> {
    let read = |all: &str| -> Vec<((i64, u32), Line)> {
        all.lines()
            .filter_map(|l| {
                let (stamp, text) = l.split_once(' ').unwrap_or((l, ""));
                let at = instant(stamp)?;
                let line = Line {
                    at: at.0,
                    text: text.to_string(),
                };
                Some((at, line))
            })
            .collect()
    };
    let mut all = read(stdout);
    all.extend(read(stderr));
    // Stable: two lines of one at the same time stay in its order.
    all.sort_by_key(|l| l.0);
    all.into_iter().map(|(_, l)| l).collect()
}

/// `2026-12-21T10:12:52.669131983Z` or `...+01:00`, in seconds since 1970.
pub fn rfc3339(s: &str) -> Option<i64> {
    instant(s).map(|t| t.0)
}

/// The same, as seconds since 1970 and the nanoseconds after them.
fn instant(s: &str) -> Option<(i64, u32)> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, se) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if s.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let rest = &s[19..];
    let (nanos, zone) = match rest.strip_prefix('.') {
        Some(f) => {
            let digits = f.find(|c: char| !c.is_ascii_digit()).unwrap_or(f.len());
            let fraction = f.get(..digits.min(9))?;
            let nanos = format!("{fraction:0<9}").parse::<u32>().ok()?;
            (nanos, &f[digits..])
        }
        None => (0, rest),
    };
    let offset = match zone {
        "Z" => 0,
        z if z.len() == 6 && (z.starts_with('+') || z.starts_with('-')) => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let hh: i64 = z.get(1..3)?.parse().ok()?;
            let mm: i64 = z.get(4..6)?.parse().ok()?;
            sign * (hh * 3600 + mm * 60)
        }
        _ => return None,
    };
    let seconds = days(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - offset;
    Some((seconds, nanos))
}

/// Days from 1970-01-01 to a date, by Howard Hinnant's method.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    const PS: &str = r#"[
      {"Id":"a1","Names":["web"],"Image":"docker.io/library/nginx:latest","State":"running",
       "Status":"Up 3 hours (healthy)","ExitCode":0,"StartedAt":1797800000,"ExitedAt":-62135596800,
       "Restarts":0,"Labels":{"PODMAN_SYSTEMD_UNIT":"web.service"},"PodName":"",
       "Ports":[{"host_ip":"","container_port":80,"host_port":8080,"range":1,"protocol":"tcp"}],
       "IsInfra":false},
      {"Id":"b2","Names":["bad"],"Image":"busybox","State":"exited","Status":"Exited (3) 1 second ago",
       "ExitCode":3,"StartedAt":1797847969,"ExitedAt":1797847970,"Labels":null,"Ports":null},
      {"Id":"c3","Names":["stopped"],"Image":"busybox","State":"exited","ExitCode":137,"Labels":null},
      {"Id":"d4","Names":["pod-infra"],"State":"running","IsInfra":true}]"#;

    #[test]
    fn what_podman_ps_says() {
        let all = containers(PS);
        assert_eq!(all.len(), 3);
        let web = &all[0];
        assert_eq!(web.unit.as_deref(), Some("web.service"));
        assert_eq!(web.ports, ["8080->80/tcp"]);
        assert_eq!((web.started, web.exited), (Some(1797800000), None));
        assert_eq!(web.group(), Group::Running);
        assert_eq!(all[1].group(), Group::Failing);
        assert_eq!(all[1].since(), Some(1797847970));
    }

    #[test]
    fn a_unit_your_systemd_does_not_know_is_the_systems() {
        let show = "Id=web.service\nLoadState=loaded\n\nId=app.service\nLoadState=not-found\n";
        let (known, unknown) = load_states(show);
        assert_eq!(
            (known, unknown),
            (vec!["web.service".into()], vec!["app.service".into()])
        );
        let c = Container {
            system_unit: true,
            ..Container::default()
        };
        assert_eq!(c.manager(), Manager::System);
    }

    #[test]
    fn a_container_that_was_stopped_did_not_fail() {
        let mut all = containers(PS);
        assert_eq!(all[2].group(), Group::Failing);
        inspected(
            &mut all,
            r#"[{"Id":"c3","State":{"StoppedByUser":true,"OOMKilled":false}}]"#,
        );
        assert_eq!(all[2].group(), Group::Stopped);
        assert!(why(&all[2]).unwrap().contains("did not end when asked"));
        assert!(why(&all[1]).unwrap().contains("status 3"));
        assert_eq!(why(&all[0]), None);
        let ended = |exit_code| Container {
            state: "exited".into(),
            exit_code,
            ..Container::default()
        };
        assert!(why(&ended(130)).unwrap().contains("signal 2"));
        assert!(why(&ended(255)).unwrap().contains("status 255"));
    }

    #[test]
    fn a_loop_that_ended_well_is_asked_whether_it_was_stopped() {
        let c = |exit_code, restarts| Container {
            state: "exited".into(),
            exit_code,
            restarts,
            ..Container::default()
        };
        assert!(worth_inspecting(&c(0, 4)) && worth_inspecting(&c(1, 0)));
        assert!(!worth_inspecting(&c(0, 0)));
    }

    #[test]
    fn stdout_and_stderr_in_the_order_they_were_written() {
        let out = "2026-12-21T10:12:52.669131983Z hello\n2026-12-21T10:12:54Z again";
        let err = "2026-12-21T10:12:53.1Z oops";
        let all = lines(out, err);
        let got: Vec<&str> = all.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(got, ["hello", "oops", "again"]);
    }

    #[test]
    fn times_sort_as_times_and_not_as_text() {
        // Go writes no zeros at the end of a fraction, and `Z` sorts after `.`.
        let out = "2026-12-21T10:12:52Z first\n2026-12-21T10:12:52.19Z third";
        let err = "2026-12-21T10:12:52.1Z second";
        let got: Vec<String> = lines(out, err).into_iter().map(|l| l.text).collect();
        assert_eq!(got, ["first", "second", "third"]);
        // The clocks went back an hour between the two.
        let out = "2026-11-01T01:30:00-04:00 before\n2026-11-01T01:10:00-05:00 after";
        let got: Vec<String> = lines(out, "").into_iter().map(|l| l.text).collect();
        assert_eq!(got, ["before", "after"]);
        assert_eq!(
            instant("2026-12-21T10:12:52.5Z").map(|t| t.1),
            Some(500_000_000)
        );
    }

    #[test]
    fn times_as_podman_writes_them() {
        assert_eq!(rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339("2026-12-21T10:12:52.669131983Z"), Some(1797847972));
        assert_eq!(rfc3339("2026-12-21T11:12:52+01:00"), Some(1797847972));
        assert_eq!(rfc3339("2000-02-29T00:00:00Z"), Some(951782400));
        assert_eq!(rfc3339("not a time"), None);
    }
}

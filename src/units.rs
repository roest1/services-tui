//! What `systemctl` knows, as a list worth reading.
//!
//! `systemctl list-units` on a server is some 200 lines, nearly all of them the
//! distribution's. The four groups here are the order a person asks in: what is
//! broken, what I put here, what else is running, and the rest.

use crate::cmd::{Cmd, Manager};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Failing,
    Local,
    Running,
    Stopped,
}

impl Group {
    pub const ALL: [Group; 4] = [Self::Failing, Self::Local, Self::Running, Self::Stopped];

    pub fn name(self) -> &'static str {
        match self {
            Self::Failing => "failing",
            Self::Local => "yours",
            Self::Running => "running",
            Self::Stopped => "not running",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unit {
    pub name: String,
    pub user: bool,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub description: String,
    /// `enabled`, `static`, and so on; empty for one with no file.
    pub file_state: String,
    /// Its file was put on this machine by a person and not by a package.
    pub local: bool,
    /// How often systemd started it again by itself.
    pub restarts: u64,
    /// It is being started again right now, over and over.
    pub looping: bool,
    /// When it came to be in this state.
    pub since: Option<i64>,
    /// A timer's next and last run.
    pub next: Option<i64>,
    pub last: Option<i64>,
}

pub type Key = (Manager, String);

impl Unit {
    pub fn manager(&self) -> Manager {
        if self.user {
            Manager::User
        } else {
            Manager::System
        }
    }

    pub fn key(&self) -> Key {
        (self.manager(), self.name.clone())
    }

    pub fn group(&self) -> Group {
        if self.active == "failed" || self.looping {
            Group::Failing
        } else if self.local {
            Group::Local
        } else if matches!(self.active.as_str(), "active" | "activating" | "reloading") {
            Group::Running
        } else {
            Group::Stopped
        }
    }

    /// `systemctl` takes a name without `.service`, and so does a reader.
    pub fn short(&self) -> &str {
        self.name.strip_suffix(".service").unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Service,
    Timer,
    Socket,
    All,
}

impl Kind {
    pub fn next(self) -> Self {
        match self {
            Self::Service => Self::Timer,
            Self::Timer => Self::Socket,
            Self::Socket => Self::All,
            Self::All => Self::Service,
        }
    }

    /// For `--type`. "All" leaves out devices and slices, which are the kernel's
    /// and systemd's own bookkeeping: 130 of 530 units on a laptop.
    pub fn types(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Timer => "timer",
            Self::Socket => "socket",
            Self::All => "service,timer,socket,target,mount,automount,path,swap",
        }
    }
}

/// What changes rarely and takes systemd a while to say.
#[derive(Debug, Clone, Default)]
pub struct Files {
    /// Where a person's unit files are, by manager.
    dirs: HashMap<Manager, Vec<String>>,
    /// Unit and state, as `list-unit-files` has them.
    states: HashMap<Key, String>,
    kind: Option<Kind>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub units: Vec<Unit>,
    pub files: Files,
    /// Managers that did not answer, with what was said.
    pub silent: Vec<(Manager, String)>,
}

/// Everything, from every manager in `managers`. `files` is the last answer, to
/// be used again unless `afresh`. `looping` are units whose count of restarts
/// is asked for, whatever their row says.
pub fn snapshot(
    managers: &[Manager],
    kind: Kind,
    mut files: Files,
    afresh: bool,
    looping: &HashSet<Key>,
) -> Snapshot {
    let afresh = afresh || files.kind != Some(kind);
    if afresh {
        files.states.clear();
        files.kind = Some(kind);
    }
    let mut out = Snapshot::default();
    for &m in managers {
        let types = format!("--type={}", kind.types());
        let listed = Cmd::systemctl(m, ["list-units", "--all", &types, "-o", "json"]).run();
        if !listed.ok {
            out.silent.push((m, listed.stderr));
            continue;
        }
        if afresh {
            let o = Cmd::systemctl(m, ["list-unit-files", &types, "-o", "json"]).run();
            for (name, state) in unit_files(&o.stdout) {
                files.states.insert((m, name), state);
            }
        }
        let dirs = files.dirs.entry(m).or_insert_with(|| {
            let o = Cmd::systemctl(m, ["show", "-p", "UnitPath", "--value"]).run();
            yours(&o.stdout)
        });
        let mine = in_dirs(dirs);
        let mut units = merged(&listed.stdout, m, &files.states, &mine);
        if matches!(kind, Kind::Timer | Kind::All) {
            let o = Cmd::systemctl(m, ["list-timers", "--all", "-o", "json"]).run();
            with_timers(&mut units, &o.stdout);
        }
        with_history(&mut units, m, looping);
        out.units.extend(units);
    }
    out.files = files;
    out
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn array(json: &str) -> Vec<Value> {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn unit_files(json: &str) -> Vec<(String, String)> {
    array(json)
        .iter()
        .map(|v| (text(v, "unit_file"), text(v, "state")))
        // A template is a pattern for units and not one that can be started.
        .filter(|(name, _)| !name.is_empty() && !name.contains("@."))
        .collect()
}

/// The loaded units and the files nothing has loaded yet, once each.
pub fn merged(
    json: &str,
    manager: Manager,
    files: &HashMap<Key, String>,
    mine: &HashSet<String>,
) -> Vec<Unit> {
    let mut seen = HashSet::new();
    let mut units: Vec<Unit> = array(json)
        .iter()
        .map(|v| Unit {
            name: text(v, "unit"),
            load: text(v, "load"),
            active: text(v, "active"),
            sub: text(v, "sub"),
            description: text(v, "description"),
            ..Unit::default()
        })
        // Named by another unit, and there is no such unit.
        .filter(|u| u.load != "not-found")
        .inspect(|u| {
            seen.insert(u.name.clone());
        })
        .collect();
    for (m, name) in files.keys() {
        // An alias is another name for a unit that is in the list already.
        let alias = files[&(*m, name.clone())] == "alias";
        if *m == manager && !alias && !seen.contains(name) {
            units.push(Unit {
                name: name.clone(),
                load: "loaded".into(),
                active: "inactive".into(),
                sub: "dead".into(),
                ..Unit::default()
            });
        }
    }
    for u in &mut units {
        u.user = manager == Manager::User;
        u.file_state = files.get(&u.key()).cloned().unwrap_or_default();
        u.local = mine.contains(&u.name) || template(&u.name).is_some_and(|t| mine.contains(&t));
        u.looping = u.sub.starts_with("auto-restart");
    }
    units
}

/// Where packages put unit files: what is in them is not yours.
const PACKAGED: [&str; 4] = ["/usr/lib", "/usr/share", "/lib", "/var/lib/flatpak"];

fn packaged(p: &Path) -> bool {
    PACKAGED.iter().any(|d| p.starts_with(d))
}

/// `worker@.service` for `worker@1.service`: the file an instance is made from.
fn template(name: &str) -> Option<String> {
    let (head, rest) = name.split_once('@')?;
    let (instance, kind) = rest.rsplit_once('.')?;
    (!instance.is_empty()).then(|| format!("{head}@.{kind}"))
}

/// The folders of systemd's own search path that a person's files are in. Asked
/// of systemd, so a machine that keeps them elsewhere is read right.
pub fn yours(unit_path: &str) -> Vec<String> {
    let theirs = |d: &str| {
        packaged(Path::new(d))
            // Made by a running program, and the desktop's autostart entries.
            || ["/transient", "/generator.late", ".control", ".attached"]
                .iter()
                .any(|p| d.ends_with(p))
    };
    unit_path
        .split_whitespace()
        .filter(|d| !theirs(d))
        .map(String::from)
        .collect()
}

/// The units whose file is in one of `dirs`. A link back into a package's
/// folder is how a unit is enabled or given another name, and one to /dev/null
/// is how it is masked. Neither makes it yours.
pub fn in_dirs(dirs: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for entry in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()) {
        for e in entry.flatten() {
            // `/lib` too, where it is not a link to `/usr/lib`.
            let theirs = |p: &Path| packaged(p) || p.starts_with("/dev");
            let file = std::fs::canonicalize(e.path());
            if file.is_ok_and(|p| p.is_file() && !theirs(&p)) {
                out.insert(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// 0 is how systemd says never.
fn seconds(v: &Value) -> Option<i64> {
    v.as_i64().filter(|&us| us > 0).map(|us| us / 1_000_000)
}

pub fn with_timers(units: &mut [Unit], json: &str) {
    for v in array(json) {
        let name = text(&v, "unit");
        if let Some(u) = units.iter_mut().find(|u| u.name == name) {
            u.next = seconds(&v["next"]);
            u.last = seconds(&v["last"]);
        }
    }
}

/// How long and how often, for the units whose row says so, and those in
/// `looping`. Not for all of them: that takes systemd most of a second
/// (`AGENTS.md`, "Measured").
fn with_history(units: &mut [Unit], manager: Manager, looping: &HashSet<Key>) {
    let names: Vec<String> = units
        .iter()
        .filter(|u| {
            let shown = matches!(u.group(), Group::Failing | Group::Local);
            u.active != "inactive" && (shown || looping.contains(&u.key()))
        })
        .map(|u| u.name.clone())
        .collect();
    if names.is_empty() {
        return;
    }
    let props = [
        "show",
        "--timestamp=unix",
        "-p",
        "Id,NRestarts,StateChangeTimestamp",
        "--",
    ];
    let args = props.iter().map(|s| s.to_string()).chain(names);
    let o = Cmd::systemctl(manager, args).run();
    for block in o.stdout.split("\n\n") {
        let p = props_of(block);
        let Some(u) = p
            .get("Id")
            .and_then(|id| units.iter_mut().find(|u| &u.name == id))
        else {
            continue;
        };
        u.restarts = p.get("NRestarts").and_then(|n| n.parse().ok()).unwrap_or(0);
        u.since = p.get("StateChangeTimestamp").and_then(|t| unix(t));
    }
}

/// Which systemd has a unit of this name, asked of both and never through
/// sudo. `None` when both have one, or neither, as for a unit removed since
/// its log was written: then the log is asked of both.
pub fn whose(name: &str) -> Option<Manager> {
    let knows = |m| {
        let o = Cmd::systemctl(m, ["show", "-p", "LoadState", "--", name]).run();
        o.ok && props_of(&o.stdout)
            .get("LoadState")
            .is_some_and(|s| s != "not-found")
    };
    match (knows(Manager::System), knows(Manager::User)) {
        (true, false) => Some(Manager::System),
        (false, true) => Some(Manager::User),
        _ => None,
    }
}

/// `@1797530782`, which is what `--timestamp=unix` writes.
pub fn unix(t: &str) -> Option<i64> {
    t.strip_prefix('@')?.parse().ok().filter(|&t| t > 0)
}

/// `systemctl show`, as what it says each thing is.
pub fn props_of(show: &str) -> HashMap<String, String> {
    show.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = r#"[
        {"unit":"web.service","load":"loaded","active":"active","sub":"running","description":"Web"},
        {"unit":"ghost.service","load":"not-found","active":"inactive","sub":"dead","description":"ghost"},
        {"unit":"loop.service","load":"loaded","active":"activating","sub":"auto-restart","description":"Loop"},
        {"unit":"mine.service","load":"loaded","active":"inactive","sub":"dead","description":"Mine"},
        {"unit":"broken.service","load":"loaded","active":"failed","sub":"failed","description":"Broken"}]"#;

    fn files() -> HashMap<Key, String> {
        [
            ("web.service", "enabled"),
            ("asleep.service", "disabled"),
            ("other-name.service", "alias"),
        ]
        .map(|(n, s)| ((Manager::System, n.to_string()), s.to_string()))
        .into()
    }

    #[test]
    fn the_groups_are_the_order_a_person_asks_in() {
        let mine = HashSet::from(["mine.service".to_string()]);
        let units = merged(LISTED, Manager::System, &files(), &mine);
        let of = |n: &str| units.iter().find(|u| u.name == n).map(Unit::group);
        assert_eq!(of("broken.service"), Some(Group::Failing));
        // It is "activating", and `systemctl --failed` does not list it.
        assert_eq!(of("loop.service"), Some(Group::Failing));
        assert_eq!(of("mine.service"), Some(Group::Local));
        assert_eq!(of("web.service"), Some(Group::Running));
        // Nothing loaded it, and it can be started.
        assert_eq!(of("asleep.service"), Some(Group::Stopped));
        assert_eq!(of("ghost.service"), None);
        assert_eq!(of("other-name.service"), None);
        assert_eq!(units.len(), 5);
    }

    #[test]
    fn an_instance_of_your_template_is_yours() {
        let json = r#"[{"unit":"worker@1.service","load":"loaded","active":"active","sub":"running"},
                       {"unit":"getty@tty1.service","load":"loaded","active":"active","sub":"running"}]"#;
        let mine = HashSet::from(["worker@.service".to_string()]);
        let units = merged(json, Manager::System, &HashMap::new(), &mine);
        let groups: Vec<Group> = units.iter().map(Unit::group).collect();
        assert_eq!(groups, [Group::Local, Group::Running]);
        assert_eq!(template("web.service"), None);
        assert_eq!(template("@.service"), None);
    }

    #[test]
    fn another_managers_files_are_not_this_ones() {
        let units = merged("[]", Manager::User, &files(), &HashSet::new());
        assert!(units.is_empty());
    }

    #[test]
    fn a_template_is_not_a_unit() {
        let json = r#"[{"unit_file":"getty@.service","state":"enabled","preset":null},
                       {"unit_file":"a.service","state":"static","preset":null}]"#;
        assert_eq!(unit_files(json), [("a.service".into(), "static".into())]);
    }

    #[test]
    fn packages_folders_are_not_yours() {
        let path = "/etc/systemd/system /run/systemd/transient /run/systemd/generator \
                    /usr/local/lib/systemd/system /usr/lib/systemd/system /run/systemd/generator.late";
        assert_eq!(
            yours(path),
            [
                "/etc/systemd/system",
                "/run/systemd/generator",
                "/usr/local/lib/systemd/system"
            ]
        );
    }

    #[test]
    fn a_link_into_a_package_does_not_make_it_yours() {
        let dir = std::env::temp_dir().join(format!("services-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.service"), "").unwrap();
        let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, dir.join(name)).unwrap();
        link("/dev/null", "masked.service");
        link("/usr/lib/os-release", "packaged.service");
        assert!(packaged(Path::new("/lib/systemd/system/a.service")));
        assert!(!packaged(Path::new("/usr/lib64/a.service")));
        link(dir.join("mine.service").to_str().unwrap(), "linked.service");
        link("/no/such/file", "broken.service");
        let mut got: Vec<String> = in_dirs(&[dir.to_string_lossy().into()])
            .into_iter()
            .collect();
        got.sort();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, ["linked.service", "mine.service"]);
    }

    #[test]
    fn a_timer_that_never_ran_has_no_last_time() {
        let mut units = vec![Unit {
            name: "a.timer".into(),
            ..Unit::default()
        }];
        with_timers(
            &mut units,
            r#"[{"next":1797531521366647,"last":0,"unit":"a.timer"}]"#,
        );
        assert_eq!((units[0].next, units[0].last), (Some(1797531521), None));
    }

    #[test]
    fn times_and_properties() {
        assert_eq!(
            [unix("@1797530782"), unix("@0"), unix(""), unix("n/a")],
            [Some(1797530782), None, None, None]
        );
        let p = props_of("ExecStart={ path=/bin/a ; argv[]=/bin/a b=c }\nResult=success");
        assert_eq!(p["ExecStart"], "{ path=/bin/a ; argv[]=/bin/a b=c }");
        assert_eq!(p["Result"], "success");
    }
}

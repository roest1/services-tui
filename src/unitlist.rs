//! The `systemctl` screen: every unit in the order a person asks about them,
//! and beside it what there is to know about one.

use crate::act::{Act, Verb};
use crate::cmd::{Cmd, Job, Manager};
use crate::draw::{
    bytes, clock, colour, day, now, span, thousands, wrapped, BLU, BOLD, DIM, FAINT, GRN, GRY, OFF,
    RED, YEL,
};
use crate::journal::{entry, Entry};
use crate::log::Log;
use crate::stats::{self, Watch};
use crate::sudo::Sudo;
use crate::text::Text;
use crate::units::{props_of, snapshot, unix, Files, Group, Key, Kind, Snapshot, Unit};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tui_core::{Action, CommandLine, Flow, Pane, Row, Screen, Tick};

const EACH: Duration = Duration::from_secs(3);
/// Unit files change when somebody changes them, and take longer to list.
const FILES_EACH: Duration = Duration::from_secs(30);
/// How long the cursor rests on a row before anything is run for it.
const REST: Duration = Duration::from_millis(180);
const DETAIL_EACH: Duration = Duration::from_secs(5);
/// A unit that systemd started again this recently is looping, also in the
/// moments it is up.
const LOOPS: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Head(Group),
    Unit(usize),
    Blank,
}

#[derive(Default, Clone)]
struct Detail {
    props: HashMap<String, String>,
    log: Vec<Entry>,
    /// What was said in place of the log, when it could not be read.
    refused: Option<String>,
}

pub struct UnitList {
    sudo: Sudo,
    kind: Kind,
    managers: Vec<Manager>,
    units: Vec<Unit>,
    silent: Vec<(Manager, String)>,
    files: Files,
    job: Option<Job<Snapshot>>,
    asked: Option<Instant>,
    files_at: Option<Instant>,
    closed: HashSet<Group>,
    lines: Vec<Line>,
    /// What the cursor is on, and since when.
    on: Option<(Key, Instant)>,
    /// The group whose name the cursor is on, so a refresh leaves it there.
    head: Option<Group>,
    sel: usize,
    /// The state it was read in goes with it: another one is another answer.
    detail: Option<(Key, String, Detail, Instant)>,
    reading: Option<(Key, String, Job<Detail>)>,
    restarts: HashMap<Key, (u64, Option<Instant>)>,
    watch: Watch<Key>,
}

impl UnitList {
    pub fn new(sudo: Sudo) -> Self {
        Self {
            sudo,
            kind: Kind::Service,
            managers: vec![Manager::System, Manager::User],
            units: Vec::new(),
            silent: Vec::new(),
            files: Files::default(),
            job: None,
            asked: None,
            files_at: None,
            closed: HashSet::new(),
            lines: Vec::new(),
            on: None,
            head: None,
            sel: 0,
            detail: None,
            reading: None,
            restarts: HashMap::new(),
            watch: Watch::default(),
        }
    }

    fn unit(&self, sel: usize) -> Option<&Unit> {
        match self.lines.get(sel)? {
            Line::Unit(i) => self.units.get(*i),
            _ => None,
        }
    }

    /// The lines, for the units there are now.
    fn lay_out(&mut self) {
        self.lines.clear();
        for g in Group::ALL {
            let of: Vec<usize> = (0..self.units.len())
                .filter(|&i| self.units[i].group() == g)
                .collect();
            if of.is_empty() {
                continue;
            }
            if !self.lines.is_empty() {
                self.lines.push(Line::Blank);
            }
            self.lines.push(Line::Head(g));
            if !self.closed.contains(&g) {
                self.lines.extend(of.into_iter().map(Line::Unit));
            }
        }
    }

    fn arrived(&mut self, new: Snapshot) {
        self.files = new.files;
        self.silent = new.silent;
        self.units = new.units;
        for u in &mut self.units {
            let seen = self.restarts.entry(u.key()).or_insert((u.restarts, None));
            u.looping |= loops(u, seen);
        }
        self.units
            .sort_by(|a, b| (a.group(), &a.name, a.user).cmp(&(b.group(), &b.name, b.user)));
    }

    fn afresh(&mut self) -> Flow {
        self.asked = None;
        self.files_at = None;
        self.job = None;
        self.units.clear();
        self.on = None;
        self.head = None;
        self.sel = 0;
        Flow::Retarget
    }

    fn cmd(&self) -> Cmd {
        match self.unit(self.sel) {
            Some(u) => Cmd::systemctl(u.manager(), ["status", u.short()]),
            None => Cmd::systemctl(
                self.managers[0],
                [
                    "list-units",
                    "--all",
                    &format!("--type={}", self.kind.types()),
                ],
            ),
        }
    }

    fn row(&self, u: &Unit) -> Row {
        let (dot, c) = match u.active.as_str() {
            _ if u.group() == Group::Failing => ("\u{2717}", RED),
            "active" => ("\u{25cf}", GRN),
            "activating" | "reloading" | "deactivating" => ("\u{25cf}", YEL),
            _ => ("\u{25cb}", FAINT),
        };
        let name = match u.active.as_str() {
            "inactive" => format!("{DIM}{}{OFF}", u.short()),
            _ => u.short().to_string(),
        };
        let mut row = Row::leaf(format!("{} {name}", colour(c, dot)));
        row.depth = 1;
        if u.looping {
            row = row.badged(format!("\u{d7}{}", thousands(u.restarts)), RED);
        } else if let Some(next) = u.next {
            row = row.badged(format!("in {}", span(next - now())), GRY);
        } else if let Some(t) = u.since.filter(|_| u.active != "inactive") {
            row = row.badged(span(now() - t), GRY);
        }
        if u.user && self.managers.len() > 1 {
            row = row.badged("user", BLU);
        }
        row
    }

    /// Read what is known about the unit under the cursor, once the cursor has
    /// come to rest on it.
    fn read(&mut self) -> bool {
        let on = self.on.as_ref().map(|o| &o.0);
        // The cursor has moved on: its answer is not waited for.
        if self.reading.as_ref().is_some_and(|r| Some(&r.0) != on) {
            self.reading = None;
        }
        if let Some((key, state, job)) = &self.reading {
            if let Some(d) = job.take() {
                let d = d.unwrap_or_default();
                self.detail = Some((key.clone(), state.clone(), d, Instant::now()));
                self.reading = None;
                return true;
            }
            return false;
        }
        let Some((key, since)) = self.on.clone() else {
            return false;
        };
        let Some(u) = self.units.iter().find(|u| u.key() == key) else {
            return false;
        };
        let state = format!("{} {} {}", u.active, u.sub, self.sudo.on());
        let fresh = self.detail.as_ref().is_some_and(|(k, s, _, at)| {
            // Not by the clock in sudo mode: every reading would be a line in
            // the machine's security log.
            *k == key && *s == state && (self.sudo.on() || at.elapsed() < DETAIL_EACH)
        });
        if !fresh && since.elapsed() >= REST {
            let (k, sudo) = (key.clone(), self.sudo.on());
            let job = Job::new(move || detail(&k, sudo));
            self.reading = Some((key, state, job));
        }
        false
    }

    /// What to read its use of the machine with: only one that is running, once
    /// the cursor rests on it. Never with sudo, so it may be on a timer.
    fn watched(&self) -> Option<(Key, Cmd)> {
        let (key, since) = self.on.as_ref()?;
        let u = self.units.iter().find(|u| &u.key() == key)?;
        // `active (exited)` is a oneshot that ran: nothing is running.
        let up = matches!(u.active.as_str(), "active" | "reloading" | "deactivating")
            && u.sub != "exited";
        (up && since.elapsed() >= REST).then(|| (key.clone(), stats::unit_cmd(key.0, &key.1)))
    }
}

/// Whether systemd keeps starting this one again, by the count it had the last
/// time and when that last rose, or when it was last seen waiting to be started
/// again. A loop is up for a moment between two tries, and one that was
/// stopped is over at once.
fn loops(u: &Unit, seen: &mut (u64, Option<Instant>)) -> bool {
    if u.restarts > seen.0 || u.sub.starts_with("auto-restart") {
        seen.1 = Some(Instant::now());
    }
    seen.0 = u.restarts;
    if matches!(u.active.as_str(), "inactive" | "failed") {
        seen.1 = None;
    }
    seen.1.is_some_and(|t| t.elapsed() < LOOPS)
}

/// How many lines of the log are read for the pane.
const TAIL: usize = 60;

fn detail((manager, name): &Key, sudo: bool) -> Detail {
    let props = "Description,LoadState,LoadError,ActiveState,SubState,Result,ExecMainStatus,\
                 MainPID,MemoryCurrent,TasksCurrent,NRestarts,StateChangeTimestamp,FragmentPath,\
                 SourcePath,DropInPaths,UnitFileState,NeedDaemonReload,ConditionResult,\
                 ConditionTimestamp,TriggeredBy,Triggers,User"
        .replace(' ', "");
    let shown = Cmd::systemctl(
        *manager,
        ["show", "--timestamp=unix", "-p", &props, "--", name],
    );
    let flag = if *manager == Manager::User {
        "--user-unit"
    } else {
        "-u"
    };
    let n = TAIL.to_string();
    // As root, `--user-unit` would match root's units and not yours.
    let sudo = sudo && *manager == Manager::System;
    let log = Cmd::new([
        "journalctl",
        "-q",
        flag,
        name,
        "-n",
        &n,
        "--all",
        "-o",
        "json",
    ])
    .sudo(sudo);
    let log = log.run();
    Detail {
        props: props_of(&shown.run().stdout),
        log: log.stdout.lines().filter_map(entry).collect(),
        // Nothing found is an exit of 1 with nothing said.
        refused: (!log.ok && !log.stderr.is_empty()).then_some(log.stderr),
    }
}

/// Why a unit is not running, in words, and what to do where that is known.
pub fn why(p: &HashMap<String, String>) -> Option<String> {
    let get = |k: &str| p.get(k).map_or("", String::as_str);
    let status = get("ExecMainStatus");
    if get("LoadState") == "masked" {
        return Some("It is masked: nothing can start it until it is unmasked.".into());
    }
    if !get("LoadError").trim().is_empty() && get("LoadState") == "bad-setting" {
        return Some("Its file has a mistake in it, so systemd will not run it.".into());
    }
    let said = match get("Result") {
        "start-limit-hit" => {
            "It failed too many times in a row, so systemd stopped trying. The log below says \
             why it failed. After fixing that, start it."
                .into()
        }
        // The result is of any command in its file, the status of the main
        // program alone: nothing for a mount or a socket, which have none. 0 does
        // not clear the program: with `Type=forking`, ExecStart= itself is not the
        // main one.
        "exit-code" | "signal" | "core-dump" if status == "0" => {
            "One of the commands in its file failed. It may not be the program itself but \
             ExecStartPre=, ExecStop= or another like them. Its log says more."
                .into()
        }
        "exit-code" | "signal" | "core-dump" if status.is_empty() => {
            "A command it runs failed. Its log says more.".into()
        }
        "exit-code" => match status {
            "203" => "Its program could not be run: not there, or not executable.".into(),
            "200" => "The folder it should start in is not there.".into(),
            "217" => "The user it should run as does not exist.".into(),
            "226" => "Its sandbox could not be set up: a path it names may be missing.".into(),
            s => format!("Its program ended with an error, status {s}."),
        },
        "signal" | "core-dump" => {
            format!("Its program was killed, or crashed, by signal {status}.")
        }
        "oom-kill" => "The machine ran out of memory, and the kernel ended it.".into(),
        "timeout" => "It did not say it was ready, or did not stop, in the time it had.".into(),
        "watchdog" => "It stopped answering, and systemd ended it.".into(),
        "dependency" => "Something it needs did not start.".into(),
        // It was never tried: there is a time when its condition was looked at.
        _ if get("ConditionResult") == "no"
            && unix(get("ConditionTimestamp")).is_some()
            && get("ActiveState") == "inactive" =>
        {
            "A condition in its file was not met, so it was skipped.".into()
        }
        _ => return None,
    };
    Some(said)
}

impl Screen for UnitList {
    fn title(&self) -> String {
        "systemctl".into()
    }

    fn rows(&mut self) -> Vec<Row> {
        self.lay_out();
        if self.lines.is_empty() {
            let mut out: Vec<Row> = self
                .silent
                .iter()
                .flat_map(|(_, e)| e.lines())
                .map(|l| Row::leaf(colour(RED, l)))
                .collect();
            if self.asked.is_none() || self.job.is_some() {
                out.push(Row::leaf(colour(FAINT, "reading\u{2026}")));
            } else if out.is_empty() {
                out.push(Row::leaf(colour(GRY, "None here.")));
            }
            return out;
        }
        self.lines
            .iter()
            .map(|l| match l {
                Line::Blank => Row::spacer(),
                Line::Unit(i) => self.row(&self.units[*i]),
                Line::Head(g) => {
                    let n = self.units.iter().filter(|u| u.group() == *g).count();
                    let mut r = Row::leaf(g.name()).badged(n.to_string(), FAINT);
                    r.group = true;
                    r.expanded = !self.closed.contains(g);
                    r
                }
            })
            .collect()
    }

    /// The unit the cursor was on, wherever it is now, or the first there is.
    fn initial_sel(&self) -> usize {
        let is = |l: &Line| match (l, &self.on) {
            (Line::Unit(i), Some((key, _))) => self.units[*i].key() == *key,
            _ => false,
        };
        let first = |l: &Line| matches!(l, Line::Unit(_));
        let head = |l: &Line| self.head.is_some_and(|g| *l == Line::Head(g));
        let at = self.lines.iter().position(is);
        match &self.on {
            // It went, or its group was closed.
            Some(_) => at.unwrap_or(self.sel),
            None => self
                .lines
                .iter()
                .position(head)
                .unwrap_or_else(|| self.lines.iter().position(first).unwrap_or(0)),
        }
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
        self.head = match self.lines.get(sel) {
            Some(Line::Head(g)) => Some(*g),
            _ => None,
        };
        let key = self.unit(sel).map(Unit::key);
        if key != self.on.as_ref().map(|o| o.0.clone()) {
            self.on = key.map(|k| (k, Instant::now()));
        }
    }

    fn command(&self) -> Option<CommandLine> {
        Some(self.cmd().line())
    }

    fn footer(&self) -> String {
        let who = match self.managers[..] {
            [Manager::System] => "system only",
            [Manager::User] => "user only",
            _ => "system and user",
        };
        let kind = match self.kind {
            Kind::All => "all types",
            k => k.types(),
        };
        format!(
            "enter log \u{b7} a act \u{b7} r restart \u{b7} c its file\nt {kind} \u{b7} u {who} \u{b7} S sudo"
        )
    }

    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        let Some(u) = self.unit(sel) else {
            return Pane::default();
        };
        let cells = (cols as usize).saturating_sub(2);
        let empty = Detail::default();
        let d = match &self.detail {
            Some((k, _, d, _)) if *k == u.key() => d,
            _ => &empty,
        };
        let get = |k: &str| d.props.get(k).map_or("", String::as_str);
        let mut out = vec![format!("{BOLD}{}{OFF}", u.name)];
        let description = [u.description.as_str(), get("Description")]
            .into_iter()
            .find(|s| !s.is_empty())
            .filter(|s| *s != u.name);
        out.extend(description.map(|s| format!("{DIM}{s}{OFF}")));
        out.push(String::new());

        let c = match u.group() {
            Group::Failing => RED,
            _ if u.active == "active" => GRN,
            _ => GRY,
        };
        let mut state = colour(c, &format!("{} ({})", u.active, u.sub));
        if let Some(t) = unix(get("StateChangeTimestamp")) {
            let date = day(t) != day(now());
            let for_ = span(now() - t);
            state += &format!("{DIM} for {for_}, since {}{OFF}", clock(t, date));
        }
        out.push(state);
        if u.looping {
            let n = thousands(u.restarts);
            let said = format!("It keeps ending and being started again: {n} times so far.");
            out.extend(wrapped(&said, cells).iter().map(|l| colour(RED, l)));
        }
        if let Some(w) = why(&d.props) {
            out.extend(wrapped(&w, cells).iter().map(|l| colour(YEL, l)));
        }
        if get("NeedDaemonReload") == "yes" {
            let said = "Its file changed and systemd has not read it since: a, daemon-reload.";
            out.extend(wrapped(said, cells).iter().map(|l| colour(YEL, l)));
        }
        out.push(String::new());

        let mut fact = |name: &str, value: String| {
            if !value.is_empty() {
                out.push(format!("{DIM}{name:<9}{OFF}{value}"));
            }
        };
        let at_boot = match get("UnitFileState") {
            "enabled" => "yes, enabled".into(),
            "disabled" => "no, disabled".into(),
            "static" => "if another unit asks, static".into(),
            "linked" => "no, linked".into(),
            s => s.to_string(),
        };
        fact("at boot", at_boot);
        let number = |k: &str| {
            get(k)
                .parse::<u64>()
                .ok()
                .filter(|&n| n > 0 && n < u64::MAX)
        };
        let used = self
            .watch
            .of(&u.key())
            .and_then(|h| h.last().map(|s| (h, s)));
        let tasks = used.map_or(number("TasksCurrent"), |(_, s)| s.tasks);
        let mut uses = Vec::new();
        uses.extend(number("MainPID").map(|n| format!("pid {n}")));
        if used.is_none() {
            uses.extend(number("MemoryCurrent").map(bytes));
        }
        uses.extend(tasks.map(|n| match n {
            1 => "1 task".into(),
            n => format!("{n} tasks"),
        }));
        fact("uses", uses.join(", "));
        for (name, value) in used.map(|(h, _)| h.lines(cells)).unwrap_or_default() {
            fact(name, value);
        }
        if !u.user {
            fact(
                "runs as",
                if number("MainPID").is_some() && get("User").is_empty() {
                    "root".into()
                } else {
                    get("User").into()
                },
            );
        }
        if let Some(n) = number("NRestarts").filter(|_| !u.looping) {
            fact("restarts", format!("{}, by systemd itself", thousands(n)));
        }
        let when = |t: i64| clock(t, day(t) != day(now()));
        if let Some(t) = u.next {
            fact("next run", format!("{}, in {}", when(t), span(t - now())));
        }
        if let Some(t) = u.last {
            fact("last run", format!("{}, {} ago", when(t), span(now() - t)));
        }
        fact("starts", get("Triggers").into());
        fact("by", get("TriggeredBy").into());
        // A Quadlet's unit is made from the file a person wrote.
        let file = [get("SourcePath"), get("FragmentPath")]
            .into_iter()
            .find(|s| !s.is_empty());
        fact("file", file.unwrap_or_default().into());
        for p in get("DropInPaths").split_whitespace() {
            // A distribution's own, on every unit it has.
            if !p.starts_with("/usr/lib/") {
                fact("changed", p.into());
            }
        }
        out.push(String::new());

        if d.log.is_empty() {
            if self.sudo.blind() && !u.user {
                let said = "The system's log is closed to you. S for sudo mode.";
                out.extend(wrapped(said, cells).iter().map(|l| colour(YEL, l)));
            } else if let Some(e) = &d.refused {
                out.extend(wrapped(e, cells).iter().map(|l| colour(RED, l)));
                // sudo forgets the password after a while, with sudo mode on.
                if self.sudo.on() && e.starts_with("sudo:") {
                    let said = "So its log was not read. S leaves sudo mode, and S again says \
                                how to have it back.";
                    out.extend(wrapped(said, cells).iter().map(|l| colour(YEL, l)));
                }
            } else if !d.props.is_empty() {
                out.push(colour(FAINT, "nothing in the log"));
            }
        } else {
            let room = (rows as usize).saturating_sub(out.len()).max(5);
            let tail = &d.log[d.log.len().saturating_sub(room)..];
            let date = tail.iter().any(|e| day(e.seconds()) != day(now()));
            out.extend(tail.iter().map(|e| {
                let text = e.message.replace('\n', " \u{23ce} ");
                let text = match e.priority {
                    0..=3 => colour(RED, &text),
                    4 => colour(YEL, &text),
                    _ => text,
                };
                format!("{} {text}", colour(FAINT, &clock(e.seconds(), date)))
            }));
        }
        Pane {
            image: None,
            lines: out,
        }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        if let Some(Line::Head(g)) = self.lines.get(sel).copied() {
            let open = !self.closed.contains(&g);
            match action {
                Action::Activate if open => self.closed.insert(g),
                Action::Close if open => self.closed.insert(g),
                Action::Activate | Action::Open if !open => self.closed.remove(&g),
                _ => false,
            };
            if open == self.closed.contains(&g) {
                return Flow::Dirty;
            }
        }
        match action {
            Action::Key('t') => {
                self.kind = self.kind.next();
                return self.afresh();
            }
            Action::Key('u') => {
                self.managers = match self.managers[..] {
                    [Manager::System] => vec![Manager::User],
                    [Manager::User] => vec![Manager::System, Manager::User],
                    _ => vec![Manager::System],
                };
                return self.afresh();
            }
            Action::Key('S') => return self.sudo.toggle(),
            _ => {}
        }
        let Some(u) = self.unit(sel) else {
            return Flow::Continue;
        };
        let (m, name) = u.key();
        if matches!(action, Action::Key('a' | 'r')) {
            // What is done there changes what it says, also where its state
            // does not, as `enable` or `daemon-reload`. Shown until read again.
            if let Some(d) = self.detail.as_mut().filter(|d| d.0 == (m, name.clone())) {
                d.1.clear();
            }
            // One on its way was asked before, and would be taken as the answer.
            self.reading = None;
        }
        match action {
            Action::Activate => {
                Flow::Push(Box::new(Log::of_unit(Some(m), &name, self.sudo.clone())))
            }
            Action::Key('a') => Flow::Push(Box::new(Act::new(m, &name, None, &self.sudo))),
            Action::Key('r') => {
                let verb = Some(Verb::Restart);
                Flow::Push(Box::new(Act::new(m, &name, verb, &self.sudo)))
            }
            Action::Key('c') => {
                let cmd = Cmd::systemctl(m, ["cat", &name]);
                Flow::Push(Box::new(Text::unit_file(&name, cmd)))
            }
            _ => Flow::Continue,
        }
    }

    fn tick(&mut self) -> Tick {
        if let Some(new) = self.job.as_ref().and_then(Job::take) {
            self.job = None;
            let before = self.places();
            if let Ok(new) = new {
                self.arrived(new);
            }
            self.lay_out();
            return match self.places() == before {
                true => Tick::Changed,
                false => Tick::Retarget,
            };
        }
        if self.job.is_none() && self.asked.is_none_or(|t| t.elapsed() >= EACH) {
            let afresh = self.files_at.is_none_or(|t| t.elapsed() >= FILES_EACH);
            if afresh {
                self.files_at = Some(Instant::now());
            }
            self.asked = Some(Instant::now());
            let (m, kind, files) = (self.managers.clone(), self.kind, self.files.clone());
            // Their count is asked for while they run, so a loop of a packaged
            // service is seen the next time it rises and not only by chance.
            let looping: HashSet<Key> = (self.restarts.iter())
                .filter(|(_, seen)| seen.1.is_some_and(|t| t.elapsed() < LOOPS))
                .map(|(k, _)| k.clone())
                .collect();
            self.job = Some(Job::new(move || {
                snapshot(&m, kind, files, afresh, &looping)
            }));
        }
        let watched = self.watched();
        if self.watch.tick(watched, stats::of_unit) | self.read() {
            return Tick::Changed;
        }
        // Often only while an answer is on its way, or the cursor has just moved.
        let soon = self.job.is_some()
            || self.reading.is_some()
            || self.watch.busy()
            || self.on.as_ref().is_some_and(|o| o.1.elapsed() <= REST);
        Tick::Wake(Duration::from_millis(if soon { 60 } else { 600 }))
    }
}

impl UnitList {
    /// What is on each line. The order of the units alone is not enough: one
    /// at the edge of its group can go to the group beside it with the order
    /// as it was, and the lines below it move.
    fn places(&self) -> Vec<(Option<Group>, Option<Key>)> {
        let of = |l: &Line| match l {
            Line::Head(g) => (Some(*g), None),
            Line::Unit(i) => (None, self.units.get(*i).map(Unit::key)),
            Line::Blank => (None, None),
        };
        self.lines.iter().map(of).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        let own = |(k, v): &(&str, &str)| (k.to_string(), v.to_string());
        pairs.iter().map(own).collect()
    }

    #[test]
    fn a_loop_is_over_when_it_is_stopped() {
        let at = |active: &str, restarts| Unit {
            active: active.into(),
            restarts,
            ..Unit::default()
        };
        let mut seen = (4, None);
        assert!(!loops(&at("active", 4), &mut seen));
        assert!(loops(&at("activating", 5), &mut seen));
        // Up for a moment, with the same count.
        assert!(loops(&at("active", 5), &mut seen));
        assert!(!loops(&at("inactive", 0), &mut seen));
        // Started by hand after that, which is no restart.
        assert!(!loops(&at("active", 0), &mut seen));
        // Caught waiting to be started again, with a count not asked for yet.
        let waiting = Unit {
            sub: "auto-restart".into(),
            ..at("activating", 0)
        };
        assert!(loops(&waiting, &mut seen));
        assert!(loops(&at("active", 0), &mut seen));
    }

    /// The cursor is on `web` as another service of the same group fails. The
    /// units keep their order, and the lines do not: `web` is two further down.
    #[test]
    fn the_cursor_stays_on_its_unit_when_another_changes_group() {
        let unit = |name: &str, active: &str| Unit {
            name: format!("{name}.service"),
            active: active.into(),
            local: true,
            ..Unit::default()
        };
        let units = |api| vec![unit("api", api), unit("web", "active")];
        let arrive = |list: &mut UnitList, units| {
            list.asked = Some(Instant::now());
            list.job = Some(Job::new(move || Snapshot {
                units,
                ..Snapshot::default()
            }));
            loop {
                let said = list.tick();
                if list.job.is_none() {
                    return said;
                }
                std::thread::yield_now();
            }
        };
        let mut list = UnitList::new(Sudo::new());
        arrive(&mut list, units("active"));
        let web = |l: &UnitList| {
            let is = |i: &usize| l.unit(*i).is_some_and(|u| u.name == "web.service");
            (0..l.lines.len()).find(is)
        };
        assert_eq!(web(&list), Some(2));
        list.focus(2);
        assert!(matches!(arrive(&mut list, units("failed")), Tick::Retarget));
        assert_eq!((web(&list), list.initial_sel()), (Some(4), 4));
        // Nothing moved: the list is only drawn again.
        assert!(matches!(arrive(&mut list, units("failed")), Tick::Changed));
    }

    #[test]
    fn a_status_of_0_is_not_given_as_the_error() {
        // `ExecStartPre=` failed, so the main program has not run. Or ExecStart=
        // did, with `Type=forking`: the two cannot be told apart by these.
        for result in ["exit-code", "signal", "core-dump"] {
            let w = why(&of(&[("Result", result), ("ExecMainStatus", "0")])).unwrap();
            assert!(
                w.contains("ExecStartPre=") && !w.contains("status 0"),
                "{w}"
            );
            assert!(!w.contains("signal 0"), "{w}");
        }
        // A mount or a socket has no main program at all.
        let w = why(&of(&[("Result", "exit-code")])).unwrap();
        assert_eq!(w, "A command it runs failed. Its log says more.");
        let w = why(&of(&[("Result", "signal"), ("ExecMainStatus", "9")])).unwrap();
        assert!(w.contains("signal 9"), "{w}");
    }

    #[test]
    fn a_reason_is_given_only_where_there_is_one() {
        assert_eq!(why(&of(&[("Result", "success")])), None);
        assert_eq!(why(&HashMap::new()), None);
        let w = why(&of(&[("Result", "exit-code"), ("ExecMainStatus", "203")])).unwrap();
        assert!(w.contains("could not be run"), "{w}");
        let skipped = [
            ("Result", "success"),
            ("ConditionResult", "no"),
            ("ActiveState", "inactive"),
        ];
        // Never looked at is not the same as not met.
        assert_eq!(why(&of(&skipped)), None);
        let mut p = of(&skipped);
        p.insert("ConditionTimestamp".into(), "@1797530782".into());
        assert!(why(&p).unwrap().contains("condition"));
    }
}

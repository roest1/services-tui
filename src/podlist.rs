//! The `podman` screen: your containers in the order the unit list has, what is
//! failing first, and beside it what there is to know about one.

use crate::act::{Act, Verb};
use crate::cmd::{Cmd, Job};
use crate::draw::{
    clock, colour, day, now, span, thousands, wrapped, BLU, BOLD, DIM, FAINT, GRN, GRY, OFF, RED,
    YEL,
};
use crate::log::Log;
use crate::podman::{self, Container, Group, Line as LogLine, Snapshot};
use crate::stats::{self, Watch};
use crate::sudo::Sudo;
use crate::text::Text;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tui_core::{Action, CommandLine, Flow, Pane, Row, Screen, Tick};

const EACH: Duration = Duration::from_secs(3);
/// How long the cursor rests on a row before anything is run for it.
const REST: Duration = Duration::from_millis(180);
const DETAIL_EACH: Duration = Duration::from_secs(5);
/// A container that podman started again this recently is looping.
const LOOPS: Duration = Duration::from_secs(60);
/// How many lines of its log are read for the pane.
const TAIL: usize = 60;

type Logged = Result<Vec<LogLine>, String>;

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Head(Group),
    Container(usize),
    Blank,
}

pub struct PodList {
    sudo: Sudo,
    containers: Vec<Container>,
    error: Option<String>,
    job: Option<Job<Snapshot>>,
    asked: Option<Instant>,
    closed: HashSet<Group>,
    lines: Vec<Line>,
    /// The id of what the cursor is on, and since when.
    on: Option<(String, Instant)>,
    /// The group whose name the cursor is on, so a refresh leaves it there.
    head: Option<Group>,
    sel: usize,
    /// Its log, with the state it was read in: another one is another answer.
    /// `Err` is what podman said instead.
    detail: Option<(String, String, Logged, Instant)>,
    reading: Option<(String, String, Job<Logged>)>,
    watch: Watch<String>,
    restarts: HashMap<String, (u64, Option<Instant>)>,
}

impl PodList {
    pub fn new(sudo: Sudo) -> Self {
        Self {
            sudo,
            containers: Vec::new(),
            error: None,
            job: None,
            asked: None,
            closed: HashSet::new(),
            lines: Vec::new(),
            on: None,
            head: None,
            sel: 0,
            detail: None,
            reading: None,
            watch: Watch::default(),
            restarts: HashMap::new(),
        }
    }

    fn container(&self, sel: usize) -> Option<&Container> {
        match self.lines.get(sel)? {
            Line::Container(i) => self.containers.get(*i),
            _ => None,
        }
    }

    fn lay_out(&mut self) {
        self.lines.clear();
        for g in Group::ALL {
            let of: Vec<usize> = (0..self.containers.len())
                .filter(|&i| self.containers[i].group() == g)
                .collect();
            if of.is_empty() {
                continue;
            }
            if !self.lines.is_empty() {
                self.lines.push(Line::Blank);
            }
            self.lines.push(Line::Head(g));
            if !self.closed.contains(&g) {
                self.lines.extend(of.into_iter().map(Line::Container));
            }
        }
    }

    fn arrived(&mut self, new: Snapshot) {
        self.error = new.error;
        self.containers = new.containers;
        for c in &mut self.containers {
            let seen = self
                .restarts
                .entry(c.id.clone())
                .or_insert((c.restarts, None));
            c.looping = loops(c, seen);
        }
        self.containers
            .sort_by(|a, b| (a.group(), &a.name).cmp(&(b.group(), &b.name)));
    }

    /// What is on each line, by group or by id. The order of the containers
    /// alone is not enough: one at the edge of its group can go to the group
    /// beside it with the order as it was, and the lines below it move.
    fn places(&self) -> Vec<(Option<Group>, Option<String>)> {
        let of = |l: &Line| match l {
            Line::Head(g) => (Some(*g), None),
            Line::Container(i) => (None, self.containers.get(*i).map(|c| c.id.clone())),
            Line::Blank => (None, None),
        };
        self.lines.iter().map(of).collect()
    }

    fn cmd(&self) -> Cmd {
        match self.container(self.sel) {
            Some(c) => Cmd::new(["podman", "inspect", &c.name]),
            None => Cmd::new(["podman", "ps", "--all"]),
        }
    }

    fn row(&self, c: &Container) -> Row {
        let (dot, colour_) = match c.group() {
            Group::Failing => ("\u{2717}", RED),
            Group::Running if c.state == "running" => ("\u{25cf}", GRN),
            Group::Running => ("\u{25cf}", YEL),
            Group::Stopped => ("\u{25cb}", FAINT),
        };
        let name = match c.running() {
            true => c.name.clone(),
            false => format!("{DIM}{}{OFF}", c.name),
        };
        let mut row = Row::leaf(format!("{} {name}", colour(colour_, dot)));
        row.depth = 1;
        if c.looping {
            row = row.badged(format!("\u{d7}{}", thousands(c.restarts)), RED);
        } else if let Some(t) = c
            .since()
            .filter(|_| c.running() || c.group() == Group::Failing)
        {
            row = row.badged(span(now() - t), GRY);
        }
        if c.unit.is_some() {
            row = row.badged("systemd", BLU);
        }
        row
    }

    /// Read its log once the cursor has come to rest on it.
    fn read(&mut self) -> bool {
        let on = self.on.as_ref().map(|o| &o.0);
        // The cursor has moved on: its answer is not waited for.
        if self.reading.as_ref().is_some_and(|r| Some(&r.0) != on) {
            self.reading = None;
        }
        if let Some((id, state, job)) = &self.reading {
            if let Some(lines) = job.take() {
                let lines = lines.unwrap_or_else(|_| Ok(Vec::new()));
                self.detail = Some((id.clone(), state.clone(), lines, Instant::now()));
                self.reading = None;
                return true;
            }
            return false;
        }
        let Some((id, since)) = self.on.clone() else {
            return false;
        };
        let Some(c) = self.containers.iter().find(|c| c.id == id) else {
            return false;
        };
        let state = format!("{} {}", c.state, c.started.unwrap_or(0));
        let fresh = self.detail.as_ref().is_some_and(|(k, s, _, at)| {
            *k == id && *s == state && (!c.running() || at.elapsed() < DETAIL_EACH)
        });
        if !fresh && since.elapsed() >= REST {
            let cmd = podman::logs_cmd(&c.name, TAIL);
            let job = Job::new(move || {
                let o = cmd.run();
                match o.ok {
                    true => Ok(podman::lines(&o.stdout, &o.stderr)),
                    false => Err(o.stderr),
                }
            });
            self.reading = Some((id, state, job));
        }
        false
    }

    /// What to read its use of the machine with: only a running one, once the
    /// cursor rests on it.
    fn watched(&self) -> Option<(String, Cmd)> {
        let (id, since) = self.on.as_ref()?;
        let c = self.containers.iter().find(|c| &c.id == id)?;
        (c.state == "running" && since.elapsed() >= REST)
            .then(|| (id.clone(), stats::container_cmd(&c.name)))
    }
}

fn loops(c: &Container, seen: &mut (u64, Option<Instant>)) -> bool {
    if c.restarts > seen.0 {
        seen.1 = Some(Instant::now());
    }
    seen.0 = c.restarts;
    if c.stopped_by_user {
        seen.1 = None;
    }
    seen.1.is_some_and(|t| t.elapsed() < LOOPS)
}

impl Screen for PodList {
    fn title(&self) -> String {
        "podman".into()
    }

    fn rows(&mut self) -> Vec<Row> {
        self.lay_out();
        if self.lines.is_empty() {
            let mut out: Vec<Row> = self
                .error
                .iter()
                .flat_map(|e| e.lines())
                .map(|l| Row::leaf(colour(RED, l)))
                .collect();
            if self.asked.is_none() || self.job.is_some() {
                out.push(Row::leaf(colour(FAINT, "reading\u{2026}")));
            } else if out.is_empty() {
                out.push(Row::leaf(colour(GRY, "You have no containers.")));
            }
            return out;
        }
        self.lines
            .iter()
            .map(|l| match l {
                Line::Blank => Row::spacer(),
                Line::Container(i) => self.row(&self.containers[*i]),
                Line::Head(g) => {
                    let n = self.containers.iter().filter(|c| c.group() == *g).count();
                    let mut r = Row::leaf(g.name()).badged(n.to_string(), FAINT);
                    r.group = true;
                    r.expanded = !self.closed.contains(g);
                    r
                }
            })
            .collect()
    }

    fn initial_sel(&self) -> usize {
        let is = |l: &Line| match (l, &self.on) {
            (Line::Container(i), Some((id, _))) => self.containers[*i].id == *id,
            _ => false,
        };
        let first = |l: &Line| matches!(l, Line::Container(_));
        let head = |l: &Line| self.head.is_some_and(|g| *l == Line::Head(g));
        match &self.on {
            Some(_) => self.lines.iter().position(is).unwrap_or(self.sel),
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
        let id = self.container(sel).map(|c| c.id.clone());
        if id != self.on.as_ref().map(|o| o.0.clone()) {
            self.on = id.map(|k| (k, Instant::now()));
        }
    }

    fn command(&self) -> Option<CommandLine> {
        Some(self.cmd().line())
    }

    fn footer(&self) -> String {
        let c = self.container(self.sel);
        let file = match c {
            Some(c) if c.unit.is_some() => " \u{b7} c its unit's file",
            _ => "",
        };
        // Only a system unit needs root: podman itself never does.
        let sudo = match c {
            Some(c) if c.system_unit => " \u{b7} S sudo",
            _ => "",
        };
        format!("enter log \u{b7} a act \u{b7} r restart{file}{sudo}")
    }

    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        let Some(c) = self.container(sel) else {
            return Pane::default();
        };
        let cells = (cols as usize).saturating_sub(2);
        let mut out = vec![format!("{BOLD}{}{OFF}", c.name), String::new()];

        let tone = match c.group() {
            Group::Failing => RED,
            Group::Running if c.state == "running" => GRN,
            _ => GRY,
        };
        let mut state = c.state.clone();
        if c.state == "exited" {
            state = format!("exited ({})", c.exit_code);
        }
        for health in ["healthy", "unhealthy", "starting"] {
            if c.status.contains(&format!("({health})")) {
                state = format!("{state} ({health})");
            }
        }
        let mut state = colour(tone, &state);
        if let Some(t) = c.since() {
            let date = day(t) != day(now());
            state += &format!(
                "{DIM} for {}, since {}{OFF}",
                span(now() - t),
                clock(t, date)
            );
        }
        out.push(state);
        if c.looping {
            let n = thousands(c.restarts);
            let said = format!("It keeps ending and being started again: {n} times so far.");
            out.extend(wrapped(&said, cells).iter().map(|l| colour(RED, l)));
        }
        if let Some(w) = podman::why(c) {
            let tone = if c.group() == Group::Failing {
                YEL
            } else {
                GRY
            };
            out.extend(wrapped(&w, cells).iter().map(|l| colour(tone, l)));
        }
        out.push(String::new());

        let mut fact = |name: &str, value: String| {
            if !value.is_empty() {
                out.push(format!("{DIM}{name:<9}{OFF}{value}"));
            }
        };
        fact("image", c.image.clone());
        fact("ports", c.ports.join(", "));
        fact("pod", c.pod.clone());
        if let Some(u) = &c.unit {
            fact("unit", format!("{u}, which starts and stops it"));
        }
        if c.restarts > 0 && !c.looping {
            fact(
                "restarts",
                format!("{}, by podman itself", thousands(c.restarts)),
            );
        }
        fact("id", c.id.chars().take(12).collect());
        let used = self.watch.of(&c.id).filter(|_| c.state == "running");
        if let Some(h) = used {
            if let Some(n) = h.last().and_then(|s| s.tasks) {
                fact("tasks", n.to_string());
            }
            for (name, value) in h.lines(cells) {
                fact(name, value);
            }
        }
        out.push(String::new());

        let empty = Vec::new();
        let log = match &self.detail {
            Some((id, _, Ok(lines), _)) if *id == c.id => Some(lines),
            Some((id, _, Err(e), _)) if *id == c.id => {
                for l in e.lines() {
                    out.extend(wrapped(l, cells).iter().map(|l| colour(RED, l)));
                }
                None
            }
            _ => None,
        };
        match log.unwrap_or(&empty) {
            lines if lines.is_empty() => {
                if log.is_some() {
                    out.push(colour(FAINT, "nothing in the log"));
                }
            }
            lines => {
                let room = (rows as usize).saturating_sub(out.len()).max(5);
                let tail = &lines[lines.len().saturating_sub(room)..];
                let date = tail.iter().any(|l| day(l.at) != day(now()));
                out.extend(tail.iter().map(|l| {
                    let text = l.text.replace('\t', "    ");
                    format!("{} {text}", colour(FAINT, &clock(l.at, date)))
                }));
            }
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
                Action::Activate | Action::Close if open => self.closed.insert(g),
                Action::Activate | Action::Open if !open => self.closed.remove(&g),
                _ => false,
            };
            if open == self.closed.contains(&g) {
                return Flow::Dirty;
            }
        }
        if action == Action::Key('S') {
            return self.sudo.toggle();
        }
        let Some(c) = self.container(sel).cloned() else {
            return Flow::Continue;
        };
        match (action, &c.unit) {
            (Action::Activate, Some(unit)) => Flow::Push(Box::new(Log::of_unit(
                Some(c.manager()),
                unit,
                self.sudo.clone(),
            ))),
            (Action::Activate, None) => Flow::Push(Box::new(Text::container_log(&c.name))),
            (Action::Key('a'), _) => Flow::Push(Box::new(Act::container(&c, None, &self.sudo))),
            (Action::Key('r'), _) => {
                let verb = Some(Verb::Restart);
                Flow::Push(Box::new(Act::container(&c, verb, &self.sudo)))
            }
            (Action::Key('c'), Some(unit)) => {
                let cmd = Cmd::systemctl(c.manager(), ["cat", unit]);
                Flow::Push(Box::new(Text::unit_file(unit, cmd)))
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
            self.asked = Some(Instant::now());
            self.job = Some(Job::new(podman::snapshot));
        }
        let watched = self.watched();
        if self.watch.tick(watched, stats::of_container) | self.read() {
            return Tick::Changed;
        }
        let soon = self.job.is_some()
            || self.reading.is_some()
            || self.watch.busy()
            || self.on.as_ref().is_some_and(|o| o.1.elapsed() <= REST);
        Tick::Wake(Duration::from_millis(if soon { 60 } else { 600 }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_is_over_when_it_is_stopped() {
        let at = |restarts, stopped_by_user| Container {
            restarts,
            stopped_by_user,
            ..Container::default()
        };
        let mut seen = (0, None);
        assert!(!loops(&at(0, false), &mut seen));
        assert!(loops(&at(1, false), &mut seen));
        assert!(loops(&at(1, false), &mut seen));
        assert!(!loops(&at(1, true), &mut seen));
    }

    /// The cursor is on `web` as another container of the same group fails.
    /// They keep their order, and the lines do not: `web` is two further down.
    #[test]
    fn the_cursor_stays_on_its_container_when_another_changes_group() {
        let container = |name: &str, exit_code| Container {
            id: name.into(),
            name: name.into(),
            state: "exited".into(),
            exit_code,
            ..Container::default()
        };
        let arrive = |list: &mut PodList, exit_code| {
            let containers = vec![container("api", exit_code), container("web", 0)];
            list.asked = Some(Instant::now());
            list.job = Some(Job::new(move || Snapshot {
                containers,
                error: None,
            }));
            loop {
                let said = list.tick();
                if list.job.is_none() {
                    return said;
                }
                std::thread::yield_now();
            }
        };
        let mut list = PodList::new(Sudo::new());
        arrive(&mut list, 0);
        list.focus(2);
        assert_eq!(list.container(2).map(|c| c.name.as_str()), Some("web"));
        assert!(matches!(arrive(&mut list, 1), Tick::Retarget));
        let at = list.initial_sel();
        assert_eq!(list.container(at).map(|c| c.name.as_str()), Some("web"));
        // Nothing moved: the list is only drawn again.
        assert!(matches!(arrive(&mut list, 1), Tick::Changed));
    }
}

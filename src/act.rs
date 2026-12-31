//! What can be done to a unit or a container: each choice with the command it
//! runs and what that does, and what came of it.
//!
//! Nothing runs until a row is picked, and the row it opens on does nothing.
//! A container that systemd runs is acted on through its unit: stopped with
//! `podman`, systemd would only start it again.

use crate::cmd::{Cmd, Job, Manager, Output};
use crate::draw::{colour, now, span, wrapped, BOLD, DIM, FAINT, GRN, OFF, PINK, RED, YEL};
use crate::journal::Filter;
use crate::log::Log;
use crate::podman::{self, Container};
use crate::sudo::Sudo;
use crate::text::Text;
use crate::units::{props_of, unix};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tui_core::{Action, Column, CommandLine, Flow, Pane, Row, Screen, Tick};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    DaemonReload,
    Restart,
    Reload,
    Stop,
    Start,
    ResetFailed,
    Enable,
    Disable,
}

impl Verb {
    /// The row's name: the words that follow `systemctl` or `podman`, as typed.
    pub fn word(self) -> &'static str {
        match self {
            Self::DaemonReload => "daemon-reload",
            Self::Restart => "restart",
            Self::Reload => "reload",
            Self::Stop => "stop",
            Self::Start => "start",
            Self::ResetFailed => "reset-failed",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }

    fn does(self) -> &'static str {
        match self {
            Self::DaemonReload => "systemd reads every unit file again. Nothing is restarted.",
            Self::Restart => "Stops it and starts it again. What was connected to it is cut off.",
            Self::Reload => "It reads its own settings again and keeps running.",
            Self::Stop => "Stops it now. If it is enabled, it starts again at the next boot.",
            Self::Start => {
                "Starts it now. It does not start at the next boot unless it is enabled."
            }
            Self::ResetFailed => "Forgets that it failed, and how often it tried. Starts nothing.",
            Self::Enable => "Starts it at every boot. It is not started now.",
            Self::Disable => "It no longer starts at boot. If it is running, it keeps running.",
        }
    }

    /// What it does with `--now`, where that is another thing.
    fn does_now(self) -> &'static str {
        match self {
            Self::Enable => "Starts it at every boot, and starts it now.",
            Self::Disable => "It no longer starts at boot, and it is stopped now.",
            _ => self.does(),
        }
    }

    fn does_to_a_container(self) -> &'static str {
        match self {
            Self::Restart => "Stops it and starts it again, as it was made.",
            Self::Stop => {
                "Stops it now: TERM, and KILL if it has not ended after 10 seconds. \
                 It stays, and can be started again."
            }
            Self::Start => "Starts it again, as it was made.",
            _ => "",
        }
    }
}

/// What makes sense for a container in this state.
pub fn container_verbs(c: &Container) -> Vec<Verb> {
    match c.state.as_str() {
        "running" => vec![Verb::Restart, Verb::Stop],
        "paused" | "stopping" => vec![Verb::Stop],
        _ => vec![Verb::Start],
    }
}

/// The cells of a verb and what follows it: `--` where no flag is on, or the
/// ones that are, padded or cut so that every row with flags is one width. The
/// column is as wide as its widest row, so without this the divider moved as a
/// flag was turned on. A row has 25 cells for it in the narrowest column two
/// are shown in, 36 wide, beside the brackets and the space between.
const ROOM: usize = 25;

/// A flag `systemctl` takes after a verb, set on the lines under what the verb
/// does.
///
/// What was left out, and why it may come back: `docs/ideas.md`.
pub struct Flag {
    pub name: &'static str,
    /// What `--name=` can be, picked from a menu. Empty for a flag that is only
    /// on or off.
    values: &'static [Value],
    /// Short: the pane it is in has 42 cells in the narrowest window with two
    /// columns.
    does: &'static str,
}

/// A value of a flag, and what it does.
type Value = (&'static str, &'static str);

const fn flag(name: &'static str, does: &'static str) -> Flag {
    Flag {
        name,
        values: &[],
        does,
    }
}

const NOW_STARTS: Flag = flag("--now", "starts it now as well");
const NOW_STOPS: Flag = flag("--now", "stops it now as well");
const RUNTIME: Flag = flag("--runtime", "until the next reboot");
const FORCE: Flag = flag("--force", "replaces an existing link");
const NO_RELOAD: Flag = flag("--no-reload", "systemd rereads nothing");
const NO_BLOCK: Flag = flag("--no-block", "does not wait for it");
const TRANSACTION: Flag = flag("--show-transaction", "lists its jobs");

const fn job_mode(values: &'static [Value]) -> Flag {
    Flag {
        name: "--job-mode",
        values,
        does: "jobs already queued",
    }
}

const FAIL: Value = ("fail", "fails if it would reverse a queued job");
const LENIENT: Value = ("lenient", "fails if it would disturb a busy unit");
const IRREVERSIBLY: Value = ("replace-irreversibly", "nothing may replace the job after");
const ISOLATE: Value = ("isolate", "stops every other unit");
const NO_DEPENDENCIES: Value = ("ignore-dependencies", "this unit only, at once");
const NO_REQUIREMENTS: Value = ("ignore-requirements", "this unit only, still in order");
const FLUSH: Value = ("flush", "cancels every queued job");
const TRIGGERING: Value = ("triggering", "also stops what would start it");
const RESTART_DEPENDENCIES: Value = ("restart-dependencies", "restarts what it depends on");

/// `replace` is not among them: it is what happens without the flag, and the
/// menu's first line. `isolate` and `restart-dependencies` are for a start
/// only, `triggering` for a stop.
const JOB_START: Flag = job_mode(&[
    FAIL,
    LENIENT,
    IRREVERSIBLY,
    ISOLATE,
    NO_DEPENDENCIES,
    NO_REQUIREMENTS,
    FLUSH,
    RESTART_DEPENDENCIES,
]);
const JOB_STOP: Flag = job_mode(&[
    FAIL,
    LENIENT,
    IRREVERSIBLY,
    NO_DEPENDENCIES,
    NO_REQUIREMENTS,
    FLUSH,
    TRIGGERING,
]);
const JOB: Flag = job_mode(&[
    FAIL,
    LENIENT,
    IRREVERSIBLY,
    NO_DEPENDENCIES,
    NO_REQUIREMENTS,
    FLUSH,
]);

/// The flags of a unit's verb, where `choices` are the verbs offered with it.
/// `--now` is left out where it would do what the verb alone does: there is
/// nothing to start or stop.
pub fn flags(verb: Verb, choices: &[Verb]) -> Vec<&'static Flag> {
    const START: &[Flag] = &[NO_BLOCK, TRANSACTION, JOB_START];
    const STOP: &[Flag] = &[NO_BLOCK, TRANSACTION, JOB_STOP];
    const OTHER: &[Flag] = &[NO_BLOCK, TRANSACTION, JOB];
    const ENABLE: &[Flag] = &[NOW_STARTS, RUNTIME, FORCE, NO_RELOAD];
    const DISABLE: &[Flag] = &[NOW_STOPS, RUNTIME, NO_RELOAD];
    let (all, now): (&'static [Flag], bool) = match verb {
        Verb::Start => (START, true),
        Verb::Stop => (STOP, true),
        Verb::Restart | Verb::Reload => (OTHER, true),
        Verb::Enable => (ENABLE, choices.contains(&Verb::Start)),
        Verb::Disable => (DISABLE, choices.contains(&Verb::Stop)),
        Verb::DaemonReload | Verb::ResetFailed => (&[], true),
    };
    all.iter().filter(|f| now || f.name != "--now").collect()
}

/// Which flags are on: a flag's name, and 1 or, for one with values, which of
/// them counted from 1.
type On = Vec<(&'static str, usize)>;

fn step_of(on: &On, flag: &Flag) -> usize {
    on.iter().find(|(n, _)| *n == flag.name).map_or(0, |o| o.1)
}

/// Off for 0.
fn set(on: &mut On, flag: &Flag, step: usize) {
    on.retain(|(n, _)| *n != flag.name);
    if step > 0 {
        on.push((flag.name, step));
    }
}

fn value_of(flag: &Flag, step: usize) -> Option<&'static str> {
    let at = step.checked_sub(1)?;
    flag.values.get(at).map(|v| v.0)
}

/// The flags that are on, as typed and in the order they are listed in.
fn typed_on(on: &On, flags: &[&Flag]) -> Vec<String> {
    let typed = |f: &&Flag| {
        let step = step_of(on, f);
        (step > 0).then(|| match value_of(f, step) {
            Some(value) => format!("{}={value}", f.name),
            None => f.name.into(),
        })
    };
    flags.iter().filter_map(typed).collect()
}

/// What a row says after its verb: what `ROOM` leaves it.
/// In a window with one column (`alone`) there is no divider to move, so
/// nothing is padded or cut here and the flags have the whole line.
fn after_verb(verb: Verb, on: &[String], alone: bool) -> String {
    let room = ROOM - verb.word().len();
    let said = match on.is_empty() {
        true => "--".to_string(),
        false => on.join(" "),
    };
    if alone {
        return said;
    }
    match said.chars().count() > room {
        true => said.chars().take(room - 1).chain(['\u{2026}']).collect(),
        false => format!("{said:room$}"),
    }
}

/// Whether the window is one column, which tui-core makes it under 80 cells.
fn alone() -> bool {
    tui_core::term::Terminal::size().is_ok_and(|(cols, _)| cols < 80)
}

/// A line of the pane for each flag: whether it is on, and what it does or the
/// value picked. `at` is the one the cursor is on, which is drawn here and not
/// by tui-core: its brackets take the colors out of a line, and the mark's is
/// what says on.
fn flag_lines(on: &On, flags: &[&Flag], at: Option<usize>) -> Vec<String> {
    let widest = flags.iter().map(|f| f.name.len()).max().unwrap_or(0);
    let line = |(i, f): (usize, &&Flag)| {
        let step = step_of(on, f);
        let mark = match step > 0 {
            true => colour(PINK, "\u{2713}"),
            false => colour(FAINT, "\u{b7}"),
        };
        let does = value_of(f, step).map_or(f.does.to_string(), |v| format!("={v}"));
        let name = format!("{:widest$}", f.name);
        match at == Some(i) {
            true => {
                let (open, close) = (colour(PINK, "["), colour(PINK, "]"));
                format!("{open} {mark} {BOLD}{name}{OFF}  {DIM}{does}{OFF} {close}")
            }
            false => format!("  {mark} {name}  {DIM}{does}{OFF}"),
        }
    };
    flags.iter().enumerate().map(line).collect()
}

/// The menu of a flag's values, the first of which is no flag at all.
fn value_lines(flag: &Flag) -> Vec<String> {
    let all = std::iter::once(&("replace", "the default: no flag")).chain(flag.values);
    let widest = all.clone().map(|v| v.0.len()).max().unwrap_or(0);
    all.map(|(value, does)| format!("{value:widest$}  {DIM}{does}{OFF}"))
        .collect()
}

/// What makes sense for a unit in this state, the likeliest first.
pub fn verbs(p: &HashMap<String, String>) -> Vec<Verb> {
    let get = |k: &str| p.get(k).map_or("", String::as_str);
    let mut out = Vec::new();
    if get("NeedDaemonReload") == "yes" {
        out.push(Verb::DaemonReload);
    }
    match get("ActiveState") {
        "active" | "reloading" => {
            out.push(Verb::Restart);
            if get("CanReload") == "yes" {
                out.push(Verb::Reload);
            }
            out.push(Verb::Stop);
        }
        "activating" | "deactivating" => out.extend([Verb::Stop, Verb::Restart]),
        "failed" => out.extend([Verb::Start, Verb::ResetFailed]),
        _ => out.push(Verb::Start),
    }
    match get("UnitFileState") {
        "enabled" | "enabled-runtime" => out.push(Verb::Disable),
        "disabled" | "linked" => out.push(Verb::Enable),
        _ => {}
    }
    out
}

/// What follows `systemctl` for a verb on a unit: the verb, its flags, and the
/// unit.
fn words(verb: Verb, flags: Vec<String>, name: &str) -> Vec<String> {
    let mut out = vec![verb.word().to_string()];
    out.extend(flags);
    if verb != Verb::DaemonReload {
        out.push(name.into());
    }
    out
}

/// What an ssh connection comes in through.
fn carries_ssh(name: &str) -> bool {
    let name = name.split('.').next().unwrap_or(name);
    let name = name.split('@').next().unwrap_or(name);
    [
        "sshd",
        "NetworkManager",
        "systemd-networkd",
        "firewalld",
        "nftables",
        "tailscaled",
        "systemd-logind",
        "dbus-broker",
    ]
    .contains(&name)
}

/// What is acted on, and what is known of it.
#[derive(Clone, PartialEq)]
enum State {
    Unit(Manager, HashMap<String, String>),
    /// `None` once podman has no such container.
    Container(String, Option<Box<Container>>),
}

/// What a command said, with how it is after, asked on the same thread once
/// the command has ended.
type Ran = (Output, Option<State>);

pub struct Act {
    name: String,
    sudo: Sudo,
    /// The choice to open on, if a key named one.
    wanted: Option<Verb>,
    state: State,
    /// `None` from a look is podman or systemd not answering, which says
    /// nothing new.
    look: Option<Job<Option<State>>>,
    /// `None`: to be looked at now.
    looked: Option<Instant>,
    running: Option<(Cmd, Job<Ran>)>,
    last: Option<(Cmd, Output)>,
    sel: usize,
    /// The flags on for the row under the cursor. Off again once the cursor
    /// leaves it, so none runs that was turned on and forgotten.
    on: On,
    /// Flags were dropped by the cursor leaving, and a row still says them.
    stale: bool,
    /// What `alone` said when the rows were last made.
    alone: bool,
    /// The lines of the last pane that are flags.
    stops: Vec<usize>,
    /// Which of them the cursor is on, while the keys are in the pane.
    stop: usize,
    in_pane: bool,
    /// `enter` on a flag goes back to the row it is a flag of.
    back: bool,
    /// The flag whose menu of values is open.
    menu: Option<usize>,
}

impl Act {
    pub fn new(manager: Manager, name: &str, wanted: Option<Verb>, sudo: &Sudo) -> Self {
        let props = look(manager, name).unwrap_or_default();
        Self::of(name, State::Unit(manager, props), wanted, sudo)
    }

    /// A container, or the unit that runs it. As the list has it: asking
    /// `podman` again would hold up the screen, and it is asked within a second.
    pub fn container(c: &Container, wanted: Option<Verb>, sudo: &Sudo) -> Self {
        if let Some(unit) = &c.unit {
            return Self::new(c.manager(), unit, wanted, sudo);
        }
        let state = State::Container(c.id.clone(), Some(Box::new(c.clone())));
        Self::of(&c.name, state, wanted, sudo)
    }

    fn of(name: &str, state: State, wanted: Option<Verb>, sudo: &Sudo) -> Self {
        Self {
            name: name.into(),
            sudo: sudo.clone(),
            wanted,
            state,
            look: None,
            looked: Some(Instant::now()),
            running: None,
            last: None,
            sel: 0,
            on: On::new(),
            stale: false,
            alone: false,
            stops: Vec::new(),
            stop: 0,
            in_pane: false,
            back: false,
            menu: None,
        }
    }

    /// The command of a verb, with the flags that are on for it.
    fn cmd(&self, verb: Verb, on: Vec<String>) -> Cmd {
        let manager = match &self.state {
            State::Unit(m, _) => *m,
            // Yours, so podman needs no sudo.
            State::Container(..) => return Cmd::new(["podman", verb.word(), &self.name]),
        };
        let root = manager == Manager::System && unsafe { libc::geteuid() } != 0;
        Cmd::systemctl(manager, words(verb, on, &self.name)).sudo(root)
    }

    fn missing(&self) -> bool {
        match &self.state {
            State::Unit(_, p) => p.get("LoadState").is_none_or(|s| s == "not-found"),
            State::Container(_, c) => c.is_none(),
        }
    }

    fn choices(&self) -> Vec<Verb> {
        if self.missing() || self.running.is_some() {
            return Vec::new();
        }
        match &self.state {
            State::Unit(_, p) => verbs(p),
            State::Container(_, c) => c.as_deref().map(container_verbs).unwrap_or_default(),
        }
    }

    /// The verb of a row: the first leaves things alone, the last is the log.
    fn verb(&self, sel: usize) -> Option<Verb> {
        self.choices().get(sel.checked_sub(1)?).copied()
    }

    /// The flags of a row's verb: none for a container's.
    fn flags_at(&self, sel: usize) -> Vec<&'static Flag> {
        match (&self.state, self.verb(sel)) {
            (State::Unit(..), Some(verb)) => flags(verb, &self.choices()),
            _ => Vec::new(),
        }
    }

    /// The flags on for a row, as typed: none but for the one under the cursor.
    fn on_at(&self, sel: usize) -> Vec<String> {
        match sel == self.sel {
            true => typed_on(&self.on, &self.flags_at(sel)),
            false => Vec::new(),
        }
    }

    fn does(&self, verb: Verb) -> &'static str {
        match &self.state {
            State::Unit(..) => verb.does(),
            State::Container(..) => verb.does_to_a_container(),
        }
    }

    /// The first lines of the pane: its state, and for how long.
    fn said(&self) -> String {
        match &self.state {
            State::Unit(_, _) if self.missing() => {
                "systemd does not know this unit any more.".into()
            }
            State::Unit(_, p) => {
                let get = |k: &str| p.get(k).map_or("", String::as_str);
                let c = match get("ActiveState") {
                    "failed" => RED,
                    "active" => GRN,
                    _ => YEL,
                };
                let since = unix(get("StateChangeTimestamp"))
                    .map(|t| format!("{DIM} for {}{OFF}", span(now() - t)))
                    .unwrap_or_default();
                let state = format!("{} ({})", get("ActiveState"), get("SubState"));
                format!("{}{since}", colour(c, &state))
            }
            // What `podman ps` says, which has how long in it.
            State::Container(_, Some(k)) => {
                let c = match k.group() {
                    podman::Group::Failing => RED,
                    podman::Group::Running => GRN,
                    podman::Group::Stopped => YEL,
                };
                colour(c, &k.status)
            }
            State::Container(_, None) => "podman has no such container any more.".into(),
        }
    }

    /// Why it did not work, where that is known.
    fn why(&self) -> Option<String> {
        match &self.state {
            State::Unit(_, p) => crate::unitlist::why(p),
            State::Container(_, c) => c.as_deref().and_then(podman::why),
        }
    }

    fn log(&self) -> Box<dyn Screen> {
        match &self.state {
            State::Unit(m, _) => Box::new(Log::of_unit(Some(*m), &self.name, self.sudo.clone())),
            State::Container(..) => Box::new(Text::container_log(&self.name)),
        }
    }

    fn run(&mut self, verb: Verb) -> Flow {
        let cmd = self.cmd(verb, self.on_at(self.sel));
        self.on.clear();
        self.wanted = None;
        self.last = None;
        // Out of sudo mode sudo may ask, and only the real terminal can answer.
        if cmd.sudo && !self.sudo.on() {
            // Looked at once the terminal is back. One asked for before would
            // answer with how it was.
            self.look = None;
            self.looked = None;
            return Flow::Detach(cmd.typed());
        }
        let (job, state, name) = (cmd.clone(), self.state.clone(), self.name.clone());
        let work = move || (job.run(), state.looked_again(&name));
        self.running = Some((cmd, Job::new(work)));
        Flow::Retarget
    }
}

impl State {
    /// The same unit or container, asked again: `None` when nothing answered.
    fn looked_again(&self, name: &str) -> Option<State> {
        match self {
            State::Unit(m, _) => look(*m, name).map(|p| State::Unit(*m, p)),
            State::Container(id, _) => {
                let found = podman::one(id).ok()?;
                Some(State::Container(id.clone(), found.map(Box::new)))
            }
        }
    }
}

/// What the pane says of it, and what `unitlist::why` reads. `None` when
/// systemd did not answer: a unit it does not know is `LoadState=not-found`.
fn look(manager: Manager, name: &str) -> Option<HashMap<String, String>> {
    let props = "LoadState,LoadError,ActiveState,SubState,UnitFileState,CanReload,\
                 NeedDaemonReload,StateChangeTimestamp,Result,ExecMainStatus,\
                 ConditionResult,ConditionTimestamp"
        .replace(' ', "");
    let args = ["show", "--timestamp=unix", "-p", &props, "--", name];
    let o = Cmd::systemctl(manager, args).run();
    o.ok.then(|| props_of(&o.stdout))
}

impl Screen for Act {
    fn title(&self) -> String {
        self.name.clone()
    }

    fn rows(&mut self) -> Vec<Row> {
        let back = if self.last.is_some() {
            "back"
        } else {
            "leave it as it is"
        };
        let mut out = vec![Row::leaf(back)];
        self.alone = alone();
        for (i, verb) in self.choices().into_iter().enumerate() {
            let flagged = !self.flags_at(i + 1).is_empty();
            out.push(Row {
                detail: flagged.then(|| after_verb(verb, &self.on_at(i + 1), self.alone)),
                ..Row::leaf(verb.word())
            });
        }
        out.push(Row::leaf("see its log"));
        out
    }

    /// The flags after a verb are part of what `enter` runs.
    fn wide_cursor(&self) -> bool {
        true
    }

    fn initial_sel(&self) -> usize {
        if self.back {
            return self.sel;
        }
        let at = |w| self.choices().iter().position(|v| *v == w);
        // One that is not running has nothing to restart, and is started.
        let wanted = self.wanted.and_then(|w| at(w).or_else(|| at(Verb::Start)));
        wanted.map_or(0, |i| i + 1)
    }

    fn footer(&self) -> String {
        "enter does what the row says".into()
    }

    fn focus(&mut self, sel: usize) {
        if sel != self.sel {
            self.stale |= !self.on.is_empty();
            self.on.clear();
        }
        self.sel = sel;
        self.back = false;
    }

    /// What `enter` runs. Where it changes nothing, what would be typed to see
    /// what is on the screen.
    fn command(&self) -> Option<CommandLine> {
        if let Some((cmd, _)) = &self.running {
            return Some(cmd.line());
        }
        if let Some(verb) = self.verb(self.sel) {
            return Some(self.cmd(verb, self.on_at(self.sel)).line().acts(true));
        }
        let log = self.sel > 0;
        let cmd = match &self.state {
            State::Unit(m, _) if log => Filter::of_unit(Some(*m), &self.name).cmd(self.sudo.on()),
            State::Unit(m, _) => Cmd::systemctl(*m, ["status", &self.name]),
            State::Container(..) if log => podman::logs_cmd(&self.name, 2000),
            State::Container(..) => Cmd::new(["podman", "inspect", &self.name]),
        };
        Some(cmd.line())
    }

    fn pane(&mut self, sel: usize, cols: u16, _: u16) -> Pane {
        let cells = (cols as usize).saturating_sub(2);
        let mut out = vec![self.said(), String::new()];
        self.stops.clear();
        if let Some((cmd, _)) = &self.running {
            out.push(format!("$ {}", cmd.shown()));
            out.push(format!("{DIM}running\u{2026}{OFF}"));
        } else if let Some((cmd, o)) = &self.last {
            out.push(format!("$ {}", cmd.shown()));
            out.push(match o.ok {
                true => colour(GRN, "Done."),
                false => colour(RED, "It did not work."),
            });
            // What was asked for, such as `--show-transaction`'s jobs, is on
            // stdout, and what went wrong on stderr.
            let said = o.stdout.lines().chain(o.stderr.lines());
            out.extend(said.flat_map(|l| wrapped(l, cells)));
            if let Some(w) = self.why().filter(|_| !o.ok) {
                out.extend(wrapped(&w, cells).iter().map(|l| colour(YEL, l)));
            }
            out.push(String::new());
        }
        if let Some(verb) = self.verb(sel) {
            let on = self.on_at(sel);
            let now = on.iter().any(|f| f == "--now");
            let isolates = on.iter().any(|f| f == "--job-mode=isolate");
            let cmd = self.cmd(verb, on);
            let does = if now {
                verb.does_now()
            } else {
                self.does(verb)
            };
            out.extend(wrapped(does, cells));
            // Your own units and containers carry no one's ssh.
            let system = matches!(self.state, State::Unit(Manager::System, _));
            let stops =
                matches!(verb, Verb::Stop | Verb::Restart) || (verb == Verb::Disable && now);
            // `isolate` stops whatever the unit does not ask for, sshd among it.
            let cuts = system && (isolates || (stops && carries_ssh(&self.name)));
            if cuts && std::env::var_os("SSH_CONNECTION").is_some() {
                out.push(String::new());
                let why = "You are here over ssh, and this can cut you off.";
                out.extend(wrapped(why, cells).iter().map(|l| colour(YEL, l)));
            }
            if cmd.sudo && !self.sudo.on() {
                out.push(String::new());
                out.push(format!("{DIM}sudo may ask for your password.{OFF}"));
            }
            let flags = self.flags_at(sel);
            if !flags.is_empty() {
                let keys = match self.in_pane {
                    true => "space sets a flag, enter goes back",
                    false => "l to set flags",
                };
                out.extend([String::new(), format!("{DIM}{keys}{OFF}")]);
                self.stops = (out.len()..out.len() + flags.len()).collect();
                let at = self.in_pane.then_some(self.stop);
                out.extend(flag_lines(&self.on, &flags, at));
            }
        }
        Pane {
            image: None,
            lines: out,
        }
    }

    fn pane_stops(&self) -> Vec<usize> {
        self.stops.clone()
    }

    fn keys_in(&mut self, column: Option<Column>) {
        self.in_pane = column == Some(Column::Pane);
        // tui-core starts at the first stop, and tells only of a move from there.
        self.stop = 0;
    }

    fn pane_at(&mut self, stop: usize) {
        self.stop = stop;
    }

    fn cursor_drawn(&self) -> bool {
        self.in_pane && !self.stops.is_empty()
    }

    fn on_pane_stop(&mut self, sel: usize, stop: usize, action: Action) -> Flow {
        let flags = self.flags_at(sel);
        let Some(flag) = flags.get(stop) else {
            return Flow::Continue;
        };
        match action {
            Action::Key(' ') if flag.values.is_empty() => {
                let step = step_of(&self.on, flag);
                set(&mut self.on, flag, usize::from(step == 0));
                Flow::Dirty
            }
            Action::Key(' ') => {
                self.menu = Some(stop);
                Flow::Menu {
                    items: value_lines(flag),
                    at: step_of(&self.on, flag),
                }
            }
            Action::Activate => {
                self.back = true;
                Flow::Focus(Column::List)
            }
            _ => Flow::Continue,
        }
    }

    fn chosen(&mut self, item: Option<usize>) -> Flow {
        let flags = self.flags_at(self.sel);
        let flag = self.menu.take().and_then(|at| flags.get(at));
        if let (Some(flag), Some(step)) = (flag, item) {
            set(&mut self.on, flag, step);
        }
        Flow::Dirty
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            Action::Activate => match self.verb(sel) {
                _ if sel == 0 => Flow::Pop,
                Some(verb) => self.run(verb),
                None => Flow::Push(self.log()),
            },
            _ => Flow::Continue,
        }
    }

    fn tick(&mut self) -> Tick {
        // The rows are not asked for again when the cursor moves.
        // Nor when the window is made wider or narrower.
        if std::mem::take(&mut self.stale) || alone() != self.alone {
            return Tick::Changed;
        }
        if let Some((cmd, job)) = &self.running {
            if let Some(done) = job.take() {
                let (o, after) = done.unwrap_or_default();
                self.last = Some((cmd.clone(), o));
                self.running = None;
                // One asked for before this ended would answer with how it was.
                self.look = None;
                self.looked = Some(Instant::now());
                if let Some(after) = after {
                    self.state = after;
                }
                return Tick::Retarget;
            }
        }
        match &self.look {
            Some(job) => {
                if let Some(new) = job.take() {
                    self.look = None;
                    self.looked = Some(Instant::now());
                    let Ok(Some(new)) = new else {
                        return Tick::Wake(Duration::from_millis(600));
                    };
                    if new != self.state {
                        let before = self.choices();
                        self.state = new;
                        // With other rows, the one under the cursor is not the
                        // one that was chosen.
                        if self.choices() == before {
                            return Tick::Changed;
                        }
                        self.on.clear();
                        return Tick::Retarget;
                    }
                }
            }
            None if self
                .looked
                .is_none_or(|t| t.elapsed() > Duration::from_secs(1)) =>
            {
                let (state, name) = (self.state.clone(), self.name.clone());
                self.look = Some(Job::new(move || state.looked_again(&name)));
            }
            None => {}
        }
        let soon = self.running.is_some() || self.look.is_some();
        Tick::Wake(Duration::from_millis(if soon { 60 } else { 600 }))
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
    fn only_what_fits_the_state_is_offered() {
        use Verb::*;
        let p = [("ActiveState", "active"), ("UnitFileState", "enabled")];
        assert_eq!(verbs(&of(&p)), [Restart, Stop, Disable]);
        let p = [
            ("ActiveState", "failed"),
            ("UnitFileState", "static"),
            ("NeedDaemonReload", "yes"),
        ];
        assert_eq!(verbs(&of(&p)), [DaemonReload, Start, ResetFailed]);
        // Caught between two tries: stopping it is what ends the loop.
        assert_eq!(verbs(&of(&[("ActiveState", "activating")]))[0], Stop);
    }

    #[test]
    fn now_is_offered_where_it_would_start_or_stop_something() {
        use Verb::*;
        let now = |active, file| {
            let v = verbs(&of(&[("ActiveState", active), ("UnitFileState", file)]));
            let has = |x: &&Verb| flags(**x, &v).iter().any(|f| f.name == "--now");
            v.iter().filter(has).copied().collect::<Vec<_>>()
        };
        // A timer that was only enabled runs nothing until the next boot.
        assert_eq!(now("inactive", "disabled"), [Enable]);
        assert_eq!(now("failed", "disabled"), [Enable]);
        // Running already, so there is nothing for `--now` to start.
        assert_eq!(now("active", "disabled"), []);
        // Stopped already, so there is nothing for `--now` to stop.
        assert_eq!(now("inactive", "enabled"), []);
        assert_eq!(now("active", "enabled"), [Disable]);
        assert_eq!(now("activating", "enabled"), [Disable]);
    }

    #[test]
    fn flags_go_between_the_verb_and_the_unit_in_the_one_command() {
        let all = flags(Verb::Enable, &[Verb::Start, Verb::Enable]);
        let mut on = On::new();
        // Turned on last first, and typed in the order listed.
        set(&mut on, all[1], 1);
        set(&mut on, all[0], 1);
        let words = words(Verb::Enable, typed_on(&on, &all), "backup.timer");
        let c = Cmd::systemctl(Manager::User, words);
        assert_eq!(
            c.shown(),
            "systemctl --user enable --now --runtime backup.timer"
        );
    }

    #[test]
    fn a_value_is_picked_from_the_menu_and_replace_is_no_flag() {
        let mut on = On::new();
        set(&mut on, &JOB, 1);
        assert_eq!(typed_on(&on, &[&JOB]), ["--job-mode=fail"]);
        // The menu's lines are the values' own places: replace first.
        assert!(value_lines(&JOB)[0].starts_with("replace "));
        assert_eq!(value_lines(&JOB).len(), JOB.values.len() + 1);
        set(&mut on, &JOB, 0);
        assert!(on.is_empty());
    }

    #[test]
    fn a_row_is_as_wide_with_flags_as_without() {
        let long = ["--now", "--runtime", "--force"].map(String::from);
        for verb in [Verb::Stop, Verb::Enable, Verb::Restart] {
            for on in [&long[..0], &long[..1], &long[..]] {
                let cells = verb.word().len() + after_verb(verb, on, false).chars().count();
                assert_eq!(cells, ROOM);
            }
        }
        assert!(after_verb(Verb::Enable, &long, false).ends_with('\u{2026}'));
        assert!(after_verb(Verb::Enable, &long, true).ends_with("--force"));
    }

    #[test]
    fn what_ssh_comes_in_through() {
        for n in [
            "sshd.service",
            "sshd@3-10.0.0.1.service",
            "NetworkManager.service",
        ] {
            assert!(carries_ssh(n), "{n}");
        }
        assert!(!carries_ssh("web.service"));
    }
}

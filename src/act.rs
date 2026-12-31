//! What can be done to a unit or a container: each choice with the command it
//! runs and what that does, and what came of it.
//!
//! Nothing runs until a row is picked, and the row it opens on does nothing.
//! A container that systemd runs is acted on through its unit: stopped with
//! `podman`, systemd would only start it again.

use crate::cmd::{Cmd, Job, Manager, Output};
use crate::draw::{colour, now, span, wrapped, BOLD, DIM, FAINT, GRN, OFF, PINK, QUIET, RED, YEL};
use crate::journal::Filter;
use crate::log::Log;
use crate::podman::{self, Container};
use crate::sudo::Sudo;
use crate::text::Text;
use crate::units::{props_of, unix};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tui_core::width::truncate;
use tui_core::{Action, Column, CommandLine, Flow, FooterItem, Pane, Row, Screen, Tick};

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

    /// What it does with `--now`, `--runtime` or both, where that is another
    /// thing.
    fn does_with(self, now: bool, runtime: bool) -> &'static str {
        match (self, now, runtime) {
            (Self::Enable, true, false) => "Starts it at every boot, and starts it now.",
            (Self::Enable, false, true) => {
                "Enables it until the next reboot only. It is not started now."
            }
            (Self::Enable, true, true) => {
                "Enables it until the next reboot only, and starts it now."
            }
            (Self::Disable, true, false) => "It no longer starts at boot, and it is stopped now.",
            (Self::Disable, false, true) => {
                "Takes back what enabled it until the next reboot. \
                 If it is running, it keeps running."
            }
            (Self::Disable, true, true) => {
                "Takes back what enabled it until the next reboot, and it is stopped now."
            }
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

/// The cells of the names in the pane, the same for every verb so that what is
/// beside them stays where it is from one row to the next: the longest flag,
/// `--show-transaction`. With room it is `VALUE`, and what a flag does is then in
/// line with what each value does in the menu over it.
const NAME: usize = 18;
/// The longest value, `replace-irreversibly`.
const VALUE: usize = 20;
/// The longest a line says beside a name, which is where the closing bracket
/// goes: round each text it moved sideways on every `j` and `k`.
const TEXT: usize = 45;
/// The cells of a name with nothing beside it: with the brackets, the 42 of the
/// narrowest pane there is next to a list. What is on the line under it ends there
/// too.
const NAME_ALONE: usize = 36;
/// The brackets, the mark, and the spaces round them and before the text.
const AROUND: usize = 8;

/// A flag `systemctl` takes after a verb, set on the lines under what the verb
/// does.
///
/// What was left out, and why it may come back: `docs/ideas.md`.
pub struct Flag {
    pub name: &'static str,
    /// What `--name=` can be, picked from a menu. Empty for a flag that is only
    /// on or off.
    values: &'static [Value],
    /// What it changes, for someone who has not read the manual. `TEXT` cells
    /// at most.
    does: &'static str,
}

/// A value of a flag, and what it does: together `TEXT` cells at most, with the
/// `=` before the value and the two spaces after it.
type Value = (&'static str, &'static str);

const fn flag(name: &'static str, does: &'static str) -> Flag {
    Flag {
        name,
        values: &[],
        does,
    }
}

const NOW_STARTS: Flag = flag("--now", "also starts it now");
const NOW_STOPS: Flag = flag("--now", "also stops it now");
const RUNTIME: Flag = flag("--runtime", "only until the next reboot");
const FORCE: Flag = flag("--force", "overwrites links that are in its way");
const NO_RELOAD: Flag = flag("--no-reload", "skips the daemon-reload that follows");
const NO_BLOCK: Flag = flag("--no-block", "returns at once, not when it is done");
const TRANSACTION: Flag = flag(
    "--show-transaction",
    "lists every unit this starts or stops",
);

const fn job_mode(values: &'static [Value]) -> Flag {
    Flag {
        name: "--job-mode",
        values,
        does: "if another start or stop is under way",
    }
}

const FAIL: Value = ("fail", "fails if it would reverse a queued job");
const LENIENT: Value = ("lenient", "fails if a running unit conflicts");
const IRREVERSIBLY: Value = ("replace-irreversibly", "nothing may replace it");
const NO_DEPENDENCIES: Value = ("ignore-dependencies", "this unit only, at once");
const NO_REQUIREMENTS: Value = ("ignore-requirements", "this unit only, in turn");
const FLUSH: Value = ("flush", "cancels every queued job");
const TRIGGERING: Value = ("triggering", "also stops what would start it");
const RESTART_DEPENDENCIES: Value = ("restart-dependencies", "restarts what it needs");

/// `replace` is not among them: it is what happens without the flag, and the
/// menu's first line. `restart-dependencies` is for a start only, `triggering`
/// for a stop. `isolate` is left out: systemd refuses it for a unit without
/// `AllowIsolate=yes`, which is for targets, and none is listed here.
const JOB_START: Flag = job_mode(&[
    FAIL,
    LENIENT,
    IRREVERSIBLY,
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
/// nothing to start or stop, and `--runtime` on `disable`, where it is never a
/// choice: see `needs`.
pub fn flags(verb: Verb, choices: &[Verb]) -> Vec<&'static Flag> {
    const START: &[Flag] = &[NO_BLOCK, TRANSACTION, JOB_START];
    const STOP: &[Flag] = &[NO_BLOCK, TRANSACTION, JOB_STOP];
    const OTHER: &[Flag] = &[NO_BLOCK, TRANSACTION, JOB];
    const ENABLE: &[Flag] = &[NOW_STARTS, RUNTIME, FORCE, NO_RELOAD];
    const DISABLE: &[Flag] = &[NOW_STOPS, NO_RELOAD];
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

/// The flag a verb does nothing without. `disable` takes links out of `/etc`, or
/// with `--runtime` out of `/run`, and says it went well where there was none: so
/// what was enabled with `--runtime` stayed enabled, and so did the rest with it.
fn needs(verb: Verb, file: &str) -> Option<&'static str> {
    (verb == Verb::Disable && file == "enabled-runtime").then_some(RUNTIME.name)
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

/// What a row says after its verb, which is padded to `verb` cells: what `ROOM`
/// leaves it. In a window with one column (`alone`) there is no divider to move,
/// so nothing is padded or cut here and the flags have the whole line.
fn after_verb(verb: usize, on: &[String], alone: bool) -> String {
    let room = ROOM.saturating_sub(verb);
    let said = match on.is_empty() {
        true => "--".to_string(),
        false => on.join(" "),
    };
    let said = match alone {
        true => said,
        false => format!("{:room$}", truncate(&said, room)),
    };
    colour(QUIET, &said)
}

/// Whether the window is one column, which tui-core makes it under 80 cells.
fn alone() -> bool {
    tui_core::term::Terminal::size().is_ok_and(|(cols, _)| cols < 80)
}

/// Whether a flag or a value is the one in use.
fn mark(on: bool) -> String {
    match on {
        true => format!("\x1b[38;5;{PINK}m\u{2713}"),
        false => format!("\x1b[38;5;{FAINT}m\u{b7}"),
    }
}

/// The lines of the pane for the flags, and which of them the cursor can be on.
/// Each has whether it is on, and what it does, after the value picked if it has
/// one. In a pane without room for that beside the name it is on a line under it,
/// and the value is after the name as it is typed.
///
/// `at` is the flag the cursor is on, which is drawn here and not by tui-core: its
/// brackets take the colors out of a line, and the mark's is what says on.
fn flag_lines(
    on: &On,
    flags: &[&Flag],
    at: Option<usize>,
    cells: usize,
) -> (Vec<String>, Vec<usize>) {
    let beside = cells >= AROUND + NAME + TEXT;
    let (mut lines, mut stops) = (Vec::new(), Vec::new());
    for (i, f) in flags.iter().enumerate() {
        let step = step_of(on, f);
        let value = step.checked_sub(1).and_then(|at| f.values.get(at));
        let does = value.map_or(f.does, |v| v.1);
        let is = value.map_or(String::new(), |v| format!("={}", v.0));
        let (name, text) = match beside {
            true => {
                let name = (cells - AROUND - TEXT).min(VALUE);
                let said = [is.as_str(), does].join(if is.is_empty() { "" } else { "  " });
                (format!("{:name$}", f.name), format!("  {said:TEXT$}"))
            }
            false => {
                let typed = format!("{}{is}", f.name);
                (format!("{typed:NAME_ALONE$}"), String::new())
            }
        };
        let mark = mark(step > 0);
        stops.push(lines.len());
        lines.push(match at == Some(i) {
            true => {
                let (open, close) = (colour(PINK, "["), colour(PINK, "]"));
                format!("{open} {BOLD}{mark} {OFF}{BOLD}{name}{OFF}{DIM}{text}{OFF} {close}")
            }
            false => format!("  {mark} {OFF}{name}{DIM}{text}{OFF}")
                .trim_end()
                .into(),
        });
        if !beside {
            lines.push(format!("    {DIM}{does}{OFF}"));
        }
    }
    (lines, stops)
}

/// The menu of a flag's values, the first of which is no flag at all. `step` is
/// the one in use.
fn value_lines(flag: &Flag, step: usize) -> Vec<String> {
    const REPLACE: Value = ("replace", "the default: replaces a job in the way");
    let all = std::iter::once(&REPLACE).chain(flag.values);
    let widest = all.clone().map(|v| v.1.len()).max().unwrap_or(0);
    // Not `OFF` after the mark: the menu has the line under the cursor in bold,
    // which goes on to the end of the name and not into what it does.
    let line = |(i, (value, does)): (usize, &Value)| {
        let mark = mark(i == step);
        format!("{mark}\x1b[39m {value:VALUE$}{OFF}{DIM}  {does:widest$}{OFF}")
    };
    all.enumerate().map(line).collect()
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
    /// `initial_sel` is asked with the cursor to stay on the row it is on.
    stay: bool,
    /// The flag whose menu of values is open, and the verb it is a flag of: the
    /// rows can change under the menu, and another verb has other values.
    menu: Option<(Verb, &'static str)>,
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
            stay: false,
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

    /// The flags on for a row, as typed: the one its verb needs, and for the row
    /// under the cursor those that were turned on.
    fn on_at(&self, sel: usize) -> Vec<String> {
        let mut on = Vec::new();
        if let (State::Unit(_, p), Some(verb)) = (&self.state, self.verb(sel)) {
            let file = p.get("UnitFileState").map_or("", String::as_str);
            on.extend(needs(verb, file).map(String::from));
        }
        if sel == self.sel {
            on.extend(typed_on(&self.on, &self.flags_at(sel)));
        }
        on
    }

    /// What a verb does with these flags, in as many lines as with any others
    /// it can have, so that turning one on does not move the one under the cursor.
    fn does(&self, verb: Verb, on: &[String], cells: usize) -> Vec<String> {
        if let State::Container(..) = self.state {
            return wrapped(verb.does_to_a_container(), cells);
        }
        let has = |name: &str| on.iter().any(|f| f == name);
        let mut out = wrapped(verb.does_with(has("--now"), has("--runtime")), cells);
        for now in [false, true] {
            // On `disable` it is no choice: see `needs`.
            for runtime in [has("--runtime"), has("--runtime") != (verb == Verb::Enable)] {
                let other = wrapped(verb.does_with(now, runtime), cells).len();
                out.resize(out.len().max(other), String::new());
            }
        }
        out
    }

    /// The state it is in now. With other rows for it the cursor stays on the
    /// choice it was on, with its flags, and goes to the row that does nothing
    /// if there is no such choice any more: on another verb, `enter` would run
    /// what nobody chose.
    fn now_in(&mut self, new: State) -> Tick {
        let (before, verb) = (self.choices(), self.verb(self.sel));
        self.state = new;
        let choices = self.choices();
        if choices == before {
            return Tick::Changed;
        }
        let at = verb.and_then(|v| choices.iter().position(|c| *c == v));
        self.sel = match (at, self.sel) {
            (Some(at), _) => at + 1,
            // The log, which is the last row.
            (None, sel) if sel == before.len() + 1 => choices.len() + 1,
            (None, _) => 0,
        };
        // `--now` is not offered in every state.
        let offered = self.flags_at(self.sel);
        self.on
            .retain(|(n, _)| offered.iter().any(|f| f.name == *n));
        self.stay = true;
        Tick::Retarget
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

    /// What to know before a verb is run over ssh. The same whether `--now` is on
    /// or not, so that turning it on does not move it.
    fn cuts_ssh(&self, verb: Verb) -> Option<&'static str> {
        // Your own units and containers carry no one's ssh.
        let system = matches!(self.state, State::Unit(Manager::System, _));
        if !system || !carries_ssh(&self.name) {
            return None;
        }
        match verb {
            Verb::Stop | Verb::Restart => Some("You are here over ssh, and this can cut you off."),
            Verb::Disable if self.choices().contains(&Verb::Stop) => {
                Some("You are here over ssh, and with --now this can cut you off.")
            }
            _ => None,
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
        let choices = self.choices();
        let flagged = |i: usize| !self.flags_at(i + 1).is_empty();
        // Of those with flags alone: `reset-failed` would take their room.
        let widest = (0..choices.len())
            .filter(|i| flagged(*i))
            .map(|i| choices[i].word().len())
            .max()
            .unwrap_or(0);
        for (i, verb) in choices.iter().enumerate() {
            out.push(match flagged(i) {
                true => Row {
                    detail: Some(after_verb(widest, &self.on_at(i + 1), self.alone)),
                    ..Row::leaf(format!("{:widest$}", verb.word()))
                },
                false => Row::leaf(verb.word()),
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
        if self.stay {
            return self.sel;
        }
        let at = |w| self.choices().iter().position(|v| *v == w);
        // One that is not running has nothing to restart, and is started.
        let wanted = self.wanted.and_then(|w| at(w).or_else(|| at(Verb::Start)));
        wanted.map_or(0, |i| i + 1)
    }

    fn footer(&self) -> String {
        // In a window with one column tui-core says it, on every row.
        match self.alone || self.flags_at(self.sel).is_empty() {
            true => "enter does what the row says".into(),
            false => "enter runs it \u{b7} l sets its flags".into(),
        }
    }

    fn focus(&mut self, sel: usize) {
        if sel != self.sel {
            self.stale |= !self.on.is_empty();
            self.on.clear();
        }
        self.sel = sel;
        self.stay = false;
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
        // Above all that can be long, or it was off the bottom of a small window.
        if std::env::var_os("SSH_CONNECTION").is_some() {
            if let Some(cuts) = self.verb(sel).and_then(|v| self.cuts_ssh(v)) {
                out.extend(wrapped(cuts, cells).iter().map(|l| colour(YEL, l)));
                out.push(String::new());
            }
        }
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
            out.extend(self.does(verb, &on, cells));
            let cmd = self.cmd(verb, on);
            if cmd.sudo && !self.sudo.on() {
                out.push(String::new());
                out.push(format!("{DIM}sudo may ask for your password.{OFF}"));
            }
            let flags = self.flags_at(sel);
            if !flags.is_empty() {
                out.extend([String::new(), format!("{DIM}Flags{OFF}")]);
                // As tui-core has it, when there are fewer flags than there were.
                let at = self.in_pane.then_some(self.stop.min(flags.len() - 1));
                let (lines, stops) = flag_lines(&self.on, &flags, at, cols.into());
                self.stops = stops.iter().map(|at| out.len() + at).collect();
                out.extend(lines);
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

    fn pane_stop_keys(&self, stop: usize) -> Option<Vec<FooterItem>> {
        // Few words: on a third row the footer would push the screen up as the
        // keys go into the pane.
        let flags = self.flags_at(self.sel);
        let space = match flags.get(stop)?.values.is_empty() {
            true => "on/off",
            false => "picks",
        };
        Some(vec![
            FooterItem::new("j/k", "move"),
            FooterItem::new("space", space),
            FooterItem::new("enter/h", "to the list"),
        ])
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
                self.menu = self.verb(sel).map(|verb| (verb, flag.name));
                Flow::Menu {
                    items: value_lines(flag, step_of(&self.on, flag)),
                    at: step_of(&self.on, flag),
                }
            }
            Action::Activate => {
                self.stay = true;
                Flow::Focus(Column::List)
            }
            _ => Flow::Continue,
        }
    }

    fn chosen(&mut self, item: Option<usize>) -> Flow {
        let (verb, flags) = (self.verb(self.sel), self.flags_at(self.sel));
        let menu = self.menu.take().filter(|(of, _)| verb == Some(*of));
        let flag = menu.and_then(|(_, name)| flags.into_iter().find(|f| f.name == name));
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
                        return self.now_in(new);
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
    use tui_core::width::{unstyled, width};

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

    fn on_screen(active: &str, file: &str, wanted: Verb) -> Act {
        let state = unit_in(active, file);
        let mut act = Act::of("web.service", state, Some(wanted), &Sudo::default());
        act.focus(act.initial_sel());
        act
    }

    fn unit_in(active: &str, file: &str) -> State {
        let p = [
            ("LoadState", "loaded"),
            ("ActiveState", active),
            ("UnitFileState", file),
        ];
        State::Unit(Manager::User, of(&p))
    }

    fn typed(act: &Act) -> String {
        act.cmd(act.verb(act.sel).unwrap(), act.on_at(act.sel))
            .shown()
    }

    #[test]
    fn a_unit_that_changes_state_keeps_the_cursor_on_the_verb_and_its_flags() {
        // Opened with `r`, on a service in a loop: the rows change every few
        // seconds, and `stop` is not where it was.
        let mut act = on_screen("activating", "static", Verb::Restart);
        act.focus(1);
        assert_eq!(act.verb(act.sel), Some(Verb::Stop));
        act.on_pane_stop(act.sel, 0, Action::Key(' '));
        assert!(matches!(
            act.now_in(unit_in("active", "static")),
            Tick::Retarget
        ));
        act.focus(act.initial_sel());
        assert_eq!(typed(&act), "systemctl --user stop --no-block web.service");
        // Stopped by someone else: `start` is not what was chosen.
        act.now_in(unit_in("inactive", "static"));
        act.focus(act.initial_sel());
        assert_eq!((act.sel, act.on.len()), (0, 0));
    }

    #[test]
    fn a_value_picked_for_one_verb_is_not_set_on_another() {
        let mut act = on_screen("inactive", "static", Verb::Start);
        let menu = act.on_pane_stop(act.sel, 2, Action::Key(' '));
        assert!(matches!(menu, Flow::Menu { .. }));
        act.now_in(unit_in("active", "static"));
        act.focus(1);
        assert_eq!(act.verb(act.sel), Some(Verb::Restart));
        act.chosen(Some(8));
        assert!(act.on.is_empty());
    }

    #[test]
    fn what_was_enabled_until_the_reboot_is_disabled_there() {
        // Without the flag `systemctl` finds nothing in `/etc`, and says it is done.
        let act = on_screen("active", "enabled-runtime", Verb::Disable);
        let c = "systemctl --user disable --runtime web.service";
        assert_eq!(typed(&act), c);
        // With it, one that is in `/etc` would stay enabled.
        let act = on_screen("active", "enabled", Verb::Disable);
        assert_eq!(typed(&act), "systemctl --user disable web.service");
        let flags = act.flags_at(act.sel);
        assert!(flags.iter().all(|f| f.name != "--runtime"));
    }

    #[test]
    fn a_flag_that_is_turned_on_moves_no_line() {
        let act = on_screen("inactive", "disabled", Verb::Enable);
        let on = |flags: &[&str]| flags.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        for cells in [20, 40, 68, 90] {
            let lines = |flags: &[&str]| act.does(Verb::Enable, &on(flags), cells).len();
            let with = [&["--now"][..], &["--runtime"], &["--now", "--runtime"]];
            assert!(with.iter().all(|f| lines(f) == lines(&[])), "{cells}");
        }
        let said = act.does(Verb::Enable, &on(&["--runtime"]), 200);
        assert!(!said[0].contains("every boot"), "{said:?}");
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
        let menu = value_lines(&JOB, 1);
        let menu: Vec<_> = menu.iter().map(|l| unstyled(l)).collect();
        assert!(menu[0].starts_with("\u{b7} replace "));
        assert!(menu[1].starts_with("\u{2713} fail "), "the one in use");
        assert_eq!(menu.len(), JOB.values.len() + 1);
        assert!(menu.iter().all(|l| width(l) == width(&menu[0])));
        set(&mut on, &JOB, 0);
        assert!(on.is_empty());
    }

    #[test]
    fn a_row_is_as_wide_with_flags_as_without() {
        let long = ["--now", "--runtime", "--force"].map(String::from);
        let after = |on: &[String], alone| unstyled(&after_verb(7, on, alone)).into_owned();
        for on in [&long[..0], &long[..1], &long[..]] {
            assert_eq!(7 + width(&after(on, false)), ROOM);
        }
        assert!(after(&long, false).ends_with('\u{2026}'));
        assert!(after(&long, true).ends_with("--force"));
    }

    const VERBS: [Verb; 6] = [
        Verb::Start,
        Verb::Stop,
        Verb::Restart,
        Verb::Reload,
        Verb::Enable,
        Verb::Disable,
    ];

    /// In the narrowest pane beside a list, which is 42 wide, in one that has a
    /// window of 72 to itself, and in wide ones.
    #[test]
    fn the_brackets_round_a_flag_stay_put_and_nothing_is_cut() {
        for cells in [42, 70, 71, 72, 73, 140] {
            let mut ends = Vec::new();
            for verb in VERBS {
                let all = flags(verb, &VERBS);
                for (i, flag) in all.iter().enumerate() {
                    for step in 0..=flag.values.len().max(1) {
                        let mut on = On::new();
                        set(&mut on, flag, step);
                        let (lines, stops) = flag_lines(&on, &all, Some(i), cells);
                        assert!(lines.iter().all(|l| width(&unstyled(l)) <= cells));
                        let line = unstyled(&lines[stops[i]]).into_owned();
                        assert!(line.starts_with('[') && line.ends_with(" ]"), "{line}");
                        ends.push(width(&line));
                    }
                }
            }
            ends.dedup();
            assert_eq!(ends.len(), 1, "{cells}: {ends:?}");
        }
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

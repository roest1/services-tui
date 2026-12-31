//! What can be done to a unit or a container: each choice with the command it
//! runs and what that does, and what came of it.
//!
//! Nothing runs until a row is picked, and the row it opens on does nothing.
//! A container that systemd runs is acted on through its unit: stopped with
//! `podman`, systemd would only start it again.

use crate::cmd::{Cmd, Job, Manager, Output};
use crate::draw::{colour, now, span, wrapped, DIM, GRN, OFF, RED, YEL};
use crate::journal::Filter;
use crate::log::Log;
use crate::podman::{self, Container};
use crate::sudo::Sudo;
use crate::text::Text;
use crate::units::{props_of, unix};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tui_core::{Action, CommandLine, Flow, Pane, Row, Screen, Tick};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    DaemonReload,
    Restart,
    Reload,
    Stop,
    Start,
    ResetFailed,
    Enable,
    EnableNow,
    Disable,
    DisableNow,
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
            Self::EnableNow => "enable --now",
            Self::Disable => "disable",
            Self::DisableNow => "disable --now",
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
            Self::EnableNow => "Starts it at every boot, and starts it now.",
            Self::Disable => "It no longer starts at boot. If it is running, it keeps running.",
            Self::DisableNow => "It no longer starts at boot, and it is stopped now.",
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

/// The verb with `--now`, where the flag would start or stop something: `None`
/// where it would do what the verb alone does.
///
/// Not a row of its own: it is a flag on the row of its verb, which `l` turns
/// on. As a second row it read as the same thing twice.
fn with_now(verb: Verb, choices: &[Verb]) -> Option<Verb> {
    match verb {
        Verb::Enable if choices.contains(&Verb::Start) => Some(Verb::EnableNow),
        Verb::Disable if choices.contains(&Verb::Stop) => Some(Verb::DisableNow),
        _ => None,
    }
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

/// What follows `systemctl` for a verb on a unit, a word an argument.
fn words(verb: Verb, name: &str) -> Vec<&str> {
    let mut out: Vec<&str> = verb.word().split(' ').collect();
    if verb != Verb::DaemonReload {
        out.push(name);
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
    /// Whether `--now` is on for the row under the cursor. Off again once the
    /// cursor leaves it, so none runs that was turned on and forgotten.
    now: bool,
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
            now: false,
        }
    }

    fn cmd(&self, verb: Verb) -> Cmd {
        let manager = match &self.state {
            State::Unit(m, _) => *m,
            // Yours, so podman needs no sudo.
            State::Container(..) => return Cmd::new(["podman", verb.word(), &self.name]),
        };
        let root = manager == Manager::System && unsafe { libc::geteuid() } != 0;
        Cmd::systemctl(manager, words(verb, &self.name)).sudo(root)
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
    /// With `--now` if that is on for it.
    fn verb(&self, sel: usize) -> Option<Verb> {
        let choices = self.choices();
        let verb = choices.get(sel.checked_sub(1)?).copied()?;
        let flagged = with_now(verb, &choices).filter(|_| self.now && sel == self.sel);
        Some(flagged.unwrap_or(verb))
    }

    /// Whether the row under the cursor has a `--now` to turn on or off.
    fn takes_now(&self) -> bool {
        let choices = self.choices();
        let at = self.sel.checked_sub(1).and_then(|i| choices.get(i));
        at.is_some_and(|v| with_now(*v, &choices).is_some())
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
        let cmd = self.cmd(verb);
        self.now = false;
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
        let choices = self.choices();
        out.extend(choices.iter().enumerate().map(|(i, v)| {
            match with_now(*v, &choices) {
                Some(on) if self.now && i + 1 == self.sel => Row::leaf(on.word()),
                // Dim, after the verb: there to be turned on.
                Some(_) => Row {
                    detail: Some("--now".into()),
                    ..Row::leaf(v.word())
                },
                None => Row::leaf(v.word()),
            }
        }));
        out.push(Row::leaf("see its log"));
        out
    }

    fn initial_sel(&self) -> usize {
        let at = |w| self.choices().iter().position(|v| *v == w);
        // One that is not running has nothing to restart, and is started.
        let wanted = self.wanted.and_then(|w| at(w).or_else(|| at(Verb::Start)));
        wanted.map_or(0, |i| i + 1)
    }

    fn footer(&self) -> String {
        // As long as the line it takes the place of: a longer one wrapped, and
        // the bottom of the screen jumped as the cursor reached the row.
        match (self.takes_now(), self.now) {
            (false, _) => "enter does what the row says",
            (true, false) => "l adds --now \u{b7} enter runs it",
            (true, true) => "h drops --now \u{b7} enter runs it",
        }
        .into()
    }

    fn focus(&mut self, sel: usize) {
        self.now &= sel == self.sel;
        self.sel = sel;
    }

    /// What `enter` runs. Where it changes nothing, what would be typed to see
    /// what is on the screen.
    fn command(&self) -> Option<CommandLine> {
        if let Some((cmd, _)) = &self.running {
            return Some(cmd.line());
        }
        if let Some(verb) = self.verb(self.sel) {
            return Some(self.cmd(verb).line().acts(true));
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
        if let Some((cmd, _)) = &self.running {
            out.push(format!("$ {}", cmd.shown()));
            out.push(format!("{DIM}running\u{2026}{OFF}"));
        } else if let Some((cmd, o)) = &self.last {
            out.push(format!("$ {}", cmd.shown()));
            out.push(match o.ok {
                true => colour(GRN, "Done."),
                false => colour(RED, "It did not work."),
            });
            let said = o.stderr.lines().flat_map(|l| wrapped(l, cells));
            out.extend(said);
            if let Some(w) = self.why().filter(|_| !o.ok) {
                out.extend(wrapped(&w, cells).iter().map(|l| colour(YEL, l)));
            }
            out.push(String::new());
        }
        if let Some(verb) = self.verb(sel) {
            let cmd = self.cmd(verb);
            out.extend(wrapped(self.does(verb), cells));
            // Your own units and containers carry no one's ssh.
            let system = matches!(self.state, State::Unit(Manager::System, _));
            let stops = matches!(verb, Verb::Stop | Verb::Restart | Verb::DisableNow);
            let cuts = stops && system && carries_ssh(&self.name);
            if cuts && std::env::var_os("SSH_CONNECTION").is_some() {
                out.push(String::new());
                let why = "You are here over ssh, and this can cut you off.";
                out.extend(wrapped(why, cells).iter().map(|l| colour(YEL, l)));
            }
            if cmd.sudo && !self.sudo.on() {
                out.push(String::new());
                out.push(format!("{DIM}sudo may ask for your password.{OFF}"));
            }
        }
        Pane {
            image: None,
            lines: out,
        }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            // A second `l` is not taken, and goes on into the pane.
            Action::Open if !self.now && self.takes_now() => {
                self.now = true;
                Flow::Dirty
            }
            Action::Close if self.now => {
                self.now = false;
                Flow::Dirty
            }
            Action::Activate => match self.verb(sel) {
                _ if sel == 0 => Flow::Pop,
                Some(verb) => self.run(verb),
                None => Flow::Push(self.log()),
            },
            _ => Flow::Continue,
        }
    }

    fn tick(&mut self) -> Tick {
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
                        self.now = false;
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
        let flags = |active, file| {
            let v = verbs(&of(&[("ActiveState", active), ("UnitFileState", file)]));
            v.iter()
                .filter_map(|x| with_now(*x, &v))
                .collect::<Vec<_>>()
        };
        // A timer that was only enabled runs nothing until the next boot.
        assert_eq!(flags("inactive", "disabled"), [EnableNow]);
        assert_eq!(flags("failed", "disabled"), [EnableNow]);
        // Running already, so there is nothing for `--now` to start.
        assert_eq!(flags("active", "disabled"), []);
        // Stopped already, so there is nothing for `--now` to stop.
        assert_eq!(flags("inactive", "enabled"), []);
        assert_eq!(flags("active", "enabled"), [DisableNow]);
        assert_eq!(flags("activating", "enabled"), [DisableNow]);
    }

    #[test]
    fn now_is_a_word_of_its_own_in_the_one_command() {
        let c = Cmd::systemctl(Manager::User, words(Verb::EnableNow, "backup.timer"));
        assert_eq!(c.argv[1..], ["--user", "enable", "--now", "backup.timer"]);
        assert_eq!(c.shown(), "systemctl --user enable --now backup.timer");
        let c = Cmd::systemctl(Manager::System, words(Verb::DaemonReload, "web.service"));
        assert_eq!(c.shown(), "systemctl daemon-reload");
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

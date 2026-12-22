//! The `journalctl` screen: the filters on the left, the log on the right.

use crate::act::Act;
use crate::cmd::{Cmd, Manager};
use crate::draw::{clock, colour, copy, day, now, thousands, DIM, FAINT, GRY, OFF, RED, YEL};
use crate::journal::{Counts, Entry, Filter, From, Stream, Tally, LINES, PRIORITIES, SINCES};
use crate::sudo::Sudo;
use crate::text::Text;
use crate::units;
use std::time::{Duration, Instant};
use tui_core::width::{pad, truncate};
use tui_core::{Action, Flow, Pane, Row, Screen, Split, Tick};

/// How often new lines are drawn. The loop reads no key while a screen keeps
/// saying it has changed.
const EACH: Duration = Duration::from_millis(150);
const EACH_COUNTED: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    Unit,
    Grep,
}

pub struct Log {
    filter: Filter,
    sudo: Sudo,
    /// Opened for one unit, from the list of them.
    title: Option<String>,
    stream: Option<(Stream, bool)>,
    entries: Vec<Entry>,
    counts: Counts,
    /// What the rows are, when they are counted.
    shown: Vec<Tally>,
    opened: Option<Instant>,
    drawn: Option<Instant>,
    /// There is something that is not on the screen yet.
    waiting: bool,
    /// Long enough open that saying nothing is an answer.
    settled: bool,
    sel: usize,
    rows: usize,
    asked: Option<Asked>,
    copied: bool,
}

impl Log {
    /// The tab: what has gone wrong since this machine started, each thing once.
    pub fn of_machine(sudo: Sudo) -> Self {
        let filter = Filter {
            priority: Some(3),
            counted: true,
            ..Filter::default()
        };
        Self::new(filter, sudo, None)
    }

    pub fn of_unit(manager: Option<Manager>, name: &str, sudo: Sudo) -> Self {
        Self::new(Filter::of_unit(manager, name), sudo, Some(name.into()))
    }

    fn new(filter: Filter, sudo: Sudo, title: Option<String>) -> Self {
        Self {
            filter,
            sudo,
            title,
            stream: None,
            entries: Vec::new(),
            counts: Counts::default(),
            shown: Vec::new(),
            opened: None,
            drawn: None,
            waiting: false,
            settled: false,
            sel: 0,
            rows: 0,
            asked: None,
            copied: false,
        }
    }

    fn cmd(&self) -> Cmd {
        self.filter.cmd(self.sudo.on())
    }

    /// Ask again, after a filter changed.
    fn again(&mut self) -> Flow {
        self.stream = None;
        self.entries.clear();
        self.counts = Counts::default();
        self.shown.clear();
        self.opened = None;
        self.drawn = None;
        self.waiting = false;
        self.settled = false;
        self.copied = false;
        self.rows = 0;
        self.sel = 0;
        Flow::Retarget
    }

    /// Lines above the log that are about it.
    fn notes(&self) -> Vec<Row> {
        let mut out = Vec::new();
        let mut say = |text: &str, c: u8| {
            let mut r = Row::leaf(colour(c, text));
            r.selectable = false;
            out.push(r);
        };
        if self.sudo.blind() && self.filter.from != From::User {
            say(
                "Only your own logs are here, not the system's. S for sudo mode.",
                YEL,
            );
        }
        if let Some((s, _)) = &self.stream {
            if let Some(e) = &s.error {
                e.lines().for_each(|l| say(l, RED));
            }
            if self.entries.is_empty() && self.shown.is_empty() {
                match (s.done, self.settled) {
                    (true, _) => say("Nothing matches.", GRY),
                    (false, true) => say("Nothing matches yet. New lines show up here.", GRY),
                    (false, false) => say("reading\u{2026}", FAINT),
                }
            }
        }
        out
    }

    fn at(&self, sel: usize) -> Option<(&Entry, Option<&Tally>)> {
        let i = sel.checked_sub(self.notes().len())?;
        if self.filter.counted {
            self.shown.get(i).map(|t| (&t.last, Some(t)))
        } else {
            self.entries.get(i).map(|e| (e, None))
        }
    }

    fn next_priority(&mut self) {
        let i = PRIORITIES.iter().position(|p| p.0 == self.filter.priority);
        self.filter.priority = PRIORITIES[(i.unwrap_or(0) + 1) % PRIORITIES.len()].0;
    }

    fn next_since(&mut self) {
        let i = SINCES.iter().position(|s| *s == self.filter.since);
        self.filter.since = SINCES[(i.unwrap_or(0) + 1) % SINCES.len()];
    }

    /// This boot, the four before it, then all of them.
    fn next_boot(&mut self) {
        self.filter.boot = match self.filter.boot {
            Some(n) if n > -4 => Some(n - 1),
            Some(_) => None,
            None => Some(0),
        };
    }

    fn quiet(&self) -> bool {
        self.drawn
            .is_none_or(|t| t.elapsed() > Duration::from_secs(1))
    }

    fn ask(&mut self, what: Asked) -> Flow {
        self.asked = Some(what);
        let (label, initial) = match what {
            Asked::Unit => (
                "unit (* matches anything, empty for all)",
                self.filter.unit.as_ref().map(|u| u.1.clone()),
            ),
            Asked::Grep => ("grep (a pattern, empty for none)", self.filter.grep.clone()),
        };
        Flow::Ask {
            label: label.into(),
            initial: initial.unwrap_or_default(),
        }
    }

    fn pick(&mut self, control: usize) -> Flow {
        match control {
            0 => self.filter.counted = !self.filter.counted,
            1 => self.next_priority(),
            2 => self.next_boot(),
            3 => self.next_since(),
            4 => return self.ask(Asked::Unit),
            5 => return self.ask(Asked::Grep),
            6 => {
                self.filter.from = match self.filter.from {
                    From::Everything => From::System,
                    From::System => From::User,
                    From::User => From::Kernel,
                    From::Kernel => From::Everything,
                }
            }
            // A boot that is over says nothing more, so there is nothing to follow.
            7 if self.filter.boot.is_some_and(|b| b != 0) => return Flow::Continue,
            7 => self.filter.follow = !self.filter.follow,
            _ => return Flow::Continue,
        }
        self.again()
    }

    fn line(&self, e: &Entry, date: bool) -> String {
        let of_this = self.filter.unit.is_some();
        let ident = if of_this {
            String::new()
        } else {
            format!("{DIM}{}{OFF} ", pad(&truncate(&e.ident, 18), 18))
        };
        let text = e
            .message
            .trim_end()
            .replace('\n', " \u{23ce} ")
            .replace('\t', " ");
        let text = match e.priority {
            0..=3 => colour(RED, &text),
            4 => colour(YEL, &text),
            7 => colour(GRY, &text),
            _ => text,
        };
        format!("{} {ident}{text}", colour(FAINT, &clock(e.seconds(), date)))
    }
}

impl Screen for Log {
    fn title(&self) -> String {
        let name = self.title.as_deref().unwrap_or("journalctl");
        format!("{name}{}", if self.sudo.on() { "  sudo" } else { "" })
    }

    fn split(&self) -> Split {
        Split::Sidebar
    }

    fn sidebar(&mut self) -> Vec<Row> {
        let f = &self.filter;
        let row = |key: &str, name: &str, value: String| {
            Row::leaf(format!("{} {name}", colour(FAINT, pad(key, 1).as_str()))).badged(value, GRY)
        };
        let priority = PRIORITIES.iter().find(|p| p.0 == f.priority);
        vec![
            row(
                "o",
                "lines",
                if f.counted { "counted" } else { "each" }.into(),
            ),
            row("p", "priority", priority.map_or("all", |p| p.1).into()),
            row(
                "b",
                "boot",
                match f.boot {
                    Some(0) => "this one".into(),
                    Some(n) => n.to_string(),
                    None => "all".into(),
                },
            ),
            row("t", "since", f.since.unwrap_or("its start").into()),
            row(
                "u",
                "unit",
                f.unit.as_ref().map_or("all".into(), |u| truncate(&u.1, 18)),
            ),
            row(
                "s",
                "grep",
                f.grep
                    .as_ref()
                    .map_or("\u{2013}".into(), |g| truncate(g, 18)),
            ),
            row(
                "m",
                "from",
                match f.from {
                    From::Everything => "everything",
                    From::System => "system",
                    From::User => "user",
                    From::Kernel => "kernel",
                }
                .into(),
            ),
            row("f", "follow", if f.live() { "on" } else { "off" }.into()),
        ]
    }

    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            Action::Activate => self.pick(sel),
            Action::Key(_) => self.on_action(action, usize::MAX),
            _ => Flow::Continue,
        }
    }

    fn rows(&mut self) -> Vec<Row> {
        let mut out = self.notes();
        let today = day(now());
        if self.filter.counted {
            let date = self.shown.iter().any(|t| day(t.last.seconds()) != today);
            out.extend(self.shown.iter().map(|t| {
                let row = Row::leaf(self.line(&t.last, date));
                match t.count {
                    1 => row,
                    n => row.badged(format!("\u{d7}{}", thousands(n)), YEL),
                }
            }));
        } else {
            let date = self.entries.iter().any(|e| day(e.seconds()) != today);
            out.extend(self.entries.iter().map(|e| Row::leaf(self.line(e, date))));
        }
        self.rows = out.len();
        out
    }

    /// The newest line, which is the last; or what was said most, the first.
    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
    }

    fn footer(&self) -> String {
        let head = if self.copied {
            "copied".into()
        } else {
            format!("$ {}", self.cmd().shown())
        };
        let count = if self.filter.counted {
            "o each line"
        } else {
            "o count repeats"
        };
        format!(
            "{head}\nenter whole line \u{b7} {count} \u{b7} p priority \u{b7} b boot \u{b7} t since \u{b7} h all filters \u{b7} / find\nl this unit's log \u{b7} a act on it \u{b7} y copy the command \u{b7} S sudo"
        )
    }

    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            Action::Activate => {
                let Some((e, tally)) = self.at(sel) else {
                    return Flow::Continue;
                };
                let cursor = format!("--cursor={}", e.cursor);
                let sudo = self.sudo.on();
                // Every field, as a person asks for them.
                let shown = Cmd::new(["journalctl", "-o", "verbose", "-n", "1", &cursor]);
                let read = [
                    "journalctl",
                    "-n",
                    "1",
                    "-q",
                    "--all",
                    "-o",
                    "json",
                    &cursor,
                ];
                let read = Cmd::new(read).sudo(sudo);
                Flow::Push(Box::new(Text::entry(e, tally, shown.sudo(sudo), read)))
            }
            Action::Open => match self.at(sel).and_then(|(e, _)| e.unit.clone()) {
                Some((m, name)) if self.title.as_ref() != Some(&name) => {
                    Flow::Push(Box::new(Log::of_unit(Some(m), &name, self.sudo.clone())))
                }
                _ => Flow::Continue,
            },
            Action::Key('a') => match self.at(sel).and_then(|(e, _)| e.unit.clone()) {
                Some((m, name)) => Flow::Push(Box::new(Act::new(m, &name, None, &self.sudo))),
                None => Flow::Continue,
            },
            Action::Key('y') => {
                copy(&self.cmd().shown());
                self.copied = true;
                Flow::Dirty
            }
            // The log is asked for again by `tick`, which sees the change.
            Action::Key('S') => self.sudo.toggle(),
            Action::Key(c) => match "opbtusmf".find(c) {
                Some(i) => self.pick(i),
                None => Flow::Continue,
            },
            _ => Flow::Continue,
        }
    }

    fn answered(&mut self, text: Option<String>) -> Flow {
        let (Some(what), Some(text)) = (self.asked.take(), text) else {
            return Flow::Dirty;
        };
        let text = Some(text.trim().to_string()).filter(|t| !t.is_empty());
        match what {
            Asked::Unit => self.filter.unit = text.map(|t| (units::whose(&t), t)),
            Asked::Grep => self.filter.grep = text,
        }
        self.again()
    }

    fn tick(&mut self) -> Tick {
        let sudo = self.sudo.on();
        if self.stream.as_ref().is_some_and(|(_, with)| *with != sudo) {
            self.again();
        }
        let filter = &self.filter;
        let (stream, _) = self
            .stream
            .get_or_insert_with(|| (Stream::open(filter, sudo), sudo));
        let was_done = stream.done;
        let new = stream.take();
        self.waiting |= !new.is_empty() || (stream.done && !was_done);
        let done = stream.done;
        let bottom = self.entries.is_empty() || self.sel + 1 >= self.rows;
        if filter.counted {
            new.into_iter().for_each(|e| self.counts.add(e));
        } else {
            self.entries.extend(new);
            // Only at the end: otherwise the lines would move under the cursor.
            if bottom && self.entries.len() > LINES + LINES / 10 {
                self.entries.drain(..self.entries.len() - LINES);
            }
        }
        let each = if self.filter.counted {
            EACH_COUNTED
        } else {
            EACH
        };
        let opened = *self.opened.get_or_insert_with(Instant::now);
        // All there is has come: nothing more to wait for before it is drawn.
        let due = self.waiting && (done || self.drawn.unwrap_or(opened).elapsed() >= each);
        let settles = !self.settled && opened.elapsed() >= EACH_COUNTED;
        if !(due || settles) {
            return match done && self.settled && !self.waiting {
                true => Tick::Idle,
                // A log that has gone quiet is looked at twice a second.
                false if self.settled && !self.waiting && self.quiet() => {
                    Tick::Wake(Duration::from_millis(500))
                }
                false => Tick::Wake(Duration::from_millis(50)),
            };
        }
        self.settled |= settles;
        self.waiting = false;
        self.drawn = Some(Instant::now());
        if self.filter.counted {
            let key = self.at(self.sel).map(|(_, t)| t.map(|t| t.shape.clone()));
            let top = self.sel <= self.notes().len();
            let before = self.sel;
            // Here and not in `rows`, which tui-core asks for again at once.
            self.shown = self
                .counts
                .sorted()
                .into_iter()
                .take(LINES)
                .cloned()
                .collect();
            let lead = self.notes().len();
            let moved = key
                .flatten()
                .filter(|_| !top)
                .and_then(|k| self.shown.iter().position(|t| t.shape == k))
                .map_or(lead, |i| i + lead);
            self.sel = moved;
            return if moved == before {
                Tick::Changed
            } else {
                Tick::Retarget
            };
        }
        if bottom {
            self.sel = (self.notes().len() + self.entries.len()).saturating_sub(1);
            return Tick::Retarget;
        }
        Tick::Changed
    }
}

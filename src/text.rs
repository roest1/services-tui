//! A screen of text: a unit's file, every field of a log line, or something to
//! be told.

use crate::cmd::{Cmd, Job, Output};
use crate::draw::{clock, colour, copy, day, now, wrapped, BLU, BOLD, DIM, FAINT, OFF, RED};
use crate::journal::{field, Entry, Tally};
use serde_json::Value;
use std::time::Duration;
use tui_core::{Action, Flow, Pane, Row, Screen, Split, Tick};

pub struct Text {
    title: String,
    /// As a person would type it, for the footer.
    cmd: Option<Cmd>,
    /// Above what the command said.
    head: Vec<String>,
    body: Vec<String>,
    job: Option<Job<Vec<String>>>,
    /// Opens on the last line, as a log does.
    end: bool,
    /// The rows, for the width they were cut to: cut again on every frame, a
    /// long log took longer than a frame has.
    cut: Option<(usize, Vec<Row>)>,
    copied: bool,
}

impl Text {
    pub fn said(title: &str, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            cmd: None,
            head: Vec::new(),
            body: lines,
            job: None,
            end: false,
            cut: None,
            copied: false,
        }
    }

    /// What `run` says, read by `read`. `shown` is the command named in the
    /// footer.
    fn of(
        title: String,
        shown: Cmd,
        run: Cmd,
        head: Vec<String>,
        read: fn(&Output) -> Vec<String>,
    ) -> Self {
        Self {
            title,
            cmd: Some(shown),
            head,
            body: vec![colour(FAINT, "reading\u{2026}")],
            job: Some(Job::new(move || {
                let o = run.run();
                if o.ok {
                    read(&o)
                } else {
                    o.stderr.lines().map(|l| colour(RED, l)).collect()
                }
            })),
            end: false,
            cut: None,
            copied: false,
        }
    }

    /// `systemctl cat`: the file, and every file that changes it. For a unit
    /// a generator made, as Quadlet makes one of a `.container`, the file it
    /// was made from comes first: that is the one a person changes.
    pub fn unit_file(name: &str, cmd: Cmd) -> Self {
        Self::of(name.into(), cmd.clone(), cmd, Vec::new(), |o| {
            let mut out = Vec::new();
            // One that cannot be read leaves the unit, which names it.
            let from = source(&o.stdout);
            if let Some((path, text)) =
                from.and_then(|p| Some((p, std::fs::read_to_string(p).ok()?)))
            {
                out.push(format!("{DIM}# {path}{OFF}"));
                out.extend(text.lines().map(unit_line));
                out.push(String::new());
            }
            out.extend(o.stdout.lines().map(unit_line));
            out
        })
    }

    /// `podman logs`: what a container wrote, on its stdout and its stderr,
    /// opened on the newest line.
    pub fn container_log(name: &str) -> Self {
        let cmd = crate::podman::logs_cmd(name, 2000);
        let mut text = Self::of(name.into(), cmd.clone(), cmd, Vec::new(), |o| {
            let lines = crate::podman::lines(&o.stdout, &o.stderr);
            let date = lines.iter().any(|l| day(l.at) != day(now()));
            let mut out: Vec<String> = lines
                .iter()
                .map(|l| {
                    let text = l.text.replace('\t', "    ");
                    format!("{} {text}", colour(FAINT, &clock(l.at, date)))
                })
                .collect();
            if out.is_empty() {
                out.push(colour(FAINT, "nothing in the log"));
            }
            out
        });
        text.end = true;
        text
    }

    /// A line of the log, whole, with everything the journal has about it:
    /// `read` asks for it as JSON, and `shown` as a person would.
    pub fn entry(e: &Entry, tally: Option<&Tally>, shown: Cmd, read: Cmd) -> Self {
        let mut head = vec![
            format!("{DIM}{}{OFF}", clock(e.seconds(), true)),
            String::new(),
        ];
        if let Some(t) = tally.filter(|t| t.count > 1) {
            head[0] = format!(
                "{DIM}{} times, from {} to {}. This is the last one.{OFF}",
                crate::draw::thousands(t.count),
                clock(t.first, true),
                clock(t.last.seconds(), true)
            );
        }
        head.extend(e.message.lines().map(String::from));
        head.push(String::new());
        Self::of(e.ident.clone(), shown, read, head, |o| fields(&o.stdout))
    }
}

/// The file a generator made the unit from, as its `SourcePath=` says.
fn source(cat: &str) -> Option<&str> {
    cat.lines()
        .find_map(|l| l.strip_prefix("SourcePath="))
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// A unit file, with what is said to a person set back from what is said to
/// systemd.
fn unit_line(l: &str) -> String {
    let t = l.trim_start();
    if t.starts_with('#') || t.starts_with(';') {
        return format!("{DIM}{l}{OFF}");
    }
    if t.starts_with('[') {
        return format!("{BOLD}{l}{OFF}");
    }
    match l.split_once('=') {
        Some((k, v)) if !k.contains(char::is_whitespace) => format!("{}={v}", colour(BLU, k)),
        _ => l.into(),
    }
}

fn fields(json: &str) -> Vec<String> {
    let Ok(Value::Object(all)) = serde_json::from_str(json.lines().next().unwrap_or_default())
    else {
        return Vec::new();
    };
    let mut lines: Vec<(String, String)> = all
        .iter()
        // The message is above, and these are the journal's own bookkeeping.
        .filter(|(k, _)| *k != "MESSAGE" && !k.starts_with("__"))
        .filter_map(|(k, v)| Some((k.clone(), field(v)?)))
        .collect();
    lines.sort();
    lines
        .iter()
        .map(|(k, v)| format!("{}={}", colour(BLU, k), v.replace('\n', " \u{23ce} ")))
        .collect()
}

impl Screen for Text {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn split(&self) -> Split {
        Split::Full
    }

    fn rows(&mut self) -> Vec<Row> {
        let cols = tui_core::term::Terminal::size().map_or(80, |s| s.0);
        let cells = tui_core::app::full_label_cells(cols) as usize;
        if let Some((at, rows)) = &self.cut {
            if *at == cells {
                return rows.clone();
            }
        }
        let rows: Vec<Row> = self
            .head
            .iter()
            .chain(&self.body)
            .flat_map(|l| {
                let whole: std::sync::Arc<str> = l.as_str().into();
                let lines = if l.is_empty() {
                    vec![String::new()]
                } else {
                    wrapped(l, cells)
                };
                lines
                    .into_iter()
                    .map(move |p| Row::leaf(p).part_of(whole.clone()))
            })
            .collect();
        self.cut = Some((cells, rows.clone()));
        rows
    }

    fn initial_sel(&self) -> usize {
        // tui-core puts the cursor on the last row there is.
        if self.end {
            usize::MAX
        } else {
            0
        }
    }

    fn footer(&self) -> String {
        match &self.cmd {
            Some(_) if self.copied => "copied\n/ find".into(),
            Some(c) => format!("$ {}\n/ find \u{b7} y copy the command", c.shown()),
            None => String::new(),
        }
    }

    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }

    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match (action, &self.cmd) {
            (Action::Key('y'), Some(c)) => {
                copy(&c.shown());
                self.copied = true;
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn tick(&mut self) -> Tick {
        let Some(job) = &self.job else {
            return Tick::Idle;
        };
        match job.take() {
            None => Tick::Wake(Duration::from_millis(50)),
            Some(lines) => {
                self.body = lines.unwrap_or_default();
                self.job = None;
                self.cut = None;
                // Retarget puts the cursor where `initial_sel` says, at the end.
                match self.end {
                    true => Tick::Retarget,
                    false => Tick::Changed,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_unit_names_its_source() {
        let cat = "# /run/user/1000/systemd/generator/web.service\n[Unit]\nSourcePath=/home/a/.config/containers/systemd/web.container\n";
        assert_eq!(
            source(cat),
            Some("/home/a/.config/containers/systemd/web.container")
        );
        assert_eq!(source("[Unit]\nDescription=Web\n"), None);
    }
    use tui_core::width::unstyled;

    #[test]
    fn a_unit_file_keeps_every_character() {
        for l in [
            "[Service]",
            "# why",
            "ExecStart=/bin/a --b=c",
            "  continued = x",
            "",
        ] {
            assert_eq!(unstyled(&unit_line(l)), l);
        }
    }

    #[test]
    fn the_fields_are_the_ones_worth_reading() {
        let got = fields(r#"{"__CURSOR":"s","MESSAGE":"m","_PID":"4","PRIORITY":"3"}"#);
        let got: Vec<_> = got.iter().map(|l| unstyled(l).into_owned()).collect();
        assert_eq!(got, ["PRIORITY=3", "_PID=4"]);
        assert!(fields("").is_empty());
    }
}

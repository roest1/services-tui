//! `journalctl`: what to ask it, its lines as they arrive, and the same line
//! said many times counted once.

use crate::cmd::{Cmd, Manager};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::process::Child;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

/// Lines kept when each is a row, and when they are counted.
pub const LINES: usize = 5_000;
pub const COUNTED: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Everything,
    System,
    User,
    Kernel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub from: From,
    /// 0 is this boot, -1 the one before it. `None` is every boot.
    pub boot: Option<i32>,
    /// The least that is shown: 3 is errors, 4 warnings.
    pub priority: Option<u8>,
    pub since: Option<&'static str>,
    /// With no manager, a unit of either.
    pub unit: Option<(Option<Manager>, String)>,
    pub grep: Option<String>,
    pub follow: bool,
    pub counted: bool,
}

pub const PRIORITIES: [(Option<u8>, &str); 5] = [
    (None, "all"),
    (Some(3), "err"),
    (Some(4), "warning"),
    (Some(5), "notice"),
    (Some(6), "info"),
];

pub const SINCES: [Option<&str>; 5] = [
    None,
    Some("10 min ago"),
    Some("1 hour ago"),
    Some("today"),
    Some("yesterday"),
];

impl Default for Filter {
    fn default() -> Self {
        Self {
            from: From::Everything,
            boot: Some(0),
            priority: None,
            since: None,
            unit: None,
            grep: None,
            follow: true,
            counted: false,
        }
    }
}

impl Filter {
    pub fn of_unit(manager: Option<Manager>, name: &str) -> Self {
        Self {
            unit: Some((manager, name.into())),
            ..Self::default()
        }
    }

    /// A boot that is over says nothing more.
    pub fn live(&self) -> bool {
        self.follow && self.boot.is_none_or(|b| b == 0)
    }

    /// The command as a person would type it.
    pub fn cmd(&self, sudo: bool) -> Cmd {
        let mut a: Vec<String> = vec!["journalctl".into()];
        let mut add = |words: &[&str]| a.extend(words.iter().map(|w| w.to_string()));
        match self.from {
            From::Everything => {}
            From::System => add(&["--system"]),
            From::User => add(&["--user"]),
            From::Kernel => add(&["-k"]),
        }
        if let Some((manager, name)) = &self.unit {
            if *manager != Some(Manager::User) {
                add(&["-u", name]);
            }
            if *manager != Some(Manager::System) {
                add(&["--user-unit", name]);
            }
        }
        match self.boot {
            Some(0) => add(&["-b"]),
            Some(n) => add(&["-b", &n.to_string()]),
            None => {}
        }
        if let Some(p) = self.priority {
            let name = PRIORITIES
                .iter()
                .find(|x| x.0 == Some(p))
                .map_or("", |x| x.1);
            add(&["-p", name]);
        }
        if let Some(s) = self.since {
            add(&["--since", s]);
        }
        if let Some(g) = &self.grep {
            add(&["-g", g]);
        }
        if self.live() {
            add(&["-f"]);
        }
        Cmd::new(a).sudo(sudo && !self.yours())
    }

    /// Whether only your own log is asked for, which is read as you. As root,
    /// `--user` is root's own log, and `--user-unit` matches root's units.
    fn yours(&self) -> bool {
        let unit = self.unit.as_ref();
        self.from == From::User || unit.is_some_and(|u| u.0 == Some(Manager::User))
    }

    /// One line of this log with every field: the command as a person would
    /// type it, and the one whose answer a program reads. Through sudo only
    /// where the log itself is: a line you could read as you needs no root.
    pub fn whole_line(&self, cursor: &str, sudo: bool) -> (Cmd, Cmd) {
        let sudo = sudo && !self.yours();
        let at = format!("--cursor={cursor}");
        let shown = Cmd::new(["journalctl", "-o", "verbose", "-n", "1", &at]);
        let read = Cmd::new(["journalctl", "-n", "1", "-q", "--all", "-o", "json", &at]);
        (shown.sudo(sudo), read.sudo(sudo))
    }

    /// The same command, answering in a form a program reads.
    fn read(&self, sudo: bool) -> Cmd {
        let mut c = self.cmd(sudo);
        let n = if self.counted { COUNTED } else { LINES };
        let fields = "MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_COMM,_PID,UNIT,USER_UNIT,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT";
        c.argv.extend([
            "-q".into(),
            // A crash report is longer than it gives by default, and came back empty.
            "--all".into(),
            "-n".into(),
            n.to_string(),
            "-o".into(),
            "json".into(),
            format!("--output-fields={fields}"),
        ]);
        c
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    /// Microseconds since 1970.
    pub at: i64,
    pub priority: u8,
    pub ident: String,
    pub unit: Option<(Manager, String)>,
    pub message: String,
    pub cursor: String,
}

impl Entry {
    pub fn seconds(&self) -> i64 {
        self.at / 1_000_000
    }
}

/// A field as text. One that is not UTF-8 arrives as its bytes, and one that
/// was given more than once as a list.
pub fn field(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) if a.iter().all(|b| b.is_u64()) => {
            let bytes: Vec<u8> = a
                .iter()
                .filter_map(|b| b.as_u64())
                .map(|b| b as u8)
                .collect();
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
        Value::Array(a) => a.first().and_then(field),
        _ => None,
    }
}

pub fn entry(line: &str) -> Option<Entry> {
    let v: Value = serde_json::from_str(line).ok()?;
    let get = |k: &str| field(&v[k]);
    let unit = |k: &str, m: Manager| get(k).map(|u| (m, u));
    Some(Entry {
        at: get("__REALTIME_TIMESTAMP")?.parse().ok()?,
        priority: get("PRIORITY").and_then(|p| p.parse().ok()).unwrap_or(6),
        ident: get("SYSLOG_IDENTIFIER")
            .or_else(|| get("_COMM"))
            .unwrap_or_default(),
        // What systemd says ABOUT a unit names it in UNIT. Only then who spoke:
        // that would be systemd itself, or the whole login session.
        unit: unit("USER_UNIT", Manager::User)
            .or_else(|| unit("UNIT", Manager::System))
            .or_else(|| unit("_SYSTEMD_USER_UNIT", Manager::User))
            .or_else(|| unit("_SYSTEMD_UNIT", Manager::System)),
        message: get("MESSAGE").unwrap_or_default(),
        cursor: get("__CURSOR").unwrap_or_default(),
    })
}

/// `journalctl` running, and what it has said since it was last asked.
pub struct Stream {
    lines: Receiver<Entry>,
    child: Option<Child>,
    errors: Receiver<String>,
    /// What went wrong, if something did.
    pub error: Option<String>,
    pub done: bool,
}

impl Stream {
    pub fn open(filter: &Filter, sudo: bool) -> Self {
        let (tx, lines) = channel();
        let (etx, errors) = channel();
        let mut out = Self {
            lines,
            child: None,
            errors,
            error: None,
            done: false,
        };
        match filter.read(sudo).command().spawn() {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    std::thread::spawn(move || {
                        // By bytes: one line that is not text must not end the log.
                        for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
                            let line = String::from_utf8_lossy(&line);
                            if entry(&line).is_some_and(|e| tx.send(e).is_err()) {
                                return;
                            }
                        }
                    });
                }
                if let Some(mut stderr) = child.stderr.take() {
                    std::thread::spawn(move || {
                        let mut said = Vec::new();
                        let _ = stderr.read_to_end(&mut said);
                        let _ = etx.send(String::from_utf8_lossy(&said).trim().to_string());
                    });
                }
                out.child = Some(child);
            }
            Err(e) => {
                out.error = Some(format!("could not run journalctl: {e}"));
                out.done = true;
            }
        }
        out
    }

    /// What has arrived. Bounded, so a flood is drawn as it comes.
    pub fn take(&mut self) -> Vec<Entry> {
        let mut out = Vec::new();
        while out.len() < COUNTED {
            match self.lines.try_recv() {
                Ok(e) => out.push(e),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.finish();
                    break;
                }
            }
        }
        out
    }

    fn finish(&mut self) {
        let Some(child) = &mut self.child else { return };
        // Not waited for: it is asked again on the next look.
        if let Ok(Some(_)) = child.try_wait() {
            self.child = None;
            self.done = true;
            // Nothing found is an exit of 1 with nothing said.
            self.error = self.errors.recv().ok().filter(|e| !e.is_empty());
        }
    }
}

impl Drop for Stream {
    /// TERM and not KILL: under sudo the child is sudo, which passes the one on
    /// to `journalctl` and cannot pass on the other.
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
            std::thread::spawn(move || child.wait());
        }
    }
}

/// `550e8400-e29b-41d4-a716-446655440000`, as a UUID is written, at the start
/// of `s`. Its groups of four are too short to be told from a word by
/// themselves.
fn uuid(s: &[char]) -> bool {
    const DASHES: [usize; 4] = [8, 13, 18, 23];
    s.len() >= 36
        && (0..36).all(|i| match DASHES.contains(&i) {
            true => s[i] == '-',
            false => s[i].is_ascii_hexdigit(),
        })
        && s.get(36).is_none_or(|c| !c.is_alphanumeric())
}

/// A message without what differs from one time to the next.
pub fn shape(message: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let end = |word: &mut String, out: &mut String| {
        let hex = word.len() >= 8
            && word.chars().all(|c| c.is_ascii_hexdigit())
            && word.chars().any(|c| c.is_ascii_digit());
        if hex {
            out.push('#');
        } else {
            let mut digits = false;
            for c in word.chars() {
                if !c.is_ascii_digit() {
                    out.push(c);
                } else if !digits {
                    out.push('#');
                }
                digits = c.is_ascii_digit();
            }
        }
        word.clear();
    };
    let chars: Vec<char> = message.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if word.is_empty() && uuid(&chars[i..]) {
            out.push('#');
            i += 36;
            continue;
        }
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            end(&mut word, &mut out);
            out.push(c);
        }
        i += 1;
    }
    end(&mut word, &mut out);
    out
}

#[derive(Debug, Clone)]
pub struct Tally {
    pub shape: (String, String),
    pub count: u64,
    pub first: i64,
    pub last: Entry,
}

#[derive(Debug, Default)]
pub struct Counts {
    by: HashMap<(String, String), usize>,
    pub all: Vec<Tally>,
}

impl Counts {
    pub fn add(&mut self, e: Entry) {
        let shape = (e.ident.clone(), shape(&e.message));
        match self.by.get(&shape) {
            Some(&i) => {
                let t = &mut self.all[i];
                t.count += 1;
                t.last = e;
            }
            None => {
                self.by.insert(shape.clone(), self.all.len());
                self.all.push(Tally {
                    shape,
                    count: 1,
                    first: e.seconds(),
                    last: e,
                });
            }
        }
    }

    /// The most often said first, then the latest.
    pub fn sorted(&self) -> Vec<&Tally> {
        let mut v: Vec<&Tally> = self.all.iter().collect();
        v.sort_by_key(|t| std::cmp::Reverse((t.count, t.last.at)));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_says_what_is_filtered() {
        assert_eq!(Filter::default().cmd(false).shown(), "journalctl -b -f");
        let f = Filter {
            boot: Some(-1),
            priority: Some(3),
            since: Some("1 hour ago"),
            ..Filter::of_unit(Some(Manager::User), "web")
        };
        // Nothing to follow in a boot that is over, and your own log is read
        // as you.
        assert_eq!(
            f.cmd(true).shown(),
            "journalctl --user-unit web -b -1 -p err --since '1 hour ago'"
        );
        let system = Filter::of_unit(Some(Manager::System), "web").cmd(true);
        assert_eq!(system.shown(), "sudo journalctl -u web -b -f");
        let user = Filter {
            from: From::User,
            ..Filter::default()
        };
        assert!(!user.cmd(true).sudo);
        let typed = Filter::of_unit(None, "web").cmd(false).shown();
        assert_eq!(typed, "journalctl -u web --user-unit web -b -f");
    }

    #[test]
    fn a_line_of_your_own_log_is_opened_without_sudo() {
        let through_sudo = |f: Filter| {
            let (shown, read) = f.whole_line("s=1", true);
            assert_eq!(shown.sudo, read.sudo);
            read.sudo
        };
        let user = Filter {
            from: From::User,
            ..Filter::default()
        };
        assert!(!through_sudo(user));
        assert!(!through_sudo(Filter::of_unit(Some(Manager::User), "web")));
        assert!(through_sudo(Filter::of_unit(Some(Manager::System), "web")));
        // The machine's log, read as root: a line in it may be another user's.
        assert!(through_sudo(Filter::default()));
        assert!(!Filter::default().whole_line("s=1", false).1.sudo);
    }

    #[test]
    fn an_entry_belongs_to_the_unit_it_is_about() {
        let e = entry(
            r#"{"__REALTIME_TIMESTAMP":"1797530783049583","PRIORITY":"3","SYSLOG_IDENTIFIER":"systemd",
               "MESSAGE":"Failed to start web.","USER_UNIT":"web.service",
               "_SYSTEMD_UNIT":"user@1000.service","_SYSTEMD_USER_UNIT":"init.scope","__CURSOR":"s=1"}"#,
        )
        .unwrap();
        assert_eq!(e.unit, Some((Manager::User, "web.service".into())));
        assert_eq!((e.priority, e.seconds()), (3, 1797530783));
    }

    #[test]
    fn a_message_that_is_not_text_is_still_shown() {
        let e = entry(r#"{"__REALTIME_TIMESTAMP":"1000000","MESSAGE":[104,105,255]}"#).unwrap();
        assert_eq!(e.message, "hi\u{fffd}");
        let e = entry(r#"{"__REALTIME_TIMESTAMP":"1000000","MESSAGE":null}"#).unwrap();
        assert_eq!(e.message, "");
        assert!(entry("-- No entries --").is_none());
    }

    #[test]
    fn the_same_thing_said_again_is_counted() {
        let mut c = Counts::default();
        for (i, m) in ["job 12 failed", "job 7 failed", "ready", "job 900 failed"]
            .iter()
            .enumerate()
        {
            c.add(Entry {
                at: i as i64 * 1_000_000,
                ident: "a".into(),
                message: m.to_string(),
                ..Entry::default()
            });
        }
        let s = c.sorted();
        assert_eq!((s[0].count, s[0].first, s[0].last.seconds()), (3, 0, 3));
        assert_eq!(s[0].last.message, "job 900 failed");
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn a_shape_keeps_the_words() {
        assert_eq!(
            shape("web.service: Main process 3458168 exited, status=125"),
            "web.service: Main process # exited, status=#"
        );
        assert_eq!(shape("id c0ba457358c6486f done"), "id # done");
        // A word that happens to be hex digits is a word.
        assert_eq!(shape("defaced facade"), "defaced facade");
        let a = shape("session 550e8400-e29b-41d4-a716-446655440000 ended");
        let b = shape("session 6fa459ea-ee8a-3ca4-894e-db77e160355e ended");
        assert_eq!(
            (a.as_str(), b.as_str()),
            ("session # ended", "session # ended")
        );
        assert_eq!(
            shape("x550e8400-e29b-41d4-a716-446655440000"),
            "x#e#-e#b-#d#-a#-#"
        );
    }
}

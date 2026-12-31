//! Running `systemctl`, `journalctl` and `podman`, and saying what was run.
//!
//! Nearly everything this program knows comes through here, from the commands a
//! person would type. So the screen can name the command behind it, and a test
//! replaces the machine by putting other programs first on PATH.
//!
//! Read with no command: the folders systemd says your unit files are in
//! (`units::in_dirs`), the file a generator made a unit of (`Text::unit_file`),
//! whether `podman` is installed (`podman::installed`), the machine's name
//! (`Top::new`), whether you are here over ssh (`Act`'s pane) and whether you
//! are root.

use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use tui_core::CommandLine;

/// Which systemd is asked: the machine's, or the one of who is logged in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Manager {
    #[default]
    System,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmd {
    pub sudo: bool,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Cmd {
    pub fn new<S: Into<String>>(argv: impl IntoIterator<Item = S>) -> Self {
        Self {
            sudo: false,
            argv: argv.into_iter().map(Into::into).collect(),
        }
    }

    /// `systemctl`, or `systemctl --user`.
    pub fn systemctl<S: Into<String>>(manager: Manager, args: impl IntoIterator<Item = S>) -> Self {
        let mut argv = vec!["systemctl".to_string()];
        if manager == Manager::User {
            argv.push("--user".into());
        }
        argv.extend(args.into_iter().map(Into::into));
        Self { sudo: false, argv }
    }

    pub fn sudo(mut self, on: bool) -> Self {
        self.sudo = on;
        self
    }

    /// As it would be typed.
    pub fn shown(&self) -> String {
        let words: Vec<String> = self.argv.iter().map(|w| quoted(w)).collect();
        format!(
            "{}{}",
            if self.sudo { "sudo " } else { "" },
            words.join(" ")
        )
    }

    /// For the box in the corner, which copies the words as they stand.
    pub fn line(&self) -> CommandLine {
        let sudo = self.sudo.then(|| "sudo".to_string());
        CommandLine::new(sudo.into_iter().chain(self.argv.iter().map(|w| quoted(w))))
    }

    /// For the real terminal, where sudo can ask for a password.
    pub fn typed(&self) -> Vec<String> {
        let sudo = self.sudo.then(|| "sudo".to_string());
        sudo.into_iter().chain(self.argv.iter().cloned()).collect()
    }

    /// `sudo -n`, because there is nobody to ask from in here: a password
    /// prompt would be written over the screen and wait for keys it never gets.
    pub fn command(&self) -> Command {
        let mut c = if self.sudo {
            let mut c = Command::new("sudo");
            c.arg("-n").arg("--").args(&self.argv);
            c
        } else {
            let mut c = Command::new(&self.argv[0]);
            c.args(&self.argv[1..]);
            c
        };
        // No pager, no colors and nothing asked: what comes back is read here.
        c.env("SYSTEMD_PAGER", "")
            .env("SYSTEMD_COLORS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    pub fn run(&self) -> Output {
        match self.command().output() {
            Ok(o) => Output {
                ok: o.status.success(),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).trim().to_string(),
            },
            Err(e) => Output {
                stderr: format!("could not run {}: {e}", self.argv[0]),
                ..Output::default()
            },
        }
    }
}

fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@=,+%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// One answer, worked out on another thread.
pub struct Job<T>(Receiver<T>);

impl<T: Send + 'static> Job<T> {
    pub fn new(work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        Self(rx)
    }

    /// `Some(Err)` if the thread died with no answer.
    pub fn take(&self) -> Option<Result<T, ()>> {
        match self.0.try_recv() {
            Ok(v) => Some(Ok(v)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_shown_as_it_would_be_typed() {
        let c = Cmd::systemctl(Manager::User, ["restart", "web.service"]);
        assert_eq!(c.shown(), "systemctl --user restart web.service");
        let c = Cmd::new(["journalctl", "--since", "1 hour ago", "-g", "it's"]).sudo(true);
        assert_eq!(
            c.shown(),
            r"sudo journalctl --since '1 hour ago' -g 'it'\''s'"
        );
        assert_eq!(c.typed()[..2], ["sudo", "journalctl"]);
    }

    #[test]
    fn a_program_that_is_not_there_is_an_answer() {
        let o = Cmd::new(["no-such-program-here"]).run();
        assert!(!o.ok && o.stderr.contains("could not run"));
    }
}

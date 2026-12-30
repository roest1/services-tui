//! Sudo mode: whether the commands that need root are run through `sudo`.
//!
//! This program never runs as root itself. Only the one command that needs it
//! does, so nothing else on the screen can do more than you can.

use crate::cmd::Cmd;
use crate::text::Text;
use std::cell::Cell;
use std::rc::Rc;
use tui_core::Flow;

#[derive(Clone)]
pub struct Sudo {
    on: Rc<Cell<bool>>,
    /// The system's log is closed to this user.
    blind: bool,
}

impl Sudo {
    pub fn new() -> Self {
        Self {
            on: Rc::new(Cell::new(false)),
            blind: !can_read_system_log(),
        }
    }

    pub fn on(&self) -> bool {
        self.on.get()
    }

    /// Whether logs are missing from what is shown.
    pub fn blind(&self) -> bool {
        self.blind && !self.on()
    }

    /// What `S` does. Asked only when it is pressed: a refused `sudo` is
    /// written to the machine's security log.
    pub fn toggle(&self) -> Flow {
        if self.on() {
            self.on.set(false);
            return Flow::Dirty;
        }
        match self.try_on() {
            Ok(()) => Flow::Dirty,
            Err(why) => Flow::Push(Box::new(Text::said("sudo mode is off", why))),
        }
    }

    pub fn try_on(&self) -> Result<(), Vec<String>> {
        if unsafe { libc::geteuid() } == 0 {
            return Err(vec![
                "You are root already, so there is nothing to turn on.".into(),
            ]);
        }
        let asked = Cmd::new(["true"]).sudo(true).run();
        if asked.ok {
            self.on.set(true);
            return Ok(());
        }
        Err(refused(&asked.stderr))
    }
}

/// What is said when `sudo -n true` was refused: what was tried, how to have
/// sudo mode where sudo asks, and what works without it.
///
/// What was tried is named as that. Shown bare, `$ sudo -n true` read as
/// something to run, and running it only repeats the refusal.
///
/// "By terminal" and "a few minutes" are sudo's defaults, which a machine may
/// set otherwise: `timestamp_type` and `timestamp_timeout` in
/// <https://www.sudo.ws/docs/man/sudoers.man/#timestamp_type>.
fn refused(said: &str) -> Vec<String> {
    let lines = [
        "sudo would have to ask for a password, which this screen cannot answer.",
        "What was tried, and what sudo said:",
        "",
        "  $ sudo -n true",
        &format!("  {said}"),
        "",
        "To have sudo mode anyway, let sudo remember your password before",
        "services starts, in this same terminal:",
        "",
        "  $ sudo -v",
        "  $ services --sudo",
        "",
        "sudo remembers by terminal, and forgets a few minutes after the last",
        "command that used it.",
        "",
        "What works without sudo mode:",
        "",
        "  Start, stop, restart and the rest. sudo asks in the terminal, each time.",
        "  Reading every log, for a member of the systemd-journal group:",
        "    sudo usermod -aG systemd-journal \"$USER\"     then log in again",
    ];
    lines.iter().map(|l| l.to_string()).collect()
}

impl Default for Sudo {
    fn default() -> Self {
        Self::new()
    }
}

/// Asked of `journalctl` and not worked out from the groups, because an access
/// list on the journal's folder opens it too. As JSON, which is never empty
/// for a line: `-o cat` writes nothing for one without a message.
fn can_read_system_log() -> bool {
    let o = Cmd::new(["journalctl", "--system", "-n", "1", "-q", "-o", "json"]).run();
    o.ok && !o.stdout.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_what_to_run_and_what_was_only_tried() {
        let said = refused("sudo: a password is required");
        let at = |want: &str| said.iter().position(|l| l.contains(want));
        // What sudo said comes under the command it answered.
        let tried = at("$ sudo -n true").expect("what was tried");
        assert_eq!(said[tried + 1], "  sudo: a password is required");
        assert!(at("What was tried").expect("named as tried") < tried);
        // The way in, in the order it is typed.
        let remember = at("$ sudo -v").expect("how to turn it on");
        assert_eq!(said[remember + 1], "  $ services --sudo");
        assert!(tried < remember);
    }
}

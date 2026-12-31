//! Sudo mode: whether the commands that need root are run through `sudo`.
//!
//! This program never runs as root itself. Only the one command that needs it
//! does, so nothing else on the screen can do more than you can.

use crate::cmd::{Cmd, Output};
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

    /// Whether sudo would run something now without asking. Only for a key
    /// that acts: a refusal is written to the machine's security log.
    pub fn remembers(&self) -> bool {
        asked().ok
    }

    pub fn try_on(&self) -> Result<(), Vec<String>> {
        if unsafe { libc::geteuid() } == 0 {
            return Err(vec![
                "You are root already, so there is nothing to turn on.".into(),
            ]);
        }
        let asked = asked();
        if asked.ok {
            self.on.set(true);
            return Ok(());
        }
        Err(refused(&asked.stderr))
    }
}

fn asked() -> Output {
    Cmd::new(["true"]).sudo(true).run()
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
        "sudo would ask for a password, which this screen cannot answer.",
        &format!("Tried:  sudo -n true  ->  {said}"),
        "",
        "To have sudo mode, quit (ctrl-c), then in this same terminal:",
        "",
        "  # starts in sudo mode",
        "  $ sudo -v",
        "  $ services --sudo",
        "",
        "  # the same, one more step: press S once it starts",
        "  $ sudo -v",
        "  $ services",
        "",
        "sudo remembers by terminal, and only for a few minutes.",
        "",
        "Without sudo mode, start, stop and the rest still work: sudo asks in a box.",
        "To read every log, run this and log in again:",
        "",
        "  $ sudo usermod -aG systemd-journal \"$USER\"",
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
        // What sudo said is on the line of the command it answered.
        let tried = at("sudo -n true").expect("what was tried");
        assert!(said[tried].starts_with("Tried:"), "named as tried");
        assert!(said[tried].ends_with("sudo: a password is required"));
        // The way in, in the order it is typed.
        let remember = at("$ sudo -v").expect("how to turn it on");
        assert_eq!(said[remember + 1], "  $ services --sudo");
        assert!(tried < remember);
    }
}

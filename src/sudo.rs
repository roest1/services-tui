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
        Err(vec![
            "sudo does not work here without a password:".into(),
            String::new(),
            "  $ sudo -n true".into(),
            format!("  {}", asked.stderr),
            String::new(),
            "Sudo mode runs many small commands, so it needs sudo to never ask.".into(),
            "What works without it:".into(),
            String::new(),
            "  Start, stop, restart and the rest. sudo asks in the terminal, each time.".into(),
            "  Reading every log, for a member of the systemd-journal group:".into(),
            "    sudo usermod -aG systemd-journal \"$USER\"     then log in again".into(),
        ])
    }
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

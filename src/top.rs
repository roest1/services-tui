//! The tabs, named for the commands, under the machine's name: `systemctl`,
//! `journalctl`, and `podman` where it is installed.

use crate::log::Log;
use crate::podlist::PodList;
use crate::sudo::Sudo;
use crate::unitlist::UnitList;
use tui_core::{Action, Canvas, CommandLine, Flow, Host, Pane, Row, Screen, Split, Tabs, Tick};

pub struct Top {
    host: Host,
    sudo: Sudo,
    machine: String,
}

impl Top {
    pub fn new(sudo: Sudo) -> Self {
        let mut tabs: Vec<(String, Box<dyn Screen>)> = vec![
            ("systemctl".into(), Box::new(UnitList::new(sudo.clone()))),
            ("journalctl".into(), Box::new(Log::of_machine(sudo.clone()))),
        ];
        if crate::podman::installed() {
            tabs.push(("podman".into(), Box::new(PodList::new(sudo.clone()))));
        }
        // The screenshots name a machine nobody owns.
        let machine = std::env::var("SERVICES_HOST").unwrap_or_else(|_| {
            std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default()
        });
        Self {
            host: Host::new(None, tabs),
            sudo,
            machine: machine.trim().into(),
        }
    }
}

/// `Host` with a label that changes. What the tabs here use is passed on, the
/// methods with a default too: see the note on `Screen`. `title_end`, `folds`,
/// `searched`, `narrowed` and `on_pane` are not: a tab that starts to use one
/// gets the default, and nothing says so, until it is passed on here as well.
impl Screen for Top {
    fn tabs(&self) -> Option<Tabs> {
        let mut tabs = self.host.tabs()?;
        let sudo = if self.sudo.on() { "  sudo" } else { "" };
        tabs.label = Some(format!("{}{sudo}", self.machine));
        Some(tabs)
    }
    fn title(&self) -> String {
        self.machine.clone()
    }
    fn rows(&mut self) -> Vec<Row> {
        self.host.rows()
    }
    fn footer(&self) -> String {
        self.host.footer()
    }
    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        self.host.pane(sel, cols, rows)
    }
    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.host.canvas()
    }
    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.host.on_action(action, sel)
    }
    fn tick(&mut self) -> Tick {
        self.host.tick()
    }
    fn focus(&mut self, sel: usize) {
        self.host.focus(sel);
    }
    fn split(&self) -> Split {
        self.host.split()
    }
    fn sidebar(&mut self) -> Vec<Row> {
        self.host.sidebar()
    }
    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        self.host.on_sidebar(action, sel)
    }
    fn answered(&mut self, text: Option<String>) -> Flow {
        self.host.answered(text)
    }
    fn initial_sel(&self) -> usize {
        self.host.initial_sel()
    }
    fn initial_side_sel(&self) -> Option<usize> {
        self.host.initial_side_sel()
    }
    fn command(&self) -> Option<CommandLine> {
        self.host.command()
    }
    fn name(&self) -> &'static str {
        self.host.name()
    }
}

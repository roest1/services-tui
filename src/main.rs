//! The `services` binary: a thin entry point.

use services::{log::Log, sudo::Sudo, top::Top};
use tui_core::Screen;

const HELP: &str = "\
services          what is failing, what is yours, and what is running
services UNIT     straight to one unit's log
services --sudo   start in sudo mode, if sudo does not ask for a password

The tabs are named for the commands they stand for: systemctl, journalctl,
and podman where it is installed, for your own containers.
The box in the corner is always the command you would type for what you see.

  j/k move \u{b7} h/l across \u{b7} gg/G ends \u{b7} / filter \u{b7} k at the top row reaches the tabs
  enter a unit's log, or a whole line \u{b7} a act on a unit \u{b7} r restart
  c its file \u{b7} y copy the command \u{b7} S sudo mode \u{b7} - back \u{b7} ctrl-c quit

Nothing is started or stopped without showing the command first.";

fn main() -> std::io::Result<()> {
    let mut sudo_mode = false;
    let mut unit = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                // Rust turns a closed pipe into a panic: `services --help | head`.
                unsafe {
                    libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                }
                println!("{HELP}");
                return Ok(());
            }
            "--sudo" => sudo_mode = true,
            a if a.starts_with('-') => {
                eprintln!("services: no such option: {a} (see services --help)");
                std::process::exit(2);
            }
            a if unit.is_some() => {
                eprintln!(
                    "services: one unit at a time, and {a} is a second (see services --help)"
                );
                std::process::exit(2);
            }
            a => unit = Some(a.to_string()),
        }
    }
    let sudo = Sudo::new();
    if sudo_mode {
        if let Err(why) = sudo.try_on() {
            eprintln!("{}", why.join("\n"));
            std::process::exit(1);
        }
    }
    let mut screens: Vec<Box<dyn Screen>> = vec![Box::new(Top::new(sudo.clone()))];
    if let Some(name) = unit {
        // Asked, so that in sudo mode a user unit is read as you: under sudo,
        // `--user-unit` matches root's units.
        let manager = services::units::whose(&name);
        screens.push(Box::new(Log::of_unit(manager, &name, sudo)));
    }
    tui_core::app::run_stack(screens)
}

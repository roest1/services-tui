# services-tui

`services`: `systemctl`, `journalctl` and your own `podman` containers as one terminal UI. What is failing on this Linux machine, its log, and what to do about it.

![services on a made-up server: a service that keeps restarting, with its state, the reason and its log](docs/media/app.png)

- **What is failing comes first, then what you put there.** Services whose files are yours are listed apart from the distribution's, which are nearly all of them.
- **A crash loop counts as failing.** systemd calls a service it keeps restarting "activating", so `systemctl --failed` leaves it out.
- **The log tab counts repeats.** The same error 20,000 times is one line with a number, so the other three errors can be seen.
- **The box in the corner is the command you would type** for what is on the screen. The words your last key changed are lit, so pressing `p` shows you `-p`. It turns amber when `enter` would run it and change something. `y` copies it.
- **Nothing starts or stops without showing its command first,** and only what fits the unit's state is offered.
- **What a running service or container uses:** CPU, memory and tasks, read every two seconds while the cursor rests on it, with the last two minutes as bars.
- **Your containers, in the same order:** failing, running, the rest. One that `podman stop` ended did not fail, whatever its exit code. One that systemd runs (Quadlet) is started and stopped through its unit.

![The log tab: every error since the machine started, each one once, with how often it was said](docs/media/journal.png)

![Before stopping a service: what it does, and the command in the corner, amber because enter runs it](docs/media/act.png)

![The podman tab: a container that failed, why, and the end of its log](docs/media/podman.png)

## Sudo mode

`S` runs what needs root through `sudo`. `services` itself never runs as root. On many servers the system's log is closed without this, and the screen says so.

It needs sudo not to ask for a password, because nothing inside the screen can answer one. Where sudo asks:

To have sudo mode anyway, quit `services`, then in the same terminal:

```bash
# starts in sudo mode
$ sudo -v
$ services --sudo

# the same, one more step: press S once it starts
$ sudo -v
$ services
```

sudo remembers by terminal, and forgets a few minutes after the last command that used it, unless the machine is [set otherwise](https://www.sudo.ws/docs/man/sudoers.man/#timestamp_type).

- Without sudo mode, starting and stopping still works: sudo asks in the terminal, each time.
- For logs, join the group that may read them: `sudo usermod -aG systemd-journal "$USER"`, then log in again.

The list of units is never read with sudo. In sudo mode a log is one `sudo` call for as long as it is open, and one more when you change a filter or open a whole line. Resting the cursor on a system unit is one, and one more each time its state changes. A crash loop counts as one change, however often the unit restarts.

## Keys

| Key | Does |
| --- | --- |
| `enter` | a unit's or container's log; on a log line, all of it |
| `a`, `r` | act on a unit or container; the same, with restart chosen |
| `c` | its file, and every file that changes it; on a container, its unit's. A unit Quadlet made shows its `.container` first |
| `t`, `u` | services, timers, sockets or all; system, user or both |
| `o` | in a log: each line, or repeats counted |
| `p` `b` `t` `u` `s` `m` `f` | in a log: priority, boot, since, unit, grep, from, follow |
| `S`, `y` | sudo mode, copy the command |
| `hjkl`, `gg`, `G`, `/`, `-` | move, ends, filter, back |

`services UNIT` opens that unit's log. `services --sudo` starts in sudo mode.

## Install

Needs systemd 252 or later (RHEL 9) and a Rust toolchain.

```bash
cargo install --locked --git https://github.com/roest1/services-tui
```

It is also a plugin to [roest1/dotfiles](https://github.com/roest1/dotfiles). On each machine that has those, add this line to `~/.config/dotfiles/plugins`:

```
services-tui  https://github.com/roest1/services-tui.git
```

Then `make install` there, now and for every update. It builds the default branch as GitHub has it, whatever is checked out in the clone. To work on it, add the path of your clone at the end of the line.

## What it cannot say

- **A log tab that counts looks at the last 50,000 lines,** and at 5,000 when it shows each.
- **The same message with other numbers in it is the same message.** The last one is the one shown.
- **Units on another machine:** run it there, over ssh.
- **Containers that are not yours:** root's, or another user's. `podman` is run as you, and never through sudo.
- **Docker.** It would need root or its group.
- **CPU and memory for the whole list.** `systemctl show` for every service takes most of a second, so only the one under the cursor is read.

## Others

[systemctl-tui](https://github.com/rgwood/systemctl-tui) and [isd](https://github.com/kainctl/isd) do more: editing unit files, remote hosts, settings. [lazyjournal](https://github.com/Lifailon/lazyjournal) reads far more kinds of log. [oxker](https://github.com/mrjackwills/oxker) does more with Docker and Podman containers, also on other machines. Offering only what fits a unit's state is [sysz](https://github.com/joehillen/sysz)'s idea.

## Develop

`cargo test` runs the tests, and `AGENTS.md` has what not to undo. `shots/check` plays every screen on a made-up server and compares the text with `shots/golden`; CI runs it. It needs a checkout of [roest1/tui-core](https://github.com/roest1/tui-core) at the commit in `Cargo.lock`, beside this one or given as an argument. When a change to a screen is meant, `shots/check --update` rewrites the stored text for you to read as a diff.

## License

MIT. See [LICENSE](LICENSE).

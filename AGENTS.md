# services-tui

`services`: `systemctl`, `journalctl` and your own `podman` containers as one terminal UI. Built on
[roest1/tui-core](https://github.com/roest1/tui-core). **This repo is public:** no real
unit list or log goes in it, in a picture, a test or an issue.

Containers are your own, through `podman` as you, beside your units. Docker would need root or its
group, so it comes later if at all. Kubernetes is out of scope: it would be a program of its own.
So is reaching another machine over ssh: run `services` there.

What is wanted and not built, with why: `docs/ideas.md`.

## Layout

- `src/cmd.rs` — runs the commands, and says what was run. Nothing else starts a program,
  apart from the log's stream in `journal.rs`.
- `src/units.rs` — what `systemctl` says, in four groups. `src/unitlist.rs` is its screen.
- `src/journal.rs` — what `journalctl` says, and repeats counted. `src/log.rs` is its screen.
- `src/podman.rs` — what `podman` says, in three groups. `src/podlist.rs` is its screen.
- `src/stats.rs` — what the unit or container under the cursor uses, read every two seconds.
- `src/act.rs` — what can be done to a unit or a container. The only place that changes anything.
- `src/sudo.rs` — sudo mode. `src/text.rs` — a unit's file, a whole log line, a container's log, a
  message.
- `src/top.rs` — the tabs: `podman`'s only where it is installed.
- `shots/bin` — a made-up server, as programs that stand in for `systemctl`, `journalctl`,
  `podman` and `sudo`. A question it has no answer for fails the run.
- `deps.conf`, `app/deps.sh` — what makes this a dotfiles plugin. A merge to `main` reaches
  every machine that lists it at its next `make install`: this repo's CI is the only gate.

## Things not to undo

- **The words are systemd's.** Tabs, verbs and filters have the names the commands have. The
  box in the corner (`Screen::command`) is the command a person would type, not the one with the
  output flags.
- **JSON is asked for, never a table.** systemd 252 (RHEL 9) has it for every list used here.
- **Only the one command that needs root goes through sudo.** Never ask for the whole program
  to be run as root.
- **Your own logs are never read through sudo.** As root, `journalctl --user` is root's log and
  `--user-unit` matches root's units, so yours came back empty.
- **`sudo -n`, always, inside the screen.** A password prompt would be drawn over it and wait
  for keys it never gets. A command that sudo would ask for runs in a box (`Flow::EditPty`), a
  terminal of its own, and nothing here leaves for the shell.
- **sudo is tried without asking before a box is opened** (`Sudo::remembers`), in sudo mode and
  out of it. sudo remembers a password by terminal and a box is a new one, so a box asks even
  right after `sudo -v`. It is also how sudo mode acts once sudo has forgotten the password.
- **What went wrong in a box is said in the pane, not in the box.** tui-core closes a box whose
  program fails after a key, and a typed password is a key: a failed restart went unread.
- **sudo is tried when `S` is pressed or an action needs it, and not at the start:** a refusal is written to the
  machine's security log.
- **Nothing on a timer runs sudo.** A server's security log gets a line for each.
- **A log's process is ended with TERM, not KILL.** Under sudo it is sudo that is signalled, and
  it can only pass on the first.
- **A loop is told by its restart count rising, or by `auto-restart`,** because it is up for a
  moment between two tries. It is over once the unit is inactive.
- **"Yours" is asked of systemd (`UnitPath`) and of the files,** never a list of names. A link
  into `/usr/lib` is how a package's unit is enabled, and does not make it yours.
- **A status asked for before an action ended is thrown away** (`Act::tick`). It answered last,
  and showed a stopped service as running.
- **`--all` on every `journalctl` read.** Without it a long message, such as a crash report,
  comes back empty.
- **A screen says `Tick::Changed` only now and then** (`EACH`): tui-core reads no key while it
  is said every time. And it wakes seldom when nothing is under way, or `shots/` never settles.
- **The action screen opens on the row that does nothing.**
- **`podman` is run as you, never through sudo.** Your containers are the ones listed.
- **A container systemd runs is acted on through its unit** (its `PODMAN_SYSTEMD_UNIT` label).
  Stopped with `podman`, systemd would only start it again. Which systemd is asked of yours: one it
  does not know is the system's, as a unit in `/etc` with `User=` is.
- **A container `podman stop` ended did not fail,** whatever its exit code: a shell that ignores
  TERM is killed, 137. `StoppedByUser` is asked of `podman inspect`, only for those that ended
  with an error or that podman restarted: a loop that ended well when stopped would look like a
  loop for a minute.
- **`podman logs` writes what the container wrote to stderr on its own stderr.** Both are read with
  `--timestamps` and put back in order by time.
- **CPU is worked out from two readings of the time used,** because neither `systemctl show` nor
  `podman stats` says what is used now. 100% is one CPU, as in `top`. Only for the one thing under
  the cursor, and never through sudo, because it is on a timer.

## Measured

Fedora 45 laptop, 2026-12-17, 234 services: about 1% of a CPU with the list or a live log open, 5
to 13 MB. Reading 50,000 log lines took 1.1 s. `systemctl show` for all 230 services took 0.8 s,
so it is asked only for the units whose row needs it.

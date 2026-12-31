# Ideas

What is wanted and not built, with why. The rules in `AGENTS.md` hold for every line here: the
words are systemd's, nothing changes without its command shown first, and no real unit list
goes in this repo.

## In order

1. **Remove, for what is yours.** A unit you wrote can be stopped and disabled, and its file
   stays. Removing it is three commands, each shown before any runs: `disable --now`, the
   file and its drop-ins deleted, `daemon-reload`.
   - Only where the file is yours (`units::yours`). A package's unit is removed by removing
     the package.
   - A file in `/etc` needs sudo mode for the delete as well.
   - A container is `podman rm`, stopped first. One that Quadlet made loses its `.container`
     file, or systemd makes it again.
   - It is the one action here that another does not undo, so the screen names every file
     that goes, by its whole path.
2. **`enter` goes into the item.** Not decided: see below.
3. **Startup apps:** what the desktop starts at login, from `/etc/xdg/autostart` and
   `~/.config/autostart`, as a group beside services, timers and sockets. Turning one off is
   a file of the same name in `~/.config/autostart` with `Hidden=true`, which needs no root
   and is undone by deleting it. On GNOME these entries are not systemd units (Fedora 45,
   2026-12-23: 17 entries and no unit for any), so the files themselves are read. It is the
   first group with no `systemctl` command behind it, and the box in the corner has to show
   the file that would be written instead.

## A full remote for systemd

The aim is that anything `systemctl` can do to a unit can be done here. So a verb or a flag
that is missing is missing work, unless an argument against it was accepted. The arguments
made so far are below. None is decided: each says what would reverse it, so that it is
argued once.

The words are those of `systemctl --help` (systemd 262, 2026-12-30), and not all are in
older releases, such as RHEL 9's 252.

**Flags.** An action with flags is marked `--`, and its flags are beside it, under what it
does: `l` goes to them and `space` turns one on. The row then says the flags that `enter` on it
will run, and moving to another row drops them. These are offered, each with the argument made
against it, for if one is to come out again:

| Flag, and on what | Against offering it |
| --- | --- |
| `--runtime`, on `enable` | Undone by the next reboot, so seldom what is meant |
| `--force`, on `enable` | Replaces a link that is there, which the screen does not show first |
| `--no-reload`, on `enable`, `disable` | Leaves systemd behind its files, which `daemon-reload` then has to mend |
| `--no-block`, on `start`, `stop`, `restart`, `reload` | The screen already runs them without waiting on them |
| `--job-mode`, on the same | For scripts and for debugging a queue of jobs |
| `--show-transaction`, on the same | For debugging what else a job pulls in |

Not offered:

| Flag | Why | Reverses it |
| --- | --- | --- |
| `--wait`, on `start`, `restart` | Holds the command until the service stops again, which for most is never | A way to leave a command running and come back to it |
| `--global`, on `enable`, `disable` | Acts on every user of the machine, from a screen that shows yours | A screen that says whom it acts on |
| `--runtime`, on `disable` | Not a choice: it takes the links out of `/run` and leaves those in `/etc`, and without it the other way round, with "done" said either way. So it is always there for a unit that was enabled with it, and never for another | Nothing |
| `--job-mode=isolate`, on `start` | systemd refuses it for a unit without `AllowIsolate=yes`, which is for targets, and no list here has those | A list of targets |
| `--verbose`, `--quiet`, `--no-warn` | Only change what is printed | Output that is missed |

**Verbs.** Missing on a unit: `mask`, `unmask`, `kill` (with `--signal`, `--kill-whom`),
`freeze`, `thaw`, `clean`, `reenable`, `preset`, `revert`, `edit`, `set-property`,
`isolate`, `try-restart`, `reload-or-restart`, `add-wants`, `add-requires`. No argument has
been made against any. `isolate` and `mask` can cut a machine off, so they need the warning
`stop` has.

**How flags are picked.** Flags combine (`enable --runtime --now`), so each is turned on by
itself. Tried and rejected:

- **A list in a popup, opened by `l`.** The flags were out of sight until it was opened, and it
  covered what the action does, which changes with them.
- **One choice on the row, stepped through.** Each useful combination is a step of its own.

## A shape for all of it

Proposed, and not decided. Only its first step is agreed to, which is the flags beside an
action.

- **An item screen.** `enter` on a unit opens one screen with three groups: *look* (log, status,
  `cat`, dependencies, `show`), *fits now* (the 3 to 5 likely verbs) and *more* (the rest). It
  opens on the log's row, which changes nothing. A verb that cannot run stays listed, dim, with
  the reason. This would settle what `enter` does, below.
- **Found by what is wanted.** Verbs carry search words that are not shown, so `/` and "never
  start" finds `mask`.
- **`:`** lists the commands that are not about one unit: `reboot`, `daemon-reload`, `list-jobs`.
- **The journal's filters.** `enter` on a filter opens its values instead of going to the next
  one, `+ filter` holds the rarer ones, and `enter` on a field of a log entry adds it as a filter.
- **Verbs that can cut a machine off or lose something** (`isolate`, `clean`, `poweroff`,
  `podman rm`): `enter` arms, `y` runs.
- **A table of verbs** in place of `enum Verb`, with a test that fails when `systemctl --help`
  has a verb that is neither offered nor argued against here.

In order: the table and the groups, `enter`, the journal's filters, `:`, then `podman`'s
remaining verbs.

## `enter`, `a` and the log

`enter` opens a unit's log, `a` its actions, `r` the actions with restart chosen, and `c` its
file. The wish is to press `enter` to go into an item, and act from there.

What collides is that `enter` opens one thing:

- **If it opens the actions,** the log moves to another key. The log is what is read most and
  changes nothing, and the key pressed by habit would land on a screen that can stop a
  service, even though that screen opens on the row that does nothing.
- **If it stays on the log,** acting needs a key nobody guesses. On a timer the log is the
  wrong thing as well: what a timer ran is in its service's log, and the timer's own is
  nearly empty.

Proposed: `enter` opens the item as one screen, with its state on top, the actions that fit
that state under it (the cursor on the row that does nothing, as now), and the log below.
`a`, `r` and `c` stay as short cuts to the same places, and `enter` on a log line still
opens the whole line. What it costs is a screen that holds a list and a log at once, which
no screen here does yet.

## From TMOG

[`tasks`](https://github.com/roest1/tasks-tui#tmog) aims to show in a terminal everything
[TMOG](https://tmog.org) shows about a machine, and `services` is where two of TMOG's pages
land: Services and Startup apps. What each shows is in
[tasks-tui's `docs/tmog.md`](https://github.com/roest1/tasks-tui/blob/main/docs/tmog.md).

- **Services:** start, stop and restart are here, with the log, the files and `enable`,
  which TMOG's page does not have.
- **Startup apps:** 3 above.

**May come here, not decided:** two of TMOG's pages about what is installed, which `tasks`
leaves out as not being about what runs.

- **Installed apps,** from `rpm`, Flatpak and a bare desktop entry, with removing one through
  the tool that installed it.
- **Kernel modules:** loaded or not, what uses each, whether it is out of tree.
- **For it:** both have the shape of a unit list. A list of things in a state, yours apart
  from the distribution's, and an action that shows its command first (`dnf remove`,
  `flatpak uninstall`, `modprobe -r`).
- **Against it:** neither is a service, and none of the words would be systemd's.

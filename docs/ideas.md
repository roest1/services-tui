# Ideas

What is wanted and not built, with why. The rules in `AGENTS.md` hold for every line here: the
words are systemd's, nothing changes without its command shown first, and no real unit list
goes in this repo.

## In order

1. **`enable --now`, and `disable --now`.** `enable` is offered by itself, and for a timer
   that is half of what was meant: it is on from the next boot or login, and nothing runs
   until then. The action screen gets both rows, `enable` (from the next boot) and
   `enable --now` (and started now), and the same two for `disable`. It is still one command,
   so the box in the corner stays what a person would type.
2. **Remove, for what is yours.** A unit you wrote can be stopped and disabled, and its file
   stays. Removing it is three commands, each shown before any runs: `disable --now`, the
   file and its drop-ins deleted, `daemon-reload`.
   - Only where the file is yours (`units::yours`). A package's unit is removed by removing
     the package.
   - A file in `/etc` needs sudo mode for the delete as well.
   - A container is `podman rm`, stopped first. One that Quadlet made loses its `.container`
     file, or systemd makes it again.
   - It is the one action here that another does not undo, so the screen names every file
     that goes, by its whole path.
3. **`enter` goes into the item.** Not decided: see below.
4. **Startup apps:** what the desktop starts at login, from `/etc/xdg/autostart` and
   `~/.config/autostart`, as a group beside services, timers and sockets. Turning one off is
   a file of the same name in `~/.config/autostart` with `Hidden=true`, which needs no root
   and is undone by deleting it. On GNOME these entries are not systemd units (Fedora 45,
   2026-12-23: 17 entries and no unit for any), so the files themselves are read. It is the
   first group with no `systemctl` command behind it, and the box in the corner has to show
   the file that would be written instead.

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
- **Startup apps:** 4 above.

**May come here, not decided:** two of TMOG's pages about what is installed, which `tasks`
leaves out as not being about what runs.

- **Installed apps,** from `rpm`, Flatpak and a bare desktop entry, with removing one through
  the tool that installed it.
- **Kernel modules:** loaded or not, what uses each, whether it is out of tree.
- **For it:** both have the shape of a unit list. A list of things in a state, yours apart
  from the distribution's, and an action that shows its command first (`dnf remove`,
  `flatpak uninstall`, `modprobe -r`).
- **Against it:** neither is a service, and none of the words would be systemd's.

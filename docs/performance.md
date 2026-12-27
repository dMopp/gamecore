# Resource use

What the daemon and the window cost in disk space, memory and processor time. The figures come
from the development machine, one measurement each; another machine, with more or fewer
processes, another kernel or a real desktop instead of a test compositor, will show other
numbers. They give the order of magnitude, not a promise.

**Development machine:** AMD Ryzen 9 9950X3D (16 cores, 32 threads), 64 GB RAM, NVIDIA
graphics, NixOS unstable (27.05 pre-release), kernel 7.3.6, about 870 processes, about 400 of
them of regular users. **Version:** `main` after 0.1.0-beta.3, release builds as packaged
(`opt-level = "s"`, LTO, stripped).

| Measure | Value | Conditions |
|---|---|---|
| Size of `gamecore` | 4.1 MB | release build, stripped |
| Size of `gamecore-ui` | 3.1 MB | release build, stripped |
| Daemon: processor time, no game, no window | 0.16 % of one core (491 ms in 300 s) | `gamecore run --dry-run` with the machine's configuration (five regex profiles of the Wine template, five systemd units to pause); `perf stat -e task-clock` |
| Daemon: memory | 6.9 MB | the same run; `VmRSS` and its peak `VmHWM` in `/proc/PID/status` |
| One scan of the processes | about 4.5 ms of processor time | the same run: 100 scans in 300 s, about 400 processes of regular users read |
| How often a scan comes | every 3 s | `poll_interval`, see [Top-level settings](configuration.md#top-level-settings) |
| Daemon: everything the window shows answered | 27 ms | the six requests the window sends every 10 s and whenever something happens (`hello`, `status`, `hardware`, `profiles.list`, `processes.list`, `games.seen`), median of 8; in between it asks `hello` and `status` every 2 s |
| Daemon: processor time while a window is open | 0.8 % of one core (480 ms a minute), 1.5 % (900 ms) before the window asked in two steps | the window itself on a headless Weston 1600×1000, `gamecore run --dry-run --socket` with the machine's configuration, 40 s; `/proc/PID/stat` with the programs the daemon starts (`systemctl`, `busctl`) |
| Daemon: a scan while a game runs, extra | +5.6 ms for a game with `nice`, `io_priority` or `pin_cores`; about +7 ms more when the general profile pauses five units | a sham game (`sleep`) with a profile; `perf stat`, 120 s against the same run without the game |
| Daemon: waking up for the socket | 0.013 % of one core | ten times a second between scans; `poll_interval = 3600`, 600 s, `/usr/bin/time` |
| Window: start until the first page | 0.07 s with 2 profiles, 0.10 s with 100 | headless Weston 1920×1080, GTK's software renderer (cairo), stand-in daemon `ui/examples/mock-daemon.rs`, Steam game profiles with pictures in Steam's cache; until the first `state` line of `GAMECORE_UI_TRACE=1` |
| Window: Profiles page built | 3 ms with 2 profiles, 20 ms with 100 | the same; the window's `timing profiles=` line |
| Window: memory | 63 MB with 2 profiles, 96 MB with 100 and their pictures | the same; `VmRSS` 3 s and 23 s after the start, no growth in between |
| Window: memory with pictures and pages changed | 143 MB with 100 games at 1920×1080, 131 MB with 8 at 3440×1440 | headless Sway, screen scale 1, `/proc/PID/smaps`, after the Profiles page was opened |
| The same drawn by the graphics card (`GSK_RENDERER=vulkan` or `gl`) | about 430 MB with one game, 366 MB with `gl` | the same, 1920×1080, before the window gave free memory back; most of it is the graphics driver and its shader compiler |
| Window: a wipe from one page to the next | about 60 frames a second; six of them take 1.2 s of processor time at 1920×1080 and 2.2 s at 3440×1440, on the graphics card 8 s and 13 s | headless Sway, NVIDIA card, frames counted in the window, `utime` + `stime` |
| Window: processor time with nothing to do | 0.2 % of one core (105 ms a minute), 1.6 % (940 ms) while it still ran `gamecore advice` every 2 s | the measurement of the daemon with a window above; `gamecore advice` included |
| Window: processor time with the overview open, a game running | about 0.35 % of one core, 0.15 % before it drew the load of the CPUs (0.2.3) | headless Sway 1920×1080, stand-in daemon, 32 CPUs, `utime` + `stime` of `/proc/PID/stat` over 20 s |
| The same while the window cannot be seen | nothing asked: 0.02 % of one core for the window, no more than without a window for the daemon | another workspace of a headless Umbriel, `perf stat` over 20 s; only where the compositor tells a window that it is not seen (xdg-shell 6, state `suspended`), which Sway 1.12 does not |

## Why the daemon costs so little

- **One look every few seconds, only at `/proc`.** Without a game a scan reads nothing else: it
  lists `/proc` and matches the names of the processes of regular users (`min_uid`, 1000
  unless configured otherwise) against the profiles. Settings are looked at when a game starts
  or ends, when a profile changes and when someone asks for the status.
- **A command line is read when it can have changed.** Copying command lines out of the
  processes' memory was most of a scan. Now a scan reads the owner and command line only of a
  process it has not seen before; of the others it reads the name the kernel keeps for each
  process (`/proc/<pid>/comm`, 16 bytes), which changes with every program a process starts
  and with every rename, and reads the process again only then. Every 9 seconds one scan reads
  every command line, for a program that rewrites only that
  ([When a start and an end are noticed](games.md#when-a-start-and-an-end-are-noticed)).
  The figures in the table above are from before this change.
- **Few system calls per process.** `/proc` stays open: a scan lists it into one buffer and
  opens a process's files relative to it, without building a path; the owner of a process of
  a system user is all that is looked at again, and a kernel thread is not looked at again at
  all. A command line is read into one buffer, without first asking for the size, which a file
  in `/proc` does not know.
- **The end of a game without a scan.** The daemon waits on a pidfd for each process of a
  running game, together with its socket; it wakes up when one ends, and not more often than
  before.
- **What systemd said stands for 250 ms.** One look of the window wants the state of every
  paused unit three times (status, hardware, profiles); within 250 ms that is one
  `systemctl show` per unit. A scan comes every few seconds and so always asks anew, and
  whatever GameCore does to a unit forgets the answer at once. The values `status`
  reports are read at most every 5 seconds, and at once after GameCore changed one.
- **Files are written only when something changed.** `status.json` and `games.json` in
  `/run/gamecore` are compared with what they hold; a setting is written when a game's profile
  asks for another value, and put back when the game ends.
- **While a game runs** a scan also keeps that game's settings in place: for a priority or
  pinning it reads the parent of every process, to find the threads and programs the game
  started since; paused units are checked, so that one started meanwhile is paused again.

## What the window does with pictures and while scrolling

Every card is there at once, its picture follows. Where a game's picture is (chosen by the user,
Steam's cache, a Steam shortcut, Lutris, Faugus) is looked up once per game. Each file is decoded
only as large as its card needs – twice its size, for sharp screens; a JPEG is read at a fraction
of its size – cut to the card's shape and kept, so another page, another build of the same page
or a filter shows it from memory. Pictures are made six at a time whenever the window has
nothing else to do. A page is built again only when what it shows has changed; the time a game
has been running is shown to the minute, so at most once a minute.

Scrolling runs no code of GameCore's: GTK draws what comes into view.

The window draws with the processor (GTK's cairo renderer): it stands still nearly all the time,
and a graphics driver alone takes more memory than everything else in it. Whoever wants the
graphics card to draw starts it with `GSK_RENDERER=vulkan` or `GSK_RENDERER=gl`; a value set by
the user is left as it is. Two seconds after a page was built the memory that took is given back
to the system.

What the daemon announces, a page that is opened and every change made in the window ask for
everything at once. Otherwise the window asks for the status every 2 seconds, for the rest every
10 seconds and runs `gamecore advice` once a minute.

## On your own machine

The service's processor time and memory, with the programs it started:

```sh
systemctl show gamecore -p CPUUsageNSec -p MemoryCurrent
```

The daemon's memory alone:

```sh
grep VmRSS /proc/$(systemctl show -p MainPID --value gamecore)/status
```

Run the first command twice, some minutes apart, with no game and no window open: the
difference of `CPUUsageNSec` divided by the nanoseconds in between is the share of one core.

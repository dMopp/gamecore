# Measuring a setting

**New in 0.1.0-beta.2**, in the packages and on NixOS; the window has a page of its own for it,
*Benchmark* ([In the window](#in-the-window)). (A build from source with `cargo build
--no-default-features` leaves the measurement out.)

Whether `cache` or `frequency` suits a game better, or `scx_lavd` better than no sched_ext
scheduler, depends on the game, and on Linux there is little to go by. `gamecore measure`
finds out on your machine: under the running game it switches one setting back and forth and
compares the frame times [MangoHud](https://github.com/flightlessmango/MangoHud) logs.

## In the window

The window's page **Benchmark** (<kbd>Alt</kbd>+<kbd>5</kbd>) does the steps below with buttons:

- **MangoHud:** whether it is installed (the tip `measuring`), the launch option for Steam to
  copy, and what `~/.config/MangoHud/MangoHud.conf` says about logging. With Steam as a Flatpak
  also whether MangoHud's Flatpak extension is there, its launch option, and Flatpak Steam's
  own file, each with its own *Set up…* and *Undo…*, and which of the two Flatpak Steam reads
  ([Steam as a Flatpak](#steam-as-a-flatpak)). **Set up…** shows which
  lines of that file would change – `log_interval=0`, `log_duration=0`, `output_folder`,
  `control=mangohud-%p` ([MangoHud's control socket](#mangohuds-control-socket)), and on request
  `autostart_log=1` – and changes them only when you click *Change*: as you, never as
  root, only those keys, every other line as it was. Before the first change the file is copied
  to `MangoHud.conf.gamecore-backup` next to it; **Undo…** puts it back (or removes the file
  when GameCore created it). A file that is a link – Home Manager, a dotfile manager – is left
  alone.
- **Measure:** the running game, the setting, the values A and B and the number of rounds –
  the same choices as `gamecore measure` – and *Start measuring*. The page then counts 5 seconds
  down (`gamecore measure --delay 5`) before anything is switched or logged, time to go back to
  the game; *Cancel* during it changes nothing. It runs the command as you and shows its
  progress: waiting for MangoHud's log (press the key it names in the
  game), the round, the value, and what the command prints. *Cancel* stops it as Ctrl+C would;
  closing the window does too.
- **Results:** every measurement in `measurements.json`, newest first, with the verdict, the
  mean, 99th and 99.9th percentile of A and B, the date, and *Delete*. For a value that
  measured better, *Put into the game profile…* opens the profile editor with it filled in;
  saving it there needs the right to change profiles (`wheel`), as every profile does.

## Step by step

For someone who has not used MangoHud before. It takes about ten minutes, most of them for the
measurement itself.

### 1. Install MangoHud

| Where | How |
|---|---|
| NixOS | add `environment.systemPackages = [ pkgs.mangohud ];` to the configuration and rebuild |
| Arch family (CachyOS, Garuda, EndeavourOS) | `sudo pacman -S mangohud lib32-mangohud` |
| Fedora family | `sudo dnf install mangohud`; on an image-based one (Bazzite, Silverblue) `rpm-ostree install mangohud` and reboot |
| Debian family (Debian, Ubuntu, PikaOS) | `sudo apt install mangohud` |
| Steam or another launcher as a Flatpak | `flatpak install org.freedesktop.Platform.VulkanLayer.MangoHud` |

The commands are those of [MangoHud's README](https://github.com/flightlessmango/MangoHud#installation---pre-packaged-binaries),
except for NixOS and the image-based Fedora variants. Then check that GameCore finds it:

```
$ gamecore advice
…
Fine:
  measuring        MangoHud is installed (/usr/bin/mangohud)
```

### 2. Turn it on for the game

MangoHud only runs in a game that is started with it. If it runs, its overlay shows the frame
rate in the game (Shift_R+F12 hides and shows the overlay).

- **Steam:** in the game's properties, put `mangohud %command%` into the launch options.
- **Steam as a Flatpak:** put `MANGOHUD=1 %command%` into the launch options – `mangohud
  %command%` does not work there, the Flatpak's `PATH` has no `mangohud` – or turn it on for
  every game with `flatpak override --user --env=MANGOHUD=1 com.valvesoftware.Steam`.
  `MANGOHUD=1` works for games that render through Vulkan only (MangoHud's README says so);
  Windows games under Proton usually do. It needs the Flatpak extension from step 1; see
  [Steam as a Flatpak](#steam-as-a-flatpak) for its settings and its log.
- **Lutris:** in the game's configuration, tab *System options*, section *Display*: *FPS
  counter (MangoHud)*. Lutris shows the option only when it finds the `mangohud` program.
- **Heroic:** in the game's settings, tab *Other*, card *Performance & overlays*: the MangoHud
  switch.
- **Faugus Launcher:** the MangoHud checkbox of the game, when you add or edit it. Faugus as a
  Flatpak needs the Flatpak extension from step 1.
- **Anything else:** put `mangohud` in front of the command that starts the game,
  `mangohud ./game`.

### 3. Check MangoHud's settings (optional)

MangoHud's defaults fit a measurement: it logs every frame (`log_interval=0`), **Shift_L+F2**
starts and stops the log (`toggle_logging`), and without `output_folder` its code writes the log
to your home directory (its README calls `output_folder` required, so setting it does no harm).
Its settings are in `~/.config/MangoHud/MangoHud.conf`, or in a file per game next to it
(`<application_name>.conf`, for a Wine or Proton game `wine-<application_name>.conf`), which
then wins:

```
output_folder=/home/alice/mangologs
log_interval=0
toggle_logging=Shift_L+F2
# let gamecore measure start and stop the log itself:
control=mangohud-%p
# start the log by itself, 5 seconds after the game started:
# autostart_log=5
```

Use a whole path to a folder that exists. Instead of editing the file you can use
[MangoJuice](https://github.com/radiolamp/mangojuice) (GTK 4), which writes that file.
[GOverlay](https://github.com/benjamimgois/goverlay) (Qt 6) configures MangoHud too, but keeps a
configuration of its own per game; `gamecore measure` may then not find the log by itself, and
`--log FILE` names it. `gamecore measure` sets none of these lines (it touches MangoHud's file
only to have it reload, [below](#when-the-socket-does-not-answer-a-reload)); the window's
Benchmark page can set them for you, on a click and with a backup ([In the window](#in-the-window)).

#### Steam as a Flatpak

MangoHud in Flatpak Steam reads `~/.var/app/com.valvesoftware.Steam/config/MangoHud/MangoHud.conf`
– unless `~/.config/MangoHud` exists: a current Steam Flatpak may read that folder (permission
`xdg-config/MangoHud:ro`, in Flathub's manifest since March 2026), and Flatpak then puts it in
place of its own, so the file above counts for both. Its home directory is
`~/.var/app/com.valvesoftware.Steam` (`--persist=.`): a log it writes to its home or to
`~/mangologs` is in `~/.var/app/com.valvesoftware.Steam` or
`~/.var/app/com.valvesoftware.Steam/mangologs` on your side. `gamecore measure` looks there by
itself; in Flatpak Steam's own file a folder below `~/.var/app/com.valvesoftware.Steam` names
the same place inside and out. (Flatpak 1.18's `flatpak-context.c` does this: the permission
`xdg-config/SUBDIR` mounts the host's folder over the app's, `--persist` the app's folder over
the home directory.)

### 4. Measure

1. Start the game and go where the picture stays the same: stand still at one place and do not
   move the camera, or let the game's own benchmark run in a loop. Switch off a frame-rate
   limit and V-Sync: a capped frame rate looks the same with every value.
2. In a terminal, as the user who plays: `gamecore measure x3d_mode` (`cache` against
   `frequency`). With several games running, name one: `--game KEY`, the key from
   `gamecore status`.
3. Go back to the game. With `control=mangohud-%p` in MangoHud's settings the command starts
   the log itself; without, press **Shift_L+F2**. It waits up to two minutes for the log, then
   begins.
4. Do not touch anything until it is done – with the defaults 4 rounds of both values, 40
   seconds each: about 5 min 20 s. Ctrl+C stops early; the game has its profile again either
   way. With the control socket the log ends with the measurement; without, the command says
   that MangoHud is still logging: press Shift_L+F2 to end it.

What it prints (the format of the program; these figures come from made-up frames):

```
round 1  A cache           2939 frames  mean 6.81 ms (146.9 fps)  99 % 7.80 ms  99.9 % 7.82 ms
round 1  B frequency       3066 frames  mean 6.53 ms (153.2 fps)  99 % 7.49 ms  99.9 % 7.51 ms
round 2  B frequency       3061 frames  mean 6.54 ms (153.0 fps)  99 % 7.50 ms  99.9 % 7.52 ms
…

Result (lower frame times are better):
  mean frame time:
    A cache        6.830 ms, rounds scatter 0.3 %
    B frequency    6.552 ms, rounds scatter 0.4 %
    B against A -4.1 % ± 0.4 % (95 %) – frequency better
…
Verdict: x3d_mode = frequency measured better: 4.1 % shorter mean frame time, larger than the noise
between rounds; B against A −4.1 % (95 % interval −4.5 % to −3.7 %, 4 rounds).
```

- Each `round` line is one value for 30 seconds, after it had 10 seconds to settle: how many
  frames, their mean frame time (and frame rate), and the 99th and 99.9th percentile – the slow
  frames that make up "1 % low" and "0.1 % low".
- *rounds scatter* is how much the rounds of one value differ. A few tenths of a percent is a
  calm scene; several percent means the scene changed.
- The verdict follows the mean frame time: *better* (larger than the noise and at least 1 %),
  *a little better* (larger than the noise, under 1 %: not worth acting on), *no difference
  larger than the noise*, or – after a single round – nothing at all.
- *capped* comes before all of these: when every stretch ran at the same steady frame rate –
  each mean within 0.5 % of 1000/N ms for a usual N (30, 60, 72, 75, 90, 120, 144, 165, 240 …),
  or all means within 0.02 % of each other – a frame-rate limit or V-Sync held the game, and
  both values only reached it. Then the result is `the game ran at a steady 60 FPS in every
  stretch …`, `{"capped": 60}` in `measurements.json`, nothing is proposed for the profile, and
  the window shows *Capped at 60 FPS*. A first stretch within 0.2 % of such a rate gets a note
  right away, so that you can stop and switch the limit off.

### 5. Keep the result

When one value measured better, the command ends with the line to set, and `gamecore advice`
keeps showing it (tip `measured`) until the game's profile has it:

```toml
[games."wow.exe"]
x3d_mode = "frequency"
```

Put it into the game's profile – in the window, or in `/etc/gamecore/config.toml`; on NixOS
`services.gamecore.settings.games."wow.exe".x3d_mode = "frequency";`. Nothing is changed by
itself; a result holds for the game, the scene and the machine it was measured on.

### 6. When it does not work

- **"No MangoHud log is being written"**: logging did not start (press Shift_L+F2 while the
  game is in front), MangoHud does not run in the game (no overlay: step 2), or
  the log goes somewhere the command does not look – it names the folders it looked in. Name
  the file: `gamecore measure --log ~/mangologs/Game_2026-11-30_20-15-02.csv x3d_mode`.
- **"MangoHud's log has not grown for 10 s"**: the log was stopped (Shift_L+F2 again, or
  `log_duration`), or the game rendered nothing (paused, minimised).
- **"the game ran at a steady 60 FPS in every stretch"** (or *Capped at 60 FPS* in the window):
  a frame-rate limit or V-Sync held the game – in its settings, a menu or login screen that
  limits itself, MangoHud's `fps_limit`, or the driver. Switch it off and measure again, in the
  game itself rather than in a menu.
- **"no difference larger than the noise" with a large *rounds scatter***: the scene moved.
  Measure again standing still, with more rounds (`--rounds 6`). After a single round the
  noise cannot be told at all.
- **"Feral GameMode is in use; GameCore changes no setting while it is, so nothing can be
  measured"**: start the game without GameMode ([GameMode](gamemode.md)).
- **"only root and members of the group wheel may switch settings"**: measuring needs the
  group that may change profiles; log in again after you were added.
- **"the daemon refused: … (not_written)"**: the setting does nothing on this machine;
  `gamecore hardware` says why.

### A game shows "Measuring"

**What you see:** a running game's card has the pill *Measuring* and the row *Overridden for a
while*; `gamecore status` says `for a while (uid …)` under the game.

**Why:** `gamecore measure` runs (yours or another member of the group that may change
profiles): it switches a setting of the game back and forth through the daemon. The game's
profile is untouched; while the measurement runs, the settings it names have the values being
compared.

**What to do:** nothing; it ends by itself. Ctrl+C in the terminal of the measurement ends it
at once, and so does ending the command in any other way. To end it from elsewhere:

```bash
gamecore call overrides.clear '{"game":"KEY"}'   # KEY as in gamecore status
```

It also ends with the game, with a restart of the service, and at the latest when its time is
up (`until` in `gamecore status --json`).

## How it works

```
$ gamecore measure x3d_mode
Measuring World of Warcraft (wow.exe): x3d_mode = cache (A) against frequency (B)
MangoHud log: /home/alice/Wow.exe_2026-11-30_20-15-02.csv
4 round(s), each value 10 s to settle and 30 s measured, in the order A B B A A B B A (about 5 min 20 s).
Ctrl+C stops; the game has its profile again either way.

round 1  A cache          4410 frames  mean 6.80 ms (147.1 fps)  99 % 9.91 ms  99.9 % 14.02 ms
round 1  B frequency      4395 frames  mean 6.82 ms (146.6 fps)  99 % 9.87 ms  99.9 % 13.75 ms
…
Verdict: no difference larger than the noise between cache and frequency; B against A +0.3 %
(95 % interval −1.2 % to +1.8 %, 4 rounds).
```

(The figures are an illustration of the format, not a measurement.)

- **What it does.** The daemon switches the setting, as a temporary override of the running
  game ([`overrides.set`](protocol.md#temporary-overrides-write)); the command only reads
  MangoHud's log. Each value runs for a while to settle (`--settle`, 10 s), then for the time
  measured (`--duration`, 30 s); the rounds alternate their order, A B, B A, A B … (`--rounds`,
  4), so that a slow drift – the machine warming up, a busier scene – favours neither value.
- **The figures.** Per stretch the mean frame time and the 99th and 99.9th percentile of the
  frame times (what "1 % low" and "0.1 % low" frame rates are made of). B is set against A
  round by round, and the 95 % interval of that difference over the rounds (Student's t) says
  whether it is larger than the noise between rounds. The mean frame time decides. A real
  difference under 1 % is called too small to matter; a single round cannot tell the noise and
  says nothing.
- **Which settings.** `x3d_mode` (`cache` against `frequency` unless you name two values),
  `disable_split_lock` (`true false`), `power_profile`, `scx_scheduler` (`none scx_lavd/gaming`:
  a scheduler with its mode), `scx_mode`, the [priorities and cores](priorities.md) – `nice`,
  `cpu_weight`, `io_priority` and `pin_cores` (`pin_cores cache keep` answers whether pinning
  gains anything over the cache mode alone) –, and every [free setting](free-settings.md) of the
  declarative file, by its path or sysctl name, with two of the values that file gives it.
  A systemd unit of the table `units` ([quiet while playing](quiet.md)) is measured the same
  way, `frozen` or `stopped` against `keep` – which says something only while the unit runs.
  `gamecore measure --help` lists the options; `--game KEY` picks the game when several run,
  `--json` prints the whole result.
- **Not a value of its own.** A sched_ext mode the scheduler has no arguments for in
  scx_loader runs as `auto` ([sched_ext modes](sched-ext.md#modes)); such a value is
  refused, so that A and B never run the same. `inhibit_idle` is not measured at all: it decides whether the screen
  blanks, not how the game runs, so the frame times cannot tell its values apart.
- **Afterwards** – done, interrupted with Ctrl+C, or the command killed – the game has its
  profile again: the override belongs to the command's connection to the daemon and ends with
  it. A restart of the service ends it too; the new daemon knows of no override. Nothing is
  written into a profile: the result is kept in `~/.local/state/gamecore/measurements.json`
  (`$XDG_STATE_HOME`), and [`gamecore advice`](advice.md) and the window's Advice
  page show a value that measured better, with the line to put into the game's profile, until
  the profile has it.
- **Who may.** Root and members of the group that may change profiles (`wheel`): a
  measurement switches settings of a running game through the socket, for as long as its
  connection stays open, and only to values a profile could have (free settings: values the
  declarative file gives them). Run it as the user who plays, who can read their MangoHud log.
  While Feral GameMode is in use nothing can be measured.
- **In the advice.** Two tips of [`gamecore advice`](advice.md) belong here:
  `measuring` is a hint when neither the `mangohud` program nor its Vulkan layer is found for
  you ([MangoHud README](https://github.com/flightlessmango/MangoHud#readme)); `measured` is a
  hint when a measurement of yours found a value better by more than the noise and the game's
  profile – as the running daemon has it – does not have it yet. Its source is your own
  measurement.
- **The command:**
  `gamecore measure [--game KEY] [--rounds N] [--settle S] [--duration S] [--log FILE] [--wait S] [--delay S] [--json] SETTING [A B]`;
  `--delay S` counts S seconds down before anything is switched or logged (default 0).

## What MangoHud has to do

`gamecore measure` sets none of these (the window's Benchmark page does, on a click:
[In the window](#in-the-window)); this is what to set there:

- run in the game: in Steam's launch options `mangohud %command%`, otherwise `mangohud GAME`
  or `MANGOHUD=1` for a Vulkan game;
- log: set `control=mangohud-%p` in `~/.config/MangoHud/MangoHud.conf`, and the command starts
  the log and ends it afterwards ([MangoHud's control socket](#mangohuds-control-socket)); or
  press **Shift_L+F2** in the game (MangoHud's `toggle_logging`) before or after starting the
  measurement – it waits for the log (`--wait`, 120 s) – and again afterwards, or set
  `autostart_log=1`;
- log every frame: `log_interval=0`, which is MangoHud's default (with another interval the log
  holds samples, and the command says so); `log_duration` 0, or longer than the measurement;
- `output_folder` decides where the log goes – your home directory when it is not set. The
  command looks there, in every `output_folder` of `~/.config/MangoHud/*.conf`, and in
  `MANGOHUD_CONFIG` and `MANGOHUD_CONFIGFILE` of the game's environment, for the CSV file
  changed in the last seconds; `--log FILE` names it instead.

Keep the scene alike while it runs – stand in one place, or let a benchmark loop – and switch
off a frame-rate limit or V-Sync, which make both values look the same. A result holds for the
game, the scene and the machine it was made on.

### MangoHud's control socket

With `control=NAME` MangoHud listens on an abstract Unix socket of that name, `%p` replaced by
the game's process id, and takes the commands `:logging=1;` and `:logging=0;` – for Vulkan and
OpenGL games alike (MangoHud 0.8.4, `src/control.cpp`, `src/overlay_params.cpp`; its own
`mangohudctl` speaks the same). `gamecore measure` reads `control` from the configuration the
game has (`MangoHud.conf`, a file of the game, `MANGOHUD_CONFIG`, Flatpak Steam's), looks the
name up among the sockets in `/proc/net/unix` – for a game in Flatpak Steam with its process id
in the sandbox, from `NSpid` of its status – and, when it finds one, starts the log when none is
being written and stops it when the measurement ends, however it ends (done, Ctrl+C, an error).
MangoHud takes one client at a time.

**It does not work in every game.** Every Vulkan instance of a process takes the name when it is
created, and only the first gets it; MangoHud serves the socket only in the instance that draws
(`overlay_CreateInstance`, `snapshot_swapchain_frame` in `src/vulkan.cpp`). A game with several
instances – DXVK under Proton makes more than one – may have the name held by one that never
draws: the socket is there, but nothing takes a connection on it. `gamecore measure` waits a
second for MangoHud's greeting; without one it says that the socket does not answer, sends
nothing, and has MangoHud reload its settings instead (below). It never waits on a socket whose
queue is full. This was found with World of Warcraft under Proton; a native Vulkan or OpenGL game
is the case the socket is made for.

### When the socket does not answer: a reload

MangoHud watches the file of settings it read (inotify, `IN_MODIFY`, `src/notify.cpp`); 100 ms
after a change it reloads it, and a reload ends a running log ("Stopped logging because config
reloaded", `src/overlay_params.cpp`) – in every Vulkan instance, Proton or not. So without an
answering socket `gamecore measure`:

- finds the file MangoHud reads for the game, as MangoHud picks it: `MANGOHUD_CONFIGFILE`, else
  the first there of `wine-<exe>.conf`, `MangoHud.conf` next to the program, `<program>.conf`,
  `/etc/MangoHud.conf`, `MangoHud.conf` of `$XDG_CONFIG_HOME/MangoHud` (`src/config.cpp`) –
  Flatpak Steam's as [above](#steam-as-a-flatpak);
- **stops** a log you started with Shift_L+F2 by setting the file's modification time to the time
  it already has: to inotify that is a modification, to the file nothing at all – content,
  owner, mode and times stay as they were (a plain `touch` sets both times, which is
  `IN_ATTRIB`, and MangoHud would not notice);
- **starts** the log, when none is written, by appending one line,
  `autostart_log=1 # put here by gamecore measure …`: after the reload MangoHud starts logging
  at once. When the measurement ends – done, Ctrl+C or an error – the file is cut back to its
  length and its time set back, which reloads once more and ends the log. The line is written
  down in `~/.local/state/gamecore/mangohud-autostart.json` before it is appended, so that a
  measurement that is killed is undone by the next one; a file changed meanwhile is left alone,
  and the command says so;
- afterwards checks that the log stopped growing, and otherwise says to press Shift_L+F2.

It does not reload when the file sets `autostart_log` itself (a reload would start the log
again), when the game takes its settings from `MANGOHUD_CONFIG` (MangoHud then watches no file),
when there is no file, or when you cannot write it (`/etc/MangoHud.conf`, a link of Home
Manager): then it says why, and Shift_L+F2 starts and stops the log. Changing `log_duration` in
the file would not do: the reload that takes it in ends the log.

## What was tried

**Real hardware, briefly:** World of Warcraft under Proton on the development machine (Ryzen 9
9950X3D). `scx_scheduler` (`scx_lavd` in `gaming` against `scx_pandemonium`) ran at a frame rate
held at 60 FPS in every stretch – the run that led to the verdict `capped` – and `x3d_mode`
(cache against frequency) twice, with no difference larger than the noise. Both `x3d_mode` runs
were started from the window's Benchmark page, after its "Set up…" had written MangoHud's
settings (`control=mangohud-%p` among them, with a backup). In the first the log was started
by hand with Shift_L+F2; MangoHud's control socket never answered under Proton, and the log
could not be stopped – the finding behind the reload. In the second, having MangoHud reload
its settings started and stopped the log, and the file was the same afterwards (checksum,
inode, modification time). The countdown has not run with a real game yet.

**In a virtual machine** (system test `measure`): a free setting switched under a sham game
against a stand-in for MangoHud's log whose frame times follow the setting, the faster value
found, and the profile back after the end, Ctrl+C, `kill -9` and a restart of the service. The
log reader was tested against real logs of MangoHud 0.8.4 (around `vkcube` on a software
renderer). Flatpak Steam has not been tried for real; its paths follow Flatpak's sources.

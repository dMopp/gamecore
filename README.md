# GameCore

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-B7410E?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![GTK4](https://img.shields.io/badge/GTK-4%20%2B%20libadwaita-4A90D9?logo=gnome&logoColor=white)](https://gtk.org)
[![Release](https://img.shields.io/github/v/release/dMopp/gamecore)](https://github.com/dMopp/gamecore/releases)
[![CI](https://github.com/dMopp/gamecore/actions/workflows/ci.yml/badge.svg)](https://github.com/dMopp/gamecore/actions/workflows/ci.yml)
[![Nix flake](https://img.shields.io/badge/Nix-flake-5277C3?logo=nixos&logoColor=white)](flake.nix)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/zHqg7uDzJZ)

A small Linux daemon that notices when a game is running and tunes the system for exactly that
game – and puts everything back when the game ends. No launch options in Steam, no wrapper
scripts: GameCore watches the running processes and applies a profile per game.

[![The window: Veloren running, its name large on a slanted field beside a picture of the game, a tile for each setting GameCore changed – X3D mode Cache, power profile Performance, nice -5, the screen kept on, two units paused – with the value it replaced, and every CPU as a bar with its load](docs/images/overview.png)](docs/window.md)

What a profile can do while its game runs:

| Setting | Effect | Restored to |
|---|---|---|
| [`x3d_mode`](docs/hardware.md) | On AMD X3D CPUs with two CCDs (7900X3D, 7950X3D, 9900X3D, 9950X3D): prefer the cores with the large 3D V-Cache (`cache`) or the faster-clocking ones (`frequency`); `"keep"` leaves it alone | the mode before the game |
| [`disable_split_lock`](docs/hardware.md#split-lock-mitigation) | Sets `kernel.split_lock_mitigate = 0`, so games that take split locks are not slowed down on purpose by the kernel | the value before the game |
| [`power_profile`](docs/hardware.md#power-profile) | Switches power-profiles-daemon to the profile you name: `"performance"`, `"balanced"` or `"power-saver"`; `"keep"` leaves it alone (without power-profiles-daemon: the CPU governor, for `"performance"` only) | the profile before the game, unless you changed it by hand meanwhile |
| [`scx_scheduler`, `scx_mode`](docs/sched-ext.md) | Starts the sched_ext scheduler you name through scx_loader, in one of the modes scx_loader has for it (`auto`, and of `gaming`, `powersave`, `lowlatency`, `server` those it has arguments for); `"none"` stops a running one for the length of the game, `"keep"` (the default) leaves it alone | the scheduler and its mode before the game, or none, unless you switched it by hand meanwhile |
| [`nice`, `io_priority`](docs/priorities.md) | The CPU priority (`-20` … `19`) and the I/O priority (`"best-effort/0"`, `"realtime/4"`, `"idle"`) of the game's threads and of everything it starts | each thread's value before, unless something else changed it meanwhile |
| [`cpu_weight`](docs/priorities.md) | Has systemd set the CPU weight of the unit the game runs in (`CPUWeight=`, 1 … 10000) – for a Steam game Steam's unit, with all its games | the unit's value before |
| [`pin_cores`](docs/priorities.md) | In a game's own profile only, off unless set: restricts the game to some cores – `"cache"` (the cores with the larger L3 cache), `"p-cores"` (Intel hybrid) or a list such as `"0-7,16-23"`. Unlike `x3d_mode`, which only ranks the cores, a strict limit | each thread's cores before |
| [`sysfs`, `sysctl`](docs/free-settings.md) | Writes the files below `/sys` and the sysctls the configuration names, with the value given for the game | the value before the game, unless something else changed it meanwhile |
| [`units`](docs/quiet.md#a-quieter-background) | Pauses the systemd units the configuration names, such as a file system scrub: `"frozen"` (systemd's freezer; they go on where they were) or `"stopped"` | running again – thawed or started – when the last game that wants it ends, unless you changed the unit by hand meanwhile |
| [`inhibit_idle`](docs/quiet.md#no-screen-blanking-while-playing) | `true`: holds logind's idle inhibitor, so that the screen does not blank or lock during a game played with a gamepad – where the session's idle service honours it | released when the last game that wants it ends |
| [`start` / `stop`](docs/service.md#where-start-and-stop-commands-run) | Runs a shell command when the game starts and ends, as the user who plays, outside the GameCore service | – |

A setting a machine does not have (no X3D CPU, no power-profiles-daemon, no scx_loader) is
skipped, and so is one that would change nothing there. A profile can also say that a program
is no game (`ignore = true`), and what Steam itself calls a tool or an application – Wallpaper
Engine, Lossless Scaling, SteamVR – does not count as a game
([How games are recognised](docs/games.md#steam-apps-that-are-no-games)).

Whether a setting helps a game on your machine, `gamecore measure` finds out: it switches the
setting back and forth while you play and compares the frame times MangoHud logs
([Measuring a setting](docs/measuring.md)).

Next to ananicy-cpp or a sched_ext scheduler, GameCore leaves to them what they decide
themselves instead of writing the same setting in turn ([Next to ananicy-cpp](docs/ananicy.md),
[The sched_ext scheduler](docs/sched-ext.md#what-a-scheduler-decides-itself)).

It is for people who play on Linux and want such settings per game instead of per launch
option – above all on an AMD X3D processor with two CCDs, where the right mode differs from
game to game. It comes with a window that shows what the daemon does and edits the profiles,
with a NixOS module, and with packages for the Arch, Fedora and Debian families.

## Status

GameCore has been stable since 0.1.0 and has run as a service on **three machines**, with
real games on one of them. This is what has been tried, and how:

| | How it was tried |
|---|---|
| The daemon as a system service, with real games | **Real hardware:** NixOS (systemd 262, kernel 7.3) on an AMD Ryzen 9 9950X3D with an NVIDIA card – the development machine – with games started by Steam and with World of Warcraft started by Battle.net, on development builds up to the day of this version. A system update that replaced the service in the middle of a game: the new daemon took the game over and applied its settings again |
| The daemon as a system service on two more machines | **Real hardware, briefly, without real games:** NixOS on an AMD Ryzen 7 5800X3D (one CCD) with an AMD Radeon card, kernel 7.3, and on a laptop with an Intel Core i5-8350U and its UHD 620 graphics, kernel 6.18. On both the power profile was switched for a sham game and put back, and the detection checked: on the 5800X3D `x3d_mode` is not applicable (one CCD) and `io_priority` has no effect on its NVMe disk; on the laptop `io_priority` applies (a SATA disk with `mq-deadline`: the class counts, the level within it does not), and the power line and the `battery` tip show |
| `x3d_mode`, power profile `performance` through power-profiles-daemon | **Real hardware**, same machine: switched when a game starts, put back when it ends |
| The other power profiles (`balanced`, `power-saver`), a profile the machine does not offer | **Virtual machine only:** NixOS system test `power-profile` |
| sched_ext scheduler (`scx_scheduler`, `scx_mode`) through scx_loader | **Real hardware, briefly:** one game, World of Warcraft, with `scx_lavd` in the `gaming` mode for about a minute – started from no scheduler and stopped again when the game ended. Two schedulers (`scx_lavd`, `scx_bpfland`), their modes, putting back the scheduler that ran before, several games, a restart and a kill of the service: **virtual machine only**, with the real scx_loader (system test `sched-ext`). The window's mode row was clicked through on the development machine: every mode of `scx_lavd`, the row greyed out for `scx_pandemonium` |
| Free settings (`sysfs`, `sysctl`) | **Real hardware, briefly:** `vm.compaction_proactiveness` set to `0` in two sessions of a minute or two (Oaken Tower, World of Warcraft) and put back when the last game ended. A `sysfs` file, several games, restart, `kill -9`, reload and the hardened service refusing what it must not write: **virtual machine only** (system test `free-settings`) |
| Priorities, CPU weight and pinning (`nice`, `io_priority`, `cpu_weight`, `pin_cores`) | **Virtual machine only:** system test `cores-priorities` – every thread and child of a sham game set from the hardened service, several games, restart, `kill -9`, a new profile through the socket; `cpu_weight` measured there (the game's unit with weight 1000 got 91 % of a contested CPU, 50 % without). **Real hardware, briefly:** on the development machine `nice`, `pin_cores` and `cpu_weight` were set for a sham game in a scope of its own and put back. Never with a real game ([details](docs/priorities.md#what-has-been-tried)) |
| A quieter background (`units`, `inhibit_idle`) | `inhibit_idle`: **real hardware, briefly** – on the development machine, for a sham game, the desktop's idle service reported the inhibitor taken when the game started and released when it ended. `units` frozen and stopped, timers firing during the game, restart, `kill -9`: **virtual machine only** (system test `quiet`) |
| A/B measurement (`gamecore measure`) | **Real hardware, briefly:** World of Warcraft under Proton on the development machine – `scx_scheduler` (`scx_lavd` in `gaming` against `scx_pandemonium`) at a frame rate held at 60 FPS, the run that led to the verdict `capped`, and `x3d_mode` (cache against frequency) twice, with no difference larger than the noise. Both `x3d_mode` runs were started from the window's Benchmark page after its "Set up…" had written MangoHud's settings. MangoHud's control socket never answered under Proton: in the first run the log, started by hand, could not be stopped; in the second, having MangoHud reload its settings started and stopped it and left the file as it was. The profile back after the end, Ctrl+C, `kill -9` and a restart: **virtual machine** (system test `measure`). The countdown: **tests only**. Flatpak Steam: **tests only**, after Flatpak's sources ([what was tried](docs/measuring.md#what-was-tried)) |
| Steam apps that are no games (`steam_non_games`) | **Real hardware:** the app info cache of the development machine read (1041 apps, of them 172 tools and 8 applications), the same as an independent reader found. Telling them apart while Steam runs: **virtual machine** (`vm`) and tests |
| Next to ananicy-cpp | **Virtual machine only:** a stand-in ananicy-cpp with a rule for a sham game (system tests `cores-priorities`, `sched-ext`, `vm`); the rules of ananicy-cpp and CachyOS read in tests |
| The end of a game noticed at once; the processes watched by their name (pidfd, `comm`) | **Virtual machine** (`vm`): the end noticed within 5 s with `poll_interval = 60`, a rename like Wine's within 4 s, a rewritten command line within 12 s. **Real hardware:** measured with perf on the development machine, 29 % less processor time than before |
| scx.service (scx 1.1.5) managing the schedulers | **Virtual machine only** (`sched-ext`: a stand-in scx.service running scx_cosmos; `vm`: the tip `scx-service`). Not tried on real hardware: scx 1.1.5 on NixOS ships scxcli and scxtui but no scx.service unit |
| Ignoring a detected game (*Ignore*, *Stop ignoring*) | **Tests only**, the window against the stand-in daemon |
| Games seen starting (`gamecore seen`, *Detected games*) | **Virtual machine** (`vm`: the list survives a restart, no non-game gets on it) and tests |
| Paused units put back without a daemon (`gamecore restore-leftovers`) | **Virtual machine only** (system tests `quiet`, `systemd`) |
| Optimisation advice (`gamecore advice`) | **Real hardware:** the first eight checks run on the development machine, where none of them finds anything to improve – so no tip has been shown for a real problem yet; of the four added later, `dirty-writeback`, `zram-tuning` and `nmi-watchdog` find its values fine there, and `shader-cache` read a real Proton game's environment there (fine: the session lifts NVIDIA's limit). The tips themselves: **tests and a virtual machine** (`vm`, scenario "Advice"); the ninth, `battery`, on the Intel laptop as well, and in tests against the files of a ThinkPad and a hand-made one on battery; `measuring` and `measured` with [the measurement](docs/measuring.md) |
| `disable_split_lock` | **Virtual machine only.** The 9950X3D is a processor on which it has no effect, so it was never written on real hardware |
| Power profile through the CPU governor (no power-profiles-daemon) | **Tests only**, against stand-in files |
| The service's life: start, reload, restart, crash, stop; start and stop commands as the playing user | **Virtual machines:** NixOS system tests ([`nix/tests`](nix/tests)) |
| The socket and who may do what; GameCore next to Feral GameMode | **Virtual machines:** NixOS system tests |
| The window | Runs on the same machine. Its logic is covered by tests, the window itself by a smoke test in a headless compositor |
| The lists of launchers and helpers in the Wine template | **Tests only**, apart from Battle.net: the names come from an installation on the same machine and from the lists of other projects ([where the lists come from](docs/games.md#where-the-lists-come-from-and-what-to-do-when-a-launcher-is-missing)) |
| Processors other than the 9950X3D, the 5800X3D and the i5-8350U | **Never on the real thing.** The detection was written from the kernel documentation and tested against hand-made copies of `/sys` and `/proc` |
| Intel processors with P- and E-cores | **Never on the real thing**; detected and shown, used only by `pin_cores = "p-cores"` |
| Mixed systems, such as an Intel processor with an NVIDIA card | **Not tried** |
| Distributions other than NixOS | **Containers only.** The packages were built and installed in containers of Arch, CachyOS, Fedora 45 and 44, Debian 13, Ubuntu 26.04 and 24.04: the programs start, the installed configuration is accepted, `systemd-analyze verify` accepts the unit, and removing the packages leaves nothing behind. The service has not been started from a package; nobody has run it on those distributions yet. The unit file is kept equal to the NixOS module by a test |
| systemd older than 262 | **Not tried** |
| Anything but x86-64 | **Not tried** |

If you try it on something in the lower half of this table, a report is very welcome – whether
it worked or not ([Contributing](#contributing)).

## Quick start

The packages are attached to the [release](https://github.com/dMopp/gamecore/releases): `gamecore`
(the daemon and the command line) and `gamecore-ui` (the window). Updating, removing, the
binary cache for NixOS and what each package sets up are in
[docs/installation.md](docs/installation.md).

**NixOS** (flake):

```nix
inputs.gamecore = {
  url = "https://github.com/dMopp/gamecore/archive/refs/tags/v0.3.0.tar.gz";
  inputs.nixpkgs.follows = "nixpkgs";
};

imports = [ inputs.gamecore.nixosModules.default ];
services.gamecore = {
  enable = true;
  ui.enable = true;                                  # the window, for every user
  settings.regex = inputs.gamecore.lib.templates.wine; # Wine and Proton games outside Steam
};
```

**Arch-based** (CachyOS, Garuda, EndeavourOS):

```bash
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.3.0/gamecore-0.3.0-1-x86_64.pkg.tar.zst
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.3.0/gamecore-ui-0.3.0-1-x86_64.pkg.tar.zst
sudo pacman -U ./gamecore-0.3.0-1-x86_64.pkg.tar.zst ./gamecore-ui-0.3.0-1-x86_64.pkg.tar.zst
sudo systemctl enable --now gamecore
```

**Fedora-based** (Fedora, Nobara; Bazzite: [layered](docs/installation.md#fedora-based-fedora-nobara-bazzite)):

```bash
sudo dnf install https://github.com/dMopp/gamecore/releases/download/v0.3.0/gamecore-0.3.0-1.fc45.x86_64.rpm https://github.com/dMopp/gamecore/releases/download/v0.3.0/gamecore-ui-0.3.0-1.fc45.x86_64.rpm
sudo systemctl enable --now gamecore
```

**Debian-based** (Debian 13, Ubuntu 24.04 or newer, PikaOS); the package starts the service:

```bash
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.3.0/gamecore_0.3.0-1_amd64.deb
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.3.0/gamecore-ui_0.3.0-1_amd64.deb
sudo apt install ./gamecore_0.3.0-1_amd64.deb ./gamecore-ui_0.3.0-1_amd64.deb
```

**From source**, on any distribution with systemd: `cargo build --release` here and in
[`ui/`](ui), then install the unit [`data/gamecore.service`](data/gamecore.service) as
[docs/installation.md](docs/installation.md#from-source-on-any-distribution-with-systemd)
says.

Nobara and PikaOS ship falcond, which switches the same settings per game: use one of the two.

Then, whichever way GameCore got onto the machine:

```bash
gamecore hardware                 # what fits this CPU
sudo vi /etc/gamecore/config.toml # profiles; an empty file is a valid configuration
gamecore check                    # is the file valid, does it fit the machine
sudo systemctl reload gamecore    # the running daemon takes it over
gamecore status                   # games and settings right now, and why
gamecore-ui                       # the window, or "GameCore" in the application menu
```

On NixOS the module writes the file from `services.gamecore.settings`, and `nixos-rebuild`
checks it and reloads the daemon.

## Configuration

Every game Steam starts is recognised by itself; other games are recognised by the name of
their program, and the Wine template covers Windows games that Wine or Proton run outside
Steam. A game profile (`[games."KEY"]`) beats a regex profile (`[[regex]]`), and a regex profile
beats the general profile (`[default]`); the window calls them *Game profiles*, *Regex
profiles* and *General profile*
([where each setting is set](docs/settings.md)):

```toml
[default]                 # general profile: for every recognised game
x3d_mode = "cache"
power_profile = "performance"

[games.427520]            # game profile: Steam AppId (Factorio)
x3d_mode = "frequency"

[games."wow.exe"]         # game profile: program name
power_profile = "balanced"
```

[docs/configuration.md](docs/configuration.md) explains every kind of profile, and
[`config.example.toml`](config.example.toml) lists every key.

## The window

[![The profiles page: the covers of some games beside the title, the general and regex profiles in a table, and a card for each game](docs/images/profiles.png)](docs/window.md)

`gamecore-ui` shows the games that are running and what every setting is at that moment, edits
the profiles – the games as cards with their pictures, a new one with an assistant – lists the
games GameCore has seen start, and says what fits the processor and what else could be set up
for games. Its Benchmark page (<kbd>Alt</kbd>+<kbd>5</kbd>) sets up MangoHud's log and runs a
measurement for a running game. Everyone can look; changing a profile is for root and the administrators' group
([docs/window.md](docs/window.md), with pictures).

## Documentation

[docs/](docs/README.md) has a page per topic:

- [Installation](docs/installation.md) – NixOS module and binary cache, packages for each
  family, building from source, updating and removing.
- [Where each setting is set](docs/settings.md) – the window, the file or NixOS, which kind of
  profile, and why units, free settings and pinning are limited.
- [Configuration](docs/configuration.md) – the file, the three kinds of profile and which one
  wins, regex profiles, profiles made in the window.
- [How games are recognised](docs/games.md) – Steam, program names, the Wine template, and what
  to do when a launcher is taken for a game.
- [Hardware: what fits your CPU](docs/hardware.md) – X3D mode, split-lock mitigation, power
  profile, `force_settings`, and how the detection works.
- [The sched_ext scheduler](docs/sched-ext.md) – a scheduler per game through scx_loader.
- [Next to ananicy-cpp](docs/ananicy.md) – why turning it off is better, and what GameCore
  leaves to it while it runs.
- [Priorities and pinning to cores](docs/priorities.md) – CPU and I/O priority, the CPU weight
  of the game's unit, pinning to cores.
- [Free settings](docs/free-settings.md) – files below `/sys` and sysctls per game.
- [Quiet while playing](docs/quiet.md) – systemd units paused and no screen blanking while a
  game runs.
- [Measuring a setting](docs/measuring.md) – `gamecore measure`: which of two values suits a
  game better, by MangoHud's frame times.
- [Optimisation advice](docs/advice.md) – `gamecore advice`: what else could be set up.
- [The window](docs/window.md) – its pages and keys.
- [Commands](docs/commands.md) – the command line and what it prints.
- [GameMode](docs/gamemode.md) – why GameCore steps aside while Feral GameMode is in use.
- [The service](docs/service.md) – systemd, reload and restart, logging, what the service is
  allowed to do and who may do what.
- [Socket protocol](docs/protocol.md) – the JSON-RPC interface the window uses.
- [Resource use](docs/performance.md) – disk space, memory and processor time of the daemon
  and the window.
- [Troubleshooting](docs/troubleshooting.md) – what a message means and what to do.
- [Planned features](docs/planned.md) – ideas for later versions.

## Coming next

Ideas for later versions, without dates: a profile condition "on battery", pausing units of a
user's own systemd, and a package in the AUR – see [Planned features](docs/planned.md).

## Scope

GameCore was inspired by [falcond](https://git.pika-os.com/general-packages/falcond), the
gaming daemon of PikaOS – thank you for the idea. It deliberately does not do everything
falcond does: device-memory cgroup protection is left out. Each setting is one small `Knob` in [`src/knobs.rs`](src/knobs.rs), so
new ones fit in. It should not run next to falcond or another tool that changes the same
settings for the same game. Feral GameMode is the exception: GameCore notices it and steps
aside, see [GameMode](docs/gamemode.md).

## Contributing

Reports from other processors and distributions help most at this stage; bug reports and pull
requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) says what a useful report contains,
how to build and test (`nix develop`, then `cargo test`), and what a pull request has to
fulfil. Changes are listed in [CHANGELOG.md](CHANGELOG.md). Security problems:
[SECURITY.md](SECURITY.md).

## Licence

[MIT](LICENSE) © 2026 Daniel Quolke. The pictures of the window show artwork of
free games under [CC BY-SA](docs/images/README.md). Written with the help of Claude.

# GameCore

A small Linux daemon that notices when a game is running and tunes the system for exactly that
game – and puts everything back when the game ends. No launch options in Steam, no wrapper
scripts: GameCore watches the running processes and applies a profile per game.

What a profile can do while its game runs:

| Setting | Effect | Restored to |
|---|---|---|
| `x3d_mode` | On AMD X3D CPUs with two CCDs (7900X3D, 7950X3D, 9900X3D, 9950X3D): prefer the cores with the large 3D V-Cache (`cache`) or the faster-clocking ones (`frequency`) | the mode before the game |
| `disable_split_lock` | Sets `kernel.split_lock_mitigate = 0`, so games that take split locks are not slowed down on purpose by the kernel | the value before the game |
| `power_profile` | Switches power-profiles-daemon to the profile you name: `"performance"`, `"balanced"` or `"power-saver"`; `"keep"` leaves it alone (without power-profiles-daemon: the CPU governor, for `"performance"` only) | the profile before the game, unless you changed it by hand meanwhile |
| `scx_scheduler`, `scx_mode` | Starts the sched_ext scheduler you name through scx_loader, in one of scx_loader's modes (`auto`, `gaming`, `powersave`, `lowlatency`, `server`); `"none"` stops a running one for the length of the game, `"keep"` (the default) leaves it alone | the scheduler and its mode before the game, or none, unless you switched it by hand meanwhile |
| `start` / `stop` | Runs a shell command when the game starts and ends, as the user who plays, outside the GameCore service | – |

A setting a machine does not have (no X3D CPU, no power-profiles-daemon, no scx_loader) is
skipped, and so is one that would change nothing there.

It is for people who play on Linux and want such settings per game instead of per launch
option – above all on an AMD X3D processor with two CCDs, where the right mode differs from
game to game. It comes with a window that shows what the daemon does and edits the profiles,
with a NixOS module, and with a plain systemd unit for every other distribution.

**Contents:** [Status](#status-alpha) · [The window](#the-window) ·
[Installation](#installation) · [What fits your CPU](#what-fits-your-cpu) ·
[How games are recognised](#how-games-are-recognised) · [Configuration](#configuration) ·
[Wine and Proton games outside Steam](#wine-and-proton-games-outside-steam) ·
[Profiles made while the daemon runs](#profiles-made-while-the-daemon-runs) ·
[Commands](#commands) · [GameMode](#gamemode) ·
[The service and systemd](#the-service-and-systemd) · [Who may do what](#who-may-do-what) ·
[Scope](#scope) · [Contributing](#contributing) · [Licence](#licence)

## Status: alpha

GameCore is new and has run on **one kind of machine**. This is what has been tried, and how:

| | How it was tried |
|---|---|
| The daemon as a system service, with real games | **Real hardware:** NixOS (systemd 262, kernel 7.3) on an AMD Ryzen 9 9950X3D, with games started by Steam and with World of Warcraft started by Battle.net, on development builds up to the day of this version. A system update that replaced the service in the middle of a game: the new daemon took the game over and applied its settings again |
| `x3d_mode`, power profile `performance` through power-profiles-daemon | **Real hardware**, same machine: switched when a game starts, put back when it ends |
| The other power profiles (`balanced`, `power-saver`), a profile the machine does not offer | **Virtual machine only:** NixOS system test `power-profile` |
| sched_ext scheduler (`scx_scheduler`, `scx_mode`) through scx_loader | **Real hardware, briefly:** one game, World of Warcraft, with `scx_lavd` in the `gaming` mode for about a minute – started from no scheduler and stopped again when the game ended. Two schedulers (`scx_lavd`, `scx_bpfland`), their modes, putting back the scheduler that ran before, several games, a restart and a kill of the service: **virtual machine only**, with the real scx_loader (system test `sched-ext`) |
| Free settings (`sysfs`, `sysctl`) | **Real hardware, briefly:** `vm.compaction_proactiveness` set to `0` in two sessions of a minute or two (Oaken Tower, World of Warcraft) and put back when the last game ended. A `sysfs` file, several games, restart, `kill -9`, reload and the hardened service refusing what it must not write: **virtual machine only** (system test `free-settings`) |
| Optimisation advice (`gamecore advice`) | **Real hardware:** the eight checks run on the development machine, where none of them finds anything to improve – so no tip has been shown for a real problem yet. The tips themselves: **tests and a virtual machine** (`vm`, scenario "Advice") |
| `disable_split_lock` | **Virtual machine only.** The 9950X3D is a processor on which it has no effect, so it was never written on real hardware |
| Power profile through the CPU governor (no power-profiles-daemon) | **Tests only**, against stand-in files |
| The service's life: start, reload, restart, crash, stop; start and stop commands as the playing user | **Virtual machines:** NixOS system tests ([`nix/tests`](nix/tests)) |
| The socket and who may do what; GameCore next to Feral GameMode | **Virtual machines:** NixOS system tests |
| The window | Runs on the same machine. Its logic is covered by tests, the window itself by a smoke test in a headless compositor |
| The lists of launchers and helpers in the Wine template | **Tests only**, apart from Battle.net: the names come from an installation on the same machine and from the lists of other projects ([where the lists come from](#where-the-lists-come-from-and-what-to-do-when-a-launcher-is-missing)) |
| Processors other than the 9950X3D | **Never on the real thing.** The detection was written from the kernel documentation and tested against hand-made copies of `/sys` and `/proc` |
| Intel processors with P- and E-cores | **Never on the real thing**; detected and shown, no setting of their own |
| Distributions other than NixOS | **Containers only.** The packages were built and installed in containers of Arch, CachyOS, Fedora 45 and 44, Debian 13, Ubuntu 26.04 and 24.04: the programs start, the installed configuration is accepted, `systemd-analyze verify` accepts the unit, and removing the packages leaves nothing behind. The service has not been started from a package; nobody has run it on those distributions yet. The unit file is kept equal to the NixOS module by a test |
| systemd older than 262 | **Not tried** |
| Anything but x86-64 | **Not tried** |

If you try it on something in the lower half of this table, a report is very welcome – whether
it worked or not ([Contributing](#contributing)).

## The window

`gamecore-ui` is a GTK 4 / libadwaita program of its own. It talks to the daemon through its
socket and follows the system's light or dark style.

| Overview | Profiles | Hardware |
|---|---|---|
| [![Overview: running games and what each setting is right now](docs/images/overview.png)](docs/images/overview.png) | [![Profiles: general, regex and game profiles and where each comes from](docs/images/profiles.png)](docs/images/profiles.png) | [![Hardware: the processor and which settings do something on it](docs/images/hardware.png)](docs/images/hardware.png) |

(The window of this version talking to a daemon in a dry run with
[`config.example.toml`](config.example.toml); the hardware page shows the development machine.
[`scripts/screenshots.sh`](scripts/screenshots.sh) takes them.)

- **Overview:** the games that are running, the profile each one has and why, and what every
  setting is at this moment.
- **Profiles:** the general profile, the regex profiles in the order they are tried, the game
  profiles, and for each one whether it is declarative or your own. Create, edit, duplicate,
  delete, import and export profiles; a declarative profile is overridden, not edited. The
  regex editor shows the running programs a pattern matches while you type.
- **Hardware:** the processor as GameCore sees it, and for each setting whether it does
  something on this machine.
- **Advice:** what else could be set up for games on this machine, hints first, each with
  what was found, why it matters, what to do (with a button that copies the command or the
  NixOS line) and its sources; a hint can be hidden. The overview only says how many there
  are. See [Optimisation advice](#optimisation-advice).

Everyone can look; changing a profile is for root and members of the administrators' group
(`wheel`, or what `write_group` names; [Who may do what](#who-may-do-what)), and the window
says so where it applies. When the daemon
is not running the window says that too, and does not hang.
Where something is wrong – the service is not running, profiles cannot be changed, a setting
has no effect – the window says what to do, and its "Troubleshooting" links lead to the
matching section of [docs/troubleshooting.md](docs/troubleshooting.md).

Keys: <kbd>Alt</kbd>+<kbd>1</kbd>/<kbd>2</kbd>/<kbd>3</kbd>/<kbd>4</kbd> switch the page,
<kbd>Ctrl</kbd>+<kbd>N</kbd> makes a game profile, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd>
a regex profile, <kbd>Ctrl</kbd>+<kbd>I</kbd> and <kbd>Ctrl</kbd>+<kbd>E</kbd> import and export.
`gamecore-ui --socket PATH` talks to a daemon on another socket.

## Installation

Whichever way GameCore got onto the machine, the first steps are the same:

```bash
gamecore hardware                 # what fits this CPU
sudo vi /etc/gamecore/config.toml # profiles; an empty file is a valid configuration
gamecore check                    # is the file valid, does it fit the machine
sudo systemctl reload gamecore    # the running daemon takes it over
gamecore status                   # games and settings right now, and why
```

On NixOS the module writes the file, and `nixos-rebuild` checks it and reloads the daemon.

### NixOS

```nix
# flake.nix
inputs.gamecore = {
  url = "https://github.com/dMopp/gamecore/archive/refs/tags/v0.1.0-alpha.2.tar.gz";
  inputs.nixpkgs.follows = "nixpkgs";
};

# configuration
imports = [ inputs.gamecore.nixosModules.default ];
services.gamecore = {
  enable = true;
  ui.enable = true;       # the window, for every user
  settings = {
    games."wow.exe".name = "World of Warcraft";
    # regex profiles are a list: their order is part of the configuration
    regex = inputs.gamecore.lib.templates.wine ++ [
      { name = "blizzard"; pattern = "^(wow|heroesofthestorm_x64)\\.exe$"; priority = 50; power_profile = "balanced"; }
    ];
  };
};
```

The input is the tarball of a release, so it stays at that version; for a newer one, change
the tag in the URL and run `nix flake update gamecore`.
[`scripts/check-tarball-input.sh`](scripts/check-tarball-input.sh) builds a NixOS configuration
from such a tarball – the module, the unit, the daemon and the window.

`settings` becomes the TOML file and is validated while the system is built: a mistake, an
invalid pattern included, fails the build. That check runs with `--no-hardware`: the machine
that builds is not necessarily the one that plays. `lib.templates.wine` is the list of regex
profiles that `gamecore template wine` prints.

Switching to a system whose `settings` differ does not restart the service: the running daemon
loads the new file (`reloadTriggers`; `/etc/gamecore/config.toml` already points to it when the
signal arrives), and a game that is running keeps its settings. Only a change to the unit
itself – a new GameCore package, `services.gamecore.verbose` – restarts it, and then the new
daemon takes the running games over.

**Built here, or downloaded from the cache.** The module builds `gamecore` and `gamecore-ui`
with the nixpkgs of your system: in the example above they are compiled on your machine, and
with `inputs.nixpkgs.follows` GameCore brings no nixpkgs of its own. The packages of each
release are also in the binary cache `https://gamecore.cachix.org` (x86_64-linux), built with
the nixpkgs in GameCore's `flake.lock`. Nix downloads a package only when its store path is
the same, so to use the cache, leave out `follows` and give the module GameCore's own
packages:

```nix
# flake.nix: without inputs.nixpkgs.follows
inputs.gamecore.url = "https://github.com/dMopp/gamecore/archive/refs/tags/v0.1.0-alpha.2.tar.gz";

# configuration, next to the settings above
services.gamecore = {
  package = inputs.gamecore.packages.${pkgs.stdenv.hostPlatform.system}.gamecore;
  ui.package = inputs.gamecore.packages.${pkgs.stdenv.hostPlatform.system}.gamecore-ui;
};
nix.settings = {
  substituters = [ "https://gamecore.cachix.org" ];
  trusted-public-keys = [ "gamecore.cachix.org-1:Fi8kqrZt5MFGQXoXc2jUE2Qd88ZhP7cGtWCMYnTFmH8=" ];
};
```

| | With `follows`: built here | Without: from the cache |
| --- | --- | --- |
| Compiling | GameCore is compiled again whenever your nixpkgs changes what it is built with | nothing; the packages are downloaded |
| nixpkgs | one, your system's | a second one: GameCore's is fetched with the input, and the libraries of the packages (glibc, and GTK4 and libadwaita for the window) come in a second version next to your system's |
| Updates of those libraries | with every update of your nixpkgs | only with a new GameCore release |
| Trust | cache.nixos.org, as for the rest of the system | also the GameCore cache, whose key signs the packages you install |

The two `nix.settings` lists add to `cache.nixos.org`, they do not replace it. They apply once
a system with them is active: the rebuild that adds them still compiles GameCore, the next
ones download it. On another architecture than x86_64-linux the packages are built either way.

The packages are files attached to the [release](https://github.com/dMopp/gamecore/releases);
`SHA256SUMS` there lists their checksums. They were built and installed in containers of each
family ([`packaging/`](packaging/README.md) says how, and what that does not show); see
[Status](#status-alpha) for what has run on a real machine.

What applies once a package is installed and the service runs, with nothing else done: every
game Steam starts counts and gets the general profile, and so does every Windows program that
Wine or Proton runs outside Steam, apart from known launchers and the programs Wine runs
itself. For that the installed `/etc/gamecore/config.toml` has the
[Wine template](#wine-and-proton-games-outside-steam) active; the rest of the file is the
example with every setting commented out.

### Arch-based: CachyOS, Garuda, EndeavourOS

Two packages: `gamecore` (daemon and command line) and `gamecore-ui` (the window).

```bash
sudo pacman -U https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-0.1.0alpha.2-1-x86_64.pkg.tar.zst https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-ui-0.1.0alpha.2-1-x86_64.pkg.tar.zst
sudo systemctl enable --now gamecore
gamecore-ui                       # or "GameCore" in the application menu
```

To build them yourself instead, download `PKGBUILD` and `gamecore.install` from the release
into an empty directory and run `makepkg -si` there.

`/etc/gamecore/config.toml` is kept across updates. After an update,
`sudo systemctl restart gamecore` switches to the new version; a game that is running is taken
over.

On CachyOS, `game-performance %command%` in a game's launch options does what GameCore's power
profile does; with GameCore it is not needed. Do not combine it with a GameCore profile that
asks for another power profile than `performance`.

Remove:

```bash
sudo systemctl disable --now gamecore
sudo pacman -Rns gamecore-ui gamecore
sudo rm -r /var/lib/gamecore      # the profiles made in the window, if there are any
```

### Fedora-based: Fedora, Nobara, Bazzite

Two packages: `gamecore` (daemon and command line) and `gamecore-ui` (the window).

```bash
sudo dnf install https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-0.1.0.alpha.2-1.fc45.x86_64.rpm https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-ui-0.1.0.alpha.2-1.fc45.x86_64.rpm
sudo systemctl enable --now gamecore
gamecore-ui                       # or "GameCore" in the application menu
```

`/etc/gamecore/config.toml` is kept across updates; an update restarts the service by itself.

Nobara ships [falcond](https://wiki.nobaraproject.org/general-usage/additional-software/falcond),
which switches the same settings per game. Use one of the two:
`sudo systemctl disable --now falcond` before enabling GameCore.

Remove:

```bash
sudo dnf remove gamecore-ui gamecore
sudo rm -r /var/lib/gamecore      # the profiles made in the window, if there are any
```

**Bazzite** is an image-based system; the packages are layered onto the image and are there
after a reboot:

```bash
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-0.1.0.alpha.2-1.fc45.x86_64.rpm
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-ui-0.1.0.alpha.2-1.fc45.x86_64.rpm
rpm-ostree install "$PWD"/gamecore-0.1.0.alpha.2-1.fc45.x86_64.rpm "$PWD"/gamecore-ui-0.1.0.alpha.2-1.fc45.x86_64.rpm
systemctl reboot
sudo systemctl enable --now gamecore
```

A layered package is not updated with the system: for a new GameCore, install the new files
the same way. If a system update is held back because of it, `rpm-ostree uninstall gamecore
gamecore-ui` lets it through. Remove with `sudo systemctl disable --now gamecore`, then
`rpm-ostree uninstall gamecore gamecore-ui` and a reboot.

### Debian-based: Debian, Ubuntu, PikaOS

Two packages: `gamecore` (daemon and command line) and `gamecore-ui` (the window). They need
Debian 13 or Ubuntu 24.04 or newer; Debian 12 has no libadwaita the window can use.

```bash
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore_0.1.0.alpha.2-1_amd64.deb
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.1.0-alpha.2/gamecore-ui_0.1.0.alpha.2-1_amd64.deb
sudo apt install ./gamecore_0.1.0.alpha.2-1_amd64.deb ./gamecore-ui_0.1.0.alpha.2-1_amd64.deb
systemctl status gamecore         # the package enables and starts the service
gamecore-ui                       # or "GameCore" in the application menu
```

In `/etc/gamecore/config.toml` the package also sets `write_group = "sudo"`: here the members
of `sudo`, not `wheel`, may change profiles besides root. The file is kept across updates; an
update restarts the service by itself.

PikaOS ships [falcond](https://git.pika-os.com/general-packages/falcond), which switches the
same settings per game. Use one of the two: `sudo systemctl disable --now falcond` before
installing GameCore.

Remove:

```bash
sudo apt purge gamecore-ui gamecore   # purge also deletes the configuration and the profiles
```


### From source, on any distribution with systemd

`cargo build --release` and install `target/release/gamecore`. The window is a program of its
own: `cargo build --release` in [`ui/`](ui), which needs the development files of GTK 4 (4.12
or newer) and libadwaita (1.5 or newer); its desktop file and icons are in [`data/`](data). The unit to run it with is
[`data/gamecore.service`](data/gamecore.service): copy it to `/etc/systemd/system/`, set the
path in `ExecStart=`, then `systemctl daemon-reload && systemctl enable --now gamecore`. It says
the same as the NixOS module – a test compares the two – so everything in
[The service and systemd](#the-service-and-systemd) applies. What it relies on:

- `busctl` (for the power profile) and `systemd-run` (for start/stop commands), both part of
  systemd, in the unit's `PATH`. The default `PATH` of a system unit has them.
- `RuntimeDirectory=gamecore` with `RuntimeDirectoryPreserve=yes`, so that a game is taken over
  when the service is stopped and started later, and `ExecStopPost=rm -f` for
  `status.json` and `gamecore.sock` in it, so that a daemon that was killed leaves neither a
  status behind that `gamecore status` would still show nor a socket nobody answers on.
- `StateDirectory=gamecore`: `/var/lib/gamecore`, where the daemon keeps the profiles made in
  the UI.
- A group `wheel` for those who may change profiles through the socket besides root. Where
  the administrators' group has another name, set it in the configuration:
  `write_group = "sudo"`.
- After editing `/etc/gamecore/config.toml`: `gamecore check`, then `systemctl reload gamecore`.
- systemd 245 or newer for every hardening option; an older one warns about the lines it does
  not know and ignores them.

## What fits your CPU

Not every setting does something on every machine. `gamecore hardware` shows what GameCore
found and, for each setting, whether it is applicable, applicable but without effect, or not
applicable – with the reason and, where there is one, the remedy:

```
CPU:      AMD Ryzen 9 9950X3D 16-Core Processor (AuthenticAMD, family 26 model 68), 32 logical CPUs
Kernel:   7.3.6
L3 cache: 98304 KiB on CPUs 0-7,16-23
          32768 KiB on CPUs 8-15,24-31
X3D:      yes, only part of the cores have the large cache
Hybrid:   no

Settings:
  power_profile          applicable      power-profiles-daemon is running; its profile is switched
                                         -> offers: performance, balanced, power-saver
  sched_ext              not applicable  scx_loader does not answer on the system bus
                                         -> install scx_loader and the scx schedulers (on NixOS: services.scx-loader.enable)
  split_lock_mitigate    no effect       this processor reports bus-lock detection only, for which the kernel warns but never slows a program down
  x3d_mode               applicable      the kernel driver amd_x3d_vcache offers the switch between cache and frequency mode
```

- **`x3d_mode`** needs an X3D processor on which only part of the cores have the large cache,
  kernel 6.13 or newer with the driver `amd_x3d_vcache` (module `amd_3d_vcache`), and a
  firmware that offers the switch. On an X3D with a single CCD (7800X3D, 9800X3D) every core
  has the large cache and there is nothing to switch. If the switch is missing, the output says
  which of these is the cause.
- **`disable_split_lock`** only does something on a CPU with the flag `split_lock_detect`.
  A CPU that reports `bus_lock_detect` only – the Ryzen 9 9950X3D, for one – is never slowed
  down by the kernel in the first place, so the switch changes nothing there.
- **`power_profile`** needs power-profiles-daemon, and offers the profiles that daemon has on
  the machine – not every machine has a `performance` profile. `gamecore hardware` lists them
  (`-> offers: …`). Without power-profiles-daemon GameCore switches the CPU governor instead,
  which can stand in for `"performance"` only; `"balanced"` and `"power-saver"` are then not
  applicable. A profile that names a power profile the machine does not offer is passed over
  with a remark (`gamecore check`, the log, `gamecore status`), like any setting that does not
  fit a machine.
- **`scx_scheduler`** needs a kernel with sched_ext (Linux 6.12 or later,
  `CONFIG_SCHED_CLASS_EXT`) and scx_loader, the service that starts and stops the scx
  schedulers – the one `scxctl` talks to. GameCore has no list of schedulers of its own: they
  are the ones scx_loader names (its property `SupportedSchedulers`) whose program is
  installed where scx_loader looks for it – scx_loader starts a scheduler by name, so in the
  PATH of its unit `scx_loader.service` (on NixOS the packages of
  `services.scx-loader.schedsPackages`), which GameCore reads from systemd. `gamecore hardware`
  lists them (`-> offers: …`), the ones scx_loader names but cannot find
  (`-> not installed, not offered: …`), and the modes scx_loader has arguments of its own for,
  per scheduler (`-> modes with arguments of their own: …`). In any other mode scx_loader runs
  the scheduler with that scheduler's own defaults, as in `auto`; GameCore sets the mode all
  the same, and `gamecore check` and the window say so. A scheduler that is not offered is
  passed over with a remark (`scx_rusty is not installed`), like a power profile the machine
  lacks. Should the detection be wrong – scx_loader started some other way, with another
  PATH – `force_settings = ["scx_scheduler"]` hands a scheduler scx_loader names to it even
  where its program is not found. Without sched_ext or
  without scx_loader the setting is not applicable, with the reason. On NixOS scx_loader comes
  with `services.scx-loader.enable = true;`; give the module at least one value, such as
  `services.scx-loader.config.default_mode = "Auto";` – without any it writes an empty
  `/etc/scx_loader.toml`, which scx_loader (1.1.3) refuses to start with.
- **Intel processors with P- and E-cores** are recognised and their core types shown.
  GameCore deliberately has no setting for them for now: the kernel already prefers the
  P-cores, and nothing could be tested on real hardware yet.

`gamecore hardware --json` gives the same as JSON with stable field names, `gamecore status`
shows the reason next to a setting that is missing or without effect, and the daemon logs it
once at start. A setting without effect is not written; the daemon looks at the hardware when
it starts and again on a reload (`SIGHUP`). The rules and their sources in the kernel are in
[`docs/hardware.md`](docs/hardware.md).

### When the detection is wrong: `force_settings`

If GameCore says a setting has no effect and you know better, name it in the configuration,
at the top level, by the name profiles use:

```
force_settings = ["disable_split_lock"]
```

A forced setting is written and restored like one that is applicable. The detection is not
overruled in what it reports: the state stays "no effect", and next to it stands that the
setting is forced – in `gamecore hardware`, in `gamecore status` (`forced` in the JSON of
both), in `gamecore check` and in the daemon's log at start:

```
split_lock_mitigate    no effect       this processor reports bus-lock detection only, for which the kernel warns but never slows a program down
                                       -> listed in force_settings: written anyway
```

A setting the machine does not have at all (no X3D switch, say) cannot be forced; GameCore
says so instead of passing over it. Naming a setting that is applicable anyway changes
nothing, so one list can serve several machines. A reload follows the list like everything
else: take a setting off it while a game runs and its value goes back. An unknown name is a
configuration error. And if the detection really is wrong for your CPU, please report it.

### One configuration for several machines

A profile may use a setting that does not fit the machine: one configuration is often shared
between several machines. `gamecore check` then prints a note and still succeeds:

```
note: x3d_mode (set by [default], game "427520") is not applicable on this machine and is skipped here: this is not an AMD X3D processor
```

The detection for CPUs other than the 9950X3D was written from the kernel documentation and
tested against hand-made copies of `/sys` and `/proc`
([`tests/fixtures/hardware`](tests/fixtures/hardware)); Intel hybrid processors in particular
have never been tried on real hardware. If GameCore gets your CPU wrong, the script in that
directory captures the few files it reads.

## Optimisation advice

Beyond what GameCore switches itself, `gamecore advice` (and the Advice page of the window)
looks at the machine and points out what else could be set up for games. Advice only: it reads
`/proc`, `/sys`, `/dev` and `/etc/os-release`, changes nothing, and runs as the user who asks –
some tips are about that user (may they open `/dev/ntsync`, what is their file limit, is this a
Wayland session) – never in the service. The remedy is written for the distribution it runs
on, chosen by `ID` and `ID_LIKE` in `/etc/os-release`: on NixOS a line for the configuration,
never a command that changes `/etc`; on the Arch, Fedora and Debian families the command or
file there; elsewhere a general text. Every tip names the source for the claim that it helps.

```
$ gamecore advice
Remedies for: CachyOS (Arch family)

1 hint:

max-map-count – Memory map limit (vm.max_map_count)
  found:   vm.max_map_count is 65530, below 1048576
  why:     Some Windows games under Wine and Proton (DayZ, Hogwarts Legacy, Counter-Strike 2 are
           named) map more memory areas than the kernel's old default of 65530 allows and crash or
           do not start; Fedora, Arch and NixOS ship 1048576.
  to do:   Arch ships 1048576 since filesystem 2024.04.07, so a file in /etc/sysctl.d probably
           lowers it; remove that line, or set it again:
             echo 'vm.max_map_count = 1048576' | sudo tee /etc/sysctl.d/99-max-map-count.conf && sudo sysctl --system
  source:  Fedora change: Increase vm.max_map_count value – https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount
           Arch Linux news: Increasing the default vm.max_map_count value – https://archlinux.org/news/increasing-the-default-vmmax_map_count-value/

Fine:
  ntsync           /dev/ntsync can be opened by this user (kernel 6.17.9-2-cachyos)
  cpufreq-driver   the frequency driver is amd-pstate-epp
  …
```

(A shortened example; `gamecore advice --root tests/fixtures/advice/cachyos-hints` shows a
machine where every tip has a hint.)

| Id | Hint when | Source |
|---|---|---|
| `ntsync` | kernel 6.14 or newer, but `/dev/ntsync` is missing (module not loaded) or this user cannot open it | [Wine 11.0 release notes](https://gitlab.winehq.org/wine/wine/-/releases/wine-11.0), [kernel documentation](https://docs.kernel.org/userspace-api/ntsync.html), [Proton README](https://github.com/ValveSoftware/Proton/blob/proton_11.0/README.md) |
| `fd-limit` | ntsync is not usable and the hard file limit is below 524288 (esync needs one descriptor per object) | [README.esync](https://github.com/zfigura/wine/blob/esync/README.esync), [systemd 240 NEWS](https://github.com/systemd/systemd/blob/main/NEWS) |
| `max-map-count` | `vm.max_map_count` below 1048576 | [Fedora change](https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount), [Arch news](https://archlinux.org/news/increasing-the-default-vmmax_map_count-value/) |
| `cpufreq-driver` | an AMD processor uses `acpi-cpufreq` although the firmware offers CPPC | [kernel documentation](https://docs.kernel.org/admin-guide/pm/amd-pstate.html) |
| `nvidia-modeset` | `nvidia_drm` modeset is off in a Wayland session | NVIDIA README: [GBM](https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/gbm.html), [KMS](https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/kms.html) |
| `resizable-bar` | a graphics card's BAR is 256 MiB or less although it supports more | [NVIDIA](https://www.nvidia.com/en-us/geforce/news/geforce-rtx-30-series-resizable-bar-support/), [kernel ABI](https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-bus-pci) |
| `competitors` | falcond or auto-cpufreq runs: they switch what GameCore switches | [falcond](https://github.com/PikaOS-Linux/falcond), [auto-cpufreq](https://github.com/AdnanHodzic/auto-cpufreq) |
| `background-load` | a btrfs balance is running right now | [btrfs documentation](https://btrfs.readthedocs.io/en/latest/Balance.html) |

A tip is a *hint* (something can be improved), *fine*, or *not applicable* (the machine lacks
what it is about); only hints are shown in full. What decides whether one of GameCore's own
settings works stays in [`gamecore hardware`](#what-fits-your-cpu); Feral GameMode has its own
advice in [GameMode](#gamemode). `gamecore status` and the overview only say how many hints
there are.

`gamecore advice hide ID` (or "Hide this hint" in the window) stops showing a hint; it is
still checked. The hidden ids are kept per user in `~/.config/gamecore/advice.toml`
(`$XDG_CONFIG_HOME` if set); `gamecore advice --all` shows them too, `gamecore advice unhide
ID` brings one back. `--json` prints everything, hidden tips marked.

## How games are recognised

- **Steam:** every game Steam starts, native or Proton, runs below a process
  `reaper SteamLaunch AppId=<id>`. GameCore reads the AppId from it, so every Steam game is
  recognised without being listed, and one entry covers a game no matter how many programs it
  consists of. The title in the log comes from Steam's app manifest.
- **Everything else** (Battle.net through Faugus/umu, Lutris, Heroic, native games): by program
  name, and only if the configuration knows the name – it has a game profile, or a regex
  profile matches it. For Wine programs the name is that of the `.exe`. The name is always
  that of the program itself: an `.exe` that is merely mentioned in the arguments of a
  wrapper, a file manager or a shell does not count, except for Wine's own loaders (`wine`,
  `wine64`, `wine-preloader`, `wine64-preloader`, `wineloader`), which run the program named
  in their arguments. `gamecore scan` shows what is running right now, which names to use and
  which rule decided.

Launchers such as `Battle.net.exe` are therefore not games unless the configuration makes them
games. For Wine and Proton games outside Steam there is a ready-made set of regex profiles, see
[Wine and Proton games outside Steam](#wine-and-proton-games-outside-steam).

## Configuration

`/etc/gamecore/config.toml`; see [`config.example.toml`](config.example.toml) for every key.

```toml
version = 1               # format of this file; optional, 1 if missing

[default]                 # general profile: for every recognised game
x3d_mode = "cache"
disable_split_lock = true
power_profile = "performance"

[[regex]]                 # regex profile: for every program the pattern matches
name = "blizzard"
pattern = '^(wow|heroesofthestorm_x64|diablo iv)\.exe$'
x3d_mode = "frequency"

[games.427520]            # game profile: Steam AppId
name = "Factorio"
x3d_mode = "frequency"

[games."wow.exe"]         # game profile: program name
name = "World of Warcraft"
power_profile = "balanced"
```

### Three kinds of profile, one rule

A game profile beats a regex profile, and a regex profile beats the general profile:
**game > regex > general**. The profiles are laid over each other field by field in that
order, and a profile only overrides the settings it sets itself. Whatever no profile sets keeps
GameCore's built-in value (cache mode, split-lock mitigation off, performance profile, the
sched_ext scheduler left alone, no commands).

In the example, `wow.exe` gets `power_profile = "balanced"` from its game profile,
`x3d_mode = "frequency"` from the regex profile and `disable_split_lock = true` from
`[default]`.

With several games at once the settings are combined: the cache mode wins over the frequency
mode, a switch is on as soon as one game wants it, and of the power profiles the strongest
wins (`performance` over `balanced` over `power-saver`; a game with `"keep"` asks for nothing).
The sched_ext scheduler is the one of the game that started first; see below.
Everything returns to its previous value when the last game that wanted it has ended.

`performance = true` and `performance = false` are the older spelling of
`power_profile = "performance"` and `power_profile = "keep"`. Existing files keep working;
GameCore itself only writes `power_profile`. A profile with both keys is an error.

### The sched_ext scheduler

```toml
[games."cyberpunk2077.exe"]
scx_scheduler = "scx_lavd"   # a name scx_loader lists, "none" or "keep"
scx_mode = "gaming"          # auto, gaming, powersave, lowlatency or server; auto if missing

[games."factorio.exe"]
scx_scheduler = "none"       # no sched_ext scheduler while it runs: the kernel's own
```

GameCore does not run the scheduler itself: scx_loader does, and GameCore asks it on the
system bus to switch (`SwitchScheduler`) and, at the end, to switch back or to stop
(`StopScheduler`). What ran before the game comes back as it was – the same scheduler in the
same mode, or with the arguments it had been started with, or none. A scheduler switched by
hand while the game runs (`scxctl switch …`) stays.

`scx_scheduler` and `scx_mode` are inherited apart: a game profile can change only the mode of
the scheduler `[default]` names. A mode only matters together with a scheduler by name.

Of several games that run at once, the one that started first keeps its scheduler.
Switching the scheduler holds every running game up for a moment, so a later game that wants
another one waits until the first has ended; `gamecore status`, the window and the log say
which game waits for what.

### Regex profiles

One `[[regex]]` table per profile; the order of the tables in the file matters (see
`priority`).

| Key | Meaning | Default |
|---|---|---|
| `name` | Name of the profile, shown in the log and in `gamecore status`. Every profile needs its own. | required |
| `pattern` | Regular expression | required |
| `target` | What the pattern is matched against: `"name"`, the program name, or `"cmdline"`, the whole command line | `"name"` |
| `priority` | If several regex profiles match a program, the highest priority wins; on a tie the profile that comes first in the file | `0` |
| `ignore` | `true`: programs this profile wins for are not games | `false` |
| `x3d_mode`, `disable_split_lock`, `power_profile`, `scx_scheduler`, `scx_mode`, `start`, `stop` | The settings, as in `[default]` | inherited |

- **Only one regex profile applies to a program** – the winner. Regex profiles are not laid
  over each other.
- **The program name** is the same lower-case name a game profile is keyed by (`wow.exe`,
  `factorio`). **The command line** is all arguments joined by single spaces, in their
  original spelling, e.g. `C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe -launcherlogin`.
- **Syntax:** that of the Rust [`regex`](https://docs.rs/regex/latest/regex/#syntax) crate.
  It always matches in time linear in the text, so no pattern can stall the daemon; in
  exchange there is no look-around and no back-reference. A pattern matches anywhere in the
  text – anchor it with `^` and `$`. Upper and lower case do not differ unless the pattern
  starts with `(?-i)`. `(?x)` allows a pattern over several lines with white space in it.
- **A game found through a regex profile is keyed by its program name.** Two programs that
  match the same pattern are two games. A game profile for that name (`[games."wow.exe"]`)
  lies on top of the regex profile.
- **`ignore`:** a game profile has the last word. `[games."agent.exe"]` makes `agent.exe` a
  game again although a regex profile ignores it; `ignore = true` in the game profile takes a
  program out although a regex profile makes it a game.
- **Steam games** are still found through Steam and keyed by AppId. Regex profiles are
  matched against the process that identifies the game, Steam's `reaper`: a name pattern sees
  `reaper`, a command line pattern the whole launch line, which contains the path of the
  game. The profile of the AppId lies on top.
- **Programs are judged one by one.** If a game consists of several processes with the same
  name, the first one that counts as a game decides which regex profile applies.

A pattern that is invalid or would compile to more than 1 MiB is an error that names the
profile and shows the pattern.

### Why a game has its profile

The log line of a starting game, `gamecore status` and `gamecore scan` name the profiles that
apply, weakest first:

```
game started: World of Warcraft (wow.exe) (pid 4711): x3d_mode=frequency, split-lock mitigation off; profile: [default] < regex "blizzard" < game "wow.exe"
```

`gamecore status` adds for every setting the profile that decided it (`built-in` if none
did); `gamecore status --json` has the same as `why.layers` and `why.fields`.

### Errors and versions

An unknown key or value is an error (`gamecore check FILE`), not silently ignored.

`version` names the format of the file. A file written for a newer GameCore than the one
reading it is refused with a message that says so; a file in an older format is migrated in
memory when it is loaded. Version 1 is the only format so far.

## Free settings

Some values are worth changing while a game runs and have no setting of their own in GameCore
– transparent huge pages, `vm.compaction_proactiveness`, the I/O scheduler of a disk. A profile
can name them directly: files below `/sys` in a table `sysfs`, sysctls in a table `sysctl`,
each with the value it is to have while the game runs.

```toml
[default.sysfs]
"/sys/kernel/mm/transparent_hugepage/enabled" = "madvise"

[default.sysctl]
"vm.compaction_proactiveness" = 0

[[regex]]
name = "wine"
pattern = '\.exe$'
sysctl = { "vm.max_map_count" = 2147483642 }

[games.427520.sysctl]
"vm.compaction_proactiveness" = "keep"   # Factorio: leave it as it is
```

On NixOS the same goes into `services.gamecore.settings`:

```nix
services.gamecore.settings.default = {
  sysfs."/sys/kernel/mm/transparent_hugepage/enabled" = "madvise";
  sysctl."vm.compaction_proactiveness" = 0;
};
```

- **The rules of the built-in settings apply.** Every entry is a field of its own, laid over
  the others key by key: game > regex > general. `"keep"` leaves an inherited value alone for
  that profile. A value goes back to what it was before when the last game that wanted it
  ends, unless someone else changed it meanwhile. GameCore remembers what it changed
  (`/run/gamecore/restore.json`), so a restart of the service, a crash or `kill -9` puts the
  value back as well – also when the configuration no longer names the setting by then.
  A reload writes only what changed.
- **Several games at once:** the game that started first decides a free setting; when it
  ends, the next oldest one does. A game with `"keep"` asks for nothing. The order is kept
  across a restart of the service.
- **Names.** A sysfs file by its absolute path below `/sys`, written plainly (no `.`, `..` or
  `//`). Symbolic links, of which sysfs has many, are followed only while they stay below
  `/sys`; a sysctl only while it stays below `/proc/sys`. A sysctl by its name as `sysctl`
  writes it, with dots; in a part, `/` stands for a dot of the file name
  (`net.ipv4.conf.eth0/100.forwarding` for the interface `eth0.100`). The files of the
  built-in settings are refused – use `x3d_mode`, `power_profile` and `disable_split_lock`.
- **Values** are text or a whole number and are written as given; runs of white space count as
  one space when values are compared. A file that offers a choice and marks the one in use,
  such as `always [madvise] never`, has the marked word as its value and takes only its
  words: any other is passed over with a remark, as a power profile the machine lacks.
- **Not available here:** a file that does not exist, cannot be written at all or is read-only
  for the service, and a sysctl that belongs to one of the service's own namespaces (`net.*`,
  `kernel.hostname`, `kernel.domainname`, see
  [What the service is allowed to do](#what-the-service-is-allowed-to-do)). Nothing is
  written then; `gamecore status` and the window say why. `gamecore check` lists the free
  settings of a configuration and notes those that do not fit the machine. `force_settings`
  does not apply to free settings: GameCore's detection does not judge them, so there is
  nothing to force.
- **New ones only in the declarative file; elsewhere a choice.** Which files and sysctls there
  are, and which values they can get, only `/etc/gamecore/config.toml` (on NixOS
  `services.gamecore.settings`) decides. A profile made in the window, through the socket
  (`profiles.set`, `profiles.import`) or kept in the daemon's own file may choose for each free
  setting of the declarative file: inherit it, `"keep"`, or one of the values the declarative
  file gives that very setting somewhere – in `[default]`, a regex or a game profile. A setting
  it does not name, or another value, is refused; whoever may change profiles there could
  otherwise have the daemon write any file below `/sys` and `/proc/sys` as root, or any value
  into one. A profile in the daemon's own file that holds something else – written by hand, or
  from before the declarative file changed – has those free settings taken out when it is
  loaded, with a warning in the log. As for every other field, a profile made in the window
  replaces the declarative one of the same name as a whole; the window starts from the
  declarative values. `profiles.export` writes free settings, so an export goes back in where
  the same values are offered.
- **What it is for.** For transparent huge pages (`enabled`, `defrag`),
  `vm.compaction_proactiveness`, `vm.swappiness` and `vm.max_map_count` GameCore says in one
  sentence what the setting does, with its source; every sysctl links to its section of the
  kernel documentation on docs.kernel.org. A top-level table `[descriptions]` adds words of
  your own, which the window shows first:

  ```toml
  [descriptions]
  "vm.compaction_proactiveness" = "Off while playing, so that background compaction does not stall a game."

  [default.sysctl]
  "vm.compaction_proactiveness" = 0
  ```
- **No safety net.** GameCore does not know what a free setting does. Try a value by hand
  first (`echo madvise | sudo tee /sys/kernel/mm/transparent_hugepage/enabled`); a wrong one
  stays in effect until the last game that wants it ends.

## Wine and Proton games outside Steam

Games started by Battle.net, Lutris, Heroic, Bottles or Faugus/umu run under Wine without
Steam knowing about them. GameCore has no special case for them; a set of regex profiles does
the job, and `gamecore template wine` prints it, ready to be added to the configuration:

```
gamecore template wine >> /etc/gamecore/config.toml
```

Under Wine a Windows program runs under the name of its `.exe`. The template makes use of
that with five profiles:

| Profile | Priority | What it does |
|---|---|---|
| `wine-steam` | 100, ignore | Windows programs that run from a Steam library (`…\steamapps\common\…`). Steam games are recognised by AppId; without this profile their `.exe` would count a second time, as a game of its own. |
| `wine-system` | 100, ignore | Every program Wine and Proton install (`explorer.exe`, `services.exe`, `winedevice.exe`, `svchost.exe`, `rpcss.exe`, `plugplay.exe`, `lsass.exe`, `conhost.exe`, `tabtip.exe`, `xalia.exe` …), what Steam runs inside a prefix, anti-cheat services and embedded browsers that come with games, and crash reporters, installers, uninstallers and redistributables of any name |
| `wine-launchers` | 100, ignore | Launchers and stores with their helpers: Battle.net and its `Agent.exe`, Ubisoft Connect, EA app and Origin, Epic, GOG Galaxy, Amazon Games, Rockstar, Riot, Wargaming, Arc, VK Play, Steam for Windows and Proton's `steam.exe`, and the launchers of single games (Star Citizen, Final Fantasy XIV, Cyberpunk 2077 …) |
| `wine-launcher-dirs` | 100, ignore | Launchers whose name says too little and that are told by their folder instead: `Launcher.exe` in `Rockstar Games\Launcher` |
| `wine-games` | 0 | Every other `.exe` is a game and gets `[default]` |

The exceptions have a higher priority than the catch-all, so they win wherever both match;
the gap between 0 and 100 is room for profiles of your own. The lists are anchored: a game
called `SteamWorldDig.exe` is not taken for `steam.exe`, and a game that calls its own program
`Launcher.exe` is not taken for the Rockstar launcher.

Two names are on the list although a game uses them too: `start.exe` and `control.exe` are
programs of Wine, and they are the starters of Dragon Ball Xenoverse 2 and of Control. The
games themselves run under other names (`DBXV2.exe`, `Control_DX12.exe`) and count. If you
need one of the two as a game, say so with an empty game profile, as shown below.

### Where the lists come from, and what to do when a launcher is missing

The names come from two places: from what is installed on a real machine (Proton, GE-Proton,
Steam's helpers, a Battle.net installation), and from the lists other projects keep of Windows
programs that are no games. Only program names were taken from those projects, no text:

| Project | Where | Licence | What it lists |
|---|---|---|---|
| [MangoHud](https://github.com/flightlessmango/MangoHud) | `src/blacklist.cpp` | MIT | launchers and helpers the overlay stays out of |
| [falcond-profiles](https://github.com/PikaOS-Linux/falcond-profiles) | `usr/share/falcond/system.conf` | MIT | Wine system processes, crash reporters, a few launchers |
| [Faugus Launcher](https://github.com/Faugus/faugus-launcher) | `faugus/launcher.py` | MIT | no list of non-games, but the programs of the eight launchers it installs |
| [Lutris](https://github.com/lutris/lutris) | `lutris/util/process_watcher.py`, `lutris/runners/wine.py` | GPL-3.0 | Wine system processes |
| [Heroic](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher) | `src/backend/storeManagers/itchio/games.ts` | GPL-3.0 | name patterns of crash reporters and installers |
| [CachyOS ananicy-rules](https://github.com/CachyOS/ananicy-rules) | `00-default/Games/launchers.rules`, `wine.rules` | GPL-3.0 | launchers with their helpers, Wine system processes |

No such list is ever complete. After adding the template, start your launcher and look at
`gamecore scan`: it lists every Windows program that is running, whether it counts as a
game, and the profile that decided. A launcher or helper that shows up as a game is missing
from the lists.

- **Take it out yourself, right away:** a game profile with `ignore = true`, see the first
  point below. Nothing else is needed, and it survives every update of the template.
- **Report it, so that the template learns it:** send the names `gamecore scan` showed for
  the launcher and its helpers, and the folder they run from. Or add them yourself in
  `src/templates/wine.toml`: each name goes into the section of its launcher, in alphabetical
  order, in lower case, without `.exe`, a space written as `\ ` and a dot as `\.`. `cargo test`
  then reports a name that is listed twice, out of order or already covered, and every
  pattern that is not a plain name. Plain names only: a wildcard can hit a game, so a new one
  must be entered in the test's list of families, with the reason for it.

Then adjust what is particular to your machine:

- **A launcher or helper is taken for a game:** give it a game profile that says so.

  ```toml
  [games."foolauncher.exe"]
  ignore = true
  ```

  For a whole family, add a regex profile of your own instead of editing the template:

  ```toml
  [[regex]]
  name = "my-launchers"
  pattern = '^(foolauncher|fooupdater|foo crash reporter)\.exe$'
  priority = 100
  ignore = true
  ```

- **One game should be tuned differently:** give it a game profile with the settings that
  differ. Everything else still comes from `[default]`.

  ```toml
  [games."wow.exe"]
  name = "World of Warcraft"
  x3d_mode = "frequency"
  ```

- **A group of games should be tuned differently:** a regex profile with a priority between
  1 and 99 – above the catch-all, below the exceptions.

  ```toml
  [[regex]]
  name = "blizzard"
  target = "cmdline"
  pattern = '\\(World of Warcraft|Heroes of the Storm)\\'
  priority = 50
  power_profile = "keep"
  ```

- **Something the template ignores is a game for you:** an empty game profile is enough.

  ```toml
  [games."agent.exe"]
  ```

### A program that Steam starts from outside a Steam library

One case the template cannot settle by itself: a non-Steam shortcut that runs through Proton –
Battle.net added to Steam, for example, or a game you installed by hand and put into your
Steam library as a shortcut.

Steam starts such a shortcut like any of its games, so GameCore sees a Steam game with an
AppId (a number Steam made up for the shortcut). The Windows programs, however, do not run
from a Steam library, so `wine-steam` does not take them out, and `wine-games` makes each of
them a game too. One evening of World of Warcraft then counts as two games: the shortcut and
`wow.exe`. The settings do not suffer from that, they are combined anyway. But each of the two
gets its start and stop command, and the shortcut already counts while only the launcher is
open.

GameCore deliberately has no built-in rule for this case. `gamecore scan` shows both entries
while the game runs; decide which one should count and take the other one out with a game
profile. Usually the Windows program is the better choice, because it runs exactly as long as
the game does, not as long as the launcher:

```toml
[games.3053792318]        # the AppId `gamecore scan` shows for the shortcut
ignore = true
```

The other way round works as well, for instance when the shortcut starts the game directly:
keep the Steam entry and take out the program with `ignore = true` in `[games."wow.exe"]`.
The settings for the game then belong into the profile of the AppId.

## Profiles made while the daemon runs

`/etc/gamecore/config.toml` is declarative: an administrator or the NixOS module writes it, the
daemon only reads it. Next to it the daemon keeps a file of its own,
`/var/lib/gamecore/profiles.toml`, for the profiles made in the UI or with `gamecore call`. It
holds profiles only – `[default]`, `[[regex]]`, `[games.<key>]` in the same format – and the
daemon is the only one that writes it.

- **An entry there replaces the declarative entry of the same name as a whole**, not field by
  field: the regex profile `wine-games` of the daemon's file stands in for the declarative
  `wine-games`, a `[games."wow.exe"]` for the declarative one, a `[default]` for the
  declarative `[default]`. Delete it and the declarative entry applies again.
- A declarative entry cannot be deleted from there, only overridden – a game or a regex
  profile for instance by an entry with `ignore = true`.
- Regex profiles of both files are tried in one order: highest `priority` first; on a tie
  the daemon's file before the declarative one; within a file its order.
- `force_settings`, `poll_interval`, `grace`, `min_uid`, `detect_steam` and `descriptions` are
  declarative only. [Free settings](#free-settings) are a choice here: among the settings and
  values the declarative file names.
- A change takes effect at once, as a reload does: a running game continues under its new
  profile, only the settings that differ are written, no start or stop command runs for it.
- Should the daemon's file ever be unreadable (edited by hand, say), the daemon says so, leaves
  it alone and runs on the declarative file; `gamecore call profiles.list` shows the reason.

### The socket

The daemon listens on `/run/gamecore/gamecore.sock` (JSON-RPC 2.0, one message per line);
[`docs/protocol.md`](docs/protocol.md) describes every method. **Everyone may read** – status,
hardware, profiles of both files and where each comes from, the effective profile of a game,
the running processes, a pattern tried against them, events. **Changing profiles is for root
and members of the group `wheel`** – or of the group the configuration names instead
(`write_group = "sudo"`, as the Debian package sets it) –, because a profile carries start and
stop commands that run as whoever plays; the kernel tells the daemon who is asking. Someone who may not change
anything also sees only their own processes in the process list.

`gamecore call METHOD [PARAMS]` calls any method by hand:

```
gamecore call profiles.list
gamecore call profiles.effective '{"key":"wow.exe"}'
gamecore call regex.test '{"pattern":"^wow","target":"name"}'
gamecore call profiles.set '{"profile":{"kind":"game","key":"wow.exe","x3d_mode":"frequency"}}'
gamecore call profiles.delete '{"profile":{"kind":"game","key":"wow.exe"}}'
gamecore call profiles.export '{"source":"effective"}' | jq -r .text > profiles.toml
gamecore call --follow subscribe          # one line per event, until interrupted
```

It exits with 1 on an error and with 2 when no daemon is running. The other commands do not
need the daemon: `scan` and `check` read the files themselves (`scan` both of them).

No slow, silent or hostile client can hold up the daemon: it serves the socket between two
scans without ever waiting for a client, and line length, time per line, connections (64 in
total, 16 per user), unread answers and the time spent on requests are all limited.

## Commands

```
gamecore run [--config FILE] [--dry-run] [--verbose] [--socket PATH]
                                           the daemon; --dry-run only reports, needs no root
gamecore status [--json]                   games and settings of the running daemon, and why
gamecore scan [--config FILE] [--all]      games and Windows programs running right now, and why
gamecore check [--no-hardware] [FILE]      validate a configuration; notes on what does not fit this CPU
gamecore template [NAME]                   print a ready-made part of a configuration (wine)
gamecore hardware [--json] [--config FILE] [--root DIR]
                                           the CPU, which settings fit it, which are forced
gamecore advice [--json] [--all] [--root DIR]
                                           what else could be set up for games here
gamecore advice hide|unhide ID             do not show a tip, or show it again
gamecore call [--socket PATH] [--follow] METHOD [PARAMS]
                                           ask the running daemon through its socket
```

`gamecore run --socket PATH` listens there instead of in `/run/gamecore` – also in a dry run
without root, which is how to try the socket or develop against it without touching the
system: `STATE_DIRECTORY=/tmp/gc gamecore run --dry-run --socket /tmp/gc/gamecore.sock`. Whoever
runs such a daemon may change its profiles.

`gamecore scan --all` adds every program of a regular user (uid `min_uid` and above) under the
name a game profile would use for it – the way to find the key for a native game Steam does not
start. It shows names only, never a command line.

`gamecore check` also lists the regex profiles in the order they are tried.

The daemon logs each start, end and changed setting, e.g.

```
game started: Transport Fever 3 (Steam 3493540) (pid 76545): x3d_mode=cache, split-lock mitigation off (no effect here, not written), performance profile; profile: [default]
x3d_mode: frequency -> cache
power_profile: balanced -> performance
game ended: Transport Fever 3 (Steam 3493540)
x3d_mode: cache -> frequency (restored)
```

A setting that is not written on the machine – it does nothing there (see
[What fits your CPU](#what-fits-your-cpu)), the machine lacks it, or it refuses the value – is
marked as such in the game's line in the log and in `gamecore status`, with why, as the window
does: `(no effect here, not written)`, `(not available here, not written)`, `(not set here:
…)`.

`gamecore status` reads the current value of each setting itself, at the moment it is called.
The daemon's part, `/run/gamecore/status.json`, only holds what the daemon knows – the games, the
value it set and the value it will restore – so the answer stays true when something else changes
a setting meanwhile (say, you pick another power profile on the desktop), and the daemon has
nothing to poll for it:

```
Settings:
  power_profile          power-saver    (GameCore set performance; something else changed it since)
  split_lock_mitigate    0              (will return to 1)
  x3d_mode               cache          (will return to frequency)
```

A game that asks for a power profile the machine does not offer is looked after as usual; only
that setting is passed over, and the status says so:

```
  power_profile          balanced       (a game wants performance, which is not set: power-profiles-daemon offers only power-saver, balanced on this machine)
```

`SIGHUP` (`systemctl reload gamecore`) reloads the configuration. A game that is running at that moment simply continues
under its new profile: only the settings that differ are written, and no start or stop command
runs again. A program the new configuration no longer counts as a game (taken off the list or
`ignore = true`) is left alone from then on, without its stop command. A running program that
only the new configuration counts as a game is treated as newly started: its start command
runs. If the new configuration changes the start or stop command of a game that is running,
the new start command is not made up for; when the game ends, the stop command in force then
runs.

On `SIGTERM` all settings are restored; should the daemon
ever die without doing so, the next start restores them from `/run/gamecore/restore.json`.

### Restarting or stopping the service while a game runs

The game keeps running, so nothing happens to it: when the daemon exits, the settings go back and
no stop command runs. The daemon that starts next finds the games it was looking after in
`/run/gamecore/games.json`, takes them over without running their start command again and
applies their profiles – from the configuration it was started with, so a restart with a changed
configuration behaves like a reload. A game that ended while no daemon was running gets its stop
command then, once the grace period has passed; a process is recognised again by its pid and
start time, so another program that was given the same pid meanwhile is not mistaken for the
game. A game that ended and was started again while no daemon was running counts as two runs:
the stop command of the first runs, with the session saved for it, and then the start command
of the second. `games.json` holds the session variables of the game (display, D-Bus address and
the like) and is readable by root only.

Stopping the service and starting it later is the same thing with a longer pause: the game is
taken over without its start command, however long the daemon was away. For that the runtime
directory has to stay when the service stops (`RuntimeDirectoryPreserve=yes`, set by the NixOS
module). After a clean stop only `games.json` is left in it, and only while a game was running;
the status and the remembered values are gone, so nothing in there claims a daemon is at work.
A reboot empties `/run`, so nothing is carried over from one boot to the next. That is also the
limit of the pairing: the stop command owed to a game that ended while the service was stopped
runs when the service starts again, however much later that is, and never if the machine was
rebooted in between.

### Where start and stop commands run

As a system service GameCore hands each command to systemd (`systemd-run`), which runs it as a transient unit of its own under the user who plays, with the session
variables of the game. The command is therefore not part of `gamecore.service`: a long-running
command survives a restart of the daemon, and its output is in the journal under
"GameCore start command: …". The command text reaches the shell exactly as configured; on the
way it is the variable `GAMECORE_COMMAND` of that unit, so systemd does not touch `$VAR` or `$$`
in it. Without systemd, or when the daemon does not run as root, the
command is a plain child process of the daemon instead.

The command's `PATH` is the one of the game, that is the one of the player's session. Only
when the game has none it is `/usr/local/bin:/usr/bin:/bin`, with `/run/current-system/sw/bin`
in front on a machine that has that directory (NixOS).

## GameMode

[Feral GameMode](https://github.com/FeralInteractive/gamemode) changes some of the settings
GameCore changes – the CPU governor and `kernel.split_lock_mitigate` – for as long as a game is
registered with it, and puts back what it found. Two tools doing that at the same time take each
other's values for the original ones, and in the end a setting stays wrong. So GameCore steps
aside:

**While GameMode is in use, GameCore changes no setting** – for no game, also not for one that
was started without GameMode. It still recognises games, shows them in `gamecore status` and
runs their start and stop commands.

"In use" means: at least one game is registered with the GameMode daemon (`gamemoded`) of a
regular user (uid ≥ `min_uid`). The daemon process alone does not count: GameMode starts it on
the first request (D-Bus activation), and from then on it keeps running until it is stopped or
the session ends, with or without a game. (Measured with GameMode 1.8.2; its main loop in
`daemon/gamemode-dbus.c` has no exit.)

GameCore sees `gamemoded` in the scan of the processes it does anyway, and asks it for the
number of registered games (`ClientCount`) on that user's session bus, `/run/user/<uid>/bus`:

```
busctl --user --auto-start=no call com.feralinteractive.GameMode /com/feralinteractive/GameMode \
    org.freedesktop.DBus.Properties Get ss com.feralinteractive.GameMode ClientCount
```

It asks only while the answer matters – a running game has a setting to change, or GameMode was
in use at the last scan – so nothing is asked while nobody plays. It never asks when there is no
`gamemoded`, and it asks in a way that does not start one.

A session bus lets in its own user and nobody else, root included (tried with dbus-broker and
dbus-daemon). As a system service under systemd GameCore therefore hands that one `busctl` call
to systemd, which runs it as the user (`systemd-run --uid`) – the way start and stop commands
run. The service needs no right to change user for it, and nothing shows in the journal
(`LogLevelMax=warning`). Without systemd, the call switches to the user itself. One question
takes about 1 ms when asked directly and about 40 ms through systemd (measured in a VM); the
system test `nix/tests/gamemode.nix` plays it through against a real GameMode.
**A `gamemoded` that cannot be asked counts as GameMode in use**, and the warning says so.

| What happens | What GameCore does |
|---|---|
| A game registers with GameMode while GameCore has settings applied | puts its own values back and remembers nothing; a value GameMode (or anyone) has changed meanwhile is left as it is |
| The last game leaves GameMode (or `gamemoded` is stopped) while games are running | applies their profiles again; the values it finds then are the ones it returns to |
| GameMode is already in use when the daemon starts | changes nothing, takes over running games without applying their profiles |
| `gamemoded` is running, no game registered | nothing special: GameCore does its work |

Coming into use is one warning in the journal, followed by what you can do; it is not repeated
on every scan. For as long as it lasts, `gamecore status` says it first, and `status.json`
(`gamecore status --json`) carries it under `gamemode`: users, pids, the number of registered
games (`clients`, `null` when GameMode could not be asked), since when, the meaning and the
steps. `"gamemode": null` means GameMode is not in use.

```
warning: GameMode is in use: 1 game is registered with gamemoded of alice (pid 4711). GameCore changes no setting while a game is registered with GameMode - for no game, also not for one started without GameMode. Start and stop commands still run. What GameCore has set goes back now. What you can do:
x3d_mode: cache -> frequency (restored)
…
GameMode is no longer in use: GameCore applies the profiles of the running games again
```

### What you can do

Keep GameMode: nothing to do, it looks after its games. GameCore's own settings, the X3D mode
for one, apply again as soon as no game is registered with GameMode.

Or let GameCore do it: start your games without GameMode.

- **Steam:** remove `gamemoderun` from the game's launch options (`gamemoderun %command%`).
- **Lutris:** switch off "Enable Feral GameMode" (system options, section CPU). It is on by
  default where GameMode is installed.
- **Heroic:** switch off "Use GameMode". **Bottles:** switch off "Feral GameMode" (settings of
  the bottle, Performance).
- **Your own scripts and shortcuts:** remove `gamemoderun`, and `libgamemodeauto` from
  `LD_PRELOAD` (`gamemoderun` is nothing but that preload).
- **Games with built-in GameMode support** ask for GameMode by themselves; GameMode's README
  lists the known ones.
- Where GameCore cannot ask GameMode (the warning says "may be in use"), a running `gamemoded`
  counts as in use. Stop it as the user it runs for: `systemctl --user stop gamemoded.service`.
  Any request to GameMode starts it again, `gamemoded -s` included.

Where this comes from: GameMode's
[README](https://github.com/FeralInteractive/gamemode/blob/master/README.md) (launch option,
`gamemoderun`, integrated games), its `gamemoderun` script and its D-Bus interface
(`daemon/gamemode-dbus.c`: `ClientCount`); Lutris
[`sysoptions.py`](https://github.com/lutris/lutris/blob/master/lutris/sysoptions.py); Heroic
[`translation.json`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/public/locales/en/translation.json);
Bottles
[`details-preferences.blp`](https://github.com/bottlesdevs/Bottles/blob/main/bottles/frontend/ui/details-preferences.blp).

### When GameMode takes GameCore's values for the original ones

GameCore notices GameMode with its next scan, up to one `poll_interval` after a game has
registered. When that happens while GameCore has settings applied, GameMode has by then taken
GameCore's values for the original ones, and writes them back when its last game leaves:
`kernel.split_lock_mitigate` would be left at `0`, and without power-profiles-daemon the CPU
governor at `performance`.

GameCore therefore remembers what it had found and what it had written when it stepped aside.
Once GameMode is out of use, a setting that shows GameCore's old value again was written back
by GameMode; GameCore then returns to the value it had found – at once, or after the game that
still wants the setting. It looks for such a write for 10 seconds after GameMode reported no
game, because GameMode may write a moment later; after that the same value counts as somebody's
choice. The log says so:

```
split_lock_mitigate: is '0' again, the value GameCore had set before it stepped aside; the value from before that is '1'
split_lock_mitigate: 0 -> 1 (restored)
```

(GameMode's source: `game_mode_disable_splitlock` and `game_mode_set_governor`. The system test
`nix/tests/gamemode.nix` plays it through for `split_lock_mitigate`; the governor part is read
from the source only.)

### Known limits

- What GameCore remembers for this is kept in memory only. If the service is restarted while
  GameMode is in use, a value GameMode writes back later stays.
- While GameMode is in use, a setting both would change is at the value from before GameCore,
  not at the value both want: GameMode found it set already and wrote nothing, then GameCore
  put its own change back.
- A session bus that is not at `/run/user/<uid>/bus` (a session without systemd) cannot be
  asked; `gamemoded` then counts as in use for as long as it runs.

## The service and systemd

GameCore is a `Type=notify` service. It tells systemd

- that it is **ready** (`READY=1`) once the configuration is loaded, the games of a previous run
  are taken over and the first scan has brought the settings to what the running games ask for.
  `systemctl start gamecore` returns at that point, not earlier;
- that it is **reloading** (`RELOADING=1`, then `READY=1` again) while it loads a new
  configuration and applies it, so `systemctl status` shows the reload;
- that it is **stopping** (`STOPPING=1`) before it puts the settings back;
- that it is **alive** (`WATCHDOG=1`), twice within the interval `WatchdogSec=` sets. A daemon
  that hangs is killed after that interval and started again (`Restart=on-failure`); the new one
  restores the settings from `restore.json` and takes the running games over, without their
  start commands. The messages come from the loop that waits for the next scan, so they do not
  depend on `poll_interval`. The interval is two minutes because one scan may legitimately wait
  that long for the bus when power-profiles-daemon does not answer.

It speaks the protocol itself (a datagram to the socket in `$NOTIFY_SOCKET`, path or abstract)
and needs no library for it. Started by hand or under another service manager the variable is
missing, and nothing is sent.

The unit uses `Type=notify` with `ExecReload=kill -HUP $MAINPID`. `Type=notify-reload` would let
systemd send the signal itself and wait until the reload is done, but only exists since
systemd 253; the daemon sends what that type expects (`MONOTONIC_USEC=` included), so a unit for
a recent systemd may use it and drop `ExecReload=`.

The unit sets `KillMode=mixed`: when the service is stopped, `SIGTERM` goes to the daemon
alone and not to every process of the unit. The daemon puts the settings back on its way out
and starts `busctl` for the power profile and the sched_ext scheduler; with the default
(`control-group`) that child can be hit by the same `SIGTERM`, and the setting then stays where
the game had it.

The unit does **not** order itself after `power-profiles-daemon.service`: that unit is ordered
after `multi-user.target`, which GameCore is part of, so the two orders together would be a
cycle. GameCore does not need it early either. Whether the power profile goes through
power-profiles-daemon or the CPU governor is decided when a game starts to want it and holds
until none does; without a game the question is not asked, so idling costs no bus call.

### Logging

Three levels, all to the journal:

| Level | What | Example |
|---|---|---|
| info | what the daemon did | `game started: …`, `x3d_mode: frequency -> cache` |
| warning | what it could not do, with the reason | `power_profile: cannot set 'performance': power-profiles-daemon: … Access denied` |
| debug | why it did something; off unless asked for | `a game wants this setting: power-profiles-daemon is not there, using the CPU governor` |

Debug is switched on with `gamecore run --verbose` (NixOS: `services.gamecore.verbose = true`).
Normal operation logs a handful of lines per game and nothing while idle; a warning that would
repeat with every scan is logged once. `journalctl -u gamecore -p warning` shows only the
warnings: every line of a message carries its level.

### What the service is allowed to do

The daemon runs as root, because it reads the environment of the players' game processes and
Steam's app manifest in their homes and writes root-owned files in `/sys` and `/proc/sys`.
Everything else root could do is taken away. `systemd-analyze security gamecore` rates the unit
1.6 (OK); with only `NoNewPrivileges=` and `ProtectSystem=full` it was 9.1 (UNSAFE). What is
left of the rating is the list under "not set" below.

| Option | Value | Why |
|---|---|---|
| `CapabilityBoundingSet=` | `CAP_DAC_READ_SEARCH CAP_SYS_PTRACE` | reading files regardless of owner (manifest in a `0700` home, `/proc/<pid>/environ` is `0400`) and reading another user's process environment. Writing sysfs and sysctl needs none: the files belong to root and their kernel handlers check no capability |
| `NoNewPrivileges=` | `true` | nothing the daemon starts gains privileges |
| `ProtectSystem=` | `strict` | everything read-only except `/run/gamecore` (`RuntimeDirectory=`), `/var/lib/gamecore` (`StateDirectory=`, the daemon's own profiles), `/sys`, `/proc`, `/dev` |
| `ProtectHome=` | `read-only` | the manifest is only read |
| `PrivateTmp=`, `PrivateDevices=` | `true` | the daemon uses neither `/tmp` nor a device besides `/dev/null` |
| `ProtectControlGroups=`, `ProtectKernelModules=`, `ProtectKernelLogs=`, `ProtectClock=`, `ProtectHostname=` | `true` | none of it is the daemon's business |
| `PrivateNetwork=`, `IPAddressDeny=any`, `RestrictAddressFamilies=AF_UNIX` | | no network. Unix sockets remain: the system bus (`busctl`, for power-profiles-daemon and scx_loader), systemd (`systemd-run`, readiness), user lookups, and the daemon's own socket in `/run/gamecore` |
| `SystemCallFilter=` | `@system-service` without `@privileged @resources @debug process_vm_readv process_vm_writev` | an ordinary service's calls, minus privileged ones, minus resource control, minus attaching to other processes (see below). A refused call fails with `EPERM` (`SystemCallErrorNumber=`) |
| `SystemCallArchitectures=` | `native` | |
| `RestrictNamespaces=`, `RestrictRealtime=`, `RestrictSUIDSGID=`, `LockPersonality=`, `MemoryDenyWriteExecute=` | `true` | none of it is used |
| `KeyringMode=` | `private` | no access to root's session keyring |

**The sched_ext scheduler needs nothing beyond this.** GameCore does not load a scheduler:
scx_loader does, in its own service, with the rights that takes (BPF, `perf_event_open`). GameCore
only asks it on the system bus, through `busctl` like power-profiles-daemon, over the Unix
socket the list above already allows. scx_loader asks polkit whether the caller may manage
schedulers (action `org.scx.loader.manage-schedulers`), and polkit lets root through. So the
unit gets no `CAP_BPF`, `CAP_PERFMON` or `CAP_SYS_ADMIN` and no `bpf()` call for it; the
system test `sched-ext` switches real schedulers from the hardened unit.

**Free settings need nothing more** ([Free settings](#free-settings)). `ProtectSystem=strict`
makes the file system read-only except for the API file systems `/proc`, `/sys` and `/dev`, so
the daemon can write below `/sys` and `/proc/sys` without `ReadWritePaths=`; the system test
writes a sysfs file and a sysctl under exactly this unit. Three options keep some free settings
from working, deliberately:

- `ProtectControlGroups=` makes `/sys/fs/cgroup` read-only: a file there is not available.
- `PrivateNetwork=` and `ProtectHostname=` give the daemon a network and a host name namespace
  of its own. A `net.*` sysctl, `kernel.hostname` or `kernel.domainname` written there would
  change the service's copy, not the system's; GameCore sees that its namespace differs from
  that of process 1 and does not write them.
- The capabilities: a sysctl whose kernel handler asks for `CAP_SYS_ADMIN`
  (`kernel.kptr_restrict`, `kernel.dmesg_restrict`) fails with "Operation not permitted",
  said once in the log. None of these is a setting for games; opening the unit for them would
  give every free setting – and every bug – more than it needs.

Choosing free settings in the window does not widen this either: the daemon writes only files
and values the declarative file names, whoever asks. A member of the write group can switch
between those values or leave a setting alone, as root decided they may; a new file or a new
value takes an edit of `/etc/gamecore/config.toml`.

Deliberately **not** set:

| Option | Why not |
|---|---|
| `User=`, `DynamicUser=`, `PrivateUsers=` | the daemon must be the real root: the files it writes in `/sys` and `/proc/sys` belong to root, and it reads other users' files and processes |
| `ProtectKernelTunables=` | makes `/proc/sys` and `/sys` read-only – exactly what the daemon is there to write |
| `ProtectProc=`, `ProcSubset=` | it must see every user's processes, and `/proc/sys` |
| `ProtectHome=yes` / `tmpfs` | would hide the manifest; `read-only` is as far as it goes |
| `CAP_SETUID`, `CAP_SETGID` | changing to the player is systemd's job (`systemd-run --uid=`). The fallback that starts a command directly only applies when `systemd-run` cannot be started; then the change of user fails and the command does not run – never as root |
| `UMask=0077` | `status.json` is meant to be readable by everyone (`gamecore status`); the one private file, `games.json`, is created `0600` explicitly |
| `RootDirectory=`, `RootImage=` | the daemon works on the host's `/proc`, `/sys`, homes and bus |
| `RemoveIPC=` | only applies to services with a user of their own |

**What this is and is not.** The restrictions keep a bug in the daemon from damaging the
system: it cannot write outside `/run/gamecore`, `/var/lib/gamecore`, `/sys` and `/proc`, cannot reach the network,
cannot change user or load a module. They are not a wall against a daemon that has been taken
over, for two reasons that follow from its job. It hands commands to systemd, which runs them as
the user the daemon names – and systemd trusts root on that socket. And `CAP_SYS_PTRACE`, needed
for one thing only (the session variables in `/proc/<pid>/environ`), also permits writing to a
root process through `/proc/<pid>/mem`; the system call filter takes away `ptrace()` and its
relatives, but that file is an ordinary file. Start and stop commands are trusted
configuration for the same reason: whoever may edit `/etc/gamecore/config.toml` may run
commands as any player – and so may root and every member of the write group (`wheel`, or
what `write_group` names) through the socket, which
is why changing profiles there is limited to them. The socket itself is open to everyone
(mode `0666`); the daemon checks per request who is asking, from the credentials the kernel
recorded when the client connected (`SO_PEERCRED`, `SO_PEERGROUPS`).

## Who may do what

- **The daemon** runs as root, because it writes root-owned files in `/sys` and `/proc/sys` and
  reads other users' processes. Everything else root could do is taken away by the unit; what
  that is and is not: [What the service is allowed to do](#what-the-service-is-allowed-to-do).
  It has no network access.
- **Every local user** may read through the socket: status, hardware, the profiles and where
  each comes from. Of the running programs a user who may not change anything sees their own.
- **root and members of the group `wheel`** may change profiles through the socket – which is
  what the window does. That is a privilege, because a profile carries commands. The group
  is `wheel` unless `write_group` in `/etc/gamecore/config.toml` names another one; the Debian
  package sets `sudo`.
- **Whoever may edit `/etc/gamecore/config.toml`** decides everything, as with any
  configuration file of a system service – free settings included, which have the daemon
  write files below `/sys` and `/proc/sys`. They exist in that file only.
- **Start and stop commands** run as the user who plays the game, never as root. Whoever may
  write a profile can therefore have a command run as any user who plays.

Found a way around any of this? Please report it privately: [SECURITY.md](SECURITY.md).

## Planned features

Ideas for later versions. None of them has a date, and the details may still change.

- **Pinning a game to cores**, as a strict limit on top of the cache mode. `x3d_mode = "cache"`
  only changes which cores the scheduler prefers: once those are busy, threads of the game
  still run on the other cores, with the smaller cache and the longer way between the two
  halves of the CPU. Pinning forbids that – the game may run on the cores with the large cache
  only, on the P-cores of an Intel hybrid CPU, or on a list. It is a setting per game, off by
  default and never part of the general profile: a game that keeps more threads busy than the
  pinned cores have loses the rest. Whether it gains anything over the cache mode is meant to
  be measured per game (see *Measuring instead of guessing* below) before it is used.
- **Intel processors with a large cache on part of the cores.** GameCore already sees which
  cores have the larger L3 cache, whatever the vendor. Whether the kernel offers a switch like
  the one for AMD X3D is still to be found out; without one, pinning does the job.
- **Priorities.** CPU and I/O priority of the game – reported as "no effect" where it does
  nothing, such as I/O priority on NVMe disks without the BFQ scheduler, or plain `nice` while
  the kernel groups processes by session (autogroup).
- **Quieter background.** systemd units that are paused or stopped while a game runs, such as
  a file system scrub or package builds, and continued afterwards.
- **Measuring instead of guessing.** A command that switches one setting back and forth under
  a running game and compares the frame times from MangoHud's log – for example cache mode
  against frequency mode.
- **No screen blanking** while a game runs, for games played with a gamepad.

Pinning and priorities need two rights the service does not have today (`CAP_SYS_NICE` and
the `@resources` system calls); adding them will be explained in
[What the service is allowed to do](#what-the-service-is-allowed-to-do) when it happens.

## Scope

GameCore was inspired by [falcond](https://git.pika-os.com/general-packages/falcond), the
gaming daemon of PikaOS – thank you for the idea. It deliberately does not do everything
falcond does: sched_ext scheduler switching and idle inhibition are only
[planned](#planned-features), and device-memory cgroup protection is left out. Each setting is
one small `Knob` in [`src/knobs.rs`](src/knobs.rs), so new ones fit in. It should not run next to
falcond or another tool that changes the same settings for the same game. Feral GameMode is the
exception: GameCore notices it and steps aside, see [GameMode](#gamemode).

## Contributing

Reports from other processors and distributions help most at this stage; bug reports and pull
requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) says what a useful report contains,
how to build and test (`nix develop`, then `cargo test`), and what a pull request has to
fulfil. Changes are listed in [CHANGELOG.md](CHANGELOG.md).

## Licence

[MIT](LICENSE) © 2026 Daniel Quolke. Written with the help of Claude.

# Installation

Two programs: `gamecore`, the daemon and the command line, and `gamecore-ui`, the window. Each
distribution family gets both as packages of the [release](https://github.com/dMopp/gamecore/releases);
NixOS gets them from the flake.

- [NixOS](#nixos)
- [The packages for Arch, Fedora and Debian](#the-packages-for-arch-fedora-and-debian):
  [Arch-based](#arch-based-cachyos-garuda-endeavouros),
  [Fedora-based](#fedora-based-fedora-nobara-bazzite),
  [Debian-based](#debian-based-debian-ubuntu-pikaos)
- [From source, on any distribution with systemd](#from-source-on-any-distribution-with-systemd)

Whichever way GameCore got onto the machine, the first steps are the same:

```bash
gamecore hardware                 # what fits this CPU
sudo vi /etc/gamecore/config.toml # profiles; an empty file is a valid configuration
gamecore check                    # is the file valid, does it fit the machine
sudo systemctl reload gamecore    # the running daemon takes it over
gamecore status                   # games and settings right now, and why
```

On NixOS the module writes the file, and `nixos-rebuild` checks it and reloads the daemon.

## NixOS

```nix
# flake.nix
inputs.gamecore = {
  url = "https://github.com/dMopp/gamecore/archive/refs/tags/v0.2.4.tar.gz";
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
[`scripts/check-tarball-input.sh`](../scripts/check-tarball-input.sh) builds a NixOS configuration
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
inputs.gamecore.url = "https://github.com/dMopp/gamecore/archive/refs/tags/v0.2.4.tar.gz";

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

## The packages for Arch, Fedora and Debian

The packages are files attached to the [release](https://github.com/dMopp/gamecore/releases);
`SHA256SUMS` there lists their checksums. They were built and installed in containers of each
family ([`packaging/`](../packaging/README.md) says how, and what that does not show); see
[Status](../README.md#status) for what has run on a real machine.

What applies once a package is installed and the service runs, with nothing else done: every
game Steam starts counts and gets the general profile (`[default]`), and so does every Windows program that
Wine or Proton runs outside Steam, apart from known launchers and the programs Wine runs
itself. For that the installed `/etc/gamecore/config.toml` has the
[Wine template](games.md#wine-and-proton-games-outside-steam) active; the rest of the file is the
example with every setting commented out.

### Arch-based: CachyOS, Garuda, EndeavourOS

Two packages: `gamecore` (daemon and command line) and `gamecore-ui` (the window).

```bash
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-0.2.4-1-x86_64.pkg.tar.zst
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-ui-0.2.4-1-x86_64.pkg.tar.zst
sudo pacman -U ./gamecore-0.2.4-1-x86_64.pkg.tar.zst ./gamecore-ui-0.2.4-1-x86_64.pkg.tar.zst
sudo systemctl enable --now gamecore
gamecore-ui                       # or "GameCore" in the application menu
```

Download first, then install: the packages are not signed, and pacman takes an unsigned package
from a file, but not from an address.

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
sudo dnf install https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-0.2.4-1.fc45.x86_64.rpm https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-ui-0.2.4-1.fc45.x86_64.rpm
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
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-0.2.4-1.fc45.x86_64.rpm
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-ui-0.2.4-1.fc45.x86_64.rpm
rpm-ostree install "$PWD"/gamecore-0.2.4-1.fc45.x86_64.rpm "$PWD"/gamecore-ui-0.2.4-1.fc45.x86_64.rpm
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
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore_0.2.4-1_amd64.deb
curl -LO https://github.com/dMopp/gamecore/releases/download/v0.2.4/gamecore-ui_0.2.4-1_amd64.deb
sudo apt install ./gamecore_0.2.4-1_amd64.deb ./gamecore-ui_0.2.4-1_amd64.deb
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

## From source, on any distribution with systemd

`cargo build --release` and install `target/release/gamecore`. The window is a program of its
own: `cargo build --release` in [`ui/`](../ui), which needs the development files of GTK 4 (4.12
or newer) and libadwaita (1.5 or newer); its desktop file and icons are in [`data/`](../data). The unit to run it with is
[`data/gamecore.service`](../data/gamecore.service): copy it to `/etc/systemd/system/`, set the
path in `ExecStart=`, then `systemctl daemon-reload && systemctl enable --now gamecore`. It says
the same as the NixOS module – a test compares the two – so everything in
[The service](service.md) applies. What it relies on:

- `busctl` (for the power profile) and `systemd-run` (for start/stop commands), both part of
  systemd, in the unit's `PATH`. The default `PATH` of a system unit has them.
- `RuntimeDirectory=gamecore` with `RuntimeDirectoryPreserve=yes`, so that a game is taken over
  when the service is stopped and started later, and two `ExecStopPost=` lines: `gamecore
  restore-leftovers`, which puts back what a daemon that died had changed (paused units above
  all, see [Quiet while playing](quiet.md#what-guarantees-the-units-run-again)), and
  `rm -f` for `status.json` and `gamecore.sock` in it, so that a daemon that was killed leaves
  neither a status behind that `gamecore status` would still show nor a socket nobody answers
  on.
- `StateDirectory=gamecore`: `/var/lib/gamecore`, where the daemon keeps the profiles made in
  the UI.
- A group `wheel` for those who may change profiles through the socket besides root. Where
  the administrators' group has another name, set it in the configuration:
  `write_group = "sudo"`.
- After editing `/etc/gamecore/config.toml`: `gamecore check`, then `systemctl reload gamecore`.
- systemd 245 or newer for every hardening option; an older one warns about the lines it does
  not know and ignores them.

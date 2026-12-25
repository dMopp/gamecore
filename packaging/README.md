# Packages

GameCore is packaged for three families of distributions. Each gets two packages from one
build: `gamecore` (daemon, command line, unit, configuration) and `gamecore-ui` (the window,
which brings GTK4 and libadwaita).

| Family | Files | Built in | Installed and checked in | Meant for |
| --- | --- | --- | --- | --- |
| Arch | [`arch/PKGBUILD`](arch/PKGBUILD), [`arch/gamecore.install`](arch/gamecore.install) | `archlinux` | `archlinux`, `cachyos/cachyos` | Arch, CachyOS, Garuda, EndeavourOS |
| RPM | [`rpm/gamecore.spec`](rpm/gamecore.spec) | `fedora:45` | `fedora:45`, `fedora:44` | Fedora, Nobara, Bazzite (layered) |
| DEB | [`deb/debian/`](deb/debian) | `debian:13` | `debian:13`, `ubuntu:26.04`, `ubuntu:24.04` | Debian 13, Ubuntu 24.04 and newer, PikaOS |

The window needs GTK 4.12, libadwaita 1.5 and, to build, Rust 1.92 (gtk4-rs 0.11). That rules
out Debian 12 (libadwaita 1.2) and building on Ubuntu 24.04 (no Rust newer than 1.91 there).
On Debian 13 Rust comes from `trixie-backports`; the packages built there ask for glibc 2.39,
GTK 4.12 and libadwaita 1.5 and so install on Ubuntu 24.04 as well.

## What the packages have in common

[`Makefile`](Makefile) is the one place that says what is installed where; the three formats
call it. [`default-config.sh`](default-config.sh) makes the installed configuration.

| Path | Package | |
| --- | --- | --- |
| `/usr/bin/gamecore` | gamecore | |
| `/usr/lib/systemd/system/gamecore.service` | gamecore | `data/gamecore.service` with the path of the installed program |
| `/etc/gamecore/config.toml` | gamecore | configuration file: kept across updates |
| `/usr/share/doc/gamecore/` | gamecore | README, CHANGELOG, SECURITY, `config.example.toml` and the pages of `docs/` with their images, laid out as in the source tree so that the links work |
| `/usr/share/licenses/<package>/` | both | `LICENSE` and `THIRD-PARTY-LICENSES` (DEB: `/usr/share/doc/<package>/`) |
| `/usr/bin/gamecore-ui` | gamecore-ui | |
| `/usr/share/applications/io.github.dmopp.GameCore.desktop` | gamecore-ui | |
| `/usr/share/icons/hicolor/{scalable,symbolic}/apps/io.github.dmopp.GameCore*.svg` | gamecore-ui | |

- **Two packages.** RPM and DEB derive library dependencies from the programs, so one package
  would make GTK4 and libadwaita a hard dependency of the daemon. Arch splits a daemon and
  its window the same way (`transmission-cli` / `transmission-gtk`). `gamecore-ui` depends on
  the `gamecore` of the same version.
- **The configuration has the Wine template active.** `/etc/gamecore/config.toml` is made by
  [`default-config.sh`](default-config.sh) when the package is built, in two parts. First
  `config.example.toml` with every setting commented out: the example has live sample profiles
  (a pattern for Blizzard games, Factorio, a start command for `wow.exe`) that would apply if
  it were installed as it is; commented out it documents every key in place. Then
  `src/templates/wine.toml`, unchanged and active – what `gamecore template wine` prints. So
  as installed, Steam games and Wine or Proton games outside Steam are recognised, and known
  launchers and the programs Wine runs itself are left out. The build runs `gamecore check` on
  the result; the checks after installing compare the active part with
  `gamecore template wine` and look at the order `gamecore check` lists the profiles in.
- **The administrators' group.** Besides root, members of one group may change profiles
  through the socket: `wheel` by default (Arch, Fedora). Debian and its relatives call it
  `sudo`, so the DEB sets `write_group = "sudo"` in the installed configuration.
- **Licences.** The programs link their Rust crates statically, so each package carries the
  licence texts of the crates in its program: `THIRD-PARTY-LICENSES`, written by
  [`third-party-licenses.sh`](third-party-licenses.sh) while the package is built, from the
  very crates that were compiled. Arch and RPM put it next to `LICENSE` in
  `/usr/share/licenses/<package>/` (RPM adds Fedora's `LICENSE.dependencies` and
  `cargo-vendor.txt`), the DEB next to `copyright` in `/usr/share/doc/<package>/`.
- **Dependencies.** `systemd` is required: for the service, and for `busctl` (power profile)
  and `systemd-run` (start/stop commands), which the program looks for when it needs them.
  A power profile service is recommended, not required – `power-profiles-daemon` or
  `tuned-ppd`, which offers the same D-Bus interface; without one GameCore falls back to the
  CPU governor.
- **The service** is enabled by hand on Arch and Fedora, as those distributions expect
  (`systemctl enable --now gamecore`). The DEB enables and starts it when installed and
  restarts it on an update, as Debian packages do.
- **What stays after removal.** The profiles made in the window live in
  `/var/lib/gamecore`, which the service creates, not the package. Arch and RPM leave it (RPM
  removes the directory once it is empty); `apt purge` removes it. A changed
  `/etc/gamecore/config.toml` is kept as `.pacsave` / `.rpmsave` unless removed with
  `pacman -Rn` or purged.
- **Versions.** Upstream `0.1.0-alpha.1` is `0.1.0alpha.1` for pacman and `0.1.0~alpha.1`
  for RPM and DEB; each sorts before `0.1.0`. `ci/check-versions.sh` fails when the six
  places that name the version disagree, or when a package's short description is not the
  one of the AppStream file (`summary`) or of the window (`ui/Cargo.toml`), or when a package
  names another homepage than the AppStream file (the website); the repository is only where
  the source comes from.

## Building and checking

Everything runs in containers, with the scripts in [`ci/`](ci); the GitHub workflows call
the same scripts. On a machine with podman (or `ENGINE=docker`):

```sh
packaging/ci/local.sh tarball          # target/dist/gamecore-VERSION.tar.gz from HEAD
packaging/ci/local.sh build arch       # or rpm, deb: packages into target/dist/<format>/
packaging/ci/local.sh verify arch      # install, check, remove in a fresh container
packaging/ci/local.sh verify arch docker.io/cachyos/cachyos:latest
packaging/ci/local.sh verify deb docker.io/library/ubuntu:26.04
packaging/ci/local.sh test             # what CI runs on every push
packaging/ci/local.sh aur              # packaging/aur from the tag on GitHub, then verify
```

`verify` installs the packages in a fresh container and runs `gamecore --version`,
`gamecore check /etc/gamecore/config.toml`, `gamecore hardware`, `systemd-analyze verify` on
the installed unit and `gamecore-ui --version` and `--help`; then it removes the packages and
fails if a file with `gamecore` in its name is left.

A container cannot show the service running under systemd, the socket and its permission
check with real users, the settings being switched on real hardware, the window on a
desktop, or an update from an earlier version. The NixOS VM tests under `nix/tests` cover the
service and the socket with the same unit options (a test compares `data/gamecore.service`
with the module); the packages themselves are not started anywhere yet.

## The AUR package

[`aur/`](aur) holds exactly what the AUR repository `gamecore` holds: the PKGBUILD of
[`arch/`](arch) with the checksum of the release tarball filled in, `gamecore.install`,
`.SRCINFO`, a `LICENSE` for these files (0BSD, as the AUR submission guidelines suggest) and a
`.gitignore` that keeps everything else out. [`update-aur.sh`](update-aur.sh) makes it from
`arch/` once the tag is on GitHub; `arch/PKGBUILD` itself keeps `SKIP`, since the tarball of
a tag only exists after the tag. CI (`ci/test.sh`) fails when `aur/` and `arch/` differ for
the same version. `local.sh aur` builds `aur/` as an AUR user would – makepkg as an
unprivileged user, the source from GitHub against the checksum, namcap – and installs the
result in a fresh container.

## Releasing

`.github/workflows/release.yml` runs for a tag `v*`: it takes the tarball GitHub serves for
the tag, builds the three formats from it, installs and checks them (Arch, CachyOS, Fedora 45
and 44, Debian 13, Ubuntu 26.04 and 24.04) and attaches the packages, the PKGBUILD with the checksum of that tarball
filled in, and `SHA256SUMS` to the release of the tag – a draft, if there is none yet. Before
tagging, set the version in `Cargo.toml`, `ui/Cargo.toml`, `arch/PKGBUILD` (`_pkgver`),
`rpm/gamecore.spec` (`upstream_version`, `Version`, `%changelog`), `deb/debian/changelog` and
`data/io.github.dmopp.GameCore.metainfo.xml` (a new `<release>` on top, a sentence or two that
software centres show).

The same run builds the Nix packages from the tarball and pushes them to the Cachix cache
(job `cachix`), when the repository has the secret `CACHIX_AUTH_TOKEN`; without it the job
pushes nothing and the release goes on.

After the tag, for the AUR:

```sh
packaging/update-aur.sh                # on NixOS: nix shell nixpkgs#pacman -c packaging/update-aur.sh
packaging/ci/local.sh aur
git commit -m "AUR package: VERSION" packaging/aur
cp -a packaging/aur/. ../aur-gamecore/
```

and commit and push in the clone of the AUR repository (`../aur-gamecore` here). A change to
`arch/PKGBUILD` without a new version needs a higher `pkgrel` for the AUR to offer it.

## Notes per distribution

### CachyOS

- The kernels `linux-cachyos` and `linux-cachyos-lts` are built with `CONFIG_AMD_3D_VCACHE=y`,
  the driver GameCore switches the X3D mode through. CachyOS itself does not switch the mode;
  its wiki describes doing it by hand.
- `cachyos-settings` ships `game-performance`, a wrapper for a game's launch options that
  holds the `performance` power profile while the game runs (`powerprofilesctl launch`). With
  GameCore it is redundant, not harmful: the profile is already `performance` when GameCore
  sees the game, and GameCore leaves a value alone that already fits. Do not combine it with
  a GameCore profile that asks for another power profile: GameCore's write ends the hold, and
  at the end GameCore puts back the `performance` it found.
- `ananicy-cpp` (a dependency of `cachyos-settings`) and the sched-ext schedulers
  (`scx-scheds`, `scx-manager`) change priorities and the scheduler, not what GameCore
  changes. `cachyos-settings` sets neither the X3D mode nor `split_lock_mitigate`.
- GameMode is in the repositories; GameCore notices it and steps aside (README, "GameMode").

### Nobara, PikaOS: falcond

Both ship [falcond](https://git.pika-os.com/general-packages/falcond), which switches the
power profile and the X3D mode per game as GameCore does. Use one of the two:
`systemctl disable --now falcond` before enabling GameCore.

### Bazzite

Bazzite is an image-based system: `/usr` is read-only and packages are layered on the image
with `rpm-ostree`.

```sh
rpm-ostree install "$PWD"/gamecore-0.2.4-1.fc45.x86_64.rpm "$PWD"/gamecore-ui-0.2.4-1.fc45.x86_64.rpm
systemctl reboot
sudo systemctl enable --now gamecore
```

- The packages are there after the reboot, not before.
- A layered local package is not updated with the system: for a new GameCore, download the
  new packages and install them the same way.
- Layering can hold back a system update when a dependency of the layered package and the
  new image disagree; `rpm-ostree uninstall gamecore gamecore-ui` lets the update through.
- `/etc/gamecore/config.toml` and `/var/lib/gamecore` are ordinary writable files and survive
  image updates.
- The RPMs are built on Fedora 45 and also install on Fedora 44 (they ask for glibc 2.39).
  Whether they install on the Fedora release a given Bazzite image is based on has to be
  tried there.

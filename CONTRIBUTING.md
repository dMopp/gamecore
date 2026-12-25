# Contributing

Thanks for helping! Bug reports, hardware reports and pull requests are welcome. GameCore is an
early alpha that has run on one kind of machine so far (see the status section of the
[README](README.md#status)), so a report from another CPU or distribution is a real contribution.

## Reports that help most

- **GameCore gets your CPU wrong**, or you own one of the processors it was never tried on
  (Intel with P- and E-cores, an X3D with one CCD, an X3D on a kernel without the
  `amd_x3d_vcache` driver): run `tests/fixtures/hardware/capture.sh my-cpu` and attach the
  directory it writes, together with the output of `gamecore hardware`. The script needs no
  root and copies nothing personal – its header says what it reads.
- **A launcher or helper is taken for a game**, or a game is not recognised: the output of
  `gamecore scan` while it runs.
- **Anything else:** `gamecore --version`, your distribution, `systemctl --version`, and
  `journalctl -u gamecore -b` (add `--verbose` to the daemon to see why it did something).

Security problems do not belong in a public issue: see [SECURITY.md](SECURITY.md).

## Development setup

With Nix:

```bash
git clone https://github.com/dMopp/gamecore
cd gamecore
nix develop          # the daemon: cargo, rustc, clippy, rustfmt
cargo test
nix develop .#ui     # the window: adds GTK 4, libadwaita, a headless compositor for its tests
cd ui && cargo test
cargo test --no-default-features   # without the A/B measurement (feature measure)
```

Without Nix you need a Rust toolchain, and for the window (`ui/`, a program of its own with its
own `Cargo.toml`) the development files of GTK 4 (4.12 or newer) and libadwaita (1.5 or newer).

Try the daemon without touching the system – a dry run needs no root and writes no setting:

```bash
STATE_DIRECTORY=/tmp/gc cargo run -- run --dry-run --socket /tmp/gc/gamecore.sock
cd ui && cargo run -- --socket /tmp/gc/gamecore.sock
```

The system tests boot NixOS virtual machines and play through start, end, restart, crash and
stop of the service with stand-in games. They need Nix and KVM:

```bash
nix build .#checks.x86_64-linux.vm -L        # also: systemd, gamemode, socket, power-profile,
                                             # sched-ext, free-settings, quiet, measure
```

## Pull requests

- Target the `main` branch.
- One commit per fix, with a test that fails before and passes after.
- `cargo fmt`, `cargo clippy --all-targets` without warnings and `cargo test` green – in `ui/`
  as well when you touch it.
- Every statement about behaviour, in the README and [`docs/`](docs/README.md) included, is backed by a test or a command
  someone can repeat. What was not tried is said to be untried, or left out.
- Commit messages are in English: a subject line, a blank line and the reason for the change.
- Add a line to the **Unreleased** section of [CHANGELOG.md](CHANGELOG.md)
  (`Added`, `Changed`, `Fixed`, `Removed` or `Security`).
- The [README](README.md), the pages in [`docs/`](docs/README.md) and
  [`docs/protocol.md`](docs/protocol.md) say what GameCore does.
  A change of behaviour changes them in the same pull request; if it goes against what they
  say on purpose – who may do what, when commands run, what is restored – open an issue first.
- The pages in `docs/` are also the pages of the [website](https://dmopp.github.io/gamecore/)
  (`website/`). A new page needs its row in [`docs/README.md`](docs/README.md), and a link
  between pages is written as GitHub shows it (`hardware.md#power-profile`).
  `nix develop .#website -c scripts/website.py check` builds the site and checks the links
  between its pages and their anchors, and that links into the repository lead to public
  files; a pull request that touches the site or `docs/` runs the same.
- Nothing may tie the program to one distribution: no Nix store paths or NixOS-only paths in
  the program, and every system tool it relies on (`systemd-run`, `busctl`,
  power-profiles-daemon) is looked for at run time and reported when missing, not assumed.
- The unit exists twice, as [`data/gamecore.service`](data/gamecore.service) and in the NixOS
  module [`nix/module.nix`](nix/module.nix); a test compares them, so change both.
- A new setting is one `Knob` in [`src/knobs.rs`](src/knobs.rs) plus its detection in
  [`src/hardware.rs`](src/hardware.rs) with the kernel source it relies on in
  [`docs/hardware.md`](docs/hardware.md). A setting of a game's own threads rather than of
  the machine (like `nice` or `pin_cores`) is one more name and system call in
  [`src/tasks.rs`](src/tasks.rs) instead of a `Knob`; the detection is the same. If it needs a
  capability or a system call the unit does not allow, that is a decision of its own: add it
  to `data/gamecore.service` and `nix/module.nix` alike and give the reason in
  [docs/service.md](docs/service.md), "What the service is allowed to do".
- The A/B measurement (`gamecore measure`, the socket's temporary overrides, the advice tips
  `measuring` and `measured`, the window's *Measuring* pill and its page *Benchmark*) is the
  Cargo feature `measure`, on by default. `cargo build --no-default-features` and `cargo test
  --no-default-features` leave it out, in `ui/` too; CI (`packaging/ci/test.sh`) runs clippy
  and the tests with and without it, so that both stay whole (`nix/package.nix` takes
  `withMeasure`).
- A new setting of a profile can be measured (`gamecore measure`) once it is named in
  `Layer::settings` and `Profile::with` ([`src/profile.rs`](src/profile.rs)), which the daemon's
  temporary overrides use, and in `settings_for` and `setting_names` of
  [`src/measure/run.rs`](src/measure/run.rs), which turn the command line into it. A setting
  of the game rather than of the machine (`nice`, `cpu_weight`, `io_priority`, `pin_cores`)
  also goes into `PER_GAME` there: its value is read from `games[].settings` of the status.
- The socket protocol only grows within a version: a new method, key or error code goes into
  [`docs/protocol.md`](docs/protocol.md), under *Added within version 2* too.

## Releases (maintainers)

Versions follow [Semantic Versioning](https://semver.org/). The version stands in `Cargo.toml`
and `ui/Cargo.toml` (and both `Cargo.lock`) and in the three package definitions under
`packaging/`; the tag is `v` plus that version. Before tagging:

1. **Dependencies are current.** Every open Dependabot pull request is taken in or answered, and
   `cargo outdated --root-deps-only` (in the top directory and in `ui/`) lists nothing – or
   the release notes say why an older major version stays. Dependabot only proposes updates
   once a week; this catches what it has not proposed yet.
2. **One version everywhere:** `packaging/ci/check-versions.sh`. That includes a new
   `<release>` on top of `data/io.github.dmopp.GameCore.metainfo.xml`, with a sentence or two
   for software centres; `appstreamcli validate --pedantic` on that file reports only that its
   ID has capital letters (it has to match the desktop file).
3. **The changelog and the release text.** *Unreleased* becomes the section
   `## [VERSION] - YYYY-MM-DD`, with an empty *Unreleased* above it again, and the link
   references at the bottom get the new version. `docs/releases/vVERSION.md` says what the
   version is about, what was tested where and what is known not to work yet.
   `packaging/ci/changelog.sh check` tells whether the changelog is in order, and
   `packaging/ci/changelog.sh notes VERSION` prints the text the release will get: that file
   followed by the section. Without the section the release workflow stops before it builds
   anything.
4. **NixOS:** `scripts/check-tarball-input.sh` checks that the tag's tarball will work as a
   flake input.
5. **The VM tests pass** on what will be tagged: `nix flake check -L` runs them all
   ([`nix/tests`](nix/tests/default.nix)). They need KVM; GitHub does not run them.

The tag starts [the release workflow](.github/workflows/release.yml), which builds, installs
and attaches the packages and puts the release text into a draft release. Read the draft, then
publish it.

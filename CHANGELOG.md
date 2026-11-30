# Changelog

All notable changes to GameCore are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/) – while the version is `0.x`, a minor release may
change behaviour, the configuration format (`version` in the file) and the socket protocol
(`protocol` in `hello`).

## [Unreleased]

Pull requests add their entry here.

## [0.1.0-alpha.2] - 2026-11-30

Second pre-release, for others to try. The sched_ext scheduler and the free settings are new
and have run only briefly on the development machine; the README says what was tested where.

### Added

- **sched_ext scheduler per game**, switched through scx_loader: `scx_scheduler` names the
  scheduler that runs while the game runs (`"none"` runs none, `"keep"` – the default – leaves
  it alone), `scx_mode` one of scx_loader's modes (`auto`, `gaming`, `powersave`,
  `lowlatency`, `server`). Afterwards the scheduler from before the game comes back, in its
  mode or with its arguments, or none; one switched by hand meanwhile stays. Offered are the
  schedulers scx_loader supports and whose program is installed (`gamecore hardware`); another
  one is skipped with a remark unless `force_settings` names it. Of several games the first
  keeps its scheduler, and a later game's other wish waits, shown as `waiting` in the status.
  Without sched_ext in the kernel or without scx_loader the setting is not applicable, and
  `gamecore hardware` says why.
- **Free settings:** a profile can set any file below `/sys` (table `sysfs`) and any sysctl
  (table `sysctl`) while the game runs, under the rules of the built-in settings: merged key
  by key, `"keep"` leaves an inherited one alone, put back when the last game that wanted it
  ends and after a restart, a crash or `kill -9`; of several games the first decides. A file
  that offers a choice (`always [madvise] never`) takes only its words. A file that is missing
  or cannot be written, and a sysctl of the service's own network or host name namespace, is
  not written. New ones are set up in the declarative file only; the window, the socket and
  the daemon's own file choose, per setting declared there, `"keep"` or one of its values.
  `gamecore check` lists them and notes what does not fit the machine.
- **Optimisation advice:** `gamecore advice [--json] [--all]` and an Advice page in the
  window run eight read-only checks – `ntsync`, the file limit esync needs,
  `vm.max_map_count`, `amd-pstate` instead of `acpi-cpufreq`, NVIDIA kernel modesetting under
  Wayland, resizable BAR, falcond or auto-cpufreq running beside GameCore, a running btrfs
  balance. Each tip says what it found, why it matters, what to do on this distribution (a
  configuration line on NixOS, which the window copies with one button) and its sources. The
  checks run as the user who asks and change nothing. A tip can be hidden per user
  (`gamecore advice hide|unhide ID`, "Hide this hint"); `gamecore status` and the window's
  overview show how many tips there are.
- **The window:** the sched_ext scheduler and mode in profiles and status; the free settings
  the configuration declares, to choose from, each with what it is for – a sentence of its
  own for transparent huge pages, `vm.compaction_proactiveness`, `vm.swappiness` and
  `vm.max_map_count`, a link to docs.kernel.org for every sysctl, and the configuration's own
  words from `[descriptions]`; the Advice page (<kbd>Alt</kbd>+<kbd>4</kbd>).
- **The socket** has keys for all of this and stays at protocol version 2
  (`docs/protocol.md`, "Added within version 2").
- **A binary cache for NixOS:** the Nix packages of a release are in
  `https://gamecore.cachix.org`, so a system that takes GameCore's own packages downloads
  them instead of building them (README, "NixOS").

### Fixed

- **Wine template, `wine-steam`:** a Windows program from a Steam library in the root of a
  drive (`S:\steamapps\common\…`) was not recognised as part of its Steam game, which then
  counted twice – by its AppId and as its `.exe`. The pattern is now
  `^[a-z]:\\(.*\\)?steamapps\\common\\`. A configuration that copied the template text
  takes the new pattern from `gamecore template wine`; `lib.templates.wine` brings it along.
- **A setting that is not written is marked as such.** The game's line in `gamecore status`,
  in the log and in the socket's `status` named every setting of the profile as applied,
  also one that is not written on this machine. Each is now marked with why: "(no effect
  here, not written)", "(not available here, not written)" or "(not set here: …)" with the
  reason – as the window shows it.

## [0.1.0-alpha.1] - 2026-11-30

First public version, a pre-release. It has run on one kind of machine – NixOS on an AMD
Ryzen 9 9950X3D; the README says what was tested where.

### Added

- **The daemon** (`gamecore run`, a hardened systemd service): notices running games and
  applies a profile per game, and puts every setting back when the last game that wanted it
  ends. Steam games are recognised by the AppId Steam starts them with, everything else by
  program name.
- **Settings a profile can change:** `x3d_mode` (cache or frequency mode of AMD X3D processors
  with two CCDs), `disable_split_lock` (`kernel.split_lock_mitigate`), `power_profile`
  (`performance`, `balanced` or `power-saver` through power-profiles-daemon; without it the CPU
  governor, for `performance` only), and `start` / `stop` commands that run as the playing
  user in a unit of their own.
- **Three kinds of profile** – general, regex, game – laid over each other field by field;
  several games at once are combined.
- **Hardware detection** (`gamecore hardware`): which setting is applicable, without effect or
  not applicable on this machine, and why. A setting without effect is not written;
  `force_settings` overrules that.
- **A template for Wine and Proton games outside Steam** (`gamecore template wine`), with lists
  of launchers and helpers that are no games and where those lists come from.
- **Two layers of configuration:** the declarative `/etc/gamecore/config.toml` and the daemon's
  own `/var/lib/gamecore/profiles.toml` for profiles made while it runs. Reload without a
  restart; a running game continues under its new profile.
- **A socket** (`/run/gamecore/gamecore.sock`, JSON-RPC 2.0, protocol version 2, described in
  `docs/protocol.md`):
  everyone may read, root and members of `wheel` – or of the group `write_group` names – may
  change profiles. `gamecore call` speaks it from the command line. `profiles.list` marks a
  regex profile taken unchanged from a template and names the profiles of every built-in
  template.
- **`gamecore status`, `scan`, `check`**: what the daemon does and why, what is running and
  which rule decided, whether a configuration is valid and fits the machine.
  `gamecore scan --all` also lists every program of a regular user by the name a game
  profile would use – names only, never a command line.
- **Feral GameMode is noticed:** while a game is registered with it, GameCore changes no
  setting and says so.
- **Restart and crash handling:** a restarted daemon takes running games over without running
  their start commands again; settings are restored after a crash; `Type=notify` with watchdog.
- **The window** (`gamecore-ui`, GTK 4 / libadwaita): running games and what GameCore did,
  profiles of both layers with create, edit, duplicate, delete, import and export, a regex
  editor with a live preview of matching programs, the hardware page. The settings a running
  game has right now can be saved as a game profile of its own (“Save as game profile”). A
  long regex profile takes one line in the list and is edited in a text box that keeps its
  line breaks. The window says whether the list of known non-games of the Wine template is
  in use and which running programs it takes out or makes a game.
- **Help with problems:** every problem the window shows – the service not running or not
  answering, profiles that cannot be changed, a configuration that is not valid, a setting
  without effect, GameMode in use – comes with what to do and a link to its section of the
  [troubleshooting page](docs/troubleshooting.md).
- **NixOS module and flake** (`services.gamecore`), a plain unit file for other distributions
  (`data/gamecore.service`), and packages for Arch-, Fedora- and Debian-based systems.

[Unreleased]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.2...HEAD
[0.1.0-alpha.2]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.1...v0.1.0-alpha.2
[0.1.0-alpha.1]: https://github.com/dMopp/gamecore/releases/tag/v0.1.0-alpha.1

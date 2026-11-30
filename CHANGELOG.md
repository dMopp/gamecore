# Changelog

All notable changes to GameCore are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/) – while the version is `0.x`, a minor release may
change behaviour, the configuration format (`version` in the file) and the socket protocol
(`protocol` in `hello`).

## [Unreleased]

Pull requests add their entry here.

### Added

- **A/B measurement** – built only with the Cargo feature `measure`, which the packages leave
  out; planned for 0.1.0-beta.2: `gamecore measure SETTING [A B]` switches one setting of the
  running game between two values, round after round (A B, B A, …), each with time to settle,
  and compares the frame times of MangoHud's log: mean, 99th and 99.9th percentile, the scatter between
  rounds, and whether the difference is larger than that noise (95 % interval over the rounds;
  under 1 % it is called too small to matter). It measures `x3d_mode`, `disable_split_lock`,
  `power_profile`, `scx_scheduler`, `scx_mode`, `nice`, `io_priority`, `cpu_weight`,
  `pin_cores` and free settings – for example `pin_cores cache keep`, whether pinning gains
  anything over the cache mode alone. The game has its profile again when the measurement
  ends, is interrupted or killed, and after a restart of the service. MangoHud's configuration
  is only read; results are kept per user in `~/.local/state/gamecore/measurements.json`, and
  nothing is written into a profile. `gamecore status` and the window say when a game is
  overridden for a measurement.
- **Socket:** `overrides.set` and `overrides.clear`, temporary overrides of a running game's
  settings for the group that may change profiles, which `gamecore measure` uses. They end with
  the connection that set them, their time (`ttl`), the game and the daemon; one may pin, since
  it is for one game. `status.games[].override` shows one; error codes 12 `busy` and 13
  `not_written`. Protocol version 2, only added to.
- **Advice:** the tips `measuring` (MangoHud is not installed) and `measured` (a value that
  measured better, and the line to put into the game's profile).

### Changed

- Documentation: [docs/measuring.md](docs/measuring.md) begins with a step-by-step guide for
  people new to MangoHud – installing it, turning it on in Steam, Lutris, Heroic and Faugus,
  its settings, measuring, keeping the result, and what to do when it does not work.

## [0.1.0-beta.1] - 2026-11-30

First beta. GameCore has now run as a service on three machines – AMD and Intel processors,
AMD, NVIDIA and Intel graphics, though no mixed system – and with real games on one of them.
Priorities, core pinning and the quieter background are new; the README says what was tested
where.

### Added

- **Priorities of a game's threads:** `nice` (-20 to 19) and `io_priority`
  (`"best-effort/0"` … `"/7"`, `"realtime/0"` … `"/7"`, `"idle"`) set the CPU and I/O priority of
  every thread of the game and of everything it starts; a thread or process that comes later is
  set with the next scan, and each thread gets its own value back afterwards. A value the game
  sets itself stays. `gamecore hardware` says where they do nothing: `io_priority` needs the
  I/O scheduler `bfq` or `mq-deadline` on a disk (NVMe disks usually run `none`), and `nice`
  counts as "no effect" where the kernel shares the CPU by session first (autogroups without the
  cgroup `cpu` controller). With the `cpu` controller on, as systemd has it for user sessions,
  `nice` orders the game within its cgroup only, and the detection says so.
- **CPU weight of a game's unit:** `cpu_weight` (1 to 10000) has systemd set `CPUWeight=` of
  the unit the game runs in, for the running system only, and puts the unit's own value back
  afterwards – also after a restart or `kill -9`. Where systemd shares the CPU by cgroup first,
  this is what counts against other programs. The unit is often more than the game (for a
  Steam game Steam's scope); status and window say which unit it is and how many processes it
  holds. A login session's scope is passed over.
- **Pinning a game to cores:** `pin_cores` restricts a game to `"cache"` (the cores with the
  larger L3 cache – AMD X3D, and Intel processors with a large cache on part of the cores
  alike), `"p-cores"` (Intel hybrid) or a CPU list. Only in a game's own profile and off unless
  set: `[default]` and regex profiles refuse it. The cache mode of `x3d_mode` alone only ranks
  the cores; the kernel has no switch like `amd_x3d_vcache` for Intel's large-cache cores
  ([docs/hardware.md](docs/hardware.md)).
- `gamecore status`, the socket (`games[].settings`) and the window show per game what its
  threads got and what they go back to; the profile editor has rows for the new keys,
  `pin_cores` in game profiles only.
- **A quieter background:** a profile can name systemd units to pause while the game runs
  (table `units`): `"frozen"` (systemd's freezer; they go on where they were) or `"stopped"`
  (started again afterwards). Only a unit that ran is continued; one that starts during the
  game – its timer fires – is paused too and continued after it; one changed by hand is left
  as it is. A unit stays paused until the last game that wants it ends, and comes back after
  a restart of the service, a crash or `kill -9`. Units are free settings: named in the
  declarative file only, chosen elsewhere. GameCore, the users' sessions and what they need
  are never paused. A freeze that cannot be had (cgroup v1, a running oneshot service) is
  skipped with the reason; `gamecore hardware` says whether systemd can freeze units here.
- **No screen blanking while playing:** `inhibit_idle = true` holds logind's idle inhibitor
  while the game runs, for games played with a gamepad. It works where the idle service of
  the session honours it (hypridle, KDE Plasma, Noctalia, logind's `IdleAction=`); where only
  services run that ignore it (swayidle, GNOME) it is "no effect here", with the reason, and
  `gamecore hardware` shows what runs. `force_settings` can name it. Neither this nor the units
  need further rights for the service ([docs/quiet.md](docs/quiet.md)).
- **Battery:** on a machine with a battery `gamecore hardware`, its `--json` (`power`) and the
  window's Hardware page show `Power: on AC (BAT0 81 %)` or `on battery (…)`, and a new tip
  `battery` speaks up when the laptop runs on battery and a profile asks for the performance
  power profile.

### Changed

- **The service gets `CAP_SYS_NICE` and the calls `setpriority`, `ioprio_set` and
  `sched_setaffinity`** back from `@resources`, for the priorities and the pinning: a game's
  threads belong to the player. The rest of `@resources` stays refused
  ([docs/service.md](docs/service.md), "What the service is allowed to do").
- **sched_ext: a scheduler offers only the modes it has** – the ones scx_loader has arguments
  of its own for (`SchedulerModes`), and `auto`; many schedulers have none but `auto`. Another
  mode, set in the profile or inherited from `[default]`, starts the scheduler in `auto`, as
  scx_loader did anyway while reporting the mode asked for: the status shows
  `scx_pandemonium/auto`, and the "game started" line says why. The window lists only the modes
  of the scheduler chosen; `profiles.check`, `profiles.set` and `profiles.import` refuse a
  scheduler with a mode it does not have (`invalid_profile`), while the declarative file stays
  valid and `gamecore check` notes it. What scx_loader offers is read again once it is more than
  5 seconds old, so the window sees a change without a restart of GameCore.
- **Documentation in topic pages:** the README is a short start page, and
  [`docs/`](docs/README.md) has one page per topic. A test checks every relative link and
  anchor. The packages install the whole documentation, laid out as in the source tree.

### Fixed

What 0.1.0-alpha.2 showed on two other machines (a Ryzen 7 5800X3D with an AMD card and an
Intel Core i5-8350U laptop), run as an ordinary user:

- **Free settings checked as a user:** `gamecore check` and `run --dry-run` called every free
  setting "not writable for GameCore: Permission denied", although the service, as root,
  could write it. Run by a user they now ask what root may do (a write bit, no read-only
  mount), and say once that the sandbox of the service is seen only when it runs. A value a
  file does not offer (`"bfq-turbo"` for an I/O scheduler) is named first.
- The dry run showed the wrong starting value when one game took over from another
  (`balanced -> power-saver` while performance was in effect).
- Started by hand, the daemon says what the machine can do and the settings now before the
  first game, not after it; `settings now` says `not available here` as a game's line does.
- The line of a game that starts while another runs says whose value has its way:
  `balanced profile (performance of World of Warcraft (wow.exe) wins)`.
- `gamecore check` gives the built-in defaults that do nothing on the machine (`x3d_mode`
  without the X3D driver, `disable_split_lock` without split-lock detection) one short note
  instead of one per setting on every check.
- `scan --all` leaves out users who cannot log in (Nix build users compiling during a
  rebuild), and a process that rewrote its title (`sshd-session: alice@pts/0`) is named
  `sshd-session` instead of `0`.
- `status --socket` was accepted and ignored; it is refused now and names
  `gamecore call --socket PATH status`.
- `hardware --root` and `check --root` say that power-profiles-daemon and scx_loader are not
  asked for a captured tree, instead of "is not running" and "does not answer".
- The frequency-driver tip says on Intel that intel_pstate is the right driver; the
  Resizable BAR tip names AMD's Smart Access Memory.
- Messages: `poll_interval` "must be more than 0", `power_profile = 3` and `x3d_mode = 3`
  name the values there are, `run --verbose` and `scan` name only configuration files that
  exist, and `--help` names sched_ext, the free settings, priorities, pinning and paused units.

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

[Unreleased]: https://github.com/dMopp/gamecore/compare/v0.1.0-beta.1...HEAD
[0.1.0-beta.1]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.2...v0.1.0-beta.1
[0.1.0-alpha.2]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.1...v0.1.0-alpha.2
[0.1.0-alpha.1]: https://github.com/dMopp/gamecore/releases/tag/v0.1.0-alpha.1

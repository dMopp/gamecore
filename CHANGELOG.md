# Changelog

All notable changes to GameCore are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/) – while the version is `0.x`, a minor release may
change behaviour, the configuration format (`version` in the file) and the socket protocol
(`protocol` in `hello`).

## [Unreleased]

Pull requests add their entry here.

## [0.3.0] - 2026-12-27

### Added

- **The CPUs show what they do.** The window draws every CPU as a bar that fills as far as it is
  busy, by the L3 cache they share (or by kind of core), with the load of the last two minutes as
  a curve, and colours those a game is pinned to or the X3D mode prefers: you see whether a game
  runs where it should. On the overview and the hardware page.
- **What the next game gets:** while no game runs, the overview lists the values the general
  profile will set, beside those of now.
- **Benchmark results as frame rates:** average, 1 % low and 0.1 % low of the better value against
  the other's, beside the frame times.

### Changed

- **A new look for the window.** Each page opens with its main point, large, on a slanted field in
  your accent colour; beside it are your games or the CPUs, below it slanted tiles with every
  setting GameCore changed and the value it replaced. The pages are named at the top instead of in
  a sidebar. Colours, light and dark still come from your theme.
- **Everything at one slant:** the pictures of the games, and the initials of those without one,
  are cut to match, and a slanted edge wipes from one page to the next and when a game starts or
  ends. With animations turned off in the system it changes at once.
- Larger pictures on the profiles page, made as sharp as the screens are, not always for twice
  that. Tables share their width among the columns.
- The top of the profiles page and, while no game runs, of the overview shows some of your games,
  others each time you open it.
- The narrowest window is 640 pixels; the layout for the width of a phone is gone.
- **Less memory and computing time beside the game.** The window draws with the processor instead
  of the graphics card, which takes about 65 to 145 MB instead of 380 to 430 and is as smooth;
  `GSK_RENDERER` still chooses another way. An open window costs the daemon about half of what
  it did and itself a ninth: only the status is asked every 2 seconds, everything else every 10
  seconds or when something happens, the advice once a minute. A value changed by another
  program can therefore show a few seconds later.

### Fixed

- *Forget* on a detected game, and every other change to a page, no longer scrolls it up.

## [0.2.4] - 2026-12-25

### Fixed

- **A paused unit is no longer forgotten when systemd does not play along.** A unit that could
  not be thawed or started after the game was dropped from the list and stayed paused, even over
  a restart of GameCore. It now stays remembered and is tried again, less and less often, and
  when the daemon ends or starts. The same goes for a freeze that came about although the call
  failed, and for a unit one game wants stopped and a later one frozen.
- **A free setting the kernel shows in other words** (`Y` for a `1`) is written once instead of
  at every scan, and goes back after the game.
- **`cpu_weight`** is tried again as well when it cannot be put back.
- **The stop command of a regex profile** also runs when the game ended while the service was
  stopped, or when the configuration is reloaded during the grace period.
- **No scan after scan while a game that is gone waits out its grace period.** When a process
  ended before it could be watched, the daemon scanned without a pause and answered nobody.
- **A second `gamecore run`** beside the service ends with a message. It used to put the
  service's settings back and take over its socket. `--dry-run` works beside it as before.
- **An import through the socket** takes at most 500 regex profiles, and no longer than half a
  second to compile their patterns; any local user could hold up the daemon with a dry run.
  `regex.test` looks at the first 32 KiB of a command line.
- **A free setting the declarative file does not offer for a while** stays in the daemon's file
  and is in use again once it is offered. Saving any profile used to delete it.
- **`gamecore measure`** keeps its connection while it waits: with `--wait` or `--delay` of
  five minutes and more the daemon had closed it, and the measurement failed. A second
  measurement no longer stops the log of the one that runs, and a line `autostart_log=1` that
  cannot be taken out of MangoHud's settings is named instead of forgotten.
- **The tip about measured settings** lists each game and setting once, so that what it copies
  is a valid configuration, and is content with a free setting measured best when kept.
- **Unsaved changes in the profile editor** beside the profiles are kept when the page is made
  anew - another program changed a profile, the daemon answered again -, and choosing another
  profile asks before it discards them. The filter of the profiles stays as well, and a change
  of the profiles no longer switches from another page to the Profiles page.
- **The window after a restart of the daemon** no longer shows the merged profiles of before.
- **Undoing the set-up of MangoHud** also warns of changes made by hand between two set-ups.
- **The commands for Arch-based systems** download the packages before they install them: pacman
  refuses an unsigned package from an address.
- **`make install-daemon PREFIX=/usr/local`** works, and leaves a configuration that is there
  already alone.
- **No busy loop** while a connection waits to be closed or a client that hung up waits for its
  turn.

### Changed

- **The window does not ask the daemon every two seconds while it cannot be seen** (minimised,
  or on another workspace), where the desktop tells it so. It asks again as soon as it shows.
- **The window is tested against the real daemon** on every push: `packaging/ci/test.sh` sets
  `GAMECORE_BIN`, without which that test passed without looking.
- libc 0.2.192.

## [0.2.3] - 2026-12-15

A maintenance release; GameCore behaves as in 0.2.2. The configuration format (version 1) and
the socket protocol (version 2) stay as they are.

### Added

- **A project website** at <https://dmopp.github.io/gamecore/>: an overview, the documentation
  of `docs/` as pages of their own, and the screenshots. It is built with Hugo from the
  repository itself – the pages are `docs/`; the summary, the first paragraph and the picture
  captions of the overview come from the AppStream file, the version from `Cargo.toml` – and
  published by `.github/workflows/pages.yml`.
  `nix develop .#website -c scripts/website.py check` builds and checks it locally.

### Changed

- **The website is the homepage everywhere:** in the AppStream file, the Nix packages, the
  Arch, Fedora and Debian packages and both `Cargo.toml`; the repository stays the link to the
  source code (Debian's `Vcs-*` fields, the tarball the Arch and RPM packages download).
  `packaging/ci/check-versions.sh` checks that every package names the same homepage.
- serde 1.0.230.

## [0.2.2] - 2026-12-08

A maintenance release; GameCore behaves as in 0.2.1. The configuration format (version 1) and
the socket protocol (version 2) stay as they are.

### Added

- **A page in software centres.** The window's package installs an AppStream file
  (`/usr/share/metainfo/io.github.dmopp.GameCore.metainfo.xml`), so GNOME Software, KDE
  Discover and other stores show GameCore with a description, screenshots, its releases and
  links. The packages check it while they are built.

### Changed

- **One short description in every package:** "Per-game system tuning for Linux" for the
  service, and "Window for GameCore: what the daemon does, and its profiles" for the window –
  in `Cargo.toml`, the Nix packages, RPM, DEB and both PKGBUILDs. `check-versions.sh` fails
  when one differs.
- **Dependabot:** on Mondays; minor and patch updates as one pull request per program, a new
  major version on its own; new versions wait three days (a major version seven) before they
  are proposed.
- The release workflow uses cachix-action 18.0.0, and serde_json is 1.0.157 in both programs.

## [0.2.1] - 2026-12-03

Four more tips in `gamecore advice`. The configuration format (version 1) and the socket
protocol (version 2) stay as they are.

### Added

- **Four more tips in `gamecore advice`:** `dirty-writeback` (with 32 GB of memory or more
  and a disk without writeback throttling – BFQ, switched off, or rotating – fixed limits for
  unwritten data, `vm.dirty_bytes` 256 MiB and `vm.dirty_background_bytes` 64 MiB, instead of
  the ratios that come to many gigabytes), `zram-tuning` (with swap on zram alone,
  `vm.swappiness` 180 and `vm.page-cluster` 0, with `vm.watermark_boost_factor` 0 named along;
  only the values that differ), `shader-cache` (read from a running game's environment: a
  shader cache limit above the 1 GB default of Mesa and NVIDIA; without a game, "unknown"; the
  remedy names a cache per game first – `PROTON_LOCAL_SHADER_CACHE=1` for Proton-CachyOS and
  Proton-GE in Steam, umu and Faugus, Steam's Shader Pre-Caching – and a session-wide limit
  for official Proton and native games) and
  `nmi-watchdog` (information only, never a hint: whether the hard lockup detector runs). Each
  hint with sources and a remedy for NixOS and for `/etc/sysctl.d` or `/etc/environment.d`.

## [0.2.0] - 2026-12-02

The end of a game is noticed at once and watching the processes costs less; a detected game
can be ignored; GameCore steps aside where scx.service manages the sched_ext schedulers; and
the window is calmer, its cards tidy. The configuration format (version 1) and the socket
protocol (version 2) of 0.1.0 stay as they are; there are only additions.

### Added

- **Ignore a detected game:** *Ignore* in the menu of a game under the window's *Detected
  games* writes a game profile with only `ignore = true` – the key that exists, no new one –
  so GameCore leaves the program alone and it leaves the list. A new part *Ignored* on the
  Profiles page lists every game profile that ignores its game (no longer among the cards of
  the games); *Stop ignoring* deletes such a profile when it holds nothing but `ignore`, and
  otherwise only switches `ignore` off, so that settings of the user's own are never lost.
  `games.seen` says `ignored` for each game (protocol version 2, only added to) and
  `gamecore seen` marks those games.
- **scx.service is named, and never switched against.** scx 1.1.5 manages schedulers also
  through its own unit `scx.service`, with `scxcli` and `scxtui`. GameCore switches schedulers
  only through scx_loader; while scx.service runs it switches nothing – forced or not – and
  does not wake scx_loader, and `gamecore hardware`, `gamecore status` and the window say
  "schedulers are managed by scx.service (scxcli), GameCore switches them only through
  scx_loader". scx_loader installed as well is named as a conflict, and a new tip of
  `gamecore advice` (`scx-service`) points it out once both run. A scheduler someone started
  by hand, outside scx_loader, is not switched against either, and what a scheduler decides
  itself is then locked for the one that runs. GameCore never starts, stops or configures
  scx.service ([docs/sched-ext.md](docs/sched-ext.md#scxservice-and-scxcli)). Protocol and
  configuration unchanged.

### Changed

- **What a sched_ext scheduler decides itself, for the experimental ones of scx 1.1.5 too.**
  scx_flow, scx_mlfq, scx_rburst, scx_reevdf, scx_rlocal and scx_rvtime are in the table with
  the places in their sources (sched-ext/scx 14797b1); scx_reevdf has cgroup callbacks, so a
  running ananicy-cpp with cgroup rules keeps it from starting. The locks themselves are the
  same as before ("locked in doubt" for a scheduler not in the table).
- **"scx_loader is available (started through D-Bus when needed)"** instead of "scx_loader is
  running" where scx_loader slept until GameCore asked: whether it ran is read from systemd
  before the question on the bus, which would start it.
- The system tests run against scx 1.1.5 and scx_loader 1.2.0 (nixpkgs in `flake.lock` moved on).
  There scx_bpfland fails when it starts right after another scheduler – in the test's virtual
  machine on Linux 6.18, not on Linux 7.3.6 on real hardware – so the test uses scx_cosmos in
  its place ([sched-ext/scx#4027](https://github.com/sched-ext/scx/issues/4027)).
- **The end of a game is noticed at once, and looking at the processes costs less.** The
  daemon waits on a pidfd for each process of a running game and notices its end the moment it
  happens, instead of with the next scan up to `poll_interval` later; the game then ends once
  `grace` is over. A scan reads in full only new processes and those of running games; of the
  others it reads only the name the kernel keeps for them (`comm`), and a process again in full
  only when that name changes (a new program, or Wine taking the name of the Windows program).
  Every 9 seconds a scan reads every command line, so a program that rewrites only that is
  recognised within 9 seconds instead of within `poll_interval`. The same games are recognised
  as before, the service needs no new rights, and where the kernel has no pidfds the next scan
  notices the end, as before ([When a start and an end are
  noticed](docs/games.md#when-a-start-and-an-end-are-noticed)).
- **A calmer window.** Every page opens with what matters at a glance, the rest on demand:
  - The longer words of a part now sit behind an *i* beside its heading, instead of above
    it, and headings are small spaced capitals. Hints on the Advice page start closed, and the
    hardware table explains *why* in its tooltip and details rather than in a column of its
    own.
  - Panels with soft corners and a fine edge stand on a slightly shaded page, in light and in
    dark. All colours come from the theme: the user's accent, the window's colours, and
    libadwaita's colours for success and warning.
  - The overview shows how many settings GameCore changed for the running game and each
    changed value beside the figure; the advice beside it.
  - The hardware page lists the processor in a few lines, with the rarer facts under *Other
    processor info*, draws the CPUs as a map by L3 cache or by kind of core, and counts how
    many settings work here.
  - The Benchmark page shows the newest result at the top, with the frame times of both
    values as bars, and draws them in each result as well.
  - A game without a picture shows its initials on a soft gradient of the accent colour; a
    detected game without one is a compact line instead of a poster's card. Under a card's
    name, at most two lines long, stand two short lines that wrap between words and are never
    cut short.
  - Values in the lists wrap rather than being cut, such as a long processor name; the values
    GameCore changed stand in two columns on a wide window.
  - On a narrow window, panels stand one below the other.

### Fixed

- **Every game card has one size.** With a large font, the *Add profile* button made the cards
  of detected games wider than the others, and their picture grew with them. The picture of a
  card now has the size of a poster whatever is below it, and the button's words wrap
  instead, so the cards of *Games* and *Detected games* match, large and small, with and
  without a picture.
- **Small cards stay tidy.** Their lines under the name no longer wrap onto three or four
  lines: a small card has one short line ("6 settings", "31 d · 2 starts"), at the same height
  in every card of a row, with all of it in its tooltip, and *Add profile* is an icon button
  with its name in the tooltip.
- **The words under a card stand centred.** The name, at most two lines, and the lines below
  it are centred under the picture, on large and small cards; the menu sits on the corner of
  the picture, so nothing stands beside the name, and *Add profile* stands in the middle.
- **A game's name is never split inside a word.** On a card it takes at most two lines,
  broken only between words; where a word does not fit, the name ends with "…", all of it in
  the tooltip. Small cards had split names such as "Megabo-nk".
- **The jumps of the Profiles page show with small cards too.** They showed only while the
  page was taller than the window, so with small cards, whose page often fits, they were gone.
  Now they are there whenever the page has two parts or more to jump to.
- **The window chooses no line on its own.** The tables of the overview, the hardware and the
  profiles page no longer start with their first line highlighted while no details are shown.
  A click chooses a line and opens its details; closing them – the close button, Escape or a
  click beside them – lets go of the line again, and of a chosen game card. The advice table,
  which has no details, chooses nothing. Pinned details with nothing chosen say so instead of
  standing empty.

## [0.1.0] - 2026-12-02

The first stable version. Since 0.1.0-beta.3: a new window, the games GameCore has seen start,
GameCore and ananicy-cpp or a sched_ext scheduler no longer writing the same settings in turn,
a safety net for paused units, and a lighter daemon.

### Added

- **Next to ananicy-cpp:** where ananicy-cpp runs and its rules name a process of a game,
  GameCore leaves to it what the rule sets – `nice` (for `nice`, `latency_nice`, `sched`),
  `io_priority` (`ioclass`), `cpu_weight` (`cgroup`) and `pin_cores` (`cpuset`) – instead of
  both writing in turn. The rules are read as ananicy-cpp reads them (types, overrides,
  `name_regex`, `ananicy.conf`, broken lines passed over). Status, `gamecore hardware`,
  `gamecore check`, the window (greyed rows, "Set in this profile, not applied") and a new tip
  `ananicy` in `gamecore advice`, which recommends turning ananicy-cpp off, say so. A sched_ext
  scheduler that reads what its rules set (the nice value, the class, cgroups, cores) is not
  started while it runs. Why off is better, with sources: [docs/ananicy.md](docs/ananicy.md).
- **What a sched_ext scheduler decides itself is not written:** while a game's profile names a
  scheduler, GameCore runs one for another game, or one runs that GameCore did not start,
  `nice`, `cpu_weight`, `pin_cores` and the free settings of the kernel's scheduler are left
  alone, with the reason in the status, the log and the window; `io_priority` stays. The X3D
  mode is set before the scheduler starts, kept while one runs, and put back after it. The
  table per scheduler, from their sources: [docs/sched-ext.md](docs/sched-ext.md#what-a-scheduler-decides-itself).
- **The window's table "Settings right now"** has a line for the priorities and cores of each
  running game, and marks what a profile sets that is not applied, with why.
- **Games seen starting:** the daemon notes every game it begins to look after – key, name,
  what made it a game, first and last start, how often, who played it – in
  `/var/lib/gamecore/seen.json` (at most 500, the one started longest ago goes first; a broken
  file is put aside). Only real starts count: not a game taken over after a restart, never an
  ignored program, an app Steam calls an application or a tool, or Steam's install scripts.
  The socket gives the list with `games.seen` (for everyone, with `has_profile` for each) and
  takes games off it with `games.forget` (profile rights); protocol version 2, only added to.
  `gamecore seen [--json]` and `gamecore seen forget KEY...` do the same on the command line.
  The window's *Detected games* shows it. Guide: [docs/commands.md](docs/commands.md#gamecore-seen).

### Changed

- **A new window.** The pages are in a sidebar. The Overview shows a running game at the top –
  its picture, its profile, what GameCore changed for it, *Save as game profile* – and
  *Settings right now* as a table by group (now, without a game, set by, a note), with the
  explanation of the chosen row beside it, and the last measurements. The Profiles page shows the
  general and regex profiles in a table and the game profiles as cards with pictures or as a
  list, with a filter, an order and two card sizes; the editor opens beside the chosen profile,
  and a new game profile is made with an assistant that leads through the groups of settings.
  *Detected games* lists the games seen starting that have no profile, with *Add profile* and
  *Forget*. Pictures come only from this machine – one chosen with *Choose picture…*
  (`~/.local/share/gamecore/covers`), Steam's library cache, Steam's grid pictures of shortcuts,
  Lutris and Faugus Launcher; nothing is downloaded. Hardware, Advice and Benchmark begin with
  tiles of their figures. [docs/window.md](docs/window.md).
- **A profile that names a sched_ext scheduler and sets `nice`, `cpu_weight`, `pin_cores` or
  a free setting of the kernel's scheduler itself is refused** (`gamecore check`,
  `profiles.set`): the scheduler decides these itself. Take one of the two out. Inherited, such
  a value is not refused but not applied, and `gamecore check` notes it. `x3d_mode` together
  with a scheduler is fine.
- **The window: "general profile" and `[default]`.** Hints that say where something goes in the
  configuration speak of the general profile and name the table once ("in the general profile
  ([default.units])"), with the file and its NixOS counterpart in the tooltip and a link to the
  documentation. The Profiles page and the documentation say once that the general profile is
  `[default]`.
- **The window: choices seen whole.** No choice of a dropdown is longer than fits beside its
  row ("Cache cores", "Own list", "100 (default)", "Best effort 4", "Kernel scheduler"); what a
  choice means is said below the row – for "Pin to cores" with the CPUs of this machine. An
  own list of CPUs is checked as it is typed and keeps the profile from being saved while it
  is none. Groups of settings a daemon does not know are not shown empty.
- Documentation: a new page, [Where each setting is set](docs/settings.md), says for every
  setting whether the window can change it, in which kind of profile, and why units, free
  settings and `pin_cores` are limited; it also says that the window's *General profile* is
  `[default]` in the file and `services.gamecore.settings.default` on NixOS, and the pages use
  these names alike. Pausing units and pinning to cores start with a step-by-step setup.
- **Smaller, and lighter while the window is open.** Both programs are built optimised for
  size: the daemon is 4.1 MB, the window 2.9 MB. A look of the window asked systemd about
  every paused unit three times and waited 10 ms for each answer; it now asks once (what
  systemd said stands for 250 ms, a scan always asks anew) and the daemon answers in about
  27 ms. A scan reads each command line in `/proc` in one read. On the development machine the
  daemon takes 0.16 % of one core without a window and 1.1 % with one. Documentation: a new
  page, [Resource use](docs/performance.md), with the figures and how they were measured.

### Fixed

- **Paused units run again when the daemon is gone for good.** A daemon that died and did not
  come back – systemd's start limit after a crash loop, a configuration that no longer loads,
  `systemctl kill` followed by a stop – left frozen units frozen and stopped ones stopped until
  the next reboot. systemd now runs `gamecore restore-leftovers` after every end of the
  daemon (`ExecStopPost=`); it puts back what is left in `restore.json` without a daemon and
  without the configuration. A pause is also written to `restore.json` before the unit is
  frozen or stopped, not after, so a daemon killed in between leaves it behind too; and what
  cannot be put back stays there for the next try. [docs/quiet.md](docs/quiet.md#what-guarantees-the-units-run-again)
  lists every case.

## [0.1.0-beta.3] - 2026-12-01

Fixes: a game's profile no longer switches on while Steam runs the game's install scripts, and
GameCore no longer waits 25 seconds for scx_loader or power-profiles-daemon when they are
started on demand. The window shows the settings of a profile the same way everywhere.

### Changed

- **The window, made consistent.** The settings of a profile stand in the same groups and order
  everywhere – processor, power, scheduler, priorities and cores, quiet while playing,
  commands, free settings: in the editor, on the Profiles page, in "Settings right now" and on
  the Hardware page, under the same names ("Screen blanking", not "Idle inhibitor"). In the
  editor every row says in a few words what it does, and what "Inherit" comes to and from
  where ("Inherited from the general profile: Cache"), so an inherited value is told apart
  from the same value set here. A setting only a game profile can have and an empty list of
  units or free settings are said, not left out. Remarks of the hardware detection are one
  line; the reason in full is in the tooltip and on the Hardware page. Subtitles use a dash
  where a dash belongs and end without a full stop; buttons that show only an icon have a
  tooltip and a name for screen readers.

### Fixed

- **Updating a game in Steam switched its profile on for a few seconds.** After an update, and
  before the first start, Steam runs the game's install scripts below a reaper of their own,
  `reaper SteamLaunch AppId=<id> Install=1 -- …`, which GameCore took for the game. Such a
  reaper is no game now, and nothing below it is; the game itself counts as before, also
  while the scripts still run.
- **sched_ext: the call that wakes scx_loader.** scx_loader is usually started through the bus
  by the first call, and that call now and then got no answer (about one in 40). GameCore then
  waited busctl's 25 seconds, doing nothing else, and took scx_loader for missing: at start-up
  the setting showed as not applicable, at a game's start the scheduler was not set. Calls to
  scx_loader now wait 5 seconds and are sent once more when unanswered. This was also why the
  system test `sched-ext` failed now and then.
- Calls to power-profiles-daemon wait 5 seconds too and are sent once more when unanswered.
  It lost none of 80 calls that started it through the bus, but one that hung kept GameCore
  from scanning and from answering the window for 25 seconds.

## [0.1.0-beta.2] - 2026-11-30

Second beta. The A/B measurement, held back from 0.1.0-beta.1, is in: from the command line and
from a new Benchmark page in the window. It has measured World of Warcraft under Proton on the
development machine, also from the Benchmark page; Flatpak Steam and the countdown are tried
in tests only. Steam's own tools and applications no longer count as games.

### Added

- **A/B measurement:** `gamecore measure SETTING [A B]` switches one setting of the
  running game between two values, round after round (A B, B A, …), each with time to settle,
  and compares the frame times of MangoHud's log: mean, 99th and 99.9th percentile, the scatter
  between rounds, and whether the difference is larger than that noise (95 % interval over the rounds;
  under 1 % it is called too small to matter). It measures `x3d_mode`, `disable_split_lock`,
  `power_profile`, `scx_scheduler`, `scx_mode`, `nice`, `io_priority`, `cpu_weight`,
  `pin_cores` and free settings – for example `pin_cores cache keep`, whether pinning gains
  anything over the cache mode alone. The game has its profile again when the measurement
  ends, is interrupted or killed, and after a restart of the service. The command reads
  MangoHud's configuration (and touches it only to have MangoHud reload it, see below);
  results are kept per user in `~/.local/state/gamecore/measurements.json`, and nothing is
  written into a profile. `gamecore status` and the window say when a game is
  overridden for a measurement. Guide: [docs/measuring.md](docs/measuring.md).
- **Window: the page Benchmark** (<kbd>Alt</kbd>+<kbd>5</kbd>): whether MangoHud is installed
  and how to turn it on in a game; setting up MangoHud's log in
  `~/.config/MangoHud/MangoHud.conf` on a click, after showing the lines that change, with a
  backup and Undo – only `log_interval`, `log_duration`, `output_folder` and on request
  `autostart_log`, every other line kept, as the user and never as root; starting a
  measurement for a running game (setting, values A and B, rounds) and following it, with
  Cancel; the results with verdict, figures and date, each of which can be deleted or, when one
  value measured better, put into the game's profile through the profile editor.
- **Socket:** `overrides.set` and `overrides.clear`, temporary overrides of a running game's
  settings for the group that may change profiles, which `gamecore measure` uses. They end with
  the connection that set them, their time (`ttl`), the game and the daemon; one may pin, since
  it is for one game. `status.games[].override` shows one; error codes 12 `busy` and 13
  `not_written`. Protocol version 2, only added to.
- **Advice:** the tips `measuring` (MangoHud is not installed) and `measured` (a value that
  measured better, and the line to put into the game's profile).
- **Steam apps that are no games:** what Steam itself calls an application or a tool –
  Wallpaper Engine, Lossless Scaling, SteamVR – no longer counts as a game, although Steam
  starts it like one. GameCore reads the type from Steam's app info cache in the player's
  Steam directory (`appinfo.vdf` of versions 39 to 41, the shard files of version 42), keeps
  it, and reads the file again only when it changed; a cache it cannot read leaves every app a
  game. `steam_non_games = false` turns it off, a game profile for the AppId makes one app a
  game. `gamecore scan` lists such apps under *Not games, by Steam*, `processes.list` gives
  `steam_type` and `title`, and the window names them on the Overview with *Treat as a game*.
  Proton, the Steam Linux Runtime and the redistributables were never taken for games: Steam
  runs them inside the game's launch line. Guide:
  [docs/games.md](docs/games.md#steam-apps-that-are-no-games).
- **Steam as a Flatpak** for measuring: the tip `measuring` asks for MangoHud's Flatpak
  extension when `com.valvesoftware.Steam` is installed; the window's Benchmark page shows the
  extension, the launch option `MANGOHUD=1 %command%`, and both MangoHud files – the host's and
  Flatpak Steam's own –, which of them Flatpak Steam reads, and sets up either on a click;
  `gamecore measure` finds the log where Flatpak Steam's sandbox puts it
  (`~/.var/app/com.valvesoftware.Steam`).
- **Measurement: a held frame rate is told.** When every stretch ran at the same steady frame
  rate (a usual rate such as 60 or 144 FPS within 0.5 %, or all stretches within 0.02 % of each
  other), the verdict is `capped` instead of "no difference": a frame-rate limit or V-Sync hid
  any difference, and the result says to turn it off and measure again. `gamecore measure`
  notes it after the first stretch already; `measurements.json` keeps `{"capped": N}`; the
  window shows *Capped at N FPS*; the tip `measured` proposes nothing for it.
- **Measurement: MangoHud's log ends with it.** With `control=mangohud-%p` in MangoHud's
  settings (its control socket; the window's "Set up…" offers the line), `gamecore measure`
  starts the log itself, without Shift_L+F2, and stops it when the measurement ends, however
  it ends – also for games in Flatpak Steam (their process id in the sandbox). Without the
  socket it says at the end that MangoHud is still logging and how to end it. A socket counts
  only when MangoHud greets within a second, and connecting never waits: under Proton/DXVK
  another Vulkan instance of the game often holds the socket and never answers (found with
  World of Warcraft), and then the command says so and falls back to Shift_L+F2 instead of
  claiming to have stopped the log or hanging on a full queue.
- **Measurement: the log starts and ends under Proton too.** When no control socket answers,
  `gamecore measure` has MangoHud reload the file of settings it reads (the one MangoHud picks,
  Flatpak Steam's included): to stop a log started by hand it sets the file's modification time
  to the time it already has, which MangoHud's inotify sees as a change and the file not at
  all; to start one it appends `autostart_log=1` for the measurement and takes it out again
  however the measurement ends (on record first, so that a killed one is undone by the next).
  It checks that the log stopped, and does not reload when the file sets `autostart_log`
  itself, the game uses `MANGOHUD_CONFIG`, or the file cannot be written – then it points to
  Shift_L+F2.
- **Measurement: a countdown before it begins.** `gamecore measure --delay S` counts S seconds
  down, a line a second, before anything is switched or logged (default 0, so scripts stay as
  they were; Ctrl+C during it changes nothing). The window's Benchmark page starts with 5
  seconds and shows them ("Starting in 5 … switch to the game"), Cancel included.

### Changed

- The A/B measurement is built in by default (Cargo feature `measure`, now a default one): the
  packages, Nix and CI have it. `--no-default-features` leaves it out.
- Documentation: [docs/measuring.md](docs/measuring.md) begins with a step-by-step guide for
  people new to MangoHud – installing it, turning it on in Steam, Lutris, Heroic and Faugus,
  its settings, measuring, keeping the result, and what to do when it does not work.
- Wine template: the installers of the .NET runtimes and Framework, MSXML, PhysX and Games for
  Windows Live, `msedgewebview2.exe` and crash senders (`CrashSender*.exe`) are no games;
  Winetricks is a new source of the lists. Anti-cheat starters such as `DayZ_BE.exe` stay games
  on purpose, see
  [docs/games.md](docs/games.md#where-the-lists-come-from-and-what-to-do-when-a-launcher-is-missing).
- The title of a Steam game is also found when Steam is the Flatpak or the Debian package.

### Fixed

- **Free settings: sysctls that need a capability.** A sysctl whose handler in the kernel asks
  for `CAP_SYS_ADMIN` (`kernel.numa_balancing`, `kernel.sched_schedstats`, …) or another
  capability the service does not keep failed only when a game wanted it, with a line in the
  log. Now `gamecore check`, `gamecore hardware`, `gamecore status` and the window say
  beforehand *not available here: needs CAP_SYS_ADMIN, which the service does not have*, and
  nothing is tried. The service finds it out with a write of no bytes, which changes nothing;
  `check` and `hardware` go by a list from the kernel sources. The service keeps its
  hardening. New: `unavailable` in `free` of `profiles.list` and `free` in `hardware`.
- **Free settings: two names of one file.** Names that lead to the same file through
  symbolic links (`/sys/block/sda/…` and `/sys/class/block/sda/…`) counted as two settings,
  each remembering and restoring the file on its own. Now they are one setting, by the
  file's own path: the game that started first keeps it, and one value is put back. A
  profile that names one file twice is an error of the configuration (`gamecore check`, the
  daemon, `profiles.set`, `profiles.import`).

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

[Unreleased]: https://github.com/dMopp/gamecore/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/dMopp/gamecore/compare/v0.2.4...v0.3.0
[0.2.4]: https://github.com/dMopp/gamecore/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/dMopp/gamecore/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/dMopp/gamecore/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/dMopp/gamecore/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/dMopp/gamecore/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/dMopp/gamecore/compare/v0.1.0-beta.3...v0.1.0
[0.1.0-beta.3]: https://github.com/dMopp/gamecore/compare/v0.1.0-beta.2...v0.1.0-beta.3
[0.1.0-beta.2]: https://github.com/dMopp/gamecore/compare/v0.1.0-beta.1...v0.1.0-beta.2
[0.1.0-beta.1]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.2...v0.1.0-beta.1
[0.1.0-alpha.2]: https://github.com/dMopp/gamecore/compare/v0.1.0-alpha.1...v0.1.0-alpha.2
[0.1.0-alpha.1]: https://github.com/dMopp/gamecore/releases/tag/v0.1.0-alpha.1

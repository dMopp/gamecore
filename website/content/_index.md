---
# The home page. Its summary, its first paragraph and the screenshot captions come from the
# AppStream metainfo (data/io.github.dmopp.GameCore.metainfo.xml), the version from
# Cargo.toml; what is written here follows README.md. Links to site pages are written as
# "/docs/hardware#power-profile" and checked when the site is built.
title: GameCore

# The values in the picture of the overview (docs/images/overview.png), as the window shows them.
changed_lede: What GameCore set while Veloren runs, and what comes back afterwards.
changed:
  - {name: X3D mode, now: Cache, before: Frequency}
  - {name: Power profile, now: Performance, before: Balanced}
  - {name: CPU priority (nice), now: "-5", before: "0"}
  - {name: btrfs-scrub@-.service, now: Frozen, before: Active}

steps:
  - title: Recognised by itself
    text: >-
      Every game Steam starts is recognised by itself, other games by the name of their
      program; the Wine template covers Windows games that Wine or Proton run outside Steam.
      No launch options, no wrapper scripts. [How games are recognised](/docs/games)
  - title: One profile per game
    text: >-
      A game's own profile beats a regex profile, and a regex profile beats the general
      profile. A setting the machine does not have is skipped, and so is one that would
      change nothing there. [Configuration](/docs/configuration)
  - title: Put back when it ends
    text: >-
      When the last game that wants a setting ends, the setting goes back to what it was
      before the game. The power profile, the scheduler, priorities, free settings and units
      stay as they are if you changed them by hand in the meantime.
      [What each setting goes back to](https://github.com/dMopp/gamecore/blob/main/README.md)

features_lede: >-
  What a profile can set while its game runs. Without any profile, every recognised game gets
  the cache mode, the performance profile and split-lock mitigation off, where the machine has
  them; `"keep"` (for the split lock `disable_split_lock = false`) leaves a setting alone.
  [Configuration](/docs/configuration)

features:
  - title: X3D cache mode
    text: >-
      On AMD X3D processors with two CCDs (7900X3D, 7950X3D, 9900X3D, 9950X3D): prefer the
      cores with the large 3D V-Cache or the faster-clocking ones, game by game.
      [Hardware](/docs/hardware)
  - title: Power profile
    text: >-
      Switches power-profiles-daemon to `performance`, `balanced` or `power-saver`; without
      it, the CPU governor, for `performance` only. [Power profile](/docs/hardware#power-profile)
  - title: sched_ext scheduler
    text: >-
      Starts the sched_ext scheduler you name through scx_loader, in one of its modes such
      as `gaming`, or stops a running one for the length of the game.
      [The sched_ext scheduler](/docs/sched-ext)
  - title: Priorities and CPU weight
    text: >-
      The CPU and I/O priority of every thread of the game and of everything it starts, and
      the CPU weight of the systemd unit it runs in. [Priorities](/docs/priorities)
  - title: Pinning to cores
    text: >-
      In a game's own profile: restrict the game to the cores with the larger L3 cache, to
      the P-cores of an Intel hybrid processor or to a list of cores.
      [Pinning](/docs/priorities)
  - title: Split-lock mitigation
    text: >-
      Sets `kernel.split_lock_mitigate = 0`, so games that take split locks are not slowed
      down on purpose by the kernel. [Split lock](/docs/hardware#split-lock-mitigation)
  - title: Free settings
    text: >-
      Files below `/sys` and sysctls the configuration names, with the value given for the
      game. [Free settings](/docs/free-settings)
  - title: A quieter background
    text: >-
      Pauses systemd units such as a file system scrub while you play, and keeps the screen
      from blanking during a game played with a gamepad, where the desktop's idle service
      honours logind's inhibitor. [Quiet while playing](/docs/quiet)
  - title: Start and stop commands
    text: >-
      Runs a shell command when the game starts and when it ends, as the user who plays.
      [Where they run](/docs/service#where-start-and-stop-commands-run)

tools:
  - title: Measure a setting
    text: >-
      `gamecore measure` switches a setting back and forth while you play, compares the
      frame times MangoHud logs and says whether the difference is larger than the noise.
      [Measuring a setting](/docs/measuring)
  - title: Advice
    text: >-
      `gamecore advice` looks at the machine and points out what else could be set up for
      games, each tip with its source. It changes nothing. [Optimisation advice](/docs/advice)
  - title: Next to other tools
    text: >-
      GameCore leaves to ananicy-cpp or a sched_ext scheduler what they decide themselves,
      and steps aside while Feral GameMode is in use. [Next to ananicy-cpp](/docs/ananicy) ·
      [GameMode](/docs/gamemode)

# Alt texts of the pictures, by file name; the pictures and their captions are those of the
# metainfo. The same texts as in docs/window.md.
alts:
  overview.png: >-
    Overview: Veloren running, its name large on a slanted field in the accent colour, beside
    it the picture of the game; below it six slanted tiles with the settings GameCore changed,
    each with the value it replaced; then every CPU as a slanted bar with its load and the
    table of all settings
  profiles.png: >-
    Profiles: beside the title the covers of some games, cut at a slant; below it the general
    and regex profiles in a table and the game profiles as slanted cards with their covers
  editor.png: >-
    The editor beside the profiles: its sections in a sidebar, the priorities of a game
    profile with where each inherited value comes from
  hardware.png: >-
    Hardware: the processor by name on a slanted field in the accent colour, beside it its
    CPUs as slanted bars with their load; below it the facts about it as tiles, and the table
    of settings, 8 of 10 working here
  detected.png: >-
    Detected games: games seen starting that have no profile, each a compact line with Add
    profile and a menu, and below them the ignored games

status: >-
  GameCore has been stable since 0.1.0 and has run as a service on three machines, with real
  games on one of them – an AMD Ryzen 9 9950X3D under NixOS. Which setting has been tried on
  real hardware and which only in virtual machines is in the
  [status table of the README](https://github.com/dMopp/gamecore#status). Reports from other
  processors and distributions help most.

closing: >-
  Packages for the Arch, Fedora and Debian families are attached to every release; NixOS gets
  a module from the flake, and an optional binary cache. Either way there are two programs:
  `gamecore`, the daemon and the command line, and `gamecore-ui`, the window.
---

## The window

`gamecore-ui` shows the running game with every setting changed for it, and each CPU with its
load, so you see whether the game runs where it should. It edits the profiles – the games as cards with their pictures, a new one with an
assistant – lists the games GameCore has seen start, and says what fits the processor and
what else could be set up for games. Everyone can look; changing a profile is for root and
the administrators' group. [The window](/docs/window)

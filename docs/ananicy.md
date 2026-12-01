# Next to ananicy-cpp

[ananicy-cpp](https://gitlab.com/ananicy-cpp/ananicy-cpp) sets the CPU and I/O priority of
programs by rules – CachyOS ships it with a large set of rules
([ananicy-rules](https://github.com/CachyOS/ananicy-rules)), among them many for games. It does
what GameCore's [priorities and cores](priorities.md) do, for every process its rules name.
Two programs that set the same value undo each other, and whoever writes last wins.

**GameCore recommends turning it off** while you use GameCore – the tip `ananicy` of
`gamecore advice` says so whenever it runs:

```
sudo systemctl disable --now ananicy-cpp
```

On NixOS: `services.ananicy.enable = false;`. GameCore never switches it off itself. Who keeps
it gets a GameCore that steps aside where the two would meet ([below](#what-gamecore-leaves-to-it)).

## Why off is better next to GameCore

Each point with where it shows; ananicy-cpp's code is that of
[gitlab.com/ananicy-cpp/ananicy-cpp](https://gitlab.com/ananicy-cpp/ananicy-cpp) at 3554447.

- **A profile's value does not apply where a rule has it.** GameCore leaves to ananicy-cpp what
  its rules set for a game's process ([below](#what-gamecore-leaves-to-it)). CachyOS's type for
  games sets the nice value and the scheduling class itself (`"type": "Game"` in
  `00-types.types`: `nice` -5, `ioclass`, `sched` normal), so for every game with such a rule
  `nice` and `io_priority` of its GameCore profile stay unapplied.
- **It sets them again and again.** ananicy-cpp applies its rules to every process when it
  starts, and afterwards to each process that starts, forks or is renamed – it listens to the
  kernel's process events (`src/platform/linux/process.cpp`; the netlink process connector,
  or with `USE_BPF_PROC_IMPL` the tracepoints `sched_process_exec` and `sched_process_fork`).
  A game that starts threads gets its values back with every new thread. `check_freq` (60 by
  default) times a full scan only with `--manual-scanning` (`src/main.cpp`); otherwise it is not
  a period of anything. So GameCore cannot set a value "after" ananicy-cpp and keep it.
- **A sched_ext scheduler reads what it sets.** The nice value reaches a sched_ext scheduler as
  the thread's weight, and `SCHED_IDLE` as the smallest weight (`kernel/sched/ext/ext.c`).
  GameCore does not start a scheduler that reads what the rules set
  ([The sched_ext scheduler](#the-sched_ext-scheduler)); with CachyOS's rules that is every
  scheduler of sched-ext/scx.
- **Rules go by program names.** A process is known by its first argument after the last `/`,
  else the name of its executable, else `/proc/<pid>/comm` (`get_command_from_pid` in
  `src/platform/linux/process.cpp`). The kernel cuts `comm` to 15 characters
  (`TASK_COMM_LEN` 16 in `include/linux/sched.h`). NixOS's wrappers keep the first argument
  (`wrapProgram … --inherit-argv0`), but the executable they start is `.name-wrapped`, which is
  what `comm` shows. Wine and Proton start a game with a Windows path as its first argument
  (`C:\Games\Wow.exe`); only a build with `USE_BPF_PROC_IMPL` turns that into `Wow.exe`
  (`src/platform/linux/process.cpp`), the default build (`USE_BPF_PROC_IMPL OFF` in
  `cmake/StandardProjectSettings.cmake`) takes the whole path, and a rule for `Wow.exe` does not
  name it. nixpkgs builds it with BPF (`withBpf ? true`).
- **`nice` counts within a cgroup.** On a systemd desktop with the cgroup `cpu` controller
  programs share the CPU by cgroup first, and the nice value only orders the threads of one
  cgroup against each other ([What fits your machine](priorities.md#what-fits-your-machine)).
- **The I/O class needs an I/O scheduler that honours it:** `bfq`, or `mq-deadline` for the
  class only. NVMe disks usually run `none`, where `ioclass` does nothing
  ([What fits your machine](priorities.md#what-fits-your-machine)).
- **It is hard to trace back.** A process that suddenly has nice 16 and I/O class idle may have
  a rule of the type `BG_CPUIO` (`"nice": 16, "ioclass": "idle", "sched": "idle"`); nothing in the
  process says who set it. ananicy-cpp logs what it applies only with `log_applied_rule = true`.
- **The rules are the same for every machine.** One rule per program name, whatever the
  machine and the game. Of the 290 rule files whose history git follows (ananicy-rules at
  a781d2c), 44 have not changed since before December 2024.

Its use is a machine whose CPU is busy all the time: a build or a backup that should not slow
the desktop down. For that there are narrower ways that name the one service:

- systemd: `Nice=`, `CPUSchedulingPolicy=idle`, `IOSchedulingClass=idle` on the unit
  ([systemd.exec](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html));
- NixOS's Nix builds: `nix.daemonCPUSchedPolicy = "idle";` and `nix.daemonIOSchedClass = "idle";`;
- GameCore pauses such a unit while a game runs ([units](quiet.md)).

## Three cases

For each game and each setting, in this order:

1. **A sched_ext scheduler first.** Where the game's profile names a scheduler, or one runs
   anyway, GameCore does not write what the scheduler decides itself – `nice`, `cpu_weight`,
   `pin_cores` – and does not switch the X3D mode under it, whether ananicy-cpp runs or not
   ([What a scheduler decides itself](sched-ext.md#what-a-scheduler-decides-itself)).
2. **ananicy-cpp does not run** – never installed, or switched off: GameCore writes what its
   profiles ask for, as far as 1. allows.
3. **ananicy-cpp runs:** the tip `ananicy` recommends turning it off. While it goes on running,
   GameCore leaves alone only what a rule sets for a process of the game – nothing else – and
   starts no sched_ext scheduler that reads what the rules set. The value of the profile stays
   in sight as not applied.

## What GameCore leaves to it

While ananicy-cpp runs, GameCore looks, for every process of a game – the game's process and
everything it started, for a Steam game everything below Steam's `reaper` – whether ananicy-cpp
has a rule for it, and leaves that process alone for what the rule sets:

| GameCore's setting | ananicy-cpp's keys |
|---|---|
| `nice` | `nice`, `latency_nice`, `sched` |
| `io_priority` | `ioclass` (with `ionice`) |
| `cpu_weight` | `cgroup` (the process is moved into a cgroup of ananicy-cpp's, out of the game's unit) |
| `pin_cores` | `cpuset` (recent ananicy-cpp pins too: `"cpuset": "x3d-cache"`) |

Also a value set in the game's own profile is not written there: ananicy-cpp would set its own
again with the next thread. Everything else stays GameCore's: X3D mode, split-lock mitigation,
power profile, paused units, free settings, and the four settings above for the processes the
rules do not name. A key that ananicy-cpp's configuration switches off (`apply_nice = false`
and so on in `ananicy.conf`) is GameCore's again. Once the rule is gone or ananicy-cpp stops,
the profile's value applies with the next look – within a minute, at once on a game start or a
reload – without a restart of GameCore.

Where a rule covers every process of the game, the setting is not set, with the reason:

```
nice: '-5' for World of Warcraft (wow.exe) is not set: ananicy-cpp sets this for Wow.exe (rule in /etc/ananicy.d/00-default/Games/x.rules, type Game); GameCore leaves it alone
```

Where it covers some (a rule for `wineserver`, say), GameCore sets the others, and the status
says so beside the value. `gamecore status`, the socket (`games[].settings`), the window's card
of the running game ("Set in this profile, not applied: ananicy-cpp sets this for Wow.exe …")
and its profile editor (the rows are greyed) show it; `gamecore hardware` shows ananicy-cpp
with what its rules set, the game profiles they name and the schedulers it keeps from starting;
`gamecore check` notes each such profile.

## The sched_ext scheduler

**Nothing switches ananicy-cpp off when a sched_ext scheduler starts.** Not scx_loader (its
source, sched-ext/scx-loader at ab63397, does not mention it), not the scx packages – the
services of sched-ext/scx, CachyOS's and Arch's `scx-scheds`, `scx-tools` and `scx-manager`,
the COPR spec of CachyOS for Fedora, NixOS's `services.scx-loader` and `services.ananicy`; Debian
and Ubuntu have no scx package of their own. The line "Disable ananicy-cpp when scx sched is
used" is in the changelog of falcond, a game daemon of PikaOS (`falcond/debian/changelog`,
version 1.0.3-101pika1, January 2025); falcond's rewrite of March 2026 dropped it. CachyOS's
wiki calls ananicy-cpp "usually okay to be used alongside" the schedulers and suggests turning
it off when a scheduler stalls ([sched-ext](https://wiki.cachyos.org/configuration/sched-ext/),
"ananicy-cpp & sched-ext").

GameCore starts a scheduler on scx_loader's bus (`SwitchScheduler`); no unit starts then, so a
`Conflicts=` of a unit could not switch ananicy-cpp off either. What counts is whether
ananicy-cpp runs when the game starts – GameCore looks at the processes, not at the
distribution.

While it runs, GameCore does not start a scheduler that reads what ananicy-cpp's rules set on
this machine – any rule, not only the game's: the scheduler schedules every process:

| ananicy-cpp sets | which schedulers read it |
|---|---|
| `nice`, `sched` | all: the weight comes from the nice value, `SCHED_IDLE` gives the smallest, `rr` and `fifo` take the thread out of sched_ext |
| `cgroup` | the ones with cgroup callbacks: scx_lavd, scx_mitosis, scx_eevdf, scx_flash, scx_forge (ananicy-cpp's cgroups set a CPU quota, `CPUQuota`) |
| `cpuset` | all: they may only place a thread on its allowed cores |
| `latency_nice` | none: the kernel has no such value (none in `include/uapi/linux/sched.h`), and no scheduler reads one |
| `ioclass` | none: that is the I/O scheduler's |

The sources per scheduler are in [What a scheduler decides itself](sched-ext.md#what-a-scheduler-decides-itself);
a scheduler not in that table is locked in doubt, "whose effect on it is not known". The
status, the log and the window say it with the game:

```
sched_ext: 'scx_lavd/gaming' for Cyberpunk 2077 (cyberpunk2077.exe) is not set: scx_lavd is not started while ananicy-cpp runs: ananicy-cpp sets nice for Wow.exe (rule in /etc/ananicy.d/00-default/Games/x.rules), which it reads as a task's weight - turn ananicy-cpp off to use it (docs/ananicy.md)
```

The window lists such a scheduler as "scx_lavd (not while ananicy-cpp runs)", with the reason.
`gamecore check` notes each profile that names one.

## How GameCore reads the rules

As ananicy-cpp does (its `rules.cpp`, `worker.cpp`, `config.cpp` and `process.cpp`), only
reading:

- ananicy-cpp counts as running when a process `ananicy-cpp` (or `ananicy`, the older one in
  Python, whose rules have the same form) runs. The daemon looks once a minute while a game asks
  for a setting it would leave to it or for a scheduler, whenever a game starts, and on a
  reload.
- The rules are below `ANANICY_CPP_CONFDIR` of that process, else `/etc/ananicy.d`, in every
  `*.rules`, `*.types` and `*.cgroups` file, also in folders below. Each line from its first `{`
  to its last `}` is one rule; an empty line and one that starts with `#` are none; a line that is
  no valid JSON is passed over and counted (`gamecore hardware --json`, `ananicy.broken`).
- A line with `name` is a rule for a program, with `type` (and no `name`) a type, with `cgroup`
  (and neither) a cgroup. A rule's `type` brings that type's keys; the rule's own keys win. A
  later line of the same name replaces an earlier one; GameCore reads the files in the order of
  their paths. `name_regex` is matched as a pattern where the name does not fit.
- A process is known by its program name, as above. A Windows path as the first argument is
  taken whole, as the default build of ananicy-cpp does; that has not been tried with a real
  Wine game.

GameCore does not change anything of ananicy-cpp's, and does not write into its rules.

## Keeping it, and having GameCore set it all the same

Leave it as it is, or one of:

- remove the rule, or override it with a file of your own that sorts after it, for example
  `/etc/ananicy.d/99-gamecore.rules` with `{"name": "Wow.exe"}` – a rule without these keys.
  ananicy-cpp reads its rules when it starts: restart it, then reload GameCore
  (`sudo systemctl restart ananicy-cpp`, `sudo systemctl reload gamecore`);
- switch off the key in ananicy-cpp's configuration (`apply_nice = false` in
  `/etc/ananicy.d/ananicy.conf`), for every program;
- switch ananicy-cpp off: `sudo systemctl disable --now ananicy-cpp`; on NixOS
  `services.ananicy.enable = false;`.

There is no switch for GameCore to win: the two would undo each other with every new thread.

## X3D mode

Recent ananicy-cpp has an `x3d_mode` of its own (`ananicy.conf`): `cache` or `frequency` sets the
driver mode once when ananicy-cpp starts and puts the old one back when it stops; `auto` (the
default) leaves it alone. It does not switch per game. GameCore switches the mode per game on
top and puts back what it found; only stopping ananicy-cpp while a game runs lets ananicy-cpp
put back its own old mode under the game. `gamecore hardware` says when ananicy-cpp sets one.
With a sched_ext scheduler GameCore sets the mode before the scheduler starts and does not
switch it while one runs ([What a scheduler decides itself](sched-ext.md#what-a-scheduler-decides-itself)).

## What has been tried

**Tests and a virtual machine only:** the rule reader against lines of our own in the form of
CachyOS's rules (types, overrides, broken lines, `name_regex`, the switches of `ananicy.conf`);
in the system test `cores-priorities` a stand-in for `ananicy-cpp.service` with a rule for a
sham game: its nice value is left alone and the reason is in the status, while its cores and a
game without a rule are set as before; once ananicy-cpp stops, GameCore sets it. In the system
test `sched-ext` a scheduler is not started while the stand-in runs with a rule that sets
`nice`, and is once it stops. Not tried next to a real ananicy-cpp with CachyOS's rules.

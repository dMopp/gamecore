# The sched_ext scheduler

sched_ext lets a scheduler written as a BPF program replace the kernel's own CPU scheduler
while it runs. A profile can name one of the scx schedulers for its game: `scx_scheduler` and
`scx_mode`. New in 0.1.0-alpha.2 and tried only briefly on real hardware (see the status table
in the [README](../README.md#status)).

```toml
[games."cyberpunk2077.exe"]
scx_scheduler = "scx_lavd"   # a name scx_loader lists, "none" or "keep"
scx_mode = "gaming"          # auto, gaming, powersave, lowlatency or server; auto if missing

[games."factorio.exe"]
scx_scheduler = "none"       # no sched_ext scheduler while it runs: the kernel's own
```

`"keep"` is the built-in value: without a profile that names a scheduler, GameCore leaves
sched_ext alone.

GameCore does not run the scheduler itself: scx_loader does, and GameCore asks it on the
system bus to switch (`SwitchScheduler`) and, at the end, to switch back or to stop
(`StopScheduler`). What ran before the game comes back as it was – the same scheduler in the
same mode, or with the arguments it had been started with, or none. A scheduler switched by
hand while the game runs (`scxctl switch …`) stays.

`scx_scheduler` and `scx_mode` are inherited apart: a game profile can change only the mode of
the scheduler the general profile (`[default]`) names. A mode only matters together with a scheduler by name.

Of several games that run at once, the one that started first keeps its scheduler.
Switching the scheduler holds every running game up for a moment, so a later game that wants
another one waits until the first has ended; `gamecore status`, the window and the log say
which game waits for what:

```
Settings:
  sched_ext              scx_lavd/gaming (will return to none)
                         waiting: Game B (b.exe) wants scx_bpfland/auto, set once the game that started first ends
```

## Modes

The modes of a scheduler are the ones scx_loader has arguments of its own for (its method
`SchedulerModes`, by default or from `/etc/scx_loader.toml`), and `auto`. Many schedulers have
none but `auto` (`scx_rusty`, `scx_pandemonium` …). Asked for another mode – set in the
profile or inherited from `[default]` – scx_loader would start the scheduler as in `auto` yet
report the mode asked for; GameCore starts it in `auto` instead, so the status shows what runs
(`scx_pandemonium/auto`), and the game's line in the log says why. What ran before the game
still comes back as it was.

The declarative file may name such a mode – one file serves several machines – and
`gamecore check` notes it. The window offers only the modes of the scheduler chosen and greys
the row out for one without modes; the socket saves a mode together with a scheduler only
where scx_loader has it.

None of this is built into GameCore or kept from its start. Before it switches for a game the
daemon asks scx_loader again whether the scheduler is offered and which modes it has, and the
window gets the offer read again once it is more than 5 seconds old. So a restarted
scx_loader with another configuration, or a scheduler installed later, counts without a
restart of GameCore. While a game runs a changed offer switches nothing; the next game start
goes by it.

## What a scheduler decides itself

A sched_ext scheduler places every thread on a core and shares the CPU out by its own rules,
from what the kernel tells it about the thread and the machine. Whatever changes that changes
its work. So while a scheduler runs or is to run for a game, GameCore does not write what the
scheduler decides itself:

| Setting | Why the scheduler decides it |
|---|---|
| `nice` | The nice value reaches the scheduler as the thread's weight (`p->scx.weight`, set from it in `kernel/sched/ext/ext.c`), and every scheduler in the table below reads that weight. |
| `cpu_weight` | A cgroup's weight reaches a scheduler only through its cgroup callbacks (`ops.cgroup_set_weight`); with them the scheduler decides what it does with it, without them it does nothing at all. |
| `pin_cores` | The allowed cores bind every scheduler: it may only place a thread there, and pinning narrows the choice it makes by its topology. |
| free settings of the kernel's scheduler | sysctls `kernel.sched_*` and `kernel.numa_balancing*`; below `/sys` the scheduler's debug files (`/sys/kernel/debug/sched/`), sched_ext's own (`/sys/kernel/sched_ext/`), CPUs and SMT going on or off (`…/cpuN/online`, `…/cpu/smt/`; a scheduler exits when CPUs come or go), the X3D driver, and the CPU controller's cgroup files (`cpu.*`, `cpuset.*`). |

`io_priority` stays: the I/O scheduler is no business of the CPU's.

What each scheduler reads, from its source (sched-ext/scx at 14797b1, `scheds/rust/<name>/`):

| Scheduler | the weight (nice, `SCHED_IDLE`) | cgroups | the ranking of the cores |
|---|---|---|---|
| scx_bpfland | `src/bpf/main.bpf.c:479` | – | `src/main.rs:595` |
| scx_cake | `src/bpf/cake.bpf.c:947` (by `static_prio`; `SCHED_IDLE` at 1013) | – | `src/core_performance.rs:11` |
| scx_chaos | scx_p2dq's, included (`src/bpf/main.bpf.c:9`) | – | not found |
| scx_cosmos | `src/bpf/main.bpf.c:1119` | – | `src/main.rs:623` |
| scx_eevdf | `src/bpf/task.bpf.c:328` | `src/bpf/cgroup.bpf.c:1158` | `src/main.rs:282` |
| scx_lavd | `src/bpf/lat_cri.bpf.c:113` | `src/bpf/main.bpf.c:3102` (init, move, bandwidth) | `src/cpu_order.rs:197` |
| scx_layered | `src/bpf/main.bpf.c:135` | – | not found |
| scx_mitosis | `src/bpf/mitosis.bpf.c:1486` | `src/bpf/mitosis.bpf.c:2553` (init, move) | not found |
| scx_p2dq | `src/bpf/main.bpf.c:593` | – | `src/energy.rs:124` |
| scx_pandemonium | `src/bpf/main.bpf.c:1616` | – | not found |
| scx_rusty | `src/bpf/main.bpf.c:715` | – | not found |
| scx_flash ¹ | `src/bpf/main.bpf.c:321` (with its cgroup's weight) | `src/bpf/main.bpf.c:1304` (init) | not found |
| scx_beerland ¹ | `src/bpf/main.bpf.c:222` | – | `src/main.rs:285` |
| scx_tickless ¹ | `src/bpf/main.bpf.c:194` | – | `src/main.rs:140` |
| scx_rustland ¹ | `src/main.rs:239` | – | not found |
| scx_forge ¹ | `src/bpf/main.bpf.c:667` | `src/bpf/main.bpf.c:1872` (init) | `src/main.rs:418` |

¹ Removed from sched-ext/scx in November 2026, still offered by scx_loader where installed; the
places are those of the commit before their removal (2f26953f, 488d8758, 8e80d0ca, 0e63ecb1,
5c6d12c6). scx_flow and scx_mlfq (`scheds/experimental`) show no weight in their own files:
they are not in the table, so locked in doubt.

Every one of them honours the allowed cores (`cpus_ptr`). A scheduler that is not in the table
is taken to read everything – the same settings are locked, and the reason says that its effect
is not known.

**The X3D mode is set before the scheduler starts.** The mode switches the ranking of the cores
(`amd_pstate_prefcore_ranking`; the driver's ABI: "switch CPU core rankings dynamically"), which
scx_utils reads as the cores' capacity when a scheduler starts (`topology.rs`) and most
schedulers order the cores by (the last column above). So GameCore writes the mode a profile
asks for in the same scan before it starts the scheduler, and does not change it while a
scheduler runs – whoever started it. A game that starts meanwhile and wants another mode does
not get it ("not while scx_lavd runs: the X3D mode is set before a scheduler starts and kept
while it runs"). At the end the scheduler goes back first, and the mode with the next scan. A
profile may set both.

How it goes, for each game and setting, in this order:

1. **The scheduler first.** The game's profile – its own, a regex profile or `[default]` –
   names a scheduler, or GameCore runs one for another game that started first (there is one
   scheduler for all), or one runs that GameCore did not start (one started at boot or by hand;
   GameCore reads which from `/sys/kernel/sched_ext`): what it decides itself is not written,
   whatever the profiles set. For one GameCore did not start the reason says so: "scx_bpfland
   is running (not started by GameCore) and decides this itself (…)".
2. **ananicy-cpp runs not** (never installed, or switched off): GameCore writes what the
   profiles ask for, as far as 1. allows.
3. **ananicy-cpp runs:** GameCore leaves to it what its rules set for a process of the game, and
   starts no scheduler that reads what its rules set ([Next to ananicy-cpp](ananicy.md#the-sched_ext-scheduler)).

A profile that names a scheduler and sets one of these itself is refused, by `gamecore check`
and by the socket (`profiles.set`), with what to do:

```
default: scx_scheduler = "scx_lavd" and nice in one profile: scx_lavd decides it itself, so GameCore would not write it - remove it, or the scheduler (docs/sched-ext.md)
```

A value that comes from another profile – `nice` in `[default]`, the scheduler in the game's
profile – is not refused but not applied. `gamecore check` notes it, the log says it once,
`gamecore status`, the socket (`games[].settings`, as `skipped` with the reason) and the
window's table "Settings right now" show it, and the game's line in the log says it beside the
value:

```
game started: Cyberpunk 2077 (cyberpunk2077.exe) (pid 4242): x3d_mode=cache, split-lock mitigation off, performance profile, scx_lavd scheduler, nice -5 (not applied: not with scx_lavd: it decides this itself (it reads the nice value as a task's weight)); …
```

In the window choosing a scheduler greys these rows at once ("Not with scx_lavd: it decides
this itself"), a value set in the profile stays visible as not applied, and the scheduler row
says what it decides. A profile that keeps the scheduler has them greyed while one runs that
GameCore did not start.

## What it needs

- **A kernel with sched_ext:** Linux 6.12 or later, built with `CONFIG_SCHED_CLASS_EXT`.
- **scx_loader**, the service that starts and stops the scx schedulers – the one `scxctl`
  talks to – and the schedulers themselves. On NixOS scx_loader comes with
  `services.scx-loader.enable = true;`; give the module at least one value, such as
  `services.scx-loader.config.default_mode = "Auto";` – without any it writes an empty
  `/etc/scx_loader.toml`, which scx_loader (1.1.3) refuses to start with.

Without sched_ext or without scx_loader the setting is not applicable, with the reason.
`gamecore hardware` shows it as `sched_ext`:

```
  sched_ext              applicable      scx_loader is running; it starts the sched_ext scheduler a profile names
                                         -> offers: scx_beerland, scx_bpfland, scx_cosmos, scx_lavd, scx_rusty, …
                                         -> modes with arguments of their own: scx_bpfland: gaming, powersave, lowlatency, server; scx_lavd: gaming, powersave, lowlatency, server; …
```

GameCore has no list of schedulers of its own: they are the ones scx_loader names (its
property `SupportedSchedulers`) whose program is installed where scx_loader looks for it.
scx_loader starts a scheduler by name, so through the PATH of its unit `scx_loader.service`
(on NixOS the packages of `services.scx-loader.schedsPackages`), which GameCore reads from
systemd. `gamecore hardware` lists them (`-> offers: …`), the ones scx_loader names but cannot
find (`-> not installed, not offered: …`), and the modes scx_loader has arguments of its own
for, per scheduler (`-> modes with arguments of their own: …`); those and `auto` are the
modes of that scheduler ([Modes](#modes)).

A scheduler that is not offered is passed over with a remark (`scx_rusty is not installed`),
like a power profile the machine lacks. Should the detection be wrong – scx_loader started some
other way, with another PATH – `force_settings = ["scx_scheduler"]` hands a scheduler
scx_loader names to it even where its program is not found
([Forcing a setting](hardware.md#forcing-a-setting)).

The service needs no rights of its own for this: scx_loader loads the scheduler, GameCore only
asks it on the system bus ([What the service is allowed to do](service.md#what-the-service-is-allowed-to-do)).
The rules of the detection and their sources are in
[docs/hardware.md](hardware.md#sched_ext-scheduler).

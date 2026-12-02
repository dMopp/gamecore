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

What each scheduler reads, from its source (sched-ext/scx at 14797b1, the head of `main` on
2 December 2026, 29 commits after 1.1.5; `scheds/rust/<name>/`, the ones marked ² in
`scheds/experimental/<name>/`):

| Scheduler | the weight (nice, `SCHED_IDLE`) | cgroups | the ranking of the cores |
|---|---|---|---|
| scx_bpfland (EEVDF-like since 1.1.5, sched-ext/scx#3954) | `src/bpf/main.bpf.c:479` (by static priority, `SCHED_IDLE` at 483) | – | `src/main.rs:595` (the kernel's `cpu_capacity`) |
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
| scx_flow ² | `src/bpf/fair.bpf.h:37` (`p->scx.weight`) | – | not found |
| scx_mlfq ² | `src/bpf/fair.bpf.h:44` (`p->scx.weight`) | – | not found |
| scx_rburst ² | `bpf/src/main.rs:943` (`task.weight()`) | – | `bpf/src/main.rs:236` (the kernel's packing priority of the CPUs) |
| scx_reevdf ² | `bpf/src/main.rs:171` (the nice weight, or its cgroup share) | `bpf/src/main.rs:1188` (init, move, weight, bandwidth) | `src/main.rs:230` (the kernel's `cpu_capacity`) |
| scx_rlocal ² | `bpf/src/main.rs:175` (`scale_inverse`) | – | not found |
| scx_rvtime ² | `bpf/src/main.rs:90` (`scale_inverse`) | – | not found |

¹ Removed from sched-ext/scx in November 2026, still offered by scx_loader where installed; the
places are those of the commit before their removal (2f26953f, 488d8758, 8e80d0ca, 0e63ecb1,
5c6d12c6).

² Experimental, offered by scx_loader 1.1.5. scx_flow and scx_mlfq are written in C, the other
four in Rust on scx_rustsched, whose `weight()` of a task is its nice weight
(`rust/scx_rustsched/src/task.rs:181`, `scale_inverse` at 338).

scx_bpfland 1.1.5 (with scx_loader 1.2.0) failed in GameCore's system test whenever it started
right after another scheduler – after scx_lavd going back to scx_bpfland, as at the end of a
game: the kernel stopped it ("EDQ remove failed: -22", `lib/edq.bpf.c:545`, or a runnable task
stall) and scx_loader started it again and again; started fresh it ran. This was seen in the
NixOS VM test on Linux 6.18 (4 virtual CPUs); it was not seen on Linux 7.3.6 on real hardware,
where the same steps left scx_bpfland running. It is a matter of sched-ext/scx, not of
GameCore ([sched-ext/scx#4027](https://github.com/sched-ext/scx/issues/4027)); the system test
uses scx_cosmos in its place.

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

- **Not scx.service at the same time** ([below](#scxservice-and-scxcli)): GameCore switches
  nothing while it runs.

Without sched_ext or without scx_loader the setting is not applicable, with the reason.
`gamecore hardware` shows it as `sched_ext`:

```
  sched_ext              applicable      scx_loader is available (started through D-Bus when needed); it starts the sched_ext scheduler a profile names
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

### scx.service and scxcli

scx has a second way to run a scheduler: `scx.service`, a systemd unit of its own that runs the
one scheduler `/etc/default/scx` names (`SCX_SCHEDULER`, `SCX_FLAGS`; sched-ext/scx
`services/scx.service:9-10` at v1.1.5, back in scx since sched-ext/scx#3226). Since scx 1.1.5
`scxcli` and `scxtui` manage it from a catalog of schedulers (sched-ext/scx#3906, #3945,
#3963): `scxcli start scx_cosmos` writes the two keys to `/etc/default/scx`, clears any
`SCX_*_OVERRIDE` and runs `systemctl enable` and `restart`; `scxcli start default` disables the
unit instead. There is no daemon and no D-Bus; the file is the configuration and
`/sys/kernel/sched_ext` says what runs (`tools/scxcli/README.md:68-77` at v1.1.5).

GameCore switches schedulers only through scx_loader, never through scx.service: that would
mean writing below `/etc`, and scx is still to settle its profiles (sched-ext/scx#3945 leaves
them for later). It looks at scx.service the way it looks at a unit a profile pauses
(`systemctl show`, read only), and never starts, stops or configures it:

- **scx.service runs** (active or starting): sched_ext is not applicable, and GameCore switches
  nothing – no scheduler a profile names, no `"none"`, forced or not. The kernel runs one
  sched_ext scheduler at a time and refuses a second (`scx_root_enable_workfn` in
  `kernel/sched/ext/ext.c`), so one started next to scx.service's would fail, and stopping
  scx.service's is not GameCore's business. Nor does GameCore ask scx_loader then: the
  question would start it through the bus. What a scheduler decides itself is locked for the
  one scx.service runs ([above](#what-a-scheduler-decides-itself)).
- **scx_loader is installed too**: the same, said as a conflict – two programs that start
  schedulers. `gamecore advice` has a hint for it once both run (tip `scx-service`).
- **scx.service is installed and stopped** (`scxcli stop`, or disabled): scx_loader switches
  as usual, and `gamecore hardware` says that GameCore switches nothing while scx.service runs.

GameCore looks again before each switch and in the window every few seconds, so starting or
stopping scx.service needs no restart of GameCore. `gamecore hardware`, `gamecore status` and
the window (Hardware; a game's sched_ext row reads "Managed by scx.service") say the same:

```
  sched_ext              not applicable  schedulers are managed by scx.service (scxcli), GameCore switches them only through scx_loader
  sched_ext              not applicable  two programs start sched_ext schedulers here: scx.service runs one, and scx_loader is installed too; GameCore switches them only through scx_loader and never against scx.service
```

To let GameCore switch per game, stop and disable scx.service – `scxcli start default` does
both – and use scx_loader. To keep scx.service, leave `scx_scheduler` out of the profiles.

A scheduler started some other way – by hand from a shell, by another tool – is treated alike:
while it runs and scx_loader did not start it (`CurrentScheduler` is `"unknown"` while
`/sys/kernel/sched_ext/state` is `enabled`), GameCore does not switch against it, and says so.

Where it is shipped (2 December 2026): nixpkgs' nixos-unstable has scx 1.1.5
(`scx.rustscheds`) with the programs `scxcli` and `scxtui`, but without scx.service, its
`/etc/default/scx` and the catalog, and without a NixOS module for it – only
`services.scx-loader`. So on NixOS scxcli has no unit to manage. CachyOS's `scx-scheds` is at 1.1.4, and its wiki manages schedulers
with scx_loader and `scxctl` (wiki.cachyos.org, `configuration/sched-ext`).

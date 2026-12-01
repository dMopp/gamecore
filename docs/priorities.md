# Priorities and pinning to cores

Four settings decide how much of the machine a game gets against everything else: the CPU and
I/O priority of its threads (`nice`, `io_priority`), the CPU weight of the systemd unit it runs
in (`cpu_weight`), and the cores it may run on (`pin_cores`). All four are off unless a profile
sets them.

```toml
[default]
nice = -5                     # -20 (highest priority) to 19, or "keep" (the default)
io_priority = "best-effort/0" # "best-effort/LEVEL", "realtime/LEVEL" (0 highest, 7 lowest), "idle", "keep"
cpu_weight = 1000             # the CPU weight of the game's systemd unit, 1 to 10000 (systemd: 100), or "keep"

[games."cyberpunk2077.exe"]
pin_cores = "cache"           # "cache", "p-cores", a list such as "0-7,16-23", or "keep"
```

These three belong to the game's threads, not to the machine: every game gets its own values,
so several games never compete for them. GameCore sets every thread of the game's processes
and of everything they start; a thread or a process that comes later is set with the next
scan (`poll_interval`). The value each thread had is remembered and put back when the game no
longer wants the setting – a new profile, GameMode coming into use, the service stopping. A
thread that ends takes its value with it. A value the game or someone else sets for a thread
afterwards stays: GameCore sets a thread once and does not fight over it. Should the daemon be
killed, the next one puts back what it finds in `/run/gamecore/threads.json`. `gamecore
status` and the window show, per game, what its threads got and what they go back to.
`gamecore status` writes it below the game, for example `nice: -5 for 64 thread(s), will
return to 0`.

`realtime` I/O can hold up the disk access of every other program; best effort at level 0 is
usually enough. `nice` and `io_priority` may be set in any profile; with `nice` and no I/O
priority of its own, a thread's I/O priority follows its CPU priority (the kernel's rule).

**`cpu_weight` belongs to the game's systemd unit, not to the game.** Where systemd runs the
cgroup `cpu` controller – on the development machine and on most systemd desktops – programs
share the CPU by cgroup first, and `nice` only counts within one. The weight of the game's
cgroup is what counts against other programs. GameCore asks systemd to set `CPUWeight=` of the
unit the game's first process is in (`/proc/<pid>/cgroup`), for the running system only
(`systemctl set-property --runtime`), and sets the value it found back afterwards; a weight
changed by hand meanwhile stays. That unit is often more than the game, and everything in it
gets the weight:

- a game Steam starts runs in Steam's unit (`app-steam@….scope` in the user's own systemd),
  so Steam and all its games share it;
- a game started from a terminal runs in that terminal's unit;
- a game in a login session's scope (`session-N.scope`, which holds the whole session) or in
  the unit of a systemd itself is passed over with the reason – raising those would raise
  everything.

`gamecore status`, the socket and the window name the unit and how many processes it holds.
Several games in one unit: the game that started first decides, until it ends. Units of a
user's own systemd (below `user@<uid>.service`) are out of the system manager's reach – it does
not know them – and only that user may open its private socket, so GameCore asks it through
`systemd-run --uid=<uid> … systemctl --user`, as it asks GameMode. The state is kept in
`/run/gamecore/weights.json` against a crash or `kill -9`.

## Pinning to cores

> **How to set it up**
>
> 1. **Measure first.** Start the game and let it run where it is busy. Then use the window's
>    *Benchmark* page (setting *Pin to cores*; it proposes the values `cache` and `keep`), or
>    run `gamecore measure pin_cores cache keep`
>    ([Measuring a setting](measuring.md)). Go on only if pinning measured better.
> 2. **Open the game's own profile.** In the window, *Profiles* page: the game's entry under
>    *Game profiles*, or a new one (*New* under *Game profiles*, <kbd>Ctrl</kbd>+<kbd>N</kbd>)
>    with the game's Steam AppId or program name as its key. From the Benchmark page,
>    *Put into the game profile…* opens it with the value filled in.
> 3. **Choose the cores.** In the group *Priorities and cores*, row *Pin to cores*: *Cores with
>    the larger L3 cache* (AMD X3D, Intel with a large cache on part of the cores), *P-cores*
>    (Intel hybrid) or *CPU list* with a list such as `0-7,16-23`. The row shows which CPUs
>    each choice stands for on this machine. Save.
> 4. **Check it.** While the game runs, the *Overview* shows *Pin to cores* for it, and
>    `gamecore status` writes below the game, for example
>    `pin_cores: 0-7,16-23 for 42 thread(s), will return to 0-31`.
>
> In the file the same is `pin_cores = "cache"` in `[games."KEY"]`, on NixOS
> `services.gamecore.settings.games."KEY".pin_cores = "cache";`.

**Pinning is something else than the cache mode.** `x3d_mode = "cache"` only changes the order
in which the scheduler prefers the cores: once the preferred ones are busy, or when it balances
the load, threads of the game run on the other CCD. `pin_cores` forbids that – the game may run
on those cores only, roughly what core parking does on Windows. That is a strict limit, and a
game that keeps more threads busy than the pinned cores offer loses the rest. So it is:

- **per game only.** The general profile (`[default]`) and regex profiles (`[[regex]]`) refuse it
  (`gamecore check` and the socket say so): there it would pin every game they cover, also
  those that need more cores than the pinned ones. In the window the row *Pin to cores* is
  greyed out in the general profile and in a regex profile, with the note "Only in a game
  profile"; only a game profile (`[games."KEY"]`) takes it.
- **off unless set**, and meant for a game where a measurement has shown a gain over the cache
  mode alone – without one there is no evidence that it helps on Linux.

`gamecore measure pin_cores cache keep` is that measurement: it switches the running game
between pinned and not pinned and compares the frame times
([Measuring a setting](measuring.md)). `nice`, `io_priority` and `cpu_weight` can be measured
the same way, for example `gamecore measure cpu_weight 1000 keep`.

`"cache"` and `"p-cores"` stand for the CPUs `gamecore hardware` lists for them; where the
machine has no such cores the setting is passed over with a remark, as is a list with a CPU
that is not online. The service needs two rights for this that it had not had before
([What the service needs for it](#what-the-service-needs-for-it)). Where each setting may be
set, and why, is in [Where each setting is set](settings.md).

## Under a sched_ext scheduler

A sched_ext scheduler reads the nice value as a thread's weight, decides itself what a cgroup's
weight does, and places the threads on the cores. So while a scheduler runs or is to run for a
game – the one its profile names, the one GameCore runs for another game, or one that runs
without GameCore – GameCore writes none of `nice`, `cpu_weight` and `pin_cores`; `io_priority`
stays. A profile that sets one of them together with the scheduler is refused, one that
inherits it gets it not applied, and says so. The X3D mode is set before the scheduler starts
and kept while it runs. The table per scheduler with its sources:
[What a scheduler decides itself](sched-ext.md#what-a-scheduler-decides-itself).

| Setting | Under a sched_ext scheduler |
|---|---|
| `nice` | not written: every scheduler of sched-ext/scx reads it as the weight |
| `cpu_weight` | not written: only schedulers with cgroup callbacks see it, and they decide what it does |
| `pin_cores` | not written: the allowed cores narrow the scheduler's own placement |
| `io_priority` | written: it is the I/O scheduler's |

## Next to ananicy-cpp

GameCore recommends turning ananicy-cpp off (`gamecore advice`, tip `ananicy`). Where it runs
and its rules name a process of a game, GameCore leaves to it what the rule sets – `nice` for
`nice`, `latency_nice` or `sched`, `io_priority` for `ioclass`, `cpu_weight` for `cgroup`,
`pin_cores` for `cpuset` – also a value the game's own profile sets, and says so in the status,
the window and `gamecore check`; and it starts no sched_ext scheduler that reads what the rules
set. Why, with the sources, and the three cases one by one: [Next to ananicy-cpp](ananicy.md).

## What fits your machine

- **`nice`** always orders the game's threads against what shares their group – how far that
  reaches depends on how the kernel groups processes. Where the cgroup `cpu` controller is on
  (systemd turns it on for the user sessions; the development machine has it), programs share
  the CPU by cgroup first and by nice only within one: a Steam game is ordered against Steam
  and what Steam starts, not against a compiler in another terminal. Without the `cpu`
  controller and with autogroups on (`kernel.sched_autogroup_enabled = 1`) the session comes
  first, so nice does little: the detection says "no effect", and the remedy is to turn
  autogroups off. GameCore does not set the session's own priority
  (`/proc/<pid>/autogroup`): that file belongs to the player, and writing it as root would
  take `CAP_DAC_OVERRIDE`, which the service does not get (decided so on 2026-11-30). Against
  other programs the means is `cpu_weight`.
- **`cpu_weight`** needs systemd and the cgroup `cpu` controller of cgroup v2; elsewhere it is
  not applicable.
- **`io_priority`** only does something with an I/O scheduler that honours it: `bfq` (class
  and level) or `mq-deadline` (the class only). NVMe disks usually run `none`, and so does the
  development machine – there it has no effect and is not written. `gamecore hardware` names
  each disk with its scheduler.
- **`pin_cores`** works everywhere; what it can name depends on the processor. `"cache"` is
  there where the L3 caches differ in size – AMD X3D with two CCDs, and Intel processors with
  a large cache on part of the cores alike, since GameCore reads the cache sizes, not the
  maker. `"p-cores"` is there on an Intel hybrid processor. A list of CPUs works on any. The
  kernel has no switch for Intel's large-cache cores like the one for AMD X3D
  ([the rules of the detection](hardware.md#pin_cores)); pinning is the means there.

`gamecore hardware` on the development machine (Ryzen 9 9950X3D, NVMe disks):

```
  io_priority            no effect       no disk has an I/O scheduler that honours I/O priorities: nvme0n1, nvme1n1 (none)
  nice                   applicable      nice orders the game's threads against the other processes of its cgroup (…)
  pin_cores              applicable      the game's threads can be restricted to a set of cores; …
                                         -> offers: cache
                                         -> cache: CPUs 0-7,16-23
```


## What the service needs for it

`nice`, `io_priority` and `pin_cores` need `CAP_SYS_NICE` and three system calls of
`@resources`; [The service](service.md#what-the-service-is-allowed-to-do)
gives the reasons. `cpu_weight` needs nothing more: `systemctl` as root speaks to systemd over
its private socket (`/run/systemd/private`), where systemd asks no polkit, over the Unix socket
the unit allows; systemd writes the cgroup itself, so `ProtectControlGroups=` does not get in
the way. For a unit of a user's own systemd the question goes through `systemd-run --uid`,
which runs `systemctl --user` as that user; the service needs no right to change user for that.

The rules of the detection and their places in the kernel are in
[Hardware](hardware.md#nice): `nice`, `cpu_weight`, `io_priority`, `pin_cores`.

## What has been tried

**Virtual machine only:** system test `cores-priorities` – every thread and child of a sham game set from the hardened service, new threads followed, several games, restart, `kill -9`, a new profile through the socket, and everything put back. `cpu_weight` there too: two
programs that keep the same CPU busy in two units, the game's unit with `CPUWeight=1000` got
91 % of the CPU against the other's default of 100, and 50 % without it; the weight went back
on stop, after `kill -9` and when the game ended, and a unit of the player's own systemd was
set through `systemd-run --uid`.

**Real hardware, briefly:** on the development machine (Ryzen 9 9950X3D) `nice`, `pin_cores`
and `cpu_weight` were set for a sham game in a scope of its own and put back when it ended. On
a Ryzen 7 5800X3D and an Intel laptop the detection ran ([README status](../README.md#status)).
No real game has been pinned or reniced yet.

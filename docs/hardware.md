# Hardware: what fits your CPU

Not every setting does something on every machine. `gamecore hardware` shows what GameCore
found and, for each setting, whether it is applicable, applicable but without effect, or not
applicable – with the reason and, where there is one, the remedy. On the development machine
(two lists shortened with …):

```
CPU:      AMD Ryzen 9 9950X3D 16-Core Processor (AuthenticAMD, family 26 model 68), 32 logical CPUs
Kernel:   7.3.6
L3 cache: 98304 KiB on CPUs 0-7,16-23
          32768 KiB on CPUs 8-15,24-31
X3D:      yes, only part of the cores have the large cache
Hybrid:   no

Settings:
  power_profile          applicable      power-profiles-daemon is running; its profile is switched
                                         -> offers: performance, balanced, power-saver
  sched_ext              applicable      scx_loader is available (started through D-Bus when needed); it starts the sched_ext scheduler a profile names
                                         -> offers: scx_beerland, scx_bpfland, scx_cosmos, scx_lavd, scx_rusty, …
                                         -> modes with arguments of their own: scx_bpfland: gaming, powersave, lowlatency, server; …
  split_lock_mitigate    no effect       this processor reports bus-lock detection only, for which the kernel warns but never slows a program down
  x3d_mode               applicable      the kernel driver amd_x3d_vcache offers the switch between cache and frequency mode
```

- **`x3d_mode`** needs an X3D processor on which only part of the cores have the large cache,
  kernel 6.13 or newer with the driver `amd_x3d_vcache` (module `amd_3d_vcache`), and a
  firmware that offers the switch. On an X3D with a single CCD (7800X3D, 9800X3D) every core
  has the large cache and there is nothing to switch. If the switch is missing, the output says
  which of these is the cause.
- **`disable_split_lock`** only does something on a CPU with the flag `split_lock_detect`.
  A CPU that reports `bus_lock_detect` only – the Ryzen 9 9950X3D, for one – is never slowed
  down by the kernel in the first place, so the switch changes nothing there.
- **`power_profile`** needs power-profiles-daemon, and offers the profiles that daemon has on
  the machine – not every machine has a `performance` profile. `gamecore hardware` lists them
  (`-> offers: …`). Without power-profiles-daemon GameCore switches the CPU governor instead,
  which can stand in for `"performance"` only; `"balanced"` and `"power-saver"` are then not
  applicable. A profile that names a power profile the machine does not offer is passed over
  with a remark (`gamecore check`, the log, `gamecore status`), like any setting that does not
  fit a machine.
- **`scx_scheduler`** needs a kernel with sched_ext and scx_loader; what exactly, and how
  GameCore finds the schedulers that are installed, is in
  [The sched_ext scheduler](sched-ext.md#what-it-needs).
- **`nice`, `cpu_weight`, `io_priority` and `pin_cores`**: when each does something, and what
  `"cache"` and `"p-cores"` stand for, is in
  [Priorities and pinning to cores](priorities.md#what-fits-your-machine).
- **Intel processors with P- and E-cores** are recognised and their core types shown; their
  only use is `pin_cores = "p-cores"`. The kernel already prefers the P-cores, and nothing could
  be tested on real hardware yet.

On a machine with a battery a line `Power:` follows `Hybrid:` – `on AC (BAT0 81 %, BAT1 96 %)`
or `on battery (BAT0 47 %)` – and `--json` has it as `power` (`on_battery`, and per battery
`name`, `capacity`, `status`); a desktop has neither. It switches nothing: the tip `battery` of
[Optimisation advice](advice.md) uses it.

With a configuration that names [free settings](free-settings.md), a list `Free settings of
the configuration that are not used here` follows, each with why: no such file, no write
permission, or a namespace or capability the service lacks.

`gamecore hardware --json` gives the same as JSON with stable field names, `gamecore status`
shows the reason next to a setting that is missing or without effect, and the daemon logs it
once at start. A setting without effect is not written; the daemon looks at the hardware when
it starts and again on a reload (`SIGHUP`). The rules and their sources in the kernel follow
from [How the detection works](#how-the-detection-works) on.

## One configuration for several machines

A profile may use a setting that does not fit the machine: one configuration is often shared
between several machines. `gamecore check` then prints a note and still succeeds:

```
note: x3d_mode (set by [default], game "427520") is not applicable on this machine and is skipped here: this is not an AMD X3D processor
```

The detection for CPUs other than the 9950X3D was written from the kernel documentation and
tested against hand-made copies of `/sys` and `/proc`
([`tests/fixtures/hardware`](../tests/fixtures/hardware)); Intel hybrid processors in particular
have never been tried on real hardware. If GameCore gets your CPU wrong, the script in that
directory captures the few files it reads.

## How the detection works

`gamecore hardware` (and `--json`) shows the CPU and, for every setting, one of three states
with the reason in a sentence:

| State | JSON | Meaning |
|---|---|---|
| applicable | `applicable` | can be set and does something |
| no effect | `no_effect` | could be set, but would change nothing on this machine; GameCore does not write it |
| not applicable | `not_applicable` | cannot be set here; GameCore skips it |

The code is `src/hardware.rs`. Every rule below names its source: a file in the Linux kernel
tree (checked against the tag `v7.3` on git.kernel.org unless another version is named) or a
command on the development machine (Ryzen 9 9950X3D, kernel 7.3.6). What could not be backed
is listed under [Not verified](#not-verified).

## Files read

| File | Used for |
|---|---|
| `/proc/cpuinfo` (first block; number of `processor` lines) | vendor, family, model, name, flags, number of online CPUs |
| `/proc/sys/kernel/osrelease` | kernel release |
| `/proc/sys/kernel/split_lock_mitigate` | does the split-lock switch exist |
| `/proc/cmdline` | boot parameter `split_lock_detect=` |
| `/sys/devices/system/cpu/cpu*/cache/index*/{level,size,shared_cpu_list}` | L3 caches and who shares them |
| `/sys/devices/system/cpu/cpu*/cpufreq/scaling_governor`, `scaling_available_governors` | governor fallback of the power profile |
| `/sys/bus/platform/drivers/amd_x3d_vcache/*/amd_x3d_mode` | the X3D switch |
| `/sys/bus/acpi/devices/AMDI0101:*` | does the firmware offer the X3D switch |
| `/sys/bus/event_source/devices/{cpu_core,cpu_atom,cpu_lowpower}/cpus` | core types of a hybrid CPU |
| `/sys/kernel/sched_ext` | does the kernel have sched_ext |
| `/sys/fs/cgroup/cgroup.controllers` | unified cgroup hierarchy (cgroup v2): can systemd freeze units |
| `/proc/1/comm` | is systemd the service manager |
| `/proc/<pid>/comm`, owner of `/proc/<pid>` (uid 1000 and up) | which idle services run in the sessions |
| `/proc/<pid>/cmdline` and `~/.config/hypr/hypridle.conf` of a running hypridle | does it ignore logind's inhibitors |
| `/sys/class/power_supply/*/{type,online,status,capacity,scope}` | mains or battery, and the charge |
| `/sys/devices/system/cpu/online` | the CPUs a game can be pinned to |
| `/proc/sys/kernel/sched_autogroup_enabled`, `/sys/fs/cgroup/cgroup.subtree_control` | does `nice` reach beyond the game's session or cgroup |
| `/sys/block/*/queue/scheduler` (not `loop*`, `ram*`, `zram*`, `dm-*`, `md*`, `nbd*`, `sr*`) | the I/O scheduler of each disk, for `io_priority` |

Both roots are replaceable: `gamecore hardware --root DIR` reads `DIR/sys` and `DIR/proc`, and
the tests run against the trees in `tests/fixtures/hardware`. For such a tree the services on
the bus (power-profiles-daemon, scx_loader, systemd-logind) and the idle services of this
machine's sessions are not asked; the output says so.

## AMD X3D

**Is it an X3D processor?** Vendor `AuthenticAMD` and either the model name contains `X3D` or
the X3D switch exists. There is no CPU flag for 3D V-Cache in `/proc/cpuinfo` (the flags of the
9950X3D contain none), so the name is the only signal that works without the driver. Unequal L3
sizes alone are not enough: AMD processors that mix Zen and "c" cores also have two L3 sizes.

**Which kind?** By the sizes of the L3 caches (`level` = 3 below `cache/index*`):

- sizes differ → only part of the cores have the large cache (`x3d: "some_cores"`). On the
  9950X3D: `98304K` shared by CPUs `0-7,16-23`, `32768K` shared by `8-15,24-31`.
- all the same → every core has the large cache (`"all_cores"`); switching is pointless.
- no cache information → `"unknown"`.

**`x3d_mode`** is

- **applicable** when `…/drivers/amd_x3d_vcache/*/amd_x3d_mode` exists. Source:
  `Documentation/ABI/testing/sysfs-bus-platform-drivers-amd_x3d_vcache` (values `frequency` and
  `cache`; "cores within the larger L3 CCD are prioritized before those in the smaller L3 CCD").
- **not applicable** otherwise, with the reason:
  - not an X3D processor, or every core has the large cache;
  - the kernel is older than **6.13**. Source: the same ABI file ("KernelVersion: 6.13");
    `drivers/platform/x86/amd/x3d_vcache.c` does not exist at tag `v6.12` and exists at `v6.13`.
  - the firmware offers the ACPI device `AMDI0101` but the driver is not active → load the
    module `amd_3d_vcache`. Sources: `amd_x3d_acpi_ids` in `x3d_vcache.c` (the driver binds to
    `AMDI0101` only); `drivers/platform/x86/amd/Kconfig`, `CONFIG_AMD_3D_VCACHE` ("the module
    will be called amd_3d_vcache"); on the development machine the driver directory links to
    `module/amd_3d_vcache` and the device is `/sys/bus/acpi/devices/AMDI0101:00`.
  - no ACPI device `AMDI0101` → the firmware does not offer the switch.

## Split-lock mitigation

`kernel.split_lock_mitigate` exists on x86 since kernel 6.2
(`Documentation/admin-guide/sysctl/kernel.rst`: present at `v6.2`, absent at `v6.1`). The file
being there says nothing about whether it does anything:

- The kernel slows a program down only in `split_lock_warn()`, the handler for the **#AC**
  exception, and that function is the only reader of the switch
  (`arch/x86/kernel/cpu/bus_lock.c`). #AC needs the CPU flag **`split_lock_detect`**
  (`arch/x86/include/asm/cpufeatures.h`: `X86_FEATURE_SPLIT_LOCK_DETECT`, "#AC for split lock").
- A CPU with **`bus_lock_detect`** only (`X86_FEATURE_BUS_LOCK_DETECT`) reports bus locks by
  **#DB**. `handle_bus_lock()` then prints a warning in the default mode and does nothing else.
  `Documentation/arch/x86/buslock.rst` says the same in its table: "#DB for bus lock: Warn once
  per task and continues to run", while "sysctl split_lock_mitigate can be used to avoid the
  delay and synchronization" stands in the #AC column only.
- With `split_lock_detect=off`, `fatal` or `ratelimit:N` on the kernel command line the delay
  never happens either (same file, same table).

So `split_lock_mitigate` is

- **not applicable** without the file,
- **no effect** without the flag `split_lock_detect` (the 9950X3D, for one, has
  `bus_lock_detect` only) or with one of the three boot parameters,
- **applicable** otherwise.

A setting without effect is not written, whatever a profile asks for: the daemon treats it like a setting the machine lacks, and
`gamecore status` shows its value with the reason. The exception is a setting the
configuration forces, see [Forcing a setting](#forcing-a-setting). The daemon looks at the hardware when it
starts and again on every reload (`SIGHUP`), not on every scan. A setting that is *not
applicable* is a different case: it cannot be read, so it is skipped scan by scan – and used
from the first scan after it appears, for example once the X3D driver is loaded.

## Forcing a setting

If GameCore says a setting has no effect and you know better – the detection can be wrong for
a machine, and a test in a virtual machine cannot make every setting effective – name it in
the configuration, at the top level, by the name profiles use:

```toml
force_settings = ["disable_split_lock"]   # top level; names as profiles use them
```

| no effect | no | not written |
| no effect | yes | written and restored like an applicable setting |
| not applicable | yes | cannot be forced: there is nothing to write. Said as a warning at start, in `status`, `hardware` and `check` |

Forcing does not change what the detection reports. `state` stays `no_effect`; each setting
carries `forced` (true when the configuration lists it) in `gamecore hardware --json` and

A forced setting is written and restored like one that is applicable. The detection is not
overruled in what it reports: the state stays "no effect", and next to it stands that the
setting is forced – in `gamecore hardware`, in `gamecore status`, in `gamecore check` and in
the daemon's log at start:

```
split_lock_mitigate    no effect       this processor reports bus-lock detection only, for which the kernel warns but never slows a program down
                                       -> listed in force_settings: written anyway
```

done. Where the list comes from:

- the daemon: its configuration, re-read on reload. A setting taken off the list while a game
  runs goes back to its previous value at the next scan; one added is applied.
- `gamecore status`: the daemon's `status.json` (`forced`), because only the daemon knows the
  configuration it runs with.
- `gamecore hardware` and `gamecore check`: the configuration file (`--config FILE`, else
  `/etc/gamecore/config.toml`; `check` its argument). `hardware` still shows the machine when
  that file has a mistake, and with `--root DIR` only a file named with `--config` applies –
  a captured tree is another machine.


Naming a setting that is applicable anyway changes nothing, so one list can serve several
machines. An unknown name is a configuration error. [Free settings](free-settings.md) cannot be
forced: GameCore's detection does not judge them. And if the detection really is wrong for
your CPU, please report it.

## Power profile

- **applicable** when power-profiles-daemon answers on the system bus, or else when a CPU has
  `cpufreq/scaling_governor` and `scaling_available_governors` lists `performance` (or does not
  exist),
- **not applicable** otherwise.

Which values of `power_profile` can be set is listed with the setting (`values` in the JSON,
`-> offers: …` in the text), strongest first:

- with power-profiles-daemon the profiles it offers, read from its property `Profiles`
  (`busctl --system --json=short get-property … Profiles`); a daemon that answers but does not
  say which profiles it has is taken to have the usual three,
- with the governor fallback `performance` only: there is no governor that means "balanced"
  or "power-saver" on every frequency driver,
- nothing when the setting is not applicable.

A profile may ask for a value that is not in the list. It is passed over on this machine with
a remark, never an error (`gamecore check`, the log, `skipped` in the status). The daemon asks
power-profiles-daemon again at the moment a game wants the value, so the list of
`gamecore hardware` is the view of that moment, not a promise.

Every call waits 5 seconds for the answer, not busctl's 25, and one that gets none is sent once
more, as for scx_loader (below). power-profiles-daemon lost none of 80 calls that started it
through the bus in the system test; the short wait still keeps a daemon that hangs from
holding GameCore up for 25 seconds, in which it would neither scan nor answer the window.
Sending a call twice does no harm: a property is read again, and setting the profile that is
active changes nothing.

## sched_ext scheduler

- **applicable** when the kernel has sched_ext – the directory `/sys/kernel/sched_ext` exists
  (`CONFIG_SCHED_CLASS_EXT`, Linux 6.12 or later; `Documentation/scheduler/sched-ext.rst`) –
  and scx_loader answers on the system bus (`org.scx.Loader` at `/org/scx/Loader`; the bus
  starts it on the first question where it is installed). The reason says "scx_loader is
  running" where systemd had `scx_loader.service` active before that question, and "scx_loader
  is available (started through D-Bus when needed)" where the question started it,
- **not applicable** otherwise, with the cause: no sched_ext in the kernel comes first, since
  scx_loader would have nothing to run a scheduler on,
- **not applicable** as well while `scx.service` runs, scx's own unit that scxcli and scxtui
  manage (scx 1.1.5): GameCore switches nothing against it and does not ask scx_loader then,
  which would wake it. Without scx_loader and with scx.service installed the reason names
  scx.service. GameCore asks systemd as for a unit a profile pauses
  (`systemctl show --property=LoadState,ActiveState,… scx.service`, and the same for
  `scx_loader.service`, which does not start it); `active`, `activating` and `reloading` count
  as running. [docs/sched-ext.md](sched-ext.md#scxservice-and-scxcli) says why.

GameCore reads scx_loader's properties in one call (`busctl --system --json=short call …
org.freedesktop.DBus.Properties GetAll s org.scx.Loader`):

- `SupportedSchedulers`, the schedulers scx_loader knows. There is no list in GameCore. This
  one is built into scx_loader and names every scheduler it knows, installed or not, so it is
  not offered as it is: a scheduler counts as installed when its program is where scx_loader
  looks for it. scx_loader starts it by name (`Command::new(name)` in
  `crates/scx_loader/src/main.rs`), that is through the PATH of its process, which is the PATH
  of its unit `scx_loader.service` (the D-Bus service file names that unit with
  `SystemdService=`). GameCore reads it from systemd
  (`systemctl show --property=Environment --value scx_loader.service`, of which only `PATH=`
  is kept) and, where the unit sets none, takes systemd's default
  (`/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin`, with `/sbin:/bin`). An executable file
  of the scheduler's name in one of those directories: the setting's `values`
  (`-> offers: …`); the others: `not_installed` (`-> not installed, not offered: …`). None
  installed: not applicable. `force_settings = ["scx_scheduler"]` hands a listed scheduler to
  scx_loader even where its program is not found.
- `CurrentScheduler` (`"unknown"` while none runs), `SchedulerMode` (0 Auto, 1 Gaming,
  2 PowerSave, 3 LowLatency, 4 Server) and `CurrentSchedulerArgs` (set when the scheduler was
  started with arguments instead of a mode): the value GameCore saves before a game and puts
  back after it.

Per scheduler it asks `SchedulerModes`, the modes scx_loader has arguments of its own for –
the setting's `modes` (`-> modes with arguments of their own: …`, auto left out). Those and
auto are the modes of the scheduler. Asked for another mode, scx_loader starts the scheduler
with its own defaults, as in auto, yet reports the mode asked for; GameCore therefore starts it
in auto, and the status shows that.

None of this is built into GameCore, and none of it is kept from the start: scx_loader may be
restarted with another configuration, or schedulers installed, while the daemon runs. Before
it switches for a game the daemon asks again whether the scheduler is offered and which modes
it has; the socket (the window) gets the offer read again once it is more than 5 seconds old.
While a game runs nothing is switched because the offer changed; the next game start goes by
the new one, and what ran before a game goes back as it was. GameCore does not listen for
scx_loader restarting (`NameOwnerChanged`): that would need a process of its own on the bus
for the whole time, and asking before each switch comes to the same.

It writes with `SwitchScheduler` (name and mode), `SwitchSchedulerWithArgs` (to put back a
scheduler started with arguments) and `StopScheduler`. scx_loader answers at once and starts
the program afterwards; whether the kernel took it shows in `/sys/kernel/sched_ext/state`
(`enabled`). scx_loader asks polkit whether the caller may do this
(`org.scx.loader.manage-schedulers`); root may.

Every call waits 5 seconds for the answer, not busctl's 25, and one that gets none is sent once
more. scx_loader is usually idle and started through the bus by the first call, and that call
now and then gets no answer (about one in 40 in the system test); the second reaches the
scx_loader it started. Sending a call twice does no harm: a property is read again, and
switching to the scheduler that runs or stopping none changes nothing.

## Idle inhibitor

`inhibit_idle` holds a logind inhibitor lock of the type `idle` (`systemd-inhibit
--what=idle --mode=block`). logind blanks and locks nothing itself; its own idle handling
(`IdleAction=`) and the idle service of the session do, and the lock does something only
where they honour it. "systemd's idle blockers are just about blocking suspend-on-idle",
in the words of a systemd developer (Red Hat bug 1077579); the rest is up to the desktop.

- **not applicable** when systemd-logind does not answer on the system bus (its property
  `IdleAction` cannot be read).
- **no effect** when idle services run and none of them honours the lock, and logind's own
  `IdleAction=` is `ignore` (the default). The hint names what to do.
- **applicable** otherwise: an idle service honours it, `IdleAction=` is set, or no idle
  service GameCore knows runs (the lock is taken then, and the reason says so).

The idle services, by the name of their process (`/proc/<pid>/comm`, cut to 15 characters by
the kernel), of users with uid 1000 and up:

| Process | Honours the lock | Source |
|---|---|---|
| logind, `IdleAction=` other than `ignore` | yes: it is logind's own idle handling | logind.conf(5): `IdleAction=`, `IdleActionSec=`; systemd-inhibit(1): `idle` |
| `hypridle` | yes, unless `ignore_systemd_inhibit = true` (section `general`, default false) in its configuration, `-c`/`--config` or `~/.config/hypr/hypridle.conf` | Hyprland wiki, hypridle; option since hypridle 0.1.4 |
| `org_kde_powerdevil` (`org_kde_powerde`) | yes: PowerDevil watches logind's `BlockInhibited` and takes an `idle` lock as its own inhibition, since Plasma 5.21 | powerdevil merge request 30 ("Take into account logind sleep and idle inhibitions") |
| `noctalia`, `.noctalia-wrapp` (NixOS) | yes: Noctalia 5.6.0 logs "logind idle inhibit monitor active" and reads `BlockInhibited` for `:idle:`; its documentation only says it "respects active idle inhibitors" | the journal of the development machine; docs.noctalia.dev, Idle |
| `swayidle` | no: its events are `timeout`, `before-sleep`, `after-resume`, `lock`, `unlock` and `idlehint`, none of them an inhibitor | swayidle(1), 1.9.1 |
| `gnome-shell` | no: "systemd-based idle inhibiting is not supported in GNOME" | Red Hat bug 1077579 |

Which service runs is a matter of the session and changes after GameCore starts (a user logs
in later). So the daemon does not take this state from the detection at start: the knob
looks again when a game starts to want the lock and skips it with "no effect here" where it
would do nothing. `gamecore hardware` shows the picture of the moment.

## Pausing systemd units

Not a setting of its own: each unit of a profile's table `units` is a free setting. What
`gamecore hardware` says under `units`:

- **not applicable** when systemd is not the service manager (`/proc/1/comm` is not
  `systemd`).
- **applicable** otherwise, and the reason says whether systemd can freeze units: that needs
  the unified cgroup hierarchy, `/sys/fs/cgroup/cgroup.controllers` exists
  (`Documentation/admin-guide/cgroup-v2.rst`, "cgroup.freeze"; systemd.unit(5) and
  systemctl(1), `freeze`: "only supported on systems that use the unified cgroup hierarchy").
  On cgroup v1 units can only be stopped.

Per unit, GameCore asks systemd (`systemctl show
--property=LoadState,ActiveState,FreezerState,CanFreeze,ControlGroup`) when a game wants it
paused and on every scan after that: not loaded – not available here; `CanFreeze=no` – not
frozen, with the reason (cgroup v1, or systemd cannot freeze it); `ActiveState=activating`
– not frozen: systemd freezes only an active unit without a job, and a oneshot service keeps
its start job while it runs (tried in the system test `quiet`: "Failed to freeze unit …: Unit
has a pending job"); a `ControlGroup` that holds GameCore (`/proc/self/cgroup`) or
`/user.slice` – refused.

## `nice`

The settings of this and the next two sections belong to a game's threads, not to the machine
(`src/tasks.rs`). Their sources were checked in the kernel tree at commit `fe6ff8d5d675`
(7.4-rc5, 2026-11-29) on git.kernel.org.

`nice` is written per thread with `setpriority(PRIO_PROCESS, tid, …)`. What it decides depends
on how the kernel groups tasks before it looks at their nice value:

- **The cgroup `cpu` controller is on** – `cpu` in `/sys/fs/cgroup/cgroup.subtree_control`.
  Then every process outside the root cgroup belongs to a task group of its own cgroup, and the
  groups share the CPU by their weight (`cpu.weight`) before nice counts within each. systemd
  turns the controller on for the user sessions (`user@.service` delegates `cpu`); on the
  development machine it is on all the way down to the app scopes
  (`…/user@1000.service/app.slice` has `cpu io memory pids`). **Applicable**, and the reason
  says that nice orders the game within its cgroup only. GameCore does not change a cgroup's
  weight: `ProtectControlGroups=` keeps `/sys/fs/cgroup` read-only for the service.
- **No `cpu` controller, `kernel.sched_autogroup_enabled = 1`** – the kernel puts every session
  into an autogroup and shares the CPU between those first: `autogroup_task_group()` in
  `kernel/sched/autogroup.h` returns the autogroup's task group for a task that wants one.
  Nice then only orders the game against processes of its own session. **No effect**; the hint
  is to turn autogroups off (`kernel.sched_autogroup_enabled = 0`, or `noautogroup` on the
  kernel command line), or to force the setting. The value of the session itself
  (`/proc/<pid>/autogroup`, `proc_sched_autogroup_set_nice()` in `kernel/sched/autogroup.c`) is
  not set: the file is `S_IWUSR` for the task's owner (`REG("autogroup", S_IRUGO|S_IWUSR, …)` in
  `fs/proc/base.c`), so root would need `CAP_DAC_OVERRIDE`, which the service does not get.
- **Neither** – nice orders the game against every other program. **Applicable.**

The `cpu` controller wins over autogroups: `task_wants_autogroup()` in
`kernel/sched/autogroup.c` gives a task an autogroup only while it is in the root task group
(`if (tg != &root_task_group) return false;`). On the development machine
`kernel.sched_autogroup_enabled` is 1, but every user process is in a cgroup with the `cpu`
controller, so autogroups do nothing there – `/proc/<pid>/autogroup` still shows one, because
`proc_sched_autogroup_show_task()` shows the session's autogroup whether it is in use or not.

Another user's thread, and any nice value below the current one, take `CAP_SYS_NICE`:
`set_one_prio_perm()` in `kernel/sys.c`, `can_nice()` in `kernel/sched/syscalls.c`.

## `cpu_weight`

The CPU weight of the systemd unit the game's first process is in (`src/weight.rs`), the
means against other programs where the cgroup `cpu` controller decides first (above). Decided
by the project owner on 2026-11-30, instead of writing the autogroup with `CAP_DAC_OVERRIDE`.

- **applicable** when process 1 is systemd (`/proc/1/comm`) and the unified hierarchy offers
  the `cpu` controller (`cpu` in `/sys/fs/cgroup/cgroup.controllers`); systemd turns it on in
  the parent cgroups of a unit that gets a weight;
- **not applicable** otherwise.

The unit is the last `.service` or `.scope` in the `0::` line of `/proc/<pid>/cgroup`; a
`user@<uid>.service` before it makes it a unit of that user's systemd. `init.scope`,
`user@*.service`, `session-*.scope` and GameCore's own service are passed over with the reason.
It is written with `systemctl set-property --runtime -- UNIT CPUWeight=N` and read with
`systemctl show --property=CPUWeight --value -- UNIT` (`[not set]` while the unit has none;
it is put back with an empty `CPUWeight=`). The system manager does not know the units of a
user's systemd – in the system test, `systemctl set-property` on one answered "Unit … not
found" – and a user's systemd lets in only that user on its private socket, so for those
GameCore runs `systemd-run --uid=<uid> --pipe --wait -- systemctl --user …`.

Measured in the system test `cores-priorities`: two programs pinned to the same CPU in two
units of `system.slice`; with `CPUWeight=1000` on the game's unit it got 0.91 of the CPU time
(1000 / (1000 + 100)), without 0.50.

## `io_priority`

Written per thread with `ioprio_set(IOPRIO_WHO_PROCESS, tid, …)`, read with `ioprio_get`
(which gives the value as set, `get_task_raw_ioprio()` in `block/ioprio.c`; `none`, class 0, is
a thread without one, whose I/O priority the kernel derives from its nice value,
`task_nice_ioprio()` in `include/linux/ioprio.h`). The values are those of
`include/uapi/linux/ioprio.h`: class in bits 13–15 (1 realtime, 2 best-effort, 3 idle), level
in bits 0–2 (0 highest … 7 lowest); a class without a level gets 4, as `ionice` does.

Only the I/O scheduler of the disk acts on it:

- **`bfq`** honours class and level (`block/bfq-iosched.c`, which keeps per-class and
  per-priority queues) → **applicable**;
- **`mq-deadline`** honours the class only: `ioprio_class_to_prio[]` in `block/mq-deadline.c`
  maps realtime, best-effort and idle to three queues, the level is not looked at →
  **applicable**, and the reason says so;
- **`none`** and **`kyber`** do nothing with it (`block/kyber-iosched.c` has no mention of the
  I/O priority) → where every disk runs one of these: **no effect**. The NVMe disks of the
  development machine run `none` (`/sys/block/nvme0n1/queue/scheduler`: `[none] mq-deadline
  kyber`; bfq is built as a module there, `CONFIG_IOSCHED_BFQ=m`, and not loaded).

The detection looks at every disk, not at the one a game is on: which disk that is cannot be
told from a process (a btrfs file has no block device of its own). The reason names each disk
with its scheduler. Another user's thread takes `CAP_SYS_NICE` (`set_task_ioprio()` in
`block/blk-ioc.c`), the realtime class takes it in any case (`ioprio_check_cap()` in
`block/ioprio.c`). With the cgroup `io` controller on, bfq shares the disk between cgroups by
their weight before the priorities within one count (`CONFIG_BFQ_GROUP_IOSCHED`).

## `pin_cores`

Written per thread with `sched_setaffinity(tid, …)`, read with `sched_getaffinity`; another
user's thread takes `CAP_SYS_NICE` (`sched_setaffinity()` in `kernel/sched/syscalls.c`). The
setting is always **applicable**; what it can name is in its `values` and `sets`:

- **`cache`**: the CPUs of the largest L3 caches, where not every L3 cache has the same size –
  read from the cache sizes (`/sys/devices/system/cpu/cpu*/cache/index*`, as for X3D), so it
  works whoever made the processor. On the 9950X3D: CPUs `0-7,16-23`.
- **`p-cores`**: the performance cores of a hybrid processor (`cpu_core/cpus`, see below).
- a **list of CPUs**, which must all be online (`/sys/devices/system/cpu/online`).

A named choice the machine lacks, or a list with a CPU that is not online, is passed over with
the reason; `gamecore check` notes it.

**Intel processors with a large cache on part of the cores (24).** Looked up on 2026-11-30 in
the kernel tree above: there is no switch for them like `amd_x3d_vcache`.

- `drivers/platform/x86/intel/` has no driver that ranks or selects cores by cache;
  `Documentation/ABI/testing/` documents a cache-mode switch for `amd_x3d_vcache` only
  (`sysfs-bus-platform-drivers-amd_x3d_vcache`).
- What Intel has ranks cores by **frequency**: ITMT, Turbo Boost Max 3.0
  (`arch/x86/kernel/itmt.c`: the scheduler prefers "the CPUs with higher max turbo
  frequencies"; switch `sched_itmt_enabled` in debugfs).
- The kernel's **cache-aware load balancing** (`CONFIG_SCHED_CACHE`, `init/Kconfig`: "aggregate
  tasks from the same process onto a single Last Level Cache (LLC) domain"; on in the 7.3
  kernel of the development machine) keeps a process's threads together in one LLC. It picks
  that LLC by the occupancy of the process's threads (`task_cache_work()` in
  `kernel/sched/fair.c`), not by its size, and has no setting per process; its switch is
  `sched/llc_balancing/enabled` in debugfs. It is no way to send a game to the larger cache.

So `pin_cores = "cache"` is the means on such a processor; the detection of unequal L3 caches
already covers it.

## Hybrid processors (P- and E-cores)

A processor is hybrid when both `/sys/bus/event_source/devices/cpu_core/cpus` and
`…/cpu_atom/cpus` exist and are not empty; they list the CPUs of each type. A third type,
`cpu_lowpower`, is listed when present. Sources: `tools/perf/Documentation/intel-hybrid.txt`
("Kernel exports two new cpu pmus via sysfs … It indicates cpu0-cpu15 are core cpus and
cpu16-cpu23 are atom cpus"); the three names in `arch/x86/events/intel/core.c`
(`hybrid_small` = `cpu_atom`, `hybrid_big` = `cpu_core`, `hybrid_tiny` = `cpu_lowpower`).

The CPU flag is no help: `X86_FEATURE_HYBRID_CPU` has no name in `cpufeatures.h` and is
therefore not shown in `/proc/cpuinfo` (the header of that file explains the rule).
`cpu_capacity` is no help either on processors with hyper-threading: capacity-aware scheduling
is only enabled "on hybrid processors without SMT"
(`Documentation/admin-guide/pm/intel_pstate.rst`).

GameCore detects and shows the core types; their only use is `pin_cores = "p-cores"`, a strict
limit a game profile (`[games."KEY"]`) can ask for. Nothing changes on its own: the kernel already prefers the
performance cores (`intel_pstate.rst`, "Hybrid Processors with SMT"), and without Intel
hardware the benefit of pinning could not be tested.

## Not verified

- **Priorities and pinning with a real game.** `nice`, `io_priority` and `pin_cores` were set
  and put back in a virtual machine (system test `cores-priorities`), and `nice` and
  `pin_cores` for a sham game on the development machine. How much `nice`
  gains inside a cgroup, and whether pinning a game to its cache cores beats the cache mode,
  has not been measured.
- **`cpu_weight` for Steam's scope**: in the virtual machine for a system unit and for a unit
  of a user's systemd made with `systemd-run --user`, and on the development machine for a
  sham game's own scope; never for Steam's scope.
- **An autogroup setup without the cgroup `cpu` controller** has only been tested against a
  hand-made tree; the virtual machine runs with autogroups off.
- **Intel hybrid detection has never run on real hardware.** The fixture `intel-hybrid` is
  hand-made from the documentation above. The PMU directories need the kernel's perf support
  for Intel CPUs and are missing in most virtual machines.
- **The hand-made fixtures** (`9800x3d-one-ccd`, `7950x3d-no-driver`, `plain`) follow the
  layout captured from the 9950X3D; the real processors may differ in details that do not
  matter to the rules (flags, cache sizes).
- **Which BIOS setting hides the ACPI device `AMDI0101`** is not documented in the kernel. The
  hint therefore only says to update the BIOS and check its 3D V-Cache settings.
- **An X3D processor whose CCDs all have 3D V-Cache** would be shown as "every core has the
  large cache". If its firmware nevertheless offers the switch, `x3d_mode` is reported as
  applicable; whether switching does anything there is unknown.
- **Whether `x3d_mode` needs `amd-pstate` preferred cores to have an effect.** The switch
  changes the core ranking the firmware reports; `Documentation/admin-guide/pm/amd-pstate.rst`
  describes how `amd-pstate` hands that ranking to the scheduler and that `amd_prefcore=disable`
  turns it off. On the development machine preferred cores are enabled and in `frequency` mode
  the ranking of CPU 8 (226) is above that of CPU 0 (196). GameCore does not check this.
- **Whether a power profile does anything** on the machine is not checked: a profile
  power-profiles-daemon offers counts as usable, whatever driver stands behind it.
- **The idle services** were not run against the lock here, except that Noctalia's log on the
  development machine shows its monitor of logind's inhibitors; the table follows the sources
  named. Idle services GameCore does not know (xfce4-power-manager, xss-lock and others) leave
  the state applicable, with a reason that says none it knows was found.
- **Freezing a process that waits in the kernel** (a btrfs scrub in its `ioctl`) was not
  tried: the cgroup freezer stops a task when it returns to user space, so such a unit may stay
  "freezing" until the call returns. GameCore counts "freezing" as frozen.

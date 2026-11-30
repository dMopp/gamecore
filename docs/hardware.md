# Hardware detection – rules and sources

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

Both roots are replaceable: `gamecore hardware --root DIR` reads `DIR/sys` and `DIR/proc`, and
the tests run against the trees in `tests/fixtures/hardware`.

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

The detection can be wrong for a machine, and a test in a virtual machine cannot make every
setting effective. The configuration can therefore list settings that are written although
the detection sees no effect:

```toml
force_settings = ["disable_split_lock"]   # top level; names as profiles use them
```

| Detection says | Listed in `force_settings` | What happens |
|---|---|---|
| applicable | yes or no | written; the list changes nothing and is not mentioned |
| no effect | no | not written |
| no effect | yes | written and restored like an applicable setting |
| not applicable | yes | cannot be forced: there is nothing to write. Said as a warning at start, in `status`, `hardware` and `check` |

Forcing does not change what the detection reports. `state` stays `no_effect`; each setting
carries `forced` (true when the configuration lists it) in `gamecore hardware --json` and
under `support` in `gamecore status --json`, so a reader sees both what was found and what is
done. Where the list comes from:

- the daemon: its configuration, re-read on reload. A setting taken off the list while a game
  runs goes back to its previous value at the next scan; one added is applied.
- `gamecore status`: the daemon's `status.json` (`forced`), because only the daemon knows the
  configuration it runs with.
- `gamecore hardware` and `gamecore check`: the configuration file (`--config FILE`, else
  `/etc/gamecore/config.toml`; `check` its argument). `hardware` still shows the machine when
  that file has a mistake, and with `--root DIR` only a file named with `--config` applies –
  a captured tree is another machine.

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

## sched_ext scheduler

- **applicable** when the kernel has sched_ext – the directory `/sys/kernel/sched_ext` exists
  (`CONFIG_SCHED_CLASS_EXT`, Linux 6.12 or later; `Documentation/scheduler/sched-ext.rst`) –
  and scx_loader answers on the system bus (`org.scx.Loader` at `/org/scx/Loader`; the bus
  starts it on the first question where it is installed),
- **not applicable** otherwise, with the cause: no sched_ext in the kernel comes first, since
  scx_loader would have nothing to run a scheduler on.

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
the setting's `modes` (`-> modes with arguments of their own: …`, auto left out). In any other
mode scx_loader runs the scheduler with that scheduler's own defaults, as in auto.

It writes with `SwitchScheduler` (name and mode), `SwitchSchedulerWithArgs` (to put back a
scheduler started with arguments) and `StopScheduler`. scx_loader answers at once and starts
the program afterwards; whether the kernel took it shows in `/sys/kernel/sched_ext/state`
(`enabled`). scx_loader asks polkit whether the caller may do this
(`org.scx.loader.manage-schedulers`); root may.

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

GameCore only detects and shows the core types and has, deliberately, no setting for them
for now. The kernel already prefers the performance cores
(`intel_pstate.rst`, "Hybrid Processors with SMT"), and without Intel hardware neither the
benefit of pinning nor a rule could be tested. To be decided again once someone can measure on
a real hybrid processor.

## Not verified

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

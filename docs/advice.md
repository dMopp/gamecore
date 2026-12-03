# Optimisation advice

Beyond what GameCore switches itself, `gamecore advice` (and the Advice page of the window)
looks at the machine and points out what else could be set up for games. Advice only: it reads
`/proc`, `/sys`, `/dev` and `/etc/os-release`, changes nothing, and runs as the user who asks –
some tips are about that user (may they open `/dev/ntsync`, what is their file limit, is this a
Wayland session, what does their running game's environment say) – never in the service. The remedy is written for the distribution it runs
on, chosen by `ID` and `ID_LIKE` in `/etc/os-release`: on NixOS a line for the configuration,
never a command that changes `/etc`; on the Arch, Fedora and Debian families the command or
file there; elsewhere a general text. Every tip names the source for the claim that it helps.

```
$ gamecore advice
Remedies for: CachyOS (Arch family)

1 hint:

max-map-count – Memory map limit (vm.max_map_count)
  found:   vm.max_map_count is 65530, below 1048576
  why:     Some Windows games under Wine and Proton (DayZ, Hogwarts Legacy, Counter-Strike 2 are
           named) map more memory areas than the kernel's old default of 65530 allows and crash or
           do not start; Fedora, Arch and NixOS ship 1048576.
  to do:   Arch ships 1048576 since filesystem 2024.04.07, so a file in /etc/sysctl.d probably
           lowers it; remove that line, or set it again:
             echo 'vm.max_map_count = 1048576' | sudo tee /etc/sysctl.d/99-max-map-count.conf && sudo sysctl --system
  source:  Fedora change: Increase vm.max_map_count value – https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount
           Arch Linux news: Increasing the default vm.max_map_count value – https://archlinux.org/news/increasing-the-default-vmmax_map_count-value/

Fine:
  ntsync           /dev/ntsync can be opened by this user (kernel 6.17.9-2-cachyos)
  cpufreq-driver   the frequency driver is amd-pstate-epp
  …
```

(A shortened example; `gamecore advice --root tests/fixtures/advice/cachyos-hints` shows a
machine where every tip but `nmi-watchdog`, which is information only, has a hint.)

| Id | Hint when | Source |
|---|---|---|
| `ntsync` | kernel 6.14 or newer, but `/dev/ntsync` is missing (module not loaded) or this user cannot open it | [Wine 11.0 release notes](https://gitlab.winehq.org/wine/wine/-/releases/wine-11.0), [kernel documentation](https://docs.kernel.org/userspace-api/ntsync.html), [Proton README](https://github.com/ValveSoftware/Proton/blob/proton_11.0/README.md) |
| `fd-limit` | ntsync is not usable and the hard file limit is below 524288 (esync needs one descriptor per object) | [README.esync](https://github.com/zfigura/wine/blob/esync/README.esync), [systemd 240 NEWS](https://github.com/systemd/systemd/blob/main/NEWS) |
| `max-map-count` | `vm.max_map_count` below 1048576 | [Fedora change](https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount), [Arch news](https://archlinux.org/news/increasing-the-default-vmmax_map_count-value/) |
| `dirty-writeback` | 30 GiB of memory or more (`MemTotal`; a machine with 32 GiB shows a little less) and `vm.dirty_bytes` or `vm.dirty_background_bytes` is 0, so the ratios of 20 % and 10 % apply: more than 6 GiB of unwritten data, over ten seconds of writing for a SATA SSD. A hint only when a disk in `/sys/block` lacks writeback throttling, which otherwise lets reads pass: under the BFQ scheduler, `wbt_lat_usec` 0, or a rotating disk (75 ms target); else fine. Remedy: 256 MiB and 64 MiB, GLF OS's values | [kernel documentation](https://docs.kernel.org/admin-guide/sysctl/vm.html#dirty-bytes), [kernel defaults](https://github.com/torvalds/linux/blob/9597c2056e05bd79df9d343a9b42e84a54de1c52/mm/page-writeback.c#L74-L91), [GLF OS](https://framagit.org/gaming-linux-fr/glf-os/glf-os/-/blob/b4fcd0332ca10d88e5287b958cd1d87f476a852a/modules/boot.nix#L96-L101), [Pop!_OS](https://github.com/pop-os/default-settings/blob/821dd07407d4535fcfd870877534e69972a0353b/etc/sysctl.d/10-pop-default-settings.conf), [writeback throttling](https://github.com/torvalds/linux/blob/1e56f30a73f304fe26a272742c398aedd88a1a6c/block/blk-wbt.c#L799-L808), [BFQ switches it off](https://github.com/torvalds/linux/blob/00c2c34ead7e84d6594e20fa37a3c503823f5756/block/bfq-iosched.c#L7352) |
| `zram-tuning` | every swap device in `/proc/swaps` is zram, and `vm.swappiness` is below 100 or `vm.page-cluster` is not 0; only those are named. `vm.watermark_boost_factor` is only named with them, never a hint of its own: 0 is Pop!_OS's choice, without a measurement. Remedy: 180, 0 and 0, Pop!_OS's values with zram | [kernel documentation](https://docs.kernel.org/admin-guide/sysctl/vm.html#swappiness), [Pop!_OS](https://github.com/pop-os/default-settings/pull/163), [CachyOS](https://github.com/CachyOS/CachyOS-Settings/blob/218f5c7de37c6958ed5c999c6792567ba76393d7/usr/lib/sysctl.d/70-cachyos-settings.conf) |
| `cpufreq-driver` | an AMD processor uses `acpi-cpufreq` although the firmware offers CPPC | [kernel documentation](https://docs.kernel.org/admin-guide/pm/amd-pstate.html) |
| `nvidia-modeset` | `nvidia_drm` modeset is off in a Wayland session | NVIDIA README: [GBM](https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/gbm.html), [KMS](https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/kms.html) |
| `resizable-bar` | a graphics card's BAR is 256 MiB or less although it supports more | [NVIDIA](https://www.nvidia.com/en-us/geforce/news/geforce-rtx-30-series-resizable-bar-support/), [kernel ABI](https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-bus-pci) |
| `shader-cache` | a game runs, and in its processes `MESA_SHADER_CACHE_MAX_SIZE` (AMD or Intel graphics, unless `MESA_DISK_CACHE_SINGLE_FILE` is set: Mesa's single-file cache has no size limit) or `__GL_SHADER_DISK_CACHE_SIZE` (NVIDIA, unless `__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1`) is missing or no more than the default of 1 GB. Without a running game it says "unknown". It names the Proton the game runs on and reads its `proton` script. Remedy, first choice: a cache per game – with Proton-CachyOS or Proton-GE (in Steam, umu or Faugus) `PROTON_LOCAL_SHADER_CACHE=1`, which keeps the cache as Steam's Shader Pre-Caching does (NVIDIA 10 GiB, Mesa single file); for a Steam game also Shader Pre-Caching itself. Otherwise (official Proton, native games) 12 GB for the session, GLF OS's value (NixOS `environment.sessionVariables`, elsewhere `/etc/environment.d`) | [Mesa](https://docs.mesa3d.org/envvars.html), [Proton-CachyOS README](https://github.com/CachyOS/proton-cachyos/blob/8a2914096c5f3fdf5e179b75d8cbf03e1241220e/README.md), [umu-protonfixes](https://github.com/Open-Wine-Components/umu-protonfixes/blob/59819f3f9c231810fe191d10e408c1dbcf88d4ca/utilities.py#L73-L118), [umu](https://github.com/Open-Wine-Components/umu-launcher/blob/d0fe3b239e7027989a724209fe94bd261f8e8617/umu/umu_run.py#L290-L296), [NVIDIA 460 release notes](https://forums.developer.nvidia.com/t/linux-solaris-and-freebsd-driver-460-27-04-beta/163730), [NVIDIA engineer on SKIP_CLEANUP](https://forums.developer.nvidia.com/t/opengl-shader-disk-cache-max-size-garbage-collection/60056/18), GLF OS: [Mesa](https://framagit.org/gaming-linux-fr/glf-os/glf-os/-/blob/c1562094a1d82c9920e3ce7c240eccdfb97ca9e3/modules/graphics.nix#L30), [NVIDIA](https://framagit.org/gaming-linux-fr/glf-os/glf-os/-/blob/abbfbcfef081d1ac335e839f1dc4f8c610db2257/modules/nvidia.nix#L65) |
| `competitors` | falcond or auto-cpufreq runs: they switch what GameCore switches | [falcond](https://github.com/PikaOS-Linux/falcond), [auto-cpufreq](https://github.com/AdnanHodzic/auto-cpufreq) |
| `ananicy` | ananicy-cpp runs: turn it off. It says what its rules set, the game profiles GameCore leaves those settings to it for, and that GameCore starts no sched_ext scheduler that reads them | [Next to ananicy-cpp](ananicy.md), [ananicy-cpp](https://gitlab.com/ananicy-cpp/ananicy-cpp#rules), [CachyOS wiki: sched-ext](https://wiki.cachyos.org/configuration/sched-ext/) |
| `scx-service` | `scx.service` runs a scheduler (a process in its control group) and scx_loader runs too: two programs that start sched_ext schedulers, of which GameCore uses only scx_loader. scx.service on its own is fine | [scxcli](https://github.com/sched-ext/scx/blob/v1.1.5/tools/scxcli/README.md#how-it-works), [kernel: one scheduler at a time](https://github.com/torvalds/linux/blob/693c2e04e3f1/kernel/sched/ext/ext.c#L8685-L8688), [sched_ext](sched-ext.md#scxservice-and-scxcli) |
| `background-load` | a btrfs balance is running right now | [btrfs documentation](https://btrfs.readthedocs.io/en/latest/Balance.html) |
| `battery` | a laptop runs on battery and a profile asks for `power_profile = "performance"`, its own or inherited from the general profile (`[default]`) or the built-in default | [kernel ABI](https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-class-power) |
| `nmi-watchdog` | Information only, never a hint: no source shows a gain in games. It says whether `kernel.nmi_watchdog` is on; 0 frees a performance counter of every CPU for profiling, the soft lockup detector stays on. Listed last | [kernel documentation](https://docs.kernel.org/admin-guide/sysctl/kernel.html#nmi-watchdog), [lockup detectors](https://docs.kernel.org/admin-guide/lockup-watchdogs.html), [perf](https://github.com/torvalds/linux/blob/64724095a33fbee805657415a4eb374bef5161c9/tools/perf/util/stat-display.c#L1459-L1464), [CachyOS](https://github.com/CachyOS/CachyOS-Settings/blob/218f5c7de37c6958ed5c999c6792567ba76393d7/usr/lib/sysctl.d/70-cachyos-settings.conf) |
| `measuring` | neither the `mangohud` program nor its Vulkan layer is found for this user, so [`gamecore measure`](measuring.md) has nothing to read; or Steam is installed as a Flatpak and MangoHud's Flatpak extension (`org.freedesktop.Platform.VulkanLayer.MangoHud`) is not | [MangoHud README](https://github.com/flightlessmango/MangoHud#readme) |
| `measured` | a [measurement](measuring.md) of yours found a value better by more than the noise, and the game's profile (as the running daemon has it) does not have it yet | your own measurement, `~/.local/state/gamecore/measurements.json` |

The `battery` tip reads the configuration as well – the one named with `--config`, else
`/etc/gamecore/config.toml` and the daemon's own file – to know which profiles ask for the
performance power profile. On battery that profile empties the battery sooner, and some setups
switch to power-saver on battery by themselves (the desktop, or power-profiles-daemon on some
machines); while a game runs, GameCore's profile is set over that. The remedy is
`power_profile = "balanced"` (or `"keep"`) for the games played on battery. On mains, and on a
machine without a battery, there is nothing to say.

The `shader-cache` tip looks for a running game the way `gamecore scan` names it – Steam's
reaper of a game (`SteamLaunch AppId=…`, not its install scripts) or a program one of your game
profiles names – and reads the environment of it and of every process below it, since a
variable set in Steam's launch options only reaches the processes under the reaper. Only your
own processes can be read; another user's game is "unknown", never guessed. To know which way
to suggest, it also reads the `proton` script of the Proton the game runs on (named in
`STEAM_COMPAT_TOOL_PATHS`, umu's `PROTONPATH`, or on a command line below the reaper): whether
that Proton knows `PROTON_LOCAL_SHADER_CACHE`.

A tip is a *hint* (something can be improved), *fine*, or *not applicable* (the machine lacks
what it is about); only hints are shown in full. What decides whether one of GameCore's own
settings works stays in [`gamecore hardware`](hardware.md); Feral GameMode has its own
advice in [GameMode](gamemode.md). `gamecore status` and the overview only say how many hints
there are.

`gamecore advice hide ID` (or "Hide this hint" in the window) stops showing a hint; it is
still checked. The hidden ids are kept per user in `~/.config/gamecore/advice.toml`
(`$XDG_CONFIG_HOME` if set); `gamecore advice --all` shows them too, `gamecore advice unhide
ID` brings one back. `--json` prints everything, hidden tips marked.

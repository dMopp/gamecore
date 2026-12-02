# Optimisation advice

Beyond what GameCore switches itself, `gamecore advice` (and the Advice page of the window)
looks at the machine and points out what else could be set up for games. Advice only: it reads
`/proc`, `/sys`, `/dev` and `/etc/os-release`, changes nothing, and runs as the user who asks –
some tips are about that user (may they open `/dev/ntsync`, what is their file limit, is this a
Wayland session) – never in the service. The remedy is written for the distribution it runs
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
machine where every tip has a hint.)

| Id | Hint when | Source |
|---|---|---|
| `ntsync` | kernel 6.14 or newer, but `/dev/ntsync` is missing (module not loaded) or this user cannot open it | [Wine 11.0 release notes](https://gitlab.winehq.org/wine/wine/-/releases/wine-11.0), [kernel documentation](https://docs.kernel.org/userspace-api/ntsync.html), [Proton README](https://github.com/ValveSoftware/Proton/blob/proton_11.0/README.md) |
| `fd-limit` | ntsync is not usable and the hard file limit is below 524288 (esync needs one descriptor per object) | [README.esync](https://github.com/zfigura/wine/blob/esync/README.esync), [systemd 240 NEWS](https://github.com/systemd/systemd/blob/main/NEWS) |
| `max-map-count` | `vm.max_map_count` below 1048576 | [Fedora change](https://fedoraproject.org/wiki/Changes/IncreaseVmMaxMapCount), [Arch news](https://archlinux.org/news/increasing-the-default-vmmax_map_count-value/) |
| `cpufreq-driver` | an AMD processor uses `acpi-cpufreq` although the firmware offers CPPC | [kernel documentation](https://docs.kernel.org/admin-guide/pm/amd-pstate.html) |
| `nvidia-modeset` | `nvidia_drm` modeset is off in a Wayland session | NVIDIA README: [GBM](https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/gbm.html), [KMS](https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/kms.html) |
| `resizable-bar` | a graphics card's BAR is 256 MiB or less although it supports more | [NVIDIA](https://www.nvidia.com/en-us/geforce/news/geforce-rtx-30-series-resizable-bar-support/), [kernel ABI](https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-bus-pci) |
| `competitors` | falcond or auto-cpufreq runs: they switch what GameCore switches | [falcond](https://github.com/PikaOS-Linux/falcond), [auto-cpufreq](https://github.com/AdnanHodzic/auto-cpufreq) |
| `ananicy` | ananicy-cpp runs: turn it off. It says what its rules set, the game profiles GameCore leaves those settings to it for, and that GameCore starts no sched_ext scheduler that reads them | [Next to ananicy-cpp](ananicy.md), [ananicy-cpp](https://gitlab.com/ananicy-cpp/ananicy-cpp#rules), [CachyOS wiki: sched-ext](https://wiki.cachyos.org/configuration/sched-ext/) |
| `scx-service` | `scx.service` runs a scheduler (a process in its control group) and scx_loader runs too: two programs that start sched_ext schedulers, of which GameCore uses only scx_loader. scx.service on its own is fine | [scxcli](https://github.com/sched-ext/scx/blob/v1.1.5/tools/scxcli/README.md#how-it-works), [kernel: one scheduler at a time](https://github.com/torvalds/linux/blob/693c2e04e3f1/kernel/sched/ext/ext.c#L8685-L8688), [sched_ext](sched-ext.md#scxservice-and-scxcli) |
| `background-load` | a btrfs balance is running right now | [btrfs documentation](https://btrfs.readthedocs.io/en/latest/Balance.html) |
| `battery` | a laptop runs on battery and a profile asks for `power_profile = "performance"`, its own or inherited from the general profile (`[default]`) or the built-in default | [kernel ABI](https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-class-power) |
| `measuring` | neither the `mangohud` program nor its Vulkan layer is found for this user, so [`gamecore measure`](measuring.md) has nothing to read; or Steam is installed as a Flatpak and MangoHud's Flatpak extension (`org.freedesktop.Platform.VulkanLayer.MangoHud`) is not | [MangoHud README](https://github.com/flightlessmango/MangoHud#readme) |
| `measured` | a [measurement](measuring.md) of yours found a value better by more than the noise, and the game's profile (as the running daemon has it) does not have it yet | your own measurement, `~/.local/state/gamecore/measurements.json` |

The `battery` tip reads the configuration as well – the one named with `--config`, else
`/etc/gamecore/config.toml` and the daemon's own file – to know which profiles ask for the
performance power profile. On battery that profile empties the battery sooner, and some setups
switch to power-saver on battery by themselves (the desktop, or power-profiles-daemon on some
machines); while a game runs, GameCore's profile is set over that. The remedy is
`power_profile = "balanced"` (or `"keep"`) for the games played on battery. On mains, and on a
machine without a battery, there is nothing to say.

A tip is a *hint* (something can be improved), *fine*, or *not applicable* (the machine lacks
what it is about); only hints are shown in full. What decides whether one of GameCore's own
settings works stays in [`gamecore hardware`](hardware.md); Feral GameMode has its own
advice in [GameMode](gamemode.md). `gamecore status` and the overview only say how many hints
there are.

`gamecore advice hide ID` (or "Hide this hint" in the window) stops showing a hint; it is
still checked. The hidden ids are kept per user in `~/.config/gamecore/advice.toml`
(`$XDG_CONFIG_HOME` if set); `gamecore advice --all` shows them too, `gamecore advice unhide
ID` brings one back. `--json` prints everything, hidden tips marked.

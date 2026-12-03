# Trees for `gamecore advice`

Each directory is a machine as the advice checks see it: `etc/os-release` and the few files
below `proc/`, `sys/` and `dev/` that they read. They are written by hand from real machines
(`nixos-fine` is the development machine, a Ryzen 9 9950X3D with an NVIDIA card) and changed
where a case needs it.

- `nixos-fine` – nothing to improve; memory, swap and writeback values as on the development
  machine (64 GB, zram, GLF OS's sysctls), and a Steam game (reaper and game, AppId 427520)
  whose environment raises NVIDIA's shader cache; two NVMe disks with writeback throttling.
- `cachyos-hints` – every tip but one has a hint: no `/dev/ntsync`, `vm.max_map_count` at the old
  default, `acpi-cpufreq` although the firmware offers CPPC, NVIDIA without kernel modesetting,
  a 256 MiB BAR on a card that supports 32 GiB, falcond and auto-cpufreq running,
  scx.service running scx_cosmos while scx_loader runs as well, a btrfs
  balance in progress, a laptop on battery (BAT0 47 %, the mains adapter offline), 32 GB of
  memory with the kernel's writeback ratios and a disk under BFQ (`sda`), swap on zram with the
  disk defaults, the NMI watchdog on (information only, the one tip without a hint), and a
  Steam game whose environment leaves NVIDIA's shader cache at its default.
- `nixos-amd-gpu` – nothing to improve on a Ryzen 7 5800X3D with an AMD card (BAR 0 already at
  its largest, 16 GiB) and `amd-pstate-epp`; the files were read from that machine, the process
  list and the btrfs UUID are made up. 16 GB of memory and no swap, so the writeback and zram
  tips do not apply; a Windows game with Mesa's shader cache raised for the session.
- `fedora-old-kernel` – an Intel machine with kernel 6.8, where most tips do not apply.

`gamecore advice --root tests/fixtures/advice/cachyos-hints` shows what a tree comes to. The
checks that belong to the user (may they open `/dev/ntsync`, their file limit, Wayland or not)
are passed in by the tests.

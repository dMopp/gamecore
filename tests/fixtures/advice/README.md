# Trees for `gamecore advice`

Each directory is a machine as the advice checks see it: `etc/os-release` and the few files
below `proc/`, `sys/` and `dev/` that they read. They are written by hand from real machines
(`nixos-fine` is the development machine, a Ryzen 9 9950X3D with an NVIDIA card) and changed
where a case needs it.

- `nixos-fine` – nothing to improve.
- `cachyos-hints` – every tip has a hint: no `/dev/ntsync`, `vm.max_map_count` at the old
  default, `acpi-cpufreq` although the firmware offers CPPC, NVIDIA without kernel modesetting,
  a 256 MiB BAR on a card that supports 32 GiB, falcond and auto-cpufreq running,
  scx.service running scx_cosmos while scx_loader runs as well, a btrfs
  balance in progress, a laptop on battery (BAT0 47 %, the mains adapter offline).
- `nixos-amd-gpu` – nothing to improve on a Ryzen 7 5800X3D with an AMD card (BAR 0 already at
  its largest, 16 GiB) and `amd-pstate-epp`; the files were read from that machine, the process
  list and the btrfs UUID are made up.
- `fedora-old-kernel` – an Intel machine with kernel 6.8, where most tips do not apply.

`gamecore advice --root tests/fixtures/advice/cachyos-hints` shows what a tree comes to. The
checks that belong to the user (may they open `/dev/ntsync`, their file limit, Wayland or not)
are passed in by the tests.

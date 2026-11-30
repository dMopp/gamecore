# Free settings

Some values are worth changing while a game runs and have no setting of their own in GameCore
– transparent huge pages, `vm.compaction_proactiveness`, the I/O scheduler of a disk. A profile
can name them directly: files below `/sys` in a table `sysfs`, sysctls in a table `sysctl`,
each with the value it is to have while the game runs.

```toml
[default.sysfs]
"/sys/kernel/mm/transparent_hugepage/enabled" = "madvise"

[default.sysctl]
"vm.compaction_proactiveness" = 0

[[regex]]
name = "wine"
pattern = '\.exe$'
sysctl = { "vm.max_map_count" = 2147483642 }

[games.427520.sysctl]
"vm.compaction_proactiveness" = "keep"   # Factorio: leave it as it is
```

On NixOS the same goes into `services.gamecore.settings`:

```nix
services.gamecore.settings.default = {
  sysfs."/sys/kernel/mm/transparent_hugepage/enabled" = "madvise";
  sysctl."vm.compaction_proactiveness" = 0;
};
```

- **The rules of the built-in settings apply.** Every entry is a field of its own, laid over
  the others key by key: game > regex > general. `"keep"` leaves an inherited value alone for
  that profile. A value goes back to what it was before when the last game that wanted it
  ends, unless someone else changed it meanwhile. GameCore remembers what it changed
  (`/run/gamecore/restore.json`), so a restart of the service, a crash or `kill -9` puts the
  value back as well – also when the configuration no longer names the setting by then.
  A reload writes only what changed.
- **Several games at once:** the game that started first decides a free setting; when it
  ends, the next oldest one does. A game with `"keep"` asks for nothing. The order is kept
  across a restart of the service.
- **Names.** A sysfs file by its absolute path below `/sys`, written plainly (no `.`, `..` or
  `//`). Symbolic links, of which sysfs has many, are followed only while they stay below
  `/sys`; a sysctl only while it stays below `/proc/sys`. A sysctl by its name as `sysctl`
  writes it, with dots; in a part, `/` stands for a dot of the file name
  (`net.ipv4.conf.eth0/100.forwarding` for the interface `eth0.100`). The files of the
  built-in settings are refused – use `x3d_mode`, `power_profile` and `disable_split_lock`.
- **Values** are text or a whole number and are written as given; runs of white space count as
  one space when values are compared. A file that offers a choice and marks the one in use,
  such as `always [madvise] never`, has the marked word as its value and takes only its
  words: any other is passed over with a remark, as a power profile the machine lacks.
- **Not available here:** a file that does not exist, cannot be written at all or is read-only
  for the service, a sysctl that belongs to one of the service's own namespaces (`net.*`,
  `kernel.hostname`, `kernel.domainname`), and a sysctl whose handler in the kernel asks for a
  capability the service does not keep – `CAP_SYS_ADMIN` for `kernel.numa_balancing`,
  `kernel.sched_schedstats`, `kernel.sched_energy_aware`, `kernel.task_delayacct`,
  `kernel.dmesg_restrict`, `kernel.kptr_restrict` and a few more (see
  [What the service is allowed to do](service.md#what-the-service-is-allowed-to-do)). Nothing is
  written then. `gamecore status`, `gamecore hardware` and the window say why before a game
  wants the setting, in words such as *not available here: needs CAP_SYS_ADMIN, which the
  service does not have*. `gamecore check` lists the free settings of a configuration and
  notes those that do not fit the machine. `force_settings` does not apply to free settings:
  GameCore's detection does not judge them, so there is nothing to force.
- **How the capability is found out.** The service tries each sysctl once with a write of no
  bytes: the kernel hands it to the sysctl's handler like any write, the handlers that want a
  capability ask for it before anything else, and the value stays as it is – nothing is read
  and written back, so nothing someone set meanwhile is undone. A handler that acts on every
  write acts once then, as on any write (`vm.compaction_proactiveness` wakes the compaction
  thread when it is not 0). That answers for the kernel that runs and for the sandbox the
  service really has. Sysctls that can only be written
  (`vm.drop_caches`, `vm.compact_memory`) are actions, not settings, and are never tried.
  `gamecore check` and `gamecore hardware` run outside the service and cannot try; they go by
  a list taken from the kernel sources (Linux 7.3: the handlers that call `capable()`, with
  file and line in `src/free.rs`) and by the capabilities the service is packaged with.
- **One file, one setting.** Below `/sys` many paths lead to the same file:
  `/sys/block/sda/queue/scheduler`, `/sys/class/block/sda/queue/scheduler` and the path below
  `/sys/devices/…` are one file. GameCore follows the symbolic links and treats names that
  lead to one file as one setting, by the file's own path: the game that started first has
  its way, whichever name its profile uses, and one value is remembered and put back for the
  file. A profile that names one file twice is a mistake of the configuration on a machine
  where both names lead to it: the daemon does not load it, and `gamecore check` says which
  names they are. `profiles.set` and `profiles.import` refuse such a profile; one in the
  daemon's own file keeps the first name, and the others are taken out with a warning in
  the log.
- **New ones only in the declarative file; elsewhere a choice.** Which files and sysctls there
  are, and which values they can get, only `/etc/gamecore/config.toml` (on NixOS
  `services.gamecore.settings`) decides. A profile made in the window, through the socket
  (`profiles.set`, `profiles.import`) or kept in the daemon's own file may choose for each free
  setting of the declarative file: inherit it, `"keep"`, or one of the values the declarative
  file gives that very setting somewhere – in `[default]`, a regex or a game profile. A setting
  it does not name, or another value, is refused; whoever may change profiles there could
  otherwise have the daemon write any file below `/sys` and `/proc/sys` as root, or any value
  into one. A profile in the daemon's own file that holds something else – written by hand, or
  from before the declarative file changed – has those free settings taken out when it is
  loaded, with a warning in the log. As for every other field, a profile made in the window
  replaces the declarative one of the same name as a whole; the window starts from the
  declarative values. `profiles.export` writes free settings, so an export goes back in where
  the same values are offered.
- **What it is for.** For transparent huge pages (`enabled`, `defrag`),
  `vm.compaction_proactiveness`, `vm.swappiness` and `vm.max_map_count` GameCore says in one
  sentence what the setting does, with its source; every sysctl links to its section of the
  kernel documentation on docs.kernel.org. A top-level table `[descriptions]` adds words of
  your own, which the window shows first:

  ```toml
  [descriptions]
  "vm.compaction_proactiveness" = "Off while playing, so that background compaction does not stall a game."

  [default.sysctl]
  "vm.compaction_proactiveness" = 0
  ```
- **No safety net.** GameCore does not know what a free setting does. Try a value by hand
  first (`echo madvise | sudo tee /sys/kernel/mm/transparent_hugepage/enabled`); a wrong one
  stays in effect until the last game that wants it ends.

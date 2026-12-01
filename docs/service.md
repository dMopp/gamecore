# The service

GameCore runs as the system service `gamecore.service`: on NixOS from the module, elsewhere
from the unit [`data/gamecore.service`](../data/gamecore.service), which the packages install
and which a test keeps equal to the module. This page says how the service behaves, what it
is allowed to do and who may ask it for what.

## systemd

GameCore is a `Type=notify` service. It tells systemd

- that it is **ready** (`READY=1`) once the configuration is loaded, the games of a previous run
  are taken over and the first scan has brought the settings to what the running games ask for.
  `systemctl start gamecore` returns at that point, not earlier;
- that it is **reloading** (`RELOADING=1`, then `READY=1` again) while it loads a new
  configuration and applies it, so `systemctl status` shows the reload;
- that it is **stopping** (`STOPPING=1`) before it puts the settings back;
- that it is **alive** (`WATCHDOG=1`), twice within the interval `WatchdogSec=` sets. A daemon
  that hangs is killed after that interval and started again (`Restart=on-failure`); the new one
  restores the settings from `restore.json` and takes the running games over, without their
  start commands. The messages come from the loop that waits for the next scan, so they do not
  depend on `poll_interval`. The interval is two minutes because one scan may legitimately wait
  that long for the bus when power-profiles-daemon does not answer.

It speaks the protocol itself (a datagram to the socket in `$NOTIFY_SOCKET`, path or abstract)
and needs no library for it. Started by hand or under another service manager the variable is
missing, and nothing is sent.

The unit uses `Type=notify` with `ExecReload=kill -HUP $MAINPID`. `Type=notify-reload` would let
systemd send the signal itself and wait until the reload is done, but only exists since
systemd 253; the daemon sends what that type expects (`MONOTONIC_USEC=` included), so a unit for
a recent systemd may use it and drop `ExecReload=`.

The unit sets `KillMode=mixed`: when the service is stopped, `SIGTERM` goes to the daemon
alone and not to every process of the unit. The daemon puts the settings back on its way out
and starts `busctl` for the power profile and the sched_ext scheduler; with the default
(`control-group`) that child can be hit by the same `SIGTERM`, and the setting then stays where
the game had it.

The unit does **not** order itself after `power-profiles-daemon.service`: that unit is ordered
after `multi-user.target`, which GameCore is part of, so the two orders together would be a
cycle. GameCore does not need it early either. Whether the power profile goes through
power-profiles-daemon or the CPU governor is decided when a game starts to want it and holds
until none does; without a game the question is not asked, so idling costs no bus call.

## Reloading the configuration

`SIGHUP` (`systemctl reload gamecore`) reloads the configuration. A game that is running at
that moment simply continues under its new profile: only the settings that differ are written, and no start or stop command
runs again. A program the new configuration no longer counts as a game (taken off the list or
`ignore = true`) is left alone from then on, without its stop command. A running program that
only the new configuration counts as a game is treated as newly started: its start command
runs. If the new configuration changes the start or stop command of a game that is running,
the new start command is not made up for; when the game ends, the stop command in force then
runs.

## Restarting or stopping the service while a game runs

On `SIGTERM` all settings are restored; should the daemon ever die without doing so,
`gamecore restore-leftovers` puts them back from `/run/gamecore/restore.json` right after
(`ExecStopPost=`, which systemd runs after every end of the service, a failed one included),
and what it cannot put back the next start does (the settings of the games' threads from
`threads.json`, the CPU weight of their units from `weights.json`, both next to it).

The game keeps running, so nothing happens to it: when the daemon exits, the settings go back and
no stop command runs. The daemon that starts next finds the games it was looking after in
`/run/gamecore/games.json`, takes them over without running their start command again and
applies their profiles – from the configuration it was started with, so a restart with a changed
configuration behaves like a reload. A game that ended while no daemon was running gets its stop
command then, once the grace period has passed; a process is recognised again by its pid and
start time, so another program that was given the same pid meanwhile is not mistaken for the
game. A game that ended and was started again while no daemon was running counts as two runs:
the stop command of the first runs, with the session saved for it, and then the start command
of the second. `games.json` holds the session variables of the game (display, D-Bus address and
the like) and is readable by root only.

Stopping the service and starting it later is the same thing with a longer pause: the game is
taken over without its start command, however long the daemon was away. For that the runtime
directory has to stay when the service stops (`RuntimeDirectoryPreserve=yes`, set by the NixOS
module). After a clean stop only `games.json` is left in it, and only while a game was running;
the status and the remembered values are gone, so nothing in there claims a daemon is at work.
A reboot empties `/run`, so nothing is carried over from one boot to the next. That is also the
limit of the pairing: the stop command owed to a game that ended while the service was stopped
runs when the service starts again, however much later that is, and never if the machine was
rebooted in between.

## Where start and stop commands run

As a system service GameCore hands each command to systemd (`systemd-run`), which runs it as
a transient unit of its own under the user who plays, with the session variables of the game. The command is therefore not part of `gamecore.service`: a long-running
command survives a restart of the daemon, and its output is in the journal under
"GameCore start command: …". The command text reaches the shell exactly as configured; on the
way it is the variable `GAMECORE_COMMAND` of that unit, so systemd does not touch `$VAR` or `$$`
in it. Without systemd, or when the daemon does not run as root, the
command is a plain child process of the daemon instead.

The command's `PATH` is the one of the game, that is the one of the player's session. Only
when the game has none it is `/usr/local/bin:/usr/bin:/bin`, with `/run/current-system/sw/bin`
in front on a machine that has that directory (NixOS).

## Logging

Three levels, all to the journal:

| Level | What | Example |
|---|---|---|
| info | what the daemon did | `game started: …`, `x3d_mode: frequency -> cache` |
| warning | what it could not do, with the reason | `power_profile: cannot set 'performance': power-profiles-daemon: … Access denied` |
| debug | why it did something; off unless asked for | `a game wants this setting: power-profiles-daemon is not there, using the CPU governor` |

Debug is switched on with `gamecore run --verbose` (NixOS: `services.gamecore.verbose = true`).
Normal operation logs a handful of lines per game and nothing while idle; a warning that would
repeat with every scan is logged once. `journalctl -u gamecore -p warning` shows only the
warnings: every line of a message carries its level.

The daemon logs each start, end and changed setting, e.g.

```
game started: Transport Fever 3 (Steam 3493540) (pid 76545): x3d_mode=cache, split-lock mitigation off (no effect here, not written), performance profile; profile: [default]
x3d_mode: frequency -> cache
power_profile: balanced -> performance
game ended: Transport Fever 3 (Steam 3493540)
x3d_mode: cache -> frequency (restored)
```

## What the service is allowed to do

The daemon runs as root, because it reads the environment of the players' game processes and
Steam's app manifest and app info cache in their homes and writes root-owned files in `/sys` and `/proc/sys`.
Everything else root could do is taken away. `systemd-analyze security gamecore` rates the unit
1.8 (OK) – 1.6 before the three calls of `@resources` for priorities and cores, which it
weighs 0.2; with only `NoNewPrivileges=` and `ProtectSystem=full` it was 9.1 (UNSAFE). What is
left of the rating is the list under "not set" below.

| Option | Value | Why |
|---|---|---|
| `CapabilityBoundingSet=` | `CAP_DAC_READ_SEARCH CAP_SYS_PTRACE CAP_SYS_NICE` | reading files regardless of owner (manifest and app info cache in a `0700` home, `/proc/<pid>/environ` is `0400`), reading another user's process environment, and setting the priorities and cores of another user's threads (see below). Writing the files and sysctls of the built-in settings needs none: they belong to root and their kernel handlers check no capability (a few sysctls a free setting might name do, see below) |
| `NoNewPrivileges=` | `true` | nothing the daemon starts gains privileges |
| `ProtectSystem=` | `strict` | everything read-only except `/run/gamecore` (`RuntimeDirectory=`), `/var/lib/gamecore` (`StateDirectory=`, the daemon's own profiles), `/sys`, `/proc`, `/dev` |
| `ProtectHome=` | `read-only` | the manifest and the app info cache are only read |
| `PrivateTmp=`, `PrivateDevices=` | `true` | the daemon uses neither `/tmp` nor a device besides `/dev/null` |
| `ProtectControlGroups=`, `ProtectKernelModules=`, `ProtectKernelLogs=`, `ProtectClock=`, `ProtectHostname=` | `true` | none of it is the daemon's business |
| `PrivateNetwork=`, `IPAddressDeny=any`, `RestrictAddressFamilies=AF_UNIX` | | no network. Unix sockets remain: the system bus (`busctl`, for power-profiles-daemon and scx_loader), systemd (`systemd-run`, readiness), user lookups, and the daemon's own socket in `/run/gamecore` |
| `SystemCallFilter=` | `@system-service` without `@privileged @resources @debug process_vm_readv process_vm_writev`, then `setpriority ioprio_set sched_setaffinity` | an ordinary service's calls, minus privileged ones, minus resource control except the three calls for a game's priorities and cores, minus attaching to other processes (see below). A refused call fails with `EPERM` (`SystemCallErrorNumber=`) |
| `SystemCallArchitectures=` | `native` | |
| `RestrictNamespaces=`, `RestrictRealtime=`, `RestrictSUIDSGID=`, `LockPersonality=`, `MemoryDenyWriteExecute=` | `true` | none of it is used |
| `KeyringMode=` | `private` | no access to root's session keyring |

**The sched_ext scheduler needs nothing beyond this.** GameCore does not load a scheduler:
scx_loader does, in its own service, with the rights that takes (BPF, `perf_event_open`). GameCore
only asks it on the system bus, through `busctl` like power-profiles-daemon, over the Unix
socket the list above already allows. scx_loader asks polkit whether the caller may manage
schedulers (action `org.scx.loader.manage-schedulers`), and polkit lets root through. So the
unit gets no `CAP_BPF`, `CAP_PERFMON` or `CAP_SYS_ADMIN` and no `bpf()` call for it; the
system test `sched-ext` switches real schedulers from the hardened unit.

**Priorities and cores need `CAP_SYS_NICE` and three calls of `@resources`** – the one loosening of the unit for a setting,
decided by the project owner on 2026-11-30 ([Priorities and pinning to cores](priorities.md)). The game's threads belong to the player, not to root, and the kernel lets another user change them only with
`CAP_SYS_NICE`: `setpriority` (`set_one_prio_perm` in `kernel/sys.c`), `ioprio_set`
(`set_task_ioprio` in `block/blk-ioc.c`; the realtime class needs it in any case,
`ioprio_check_cap` in `block/ioprio.c`) and `sched_setaffinity` (`kernel/sched/syscalls.c`).
A negative nice value needs it as well (`can_nice`). The three calls are in the group
`@resources`, which the filter takes away; they are given back one by one, so the rest of the
group stays refused: `sched_setscheduler`, `sched_setattr` and `sched_setparam` (scheduling
policy – `RestrictRealtime=` keeps the realtime ones out besides), `setrlimit`,
`set_mempolicy`, `mbind`, `migrate_pages`, `move_pages` and `nice` (the daemon's own priority).
Reading the values (`getpriority`, `ioprio_get`, `sched_getaffinity`) was allowed already.
What the capability adds for a daemon that has been taken over is little next to what it
could do already (see below): it can slow down or speed up other processes, not read or
change them. Not taken: `CAP_DAC_OVERRIDE`, which writing a game's autogroup
(`/proc/<pid>/autogroup`, owned by the player and writable only by them) would need – see [Priorities](priorities.md#what-fits-your-machine) for when that
matters. `ProtectControlGroups=` keeps
`/sys/fs/cgroup` read-only, so GameCore does not change the CPU weight of a game's cgroup
either.

The CPU weight of a game's unit (`cpu_weight`) needs nothing more: systemd sets it, asked
over its private socket ([Priorities](priorities.md#what-the-service-needs-for-it)).

**Free settings need nothing more** ([Free settings](free-settings.md)). `ProtectSystem=strict`
makes the file system read-only except for the API file systems `/proc`, `/sys` and `/dev`, so
the daemon can write below `/sys` and `/proc/sys` without `ReadWritePaths=`; the system test
writes a sysfs file and a sysctl under exactly this unit. Three options keep some free settings
from working, deliberately:

- `ProtectControlGroups=` makes `/sys/fs/cgroup` read-only: a file there is not available.
- `PrivateNetwork=` and `ProtectHostname=` give the daemon a network and a host name namespace
  of its own. A `net.*` sysctl, `kernel.hostname` or `kernel.domainname` written there would
  change the service's copy, not the system's; GameCore sees that its namespace differs from
  that of process 1 and does not write them.
- The capabilities: a sysctl whose kernel handler asks for `CAP_SYS_ADMIN`
  (`kernel.numa_balancing`, `kernel.sched_schedstats`, `kernel.kptr_restrict`,
  `kernel.dmesg_restrict`, …) or another capability the unit does not keep would fail with
  "Operation not permitted". The service tries each sysctl with a write of no bytes, which
  changes nothing, and marks such a setting *not available here: needs CAP_SYS_ADMIN, which
  the service does not have* in `gamecore status`, `gamecore hardware` and the window before
  a game wants it. Opening the unit for them would give every free setting – and every bug –
  more than it needs: `CAP_SYS_ADMIN` is nearly root without a sandbox.

Choosing free settings in the window does not widen this either: the daemon writes only files
and values the declarative file names, whoever asks. A member of the write group can switch
between those values or leave a setting alone, as root decided they may; a new file or a new
value takes an edit of `/etc/gamecore/config.toml`.

Deliberately **not** set:

| Option | Why not |
|---|---|
| `User=`, `DynamicUser=`, `PrivateUsers=` | the daemon must be the real root: the files it writes in `/sys` and `/proc/sys` belong to root, and it reads other users' files and processes |
| `ProtectKernelTunables=` | makes `/proc/sys` and `/sys` read-only – exactly what the daemon is there to write |
| `ProtectProc=`, `ProcSubset=` | it must see every user's processes, and `/proc/sys` |
| `ProtectHome=yes` / `tmpfs` | would hide the manifest and the app info cache; `read-only` is as far as it goes |
| `CAP_SETUID`, `CAP_SETGID` | changing to the player is systemd's job (`systemd-run --uid=`). The fallback that starts a command directly only applies when `systemd-run` cannot be started; then the change of user fails and the command does not run – never as root |
| `UMask=0077` | `status.json` is meant to be readable by everyone (`gamecore status`); the one private file, `games.json`, is created `0600` explicitly |
| `RootDirectory=`, `RootImage=` | the daemon works on the host's `/proc`, `/sys`, homes and bus |
| `RemoveIPC=` | only applies to services with a user of their own |

**What this is and is not.** The restrictions keep a bug in the daemon from damaging the
system: it cannot write outside `/run/gamecore`, `/var/lib/gamecore`, `/sys` and `/proc`, cannot reach the network,
cannot change user or load a module. They are not a wall against a daemon that has been taken
over, for two reasons that follow from its job. It hands commands to systemd, which runs them as
the user the daemon names – and systemd trusts root on that socket. And `CAP_SYS_PTRACE`, needed
for one thing only (the session variables in `/proc/<pid>/environ`), also permits writing to a
root process through `/proc/<pid>/mem`; the system call filter takes away `ptrace()` and its
relatives, but that file is an ordinary file. Start and stop commands are trusted
configuration for the same reason: whoever may edit `/etc/gamecore/config.toml` may run
commands as any player – and so may root and every member of the write group (`wheel`, or
what `write_group` names) through the socket, which
is why changing profiles there is limited to them. The socket itself is open to everyone
(mode `0666`); the daemon checks per request who is asking, from the credentials the kernel
recorded when the client connected (`SO_PEERCRED`, `SO_PEERGROUPS`).

## Who may do what

- **The daemon** runs as root, because it writes root-owned files in `/sys` and `/proc/sys` and
  reads other users' processes. Everything else root could do is taken away by the unit; what
  that is and is not: [What the service is allowed to do](#what-the-service-is-allowed-to-do).
  It has no network access.
- **Every local user** may read through the socket: status, hardware, the profiles and where
  each comes from. Of the running programs a user who may not change anything sees their own.
- **root and members of the group `wheel`** may change profiles through the socket – which is
  what the window does. That is a privilege, because a profile carries commands. The group
  is `wheel` unless `write_group` in `/etc/gamecore/config.toml` names another one; the Debian
  package sets `sudo`.
- **Whoever may edit `/etc/gamecore/config.toml`** decides everything, as with any
  configuration file of a system service – free settings included, which have the daemon
  write files below `/sys` and `/proc/sys`. They exist in that file only.
- **A measurement** ([`gamecore measure`](measuring.md)) needs the same right: it switches
  settings of a running game through the socket, for as long as its connection stays open,
  and only to values a profile could have (free settings: values the declarative file gives
  them).
- **Start and stop commands** run as the user who plays the game, never as root. Whoever may
  write a profile can therefore have a command run as any user who plays.

Found a way around any of this? Please report it privately: [SECURITY.md](../SECURITY.md).

## The socket

The daemon listens on `/run/gamecore/gamecore.sock` (JSON-RPC 2.0, one message per line);
[`docs/protocol.md`](protocol.md) describes every method. **Everyone may read** – status,
hardware, profiles of both files and where each comes from, the effective profile of a game,
the running processes, a pattern tried against them, events. **Changing profiles is for root
and members of the group `wheel`** – or of the group the configuration names instead
(`write_group = "sudo"`, as the Debian package sets it) –, because a profile carries start and
stop commands that run as whoever plays; the kernel tells the daemon who is asking. Someone
who may not change anything also sees only their own processes in the process list.
`gamecore call` asks it by hand ([Commands](commands.md#gamecore-call)).

No slow, silent or hostile client can hold up the daemon: it serves the socket between two
scans without ever waiting for a client, and line length, time per line, connections (64 in
total, 16 per user), unread answers and the time spent on requests are all limited.

# Quiet while playing

Two settings that keep the rest of the machine out of the game's way: systemd units paused
while it runs, and no screen blanking. The keys of the socket are in the
[socket protocol](protocol.md), the detection and its sources in
[Hardware](hardware.md#idle-inhibitor).

## A quieter background

A file system scrub, a package build or a file indexer that runs during a game takes processor
time and disk bandwidth from it. A profile can name systemd units to pause while the game
runs, in a table `units`, each with the state it is to be in meanwhile.

> **How to set it up**
>
> 1. **Find the units.** `systemctl list-timers` lists the jobs that start by themselves; the
>    column `ACTIVATES` names the service each timer starts – that is the unit to name.
>    `systemctl list-units --type=service --state=running` shows what runs right now. Typical
>    candidates: `btrfs-scrub@-.service` (the scrub of `/`; another mount point has its own,
>    such as `btrfs-scrub@mnt-backup.service`), `fstrim.service`, and on NixOS
>    `nix-gc.service`, `nix-optimise.service` and `nix-daemon.service` (package builds). Only
>    units of the system manager count, not those of `systemctl --user`.
> 2. **Choose frozen or stopped.** `systemctl show -p Type --value UNIT` tells you: `oneshot`
>    (on the development machine `nix-gc` and `fstrim`) can only be `"stopped"` – systemd does
>    not freeze such a job while it runs, and it starts over afterwards. Anything else
>    (`btrfs-scrub@-`, `nix-optimise`, `nix-daemon` are `simple`) can be `"frozen"` and goes
>    on where it stopped.
> 3. **Name them in the configuration.** In the general profile (`[default]`) for every game,
>    or in one game's profile (`[games."KEY"]`) for that game only.
>
>    Where to write it depends on how GameCore was installed:
>
>    - **Packages (Arch, Fedora, Debian) and built from source:** edit `/etc/gamecore/config.toml`
>      as root, for example `sudo nano /etc/gamecore/config.toml`. The packages keep the file
>      across updates.
>    - **NixOS:** in the configuration of the system, for example
>      `services.gamecore.settings.default.units."btrfs-scrub@-.service" = "frozen";`
>      – the module writes `/etc/gamecore/config.toml` from it.
>
>    The entry in `/etc/gamecore/config.toml`:
>
>    ```toml
>    [default.units]
>    "btrfs-scrub@-.service" = "frozen"
>    "fstrim.service" = "stopped"
>    ```
>
>    The window cannot add a unit; it only chooses among the states named here (see
>    [Where each setting is set](settings.md)).
> 4. **Reload.** With a package or from source: `sudo gamecore check` (it notes a unit that
>    does not exist or cannot be frozen), then `sudo systemctl reload gamecore`. On NixOS
>    `sudo nixos-rebuild switch` checks the file and reloads the daemon.
> 5. **Check it in the window.** On the *Profiles* page the profile shows each unit with its
>    state in the group *Quiet while playing*. In the editor of every profile each unit named
>    in the file has a row there, with the choices *Inherit* (in the general profile *Built-in
>    default*: not paused), *Leave alone*, and the states the file gives that unit somewhere –
>    so a game profile can, say, turn a pause of the general profile off. While a game runs, the *Overview* and `gamecore status`
>    show *Pausing systemd units* with what is paused. `gamecore hardware` says in the line
>    `units` whether systemd can freeze units on this machine at all.

The two states:

- `"frozen"` – its processes stop where they are and go on from there afterwards (systemd's
  freezer, `systemctl freeze` and `thaw`);
- `"stopped"` – the unit is stopped, and started again afterwards.

```toml
[default.units]
"btrfs-scrub@-.service" = "frozen"     # the scrub of /, as btrfs-progs names it
"nix-gc.service" = "stopped"           # a oneshot job: it can only be stopped

[games."cyberpunk2077.exe".units]
"nix-daemon.service" = "frozen"        # package builds on NixOS; nix commands wait meanwhile
```

On NixOS: `services.gamecore.settings.default.units."btrfs-scrub@-.service" = "frozen";`.

- **Only what ran is continued.** A unit that does not run when a game wants it paused is left
  alone, and nothing starts it afterwards. One that starts while the game runs – its timer
  fires – is paused at the next scan and continued after the game. One that someone stops or
  starts by hand while it is paused is left as it is then.
- **Several games:** a unit stays paused until the last game that wants it has ended; while
  several want it, the state the game that started first asks for applies, as for every free
  setting. GameCore remembers what it paused in `/run/gamecore/restore.json`, so a restart
  of the service, a crash or `kill -9` continue the units, and the daemon that starts next
  pauses them again for the games it takes over. A reboot ends the pause by itself: the units
  then start as the system starts them, a stopped timer job with its next run.
- **Frozen or stopped.** Freezing needs the unified cgroup hierarchy (cgroup v2, the default
  of every current distribution) and systemd 246 or later, and works for a unit that is
  active: a oneshot service (`Type=oneshot`, as for `nix-gc`, `fstrim` and many timer jobs)
  is "activating" for as long as it runs, and systemd refuses to freeze it – use `"stopped"`
  for those; such a job then runs again from its start. A frozen process keeps its memory
  and its open files, and a frozen `nix-daemon.service` makes every `nix` command wait until
  the game ends.
- **Names.** The full name of a unit of the system manager, as `systemctl` shows it: a
  service, a scope or a slice (for a timer, the service it starts). Units of a user's own
  manager (`systemctl --user`, where desktop indexers such as Baloo or LocalSearch run) are
  not reached. Never paused, because GameCore, the games or what both need run in them:
  `gamecore.service`, `-.slice`, `system.slice`, `init.scope`, `user.slice`, `user-*.slice`,
  `user@*.service`, `session-*.scope`, `systemd-*`, the system bus, polkit and the display
  manager – and, checked when it is paused, any unit whose control group holds GameCore or
  the users' sessions.
- **The rules of the free settings apply** ([Free settings](free-settings.md)): units are
  named in the declarative file only; the window, the socket and the daemon's own file choose
  among the states it gives a unit, or `"keep"`. Whoever may change profiles there could
  otherwise stop any service as root.
- **Not available here:** a unit that does not exist, or a freeze that cannot be had (cgroup
  v1, a running oneshot service). Nothing is done then; `gamecore status` and the window say
  why, `gamecore check` notes it, and `gamecore hardware` says whether systemd can freeze
  units on this machine at all.

## No screen blanking while playing

A game played with a gamepad sends no keyboard or mouse input, and the screen may blank or
lock in the middle of it. With `inhibit_idle = true` GameCore holds an inhibitor lock of
logind of the type `idle` while the game runs (`systemd-inhibit --list` shows it as
`GameCore`), as long as one game that wants it runs. It is off unless a profile asks for it.

```nix
services.gamecore.settings.games."rocketleague.exe".inhibit_idle = true;
```

logind itself blanks and locks nothing: the idle service of the session does, and only one
that asks logind honours the lock. GameCore looks at what runs in the sessions when a game
starts to want it:

| Idle service | Honours the lock | Source |
|---|---|---|
| systemd-logind's own `IdleAction=` | yes | [logind.conf(5)](https://www.freedesktop.org/software/systemd/man/latest/logind.conf.html) |
| hypridle | yes, unless `ignore_systemd_inhibit = true` | [Hyprland wiki](https://wiki.hypr.land/Hypr-Ecosystem/hypridle/) |
| KDE Plasma (PowerDevil) | yes, since Plasma 5.21 | [powerdevil merge request 30](https://invent.kde.org/plasma/powerdevil/-/merge_requests/30) |
| Noctalia | yes: its log says "logind idle inhibit monitor active" | Noctalia 5.6.0 |
| swayidle | no: it knows logind only for sleep, lock and the idle hint | [swayidle(1)](https://man.archlinux.org/man/swayidle.1.en) |
| GNOME | no: it honours its own inhibitors | [Red Hat bug 1077579](https://bugzilla.redhat.com/show_bug.cgi?id=1077579) |

Where only services run that ignore the lock, it is not taken: the setting is "no effect
here", with the service and what to do, in `gamecore status`, the window and the log;
`gamecore hardware` shows what it finds right now. Where none GameCore knows runs, the lock is
taken. `force_settings = ["inhibit_idle"]` takes it in any case. Where it has no effect:
swayidle has no setting for it, but an idle service that honours the lock, such as hypridle,
does; GNOME honours only inhibitors of its own session manager (`gnome-session-inhibit`),
which a program in the player's session has to hold – GameCore, a system service, does not.

The lock is held by `systemd-inhibit`, which the daemon starts and ends; it goes with the
daemon however that ends, and the daemon that starts next takes it again for the games it
takes over.

## What guarantees the units run again

Every pause is written to `/run/gamecore/restore.json` before the unit is frozen or stopped,
and taken out once it runs again. Three things put it back:

- **The daemon**, when the last game that wanted the unit ends, and whenever it is stopped:
  `systemctl stop` or `restart`, a package update, shutting the machine down.
- **`gamecore restore-leftovers`**, which systemd runs after every end of the daemon
  (`ExecStopPost=`), a failed one included: after a crash, `kill -9`, `systemctl kill`, the
  watchdog, a daemon that cannot start again because its configuration no longer loads, and
  after systemd's start limit has given up on it. It needs neither the configuration nor a
  running daemon. After a clean stop it finds nothing left to do.
- **The next daemon**, where neither got through – systemd did not answer at that moment: what
  could not be put back stays in the file and is tried again.

After a crash the service is started again two seconds later (`RestartSec=`); in between the
units run, and the new daemon pauses them again for the games it takes over – a stopped job
starts and is stopped once more. A reboot or a power cut ends every pause anyway: nothing is
frozen after it, the units start as the system starts them, and `/run` is empty.

One case is left: when the daemon dies and `gamecore` itself cannot be run any more – the
program was removed, or replaced by one that does not start. On Arch, where removing the
package does not stop the service, that is a daemon that dies after the package was removed.
Then the units stay paused until the next reboot; `restore.json` names them, and `systemctl
thaw NAME` or `systemctl start NAME` continues one by hand. The system test `quiet` covers
every other case named here.

## What the service needs for it

Pausing units and the idle inhibitor need no right beyond those in
[What the service is allowed to do](service.md#what-the-service-is-allowed-to-do). GameCore freezes,
stops and starts units with `systemctl`, which as root talks to systemd's private socket
(`/run/systemd/private`): only root can open it, and systemd takes a call there from root
without asking polkit. Connecting to a Unix socket works on the read-only file system
`ProtectSystem=strict` leaves, and `RestrictAddressFamilies=AF_UNIX` allows it; freezing is
done by systemd in its own cgroup tree, so `ProtectControlGroups=` does not get in the way.
The idle inhibitor is taken by `systemd-inhibit` from logind over the system bus, which logind
grants root. So the unit gets no further capability, system call or writable path for either;
the system test `quiet` freezes, stops and starts units and takes the inhibitor from the
hardened unit, and `gamecore restore-leftovers` thaws and starts them under the same unit
after the daemon is gone. That the daemon can now stop services adds nothing to what root decides in
`/etc/gamecore/config.toml`: units are named there only, and everyone else can only choose
among them.

## What was tried

**Virtual machine only** (system test `quiet`): units frozen, stopped, started during the
game, two games, restart and `kill -9` of the service, `systemctl kill` with the service left
stopped, a crash loop up to systemd's start limit, a configuration that no longer loads, a
oneshot service systemd will not freeze, the inhibitor held and released, and "no effect"
beside a stand-in swayidle.

**Real hardware, briefly:** on the development machine `inhibit_idle` for a sham game – the
desktop's idle service reported the inhibitor taken when the game started and released when
it ended. `units` have not run on real hardware yet.

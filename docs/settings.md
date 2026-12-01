# Where each setting is set

Every setting of GameCore can be written in `/etc/gamecore/config.toml`, the declarative file:
with a package (Arch, Fedora, Debian) or built from source, edit it as root – the packages keep
it across updates – then `sudo gamecore check` and `sudo systemctl reload gamecore`. On NixOS
the module writes it from `services.gamecore.settings`, and `nixos-rebuild switch` reloads the
daemon. Most of them can also be changed in the window. A few can't,
or only in some kinds of profile. This page says which, and why.

## One profile, three names

The window, the file and the NixOS module name the same three kinds of profile differently:

| In the window | In `/etc/gamecore/config.toml` | On NixOS (`services.gamecore.settings.…`) | Applies to |
|---|---|---|---|
| **General profile** | `[default]`, with its sub-tables `[default.units]`, `[default.sysfs]`, `[default.sysctl]` | `default` | every recognised game |
| **Regex profile** (one of the *Regex profiles*) | a `[[regex]]` table with `name = "NAME"` | an entry of the list `regex`, `{ name = "NAME"; … }` | every program its `pattern` matches |
| **Game profile** (one of the *Game profiles*) | `[games."KEY"]` – KEY is a Steam AppId or a program name | `games."KEY"` | one game |

The window always says *General profile*; the documentation writes "general profile
(`[default]`)" and so on, so that a key or a
section can be looked up in either. Which profile wins where several apply – game over regex
over general, setting by setting – is in [Configuration](configuration.md#three-kinds-of-profile-one-rule).

A profile made or changed in the window is not written into `/etc/gamecore/config.toml`: the
daemon keeps it in a file of its own, `/var/lib/gamecore/profiles.toml`, and it replaces the
profile of the same name from the declarative file as a whole
([Profiles made while the daemon runs](configuration.md#profiles-made-while-the-daemon-runs)).
"Declarative" in the window means: from `/etc/gamecore/config.toml`, read-only there.

## The settings

"Window" is what the profile editor offers – opened from the *Profiles* page; a profile from
the declarative file is not edited there but overridden – with the row named as in the second
column. "Choice" means the window offers only what the
declarative file (`/etc/gamecore/config.toml`, on NixOS `services.gamecore.settings`) gives
that setting – per unit, file or sysctl a row with *Inherit* (in the general profile *Built-in
default*), *Leave alone* and those values; new names and values are added in the file.

| Key in the file | Row in the window | Window | General | Regex | Game | Why limited |
|---|---|---|---|---|---|---|
| `x3d_mode` | X3D mode | yes | yes | yes | yes | – |
| `disable_split_lock` | Split-lock mitigation | yes | yes | yes | yes | – |
| `power_profile` | Power profile | yes | yes | yes | yes | – |
| `scx_scheduler`, `scx_mode` | sched_ext scheduler, Scheduler mode | yes | yes | yes | yes | – |
| `inhibit_idle` | Screen blanking | yes | yes | yes | yes | – |
| `nice` | CPU priority (nice) | yes | yes | yes | yes | – |
| `io_priority` | I/O priority | yes | yes | yes | yes | – |
| `cpu_weight` | CPU weight of its unit | yes | yes | yes | yes | – |
| `pin_cores` | Pin to cores | yes, in a game profile | **no** | **no** | yes | A hard limit to a few cores can slow down a game that keeps more threads busy than those cores have, so it is set for one game at a time, after a measurement – never for every game at once. In the general and in a regex profile the window shows the row greyed out. [Pinning to cores](priorities.md#pinning-to-cores) |
| `units` | in the group *Quiet while playing*, one row per unit | choice | yes | yes | yes | Units are named in the declarative file only: otherwise everyone who may change profiles could have GameCore stop any service as root. The window chooses among the states the file gives a unit, or *Leave alone*. [Pausing systemd units](quiet.md#a-quieter-background) |
| `sysfs`, `sysctl` | in the group *Free settings*, one row per file or sysctl | choice | yes | yes | yes | Files and values are named in the declarative file only: otherwise everyone who may change profiles could have GameCore write any kernel value as root. The window chooses among the values the file gives them, or *Leave alone*. [Free settings](free-settings.md) |
| `start`, `stop` | Start command, Stop command | yes | yes | yes | yes | A command runs as whoever plays; that is why changing profiles is for root and the write group only ([Who may do what](service.md#who-may-do-what)) |
| `ignore` | *Not a game*; in a regex profile *Matching programs are not games* | yes | – | yes | yes | – |
| `name`, `pattern`, `target`, `priority` | the regex editor | yes | – | yes | – | – |
| `poll_interval`, `grace`, `min_uid`, `detect_steam`, `steam_non_games`, `force_settings`, `write_group`, `descriptions`, `version` | – | **no** | – | – | – | Top-level keys, not part of a profile: they are about the machine and the service. `write_group` decides who may change profiles, so nobody who may change profiles may change it. [Top-level settings](configuration.md#top-level-settings) |

On NixOS the key is the same below the profile: `services.gamecore.settings.default.x3d_mode`,
`services.gamecore.settings.games."wow.exe".pin_cores`,
`services.gamecore.settings.default.units."nix-gc.service"`, and the top-level keys directly
below `settings`, such as `services.gamecore.settings.force_settings`.

A row that says the machine lacks something – no X3D processor, no power-profiles-daemon – is
about the hardware, not about where the setting may be set ([Hardware](hardware.md)).

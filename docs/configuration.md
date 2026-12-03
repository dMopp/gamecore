# Configuration

`/etc/gamecore/config.toml`; [`config.example.toml`](../config.example.toml) shows every key
with its default. An empty file is a valid configuration. On NixOS the module writes the file
from `services.gamecore.settings` and checks it while the system is built
([Installation](installation.md#nixos)). After editing it by hand: `gamecore check`, then
`sudo systemctl reload gamecore`
([Reloading the configuration](service.md#reloading-the-configuration)).

```toml
version = 1               # format of this file; optional, 1 if missing

[default]                 # general profile: for every recognised game
x3d_mode = "cache"
disable_split_lock = true
power_profile = "performance"

[[regex]]                 # regex profile: for every program the pattern matches
name = "blizzard"
pattern = '^(wow|heroesofthestorm_x64|diablo iv)\.exe$'
x3d_mode = "frequency"

[games.427520]            # game profile: Steam AppId
name = "Factorio"
x3d_mode = "frequency"

[games."wow.exe"]         # game profile: program name
name = "World of Warcraft"
power_profile = "balanced"
```

## Three kinds of profile, one rule

The window calls them *General profile*, *Regex profiles* and *Game profiles*; in this file
they are `[default]`, `[[regex]]` tables and `[games."KEY"]` tables, on NixOS
`services.gamecore.settings.default`, `.regex` and `.games` ([One profile, three
names](settings.md#one-profile-three-names); which setting can be set where:
[Where each setting is set](settings.md)).

A game profile beats a regex profile, and a regex profile beats the general profile:
**game > regex > general**. The profiles are laid over each other field by field in that
order, and a profile only overrides the settings it sets itself. Whatever no profile sets keeps
GameCore's built-in value (cache mode, split-lock mitigation off, performance profile, the
sched_ext scheduler left alone, no free settings, no commands).

In the example, `wow.exe` gets `power_profile = "balanced"` from its game profile,
`x3d_mode = "frequency"` from the regex profile and `disable_split_lock = true` from
`[default]`.

With several games at once the settings are combined: the cache mode wins over the frequency
mode, a switch is on as soon as one game wants it, and of the power profiles the strongest
wins (`performance` over `balanced` over `power-saver`; a game with `"keep"` asks for nothing).
The sched_ext scheduler is the one of the game that started first
([The sched_ext scheduler](sched-ext.md)), and so is a free setting
([Free settings](free-settings.md)).
Everything returns to its previous value when the last game that wanted it has ended.

`performance = true` and `performance = false` are the older spelling of
`power_profile = "performance"` and `power_profile = "keep"`. Existing files keep working;
GameCore itself only writes `power_profile`. A profile with both keys is an error.

## Top-level settings

These keys stand before the first table and exist in this file only:

| Key | Meaning | Default |
|---|---|---|
| `version` | Format of the file; see [Errors and versions](#errors-and-versions) | `1` |
| `poll_interval` | Seconds between two looks at the running processes (more than 0, at most 3600); see [When a start and an end are noticed](games.md#when-a-start-and-an-end-are-noticed) | `3` |
| `grace` | Seconds a game may be gone before it counts as ended (0 to 3600); the end itself is noticed at once | `5` |
| `min_uid` | Only processes of users with this uid or above are looked at | `1000` |
| `detect_steam` | Every game Steam starts counts, whether a profile names it or not | `true` |
| `steam_non_games` | An app Steam itself calls an application or a tool (Wallpaper Engine, SteamVR) is no game, unless a game profile names its AppId; see [Steam apps that are no games](games.md#steam-apps-that-are-no-games) | `true` |
| `force_settings` | Settings written although the detection sees no effect; see [Forcing a setting](hardware.md#forcing-a-setting) | `[]` |
| `write_group` | The group whose members may change profiles through the socket, besides root; see [Who may do what](service.md#who-may-do-what) | `"wheel"` |
| `descriptions` | Words of your own for free settings, shown in the window; see [Free settings](free-settings.md) | none |

## Regex profiles

One `[[regex]]` table per profile; the order of the tables in the file matters (see
`priority`).

| Key | Meaning | Default |
|---|---|---|
| `name` | Name of the profile, shown in the log and in `gamecore status`. Every profile needs its own. | required |
| `pattern` | Regular expression | required |
| `target` | What the pattern is matched against: `"name"`, the program name, or `"cmdline"`, the whole command line | `"name"` |
| `priority` | If several regex profiles match a program, the highest priority wins; on a tie the profile that comes first in the file | `0` |
| `ignore` | `true`: programs this profile wins for are not games | `false` |
| `x3d_mode`, `disable_split_lock`, `power_profile`, `scx_scheduler`, `scx_mode`, `nice`, `io_priority`, `cpu_weight`, `inhibit_idle`, `sysfs`, `sysctl`, `units`, `start`, `stop` | The settings, as in `[default]` (`pin_cores` is for game profiles only) | inherited |

- **Only one regex profile applies to a program** – the winner. Regex profiles are not laid
  over each other.
- **The program name** is the same lower-case name a game profile is keyed by (`wow.exe`,
  `factorio`). **The command line** is all arguments joined by single spaces, in their
  original spelling, e.g. `C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe -launcherlogin`.
- **Syntax:** that of the Rust [`regex`](https://docs.rs/regex/latest/regex/#syntax) crate.
  It always matches in time linear in the text, so no pattern can stall the daemon; in
  exchange there is no look-around and no back-reference. A pattern matches anywhere in the
  text – anchor it with `^` and `$`. Upper and lower case do not differ unless the pattern
  starts with `(?-i)`. `(?x)` allows a pattern over several lines with white space in it.
- **A game found through a regex profile is keyed by its program name.** Two programs that
  match the same pattern are two games. A game profile for that name (`[games."wow.exe"]`)
  lies on top of the regex profile.
- **`ignore`:** a game profile has the last word. `[games."agent.exe"]` makes `agent.exe` a
  game again although a regex profile ignores it; `ignore = true` in the game profile takes a
  program out although a regex profile makes it a game. In the window, *Ignore* on a game
  under *Detected games* writes such a game profile, and *Stop ignoring* under *Ignored* takes
  it back ([The window](window.md)).
- **Steam games** are still found through Steam and keyed by AppId. Regex profiles are
  matched against the process that identifies the game, Steam's `reaper`: a name pattern sees
  `reaper`, a command line pattern the whole launch line, which contains the path of the
  game. The profile of the AppId lies on top.
- **Programs are judged one by one.** If a game consists of several processes with the same
  name, the first one that counts as a game decides which regex profile applies.

A pattern that is invalid or would compile to more than 1 MiB is an error that names the
profile and shows the pattern.

## Why a game has its profile

The log line of a starting game, `gamecore status` and `gamecore scan` name the profiles that
apply, weakest first:

```
game started: World of Warcraft (wow.exe) (pid 4711): x3d_mode=frequency, split-lock mitigation off; profile: [default] < regex "blizzard" < game "wow.exe"
```

`gamecore status` adds for every setting the profile that decided it (`built-in` if none
did); `gamecore status --json` has the same as `why.layers` and `why.fields`.

## Errors and versions

An unknown key or value is an error (`gamecore check FILE`), not silently ignored.

`version` names the format of the file. A file written for a newer GameCore than the one
reading it is refused with a message that says so; a file in an older format is migrated in
memory when it is loaded. Version 1 is the only format so far. 0.2.1 keeps the configuration
format (version 1) of 0.1.0 and only adds to it.

## Profiles made while the daemon runs

`/etc/gamecore/config.toml` is declarative: an administrator or the NixOS module writes it, the
daemon only reads it. Next to it the daemon keeps a file of its own,
`/var/lib/gamecore/profiles.toml`, for the profiles made in the UI or with `gamecore call`. It
holds profiles only – `[default]`, `[[regex]]`, `[games.<key>]` in the same format – and the
daemon is the only one that writes it.

- **An entry there replaces the declarative entry of the same name as a whole**, not field by
  field: the regex profile `wine-games` of the daemon's file stands in for the declarative
  `wine-games`, a `[games."wow.exe"]` for the declarative one, a `[default]` for the
  declarative `[default]`. Delete it and the declarative entry applies again.
- A declarative entry cannot be deleted from there, only overridden – a game or a regex
  profile for instance by an entry with `ignore = true`.
- Regex profiles of both files are tried in one order: highest `priority` first; on a tie
  the daemon's file before the declarative one; within a file its order.
- `force_settings`, `poll_interval`, `grace`, `min_uid`, `detect_steam`, `steam_non_games`,
  `write_group` and `descriptions` are declarative only. [Free settings](free-settings.md) are a choice here:
  among the settings and values the declarative file names.
- A change takes effect at once, as a reload does: a running game continues under its new
  profile, only the settings that differ are written, no start or stop command runs for it.
- Should the daemon's file ever be unreadable (edited by hand, say), the daemon says so, leaves
  it alone and runs on the declarative file; `gamecore call profiles.list` shows the reason.

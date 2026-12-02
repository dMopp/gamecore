# How games are recognised

- **Steam:** every game Steam starts, native or Proton, runs below a process
  `reaper SteamLaunch AppId=<id>`. GameCore reads the AppId from it, so every Steam game is
  recognised without being listed, and one entry covers a game no matter how many programs it
  consists of. The title in the log comes from Steam's app manifest.
- **Everything else** (Battle.net through Faugus/umu, Lutris, Heroic, native games): by program
  name, and only if the configuration knows the name – it has a game profile (`[games."KEY"]`), or a regex
  profile (`[[regex]]`) matches it. For Wine programs the name is that of the `.exe`. The name is always
  that of the program itself: an `.exe` that is merely mentioned in the arguments of a
  wrapper, a file manager or a shell does not count, except for Wine's own loaders (`wine`,
  `wine64`, `wine-preloader`, `wine64-preloader`, `wineloader`), which run the program named
  in their arguments. `gamecore scan` shows what is running right now, which names to use and
  which rule decided.

Launchers such as `Battle.net.exe` are therefore not games unless the configuration makes them
games. Steam, for its part, also starts apps that are no games; those it calls an application
or a tool are left out, see [Steam apps that are no games](#steam-apps-that-are-no-games). For Wine and Proton games outside Steam there is a ready-made set of regex profiles, see
[Wine and Proton games outside Steam](#wine-and-proton-games-outside-steam).

## When a start and an end are noticed

GameCore looks at the running processes every `poll_interval` (3 s unless configured
otherwise, see [Top-level settings](configuration.md#top-level-settings)):

- **A game that starts** is recognised with the next look, at most `poll_interval` later. That
  also holds for a program that renames itself after its start, as Wine does when it takes the
  name of the Windows program it runs.
- **A program that rewrites only its command line** and keeps the name the kernel shows for
  it (`/proc/<pid>/comm`) is recognised within 9 seconds – or with the next look, if
  `poll_interval` is longer. Wine changes both when it renames itself; this is for a wrapper
  that rewrites only its command line.
- **A game that ends** is noticed at once, not with the next look: the daemon is told by the
  kernel the moment the game's last process is gone (a pidfd for each of its processes). The
  game then counts as ended once it has been gone for `grace` seconds (5 s unless configured
  otherwise), so that a game that restarts itself keeps its settings. On a kernel without
  pidfds (before Linux 5.3) the next look notices the end, as with a start.

Each look reads in full only the processes it has not seen before and those of the running
games. Of every other process it reads only that name, which changes with every program a
process starts and with every rename, and reads the process again in full only then; every
9 seconds one look reads every command line. None of this needs more rights than reading
`/proc`, see [What the service is allowed to do](service.md#what-the-service-is-allowed-to-do).

## Steam apps that are no games

Steam starts more than games the way it starts games: Wallpaper Engine, Lossless Scaling and
SteamVR run below a `reaper SteamLaunch AppId=<id>` like any game. Steam knows what each of its
apps is and keeps that in its app info cache in your Steam directory. GameCore reads the type
from there: an app Steam calls **Application** or **Tool** is no game. Everything else counts
as before – games, demos, playtests, a type GameCore does not know, an app missing from the
cache, a cache it cannot read.

What Steam called the apps on a machine in November 2026, for example:

| AppId | App | Type in Steam's cache |
|---|---|---|
| 431960 | Wallpaper Engine | Application |
| 993090 | Lossless Scaling | Application |
| 250820 | SteamVR | Tool |
| 1493710, 4628710 | Proton Experimental, Proton 11.0 | Tool |
| 1628350, 1391110 | Steam Linux Runtime 3.0 (sniper), 2.0 (soldier) | Tool |
| 228980 | Steamworks Common Redistributables | Tool |
| 1942280 | Brotato | Game |

Proton, the runtimes and the redistributables are tools, but Steam never starts them under
their own AppId: they run inside the launch line of the game, below the game's AppId, and so
were never taken for games of their own. Wallpaper Engine and SteamVR were: they get no
settings now, and no start or stop command.

**Install scripts:** after an update, and before the first start, Steam runs the install
scripts of a game (its redistributables, through `iscriptevaluator.exe` and Proton) below a
reaper of their own with the game's AppId and `Install=1`:
`reaper SteamLaunch AppId=<id> Install=1 -- …`. That is no game, and nothing below it is – the
game's profile does not switch on for the seconds the scripts run. The game itself is started
without `Install=1` and counts as always, also while the scripts still run. In the logs of a
machine with some 800 Steam starts, `Install=1` was the only word Steam put between the AppId
and the `--`.

- **`gamecore scan`** lists such apps under *Not games, by Steam*, with their type and title;
  the window says it on the Overview, and the socket in `processes.list` (`steam_type`).
- **An app that is a game for you anyway:** an empty game profile for its AppId is enough;
  the window offers it on the Overview (*Treat as a game*).

  ```toml
  [games.431960]
  ```

- **All of them games again:** `steam_non_games = false` in the configuration.

Where GameCore looks: the cache lies in Steam's directory in the home of the user the app
runs as – `~/.local/share/Steam`, `~/.steam/steam`, the Debian package's
`~/.steam/debian-installation`, Flatpak's `~/.var/app/com.valvesoftware.Steam/.local/share/Steam`
or the Snap's `~/snap/steam/common/.local/share/Steam`; the app manifests, which give the
titles, are looked for in the same places. The file is `appcache/appinfo.vdf`, or, since Steam
split it in November 2026, one of the 256 files in `appcache/appinfo/`. The daemon reads it
with the rights it has anyway to read the manifests, keeps what it found, and reads it again
only when the file has changed. A file it cannot make sense of changes nothing: the apps in it
count as games, and the debug log says so once (`gamecore run --verbose`).

The format is not documented by Valve. GameCore follows SteamDB's description
([SteamDatabase/SteamAppInfo](https://github.com/SteamDatabase/SteamAppInfo), MIT), which
covers the versions it reads: 39, 40 and 41 (one file; the type is `appinfo/common/type`) and
42 (the shards; their index carries the type as a flag, 2 application, 4 tool). The node types
of the binary KeyValues inside are those of
[ValveKeyValue](https://github.com/ValveResourceFormat/ValveKeyValue) (MIT). A version older or
newer than these is not read; the apps then count as games until GameCore learns it.

## Wine and Proton games outside Steam

Games started by Battle.net, Lutris, Heroic, Bottles or Faugus/umu run under Wine without
Steam knowing about them. GameCore has no special case for them; a set of regex profiles does
the job, and `gamecore template wine` prints it, ready to be added to the configuration:

```
gamecore template wine >> /etc/gamecore/config.toml
```

The packages for Arch, Fedora and Debian install a configuration that has it already. On NixOS
the flake output `lib.templates.wine` is the same list as a Nix value:
`services.gamecore.settings.regex = inputs.gamecore.lib.templates.wine ++ [ … ];`
([Installation](installation.md#nixos)). The window says on its Overview and Profiles pages
whether the template is in use, and on the Overview which running programs it takes out.

Under Wine a Windows program runs under the name of its `.exe`. The template makes use of
that with five profiles:

| Profile | Priority | What it does |
|---|---|---|
| `wine-steam` | 100, ignore | Windows programs that run from a Steam library (`…\steamapps\common\…`). Steam games are recognised by AppId; without this profile their `.exe` would count a second time, as a game of its own. |
| `wine-system` | 100, ignore | Every program Wine and Proton install (`explorer.exe`, `services.exe`, `winedevice.exe`, `svchost.exe`, `rpcss.exe`, `plugplay.exe`, `lsass.exe`, `conhost.exe`, `tabtip.exe`, `xalia.exe` …), what Steam runs inside a prefix, anti-cheat services and embedded browsers that come with games, and crash reporters, installers, uninstallers and redistributables of any name |
| `wine-launchers` | 100, ignore | Launchers and stores with their helpers: Battle.net and its `Agent.exe`, Ubisoft Connect, EA app and Origin, Epic, GOG Galaxy, Amazon Games, Rockstar, Riot, Wargaming, Arc, VK Play, Steam for Windows and Proton's `steam.exe`, and the launchers of single games (Star Citizen, Final Fantasy XIV, Cyberpunk 2077 …) |
| `wine-launcher-dirs` | 100, ignore | Launchers whose name says too little and that are told by their folder instead: `Launcher.exe` in `Rockstar Games\Launcher` |
| `wine-games` | 0 | Every other `.exe` is a game and gets the general profile (`[default]`) |

The exceptions have a higher priority than the catch-all, so they win wherever both match;
the gap between 0 and 100 is room for profiles of your own. The lists are anchored: a game
called `SteamWorldDig.exe` is not taken for `steam.exe`, and a game that calls its own program
`Launcher.exe` is not taken for the Rockstar launcher.

Anti-cheat starters are deliberately not on the list. BattlEye and EasyAntiCheat start many
games through a program of the game's own name (`DayZ_BE.exe`, `7DaysToDie_EAC.exe`); that
program is the game as far as anyone can tell from the outside, so it counts. Their services
and installers (`BEService.exe`, `EasyAntiCheat_EOS_Setup.exe`, `start_protected_game.exe`)
are on the list. Neither is `dotnet.exe`, which runs .NET programs, games among them.

Two names are on the list although a game uses them too: `start.exe` and `control.exe` are
programs of Wine, and they are the starters of Dragon Ball Xenoverse 2 and of Control. The
games themselves run under other names (`DBXV2.exe`, `Control_DX12.exe`) and count. If you
need one of the two as a game, say so with an empty game profile, as shown below.

### Where the lists come from, and what to do when a launcher is missing

The names come from two places: from what is installed on a real machine (Proton, GE-Proton,
Steam's helpers, a Battle.net installation), and from the lists other projects keep of Windows
programs that are no games. Only program names were taken from those projects, no text:

| Project | Where | Licence | What it lists |
|---|---|---|---|
| [MangoHud](https://github.com/flightlessmango/MangoHud) | `src/blacklist.cpp` | MIT | launchers and helpers the overlay stays out of |
| [falcond-profiles](https://github.com/PikaOS-Linux/falcond-profiles) | `usr/share/falcond/system.conf` | MIT | Wine system processes, crash reporters, a few launchers |
| [Faugus Launcher](https://github.com/Faugus/faugus-launcher) | `faugus/launcher.py` | MIT | no list of non-games, but the programs of the eight launchers it installs |
| [Lutris](https://github.com/lutris/lutris) | `lutris/util/process_watcher.py`, `lutris/runners/wine.py` | GPL-3.0 | Wine system processes |
| [Heroic](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher) | `src/backend/storeManagers/itchio/games.ts` | GPL-3.0 | name patterns of crash reporters and installers |
| [CachyOS ananicy-rules](https://github.com/CachyOS/ananicy-rules) | `00-default/Games/launchers.rules`, `wine.rules` | GPL-3.0 | launchers with their helpers, Wine system processes |
| [Winetricks](https://github.com/Winetricks/winetricks) | `src/winetricks` | LGPL-2.1 | the installers of .NET, MSXML, PhysX, DirectX and the Visual C++ runtimes it downloads |

No such list is ever complete. After adding the template, start your launcher and look at
`gamecore scan`: it lists every Windows program that is running, whether it counts as a
game, and the profile that decided. A launcher or helper that shows up as a game is missing
from the lists.

- **Take it out yourself, right away:** a game profile with `ignore = true`, see the first
  point below. Nothing else is needed, and it survives every update of the template.
- **Report it, so that the template learns it:** send the names `gamecore scan` showed for
  the launcher and its helpers, and the folder they run from. Or add them yourself in
  `src/templates/wine.toml`: each name goes into the section of its launcher, in alphabetical
  order, in lower case, without `.exe`, a space written as `\ ` and a dot as `\.`. `cargo test`
  then reports a name that is listed twice, out of order or already covered, and every
  pattern that is not a plain name. Plain names only: a wildcard can hit a game, so a new one
  must be entered in the test's list of families, with the reason for it.

Then adjust what is particular to your machine:

- **A launcher or helper is taken for a game:** give it a game profile that says so.

  ```toml
  [games."foolauncher.exe"]
  ignore = true
  ```

  For a whole family, add a regex profile of your own instead of editing the template:

  ```toml
  [[regex]]
  name = "my-launchers"
  pattern = '^(foolauncher|fooupdater|foo crash reporter)\.exe$'
  priority = 100
  ignore = true
  ```

- **One game should be tuned differently:** give it a game profile with the settings that
  differ. Everything else still comes from `[default]`.

  ```toml
  [games."wow.exe"]
  name = "World of Warcraft"
  x3d_mode = "frequency"
  ```

- **A group of games should be tuned differently:** a regex profile with a priority between
  1 and 99 – above the catch-all, below the exceptions.

  ```toml
  [[regex]]
  name = "blizzard"
  target = "cmdline"
  pattern = '\\(World of Warcraft|Heroes of the Storm)\\'
  priority = 50
  power_profile = "keep"
  ```

- **Something the template ignores is a game for you:** an empty game profile is enough.

  ```toml
  [games."agent.exe"]
  ```

### A program that Steam starts from outside a Steam library

One case the template cannot settle by itself: a non-Steam shortcut that runs through Proton –
Battle.net added to Steam, for example, or a game you installed by hand and put into your
Steam library as a shortcut.

Steam starts such a shortcut like any of its games, so GameCore sees a Steam game with an
AppId (a number Steam made up for the shortcut). The Windows programs, however, do not run
from a Steam library, so `wine-steam` does not take them out, and `wine-games` makes each of
them a game too. One evening of World of Warcraft then counts as two games: the shortcut and
`wow.exe`. The settings do not suffer from that, they are combined anyway. But each of the two
gets its start and stop command, and the shortcut already counts while only the launcher is
open.

GameCore deliberately has no built-in rule for this case. `gamecore scan` shows both entries
while the game runs; decide which one should count and take the other one out with a game
profile. Usually the Windows program is the better choice, because it runs exactly as long as
the game does, not as long as the launcher:

```toml
[games.3053792318]        # the AppId `gamecore scan` shows for the shortcut
ignore = true
```

The other way round works as well, for instance when the shortcut starts the game directly:
keep the Steam entry and take out the program with `ignore = true` in `[games."wow.exe"]`.
The settings for the game then belong into the profile of the AppId.

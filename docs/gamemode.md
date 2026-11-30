# GameMode

[Feral GameMode](https://github.com/FeralInteractive/gamemode) changes some of the settings
GameCore changes – the CPU governor and `kernel.split_lock_mitigate` – for as long as a game is
registered with it, and puts back what it found. Two tools doing that at the same time take each
other's values for the original ones, and in the end a setting stays wrong. So GameCore steps
aside:

**While GameMode is in use, GameCore changes no setting** – for no game, also not for one that
was started without GameMode. It still recognises games, shows them in `gamecore status` and
runs their start and stop commands.

"In use" means: at least one game is registered with the GameMode daemon (`gamemoded`) of a
regular user (uid ≥ `min_uid`). The daemon process alone does not count: GameMode starts it on
the first request (D-Bus activation), and from then on it keeps running until it is stopped or
the session ends, with or without a game. (Measured with GameMode 1.8.2; its main loop in
`daemon/gamemode-dbus.c` has no exit.)

GameCore sees `gamemoded` in the scan of the processes it does anyway, and asks it for the
number of registered games (`ClientCount`) on that user's session bus, `/run/user/<uid>/bus`:

```
busctl --user --auto-start=no call com.feralinteractive.GameMode /com/feralinteractive/GameMode \
    org.freedesktop.DBus.Properties Get ss com.feralinteractive.GameMode ClientCount
```

It asks only while the answer matters – a running game has a setting to change, or GameMode was
in use at the last scan – so nothing is asked while nobody plays. It never asks when there is no
`gamemoded`, and it asks in a way that does not start one.

A session bus lets in its own user and nobody else, root included (tried with dbus-broker and
dbus-daemon). As a system service under systemd GameCore therefore hands that one `busctl` call
to systemd, which runs it as the user (`systemd-run --uid`) – the way start and stop commands
run. The service needs no right to change user for it, and nothing shows in the journal
(`LogLevelMax=warning`). Without systemd, the call switches to the user itself. One question
takes about 1 ms when asked directly and about 40 ms through systemd (measured in a VM); the
system test `nix/tests/gamemode.nix` plays it through against a real GameMode.
**A `gamemoded` that cannot be asked counts as GameMode in use**, and the warning says so.

| What happens | What GameCore does |
|---|---|
| A game registers with GameMode while GameCore has settings applied | puts its own values back and remembers nothing; a value GameMode (or anyone) has changed meanwhile is left as it is |
| The last game leaves GameMode (or `gamemoded` is stopped) while games are running | applies their profiles again; the values it finds then are the ones it returns to |
| GameMode is already in use when the daemon starts | changes nothing, takes over running games without applying their profiles |
| `gamemoded` is running, no game registered | nothing special: GameCore does its work |

Coming into use is one warning in the journal, followed by what you can do; it is not repeated
on every scan. For as long as it lasts, `gamecore status` says it first, and `status.json`
(`gamecore status --json`) carries it under `gamemode`: users, pids, the number of registered
games (`clients`, `null` when GameMode could not be asked), since when, the meaning and the
steps. `"gamemode": null` means GameMode is not in use.

```
warning: GameMode is in use: 1 game is registered with gamemoded of alice (pid 4711). GameCore changes no setting while a game is registered with GameMode - for no game, also not for one started without GameMode. Start and stop commands still run. What GameCore has set goes back now. What you can do:
x3d_mode: cache -> frequency (restored)
…
GameMode is no longer in use: GameCore applies the profiles of the running games again
```

## What you can do

Keep GameMode: nothing to do, it looks after its games. GameCore's own settings, the X3D mode
for one, apply again as soon as no game is registered with GameMode.

Or let GameCore do it: start your games without GameMode.

- **Steam:** remove `gamemoderun` from the game's launch options (`gamemoderun %command%`).
- **Lutris:** switch off "Enable Feral GameMode" (system options, section CPU). It is on by
  default where GameMode is installed.
- **Heroic:** switch off "Use GameMode". **Bottles:** switch off "Feral GameMode" (settings of
  the bottle, Performance).
- **Your own scripts and shortcuts:** remove `gamemoderun`, and `libgamemodeauto` from
  `LD_PRELOAD` (`gamemoderun` is nothing but that preload).
- **Games with built-in GameMode support** ask for GameMode by themselves; GameMode's README
  lists the known ones.
- Where GameCore cannot ask GameMode (the warning says "may be in use"), a running `gamemoded`
  counts as in use. Stop it as the user it runs for: `systemctl --user stop gamemoded.service`.
  Any request to GameMode starts it again, `gamemoded -s` included.

Where this comes from: GameMode's
[README](https://github.com/FeralInteractive/gamemode/blob/master/README.md) (launch option,
`gamemoderun`, integrated games), its `gamemoderun` script and its D-Bus interface
(`daemon/gamemode-dbus.c`: `ClientCount`); Lutris
[`sysoptions.py`](https://github.com/lutris/lutris/blob/master/lutris/sysoptions.py); Heroic
[`translation.json`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/public/locales/en/translation.json);
Bottles
[`details-preferences.blp`](https://github.com/bottlesdevs/Bottles/blob/main/bottles/frontend/ui/details-preferences.blp).

## When GameMode takes GameCore's values for the original ones

GameCore notices GameMode with its next scan, up to one `poll_interval` after a game has
registered. When that happens while GameCore has settings applied, GameMode has by then taken
GameCore's values for the original ones, and writes them back when its last game leaves:
`kernel.split_lock_mitigate` would be left at `0`, and without power-profiles-daemon the CPU
governor at `performance`.

GameCore therefore remembers what it had found and what it had written when it stepped aside.
Once GameMode is out of use, a setting that shows GameCore's old value again was written back
by GameMode; GameCore then returns to the value it had found – at once, or after the game that
still wants the setting. It looks for such a write for 10 seconds after GameMode reported no
game, because GameMode may write a moment later; after that the same value counts as somebody's
choice. The log says so:

```
split_lock_mitigate: is '0' again, the value GameCore had set before it stepped aside; the value from before that is '1'
split_lock_mitigate: 0 -> 1 (restored)
```

(GameMode's source: `game_mode_disable_splitlock` and `game_mode_set_governor`. The system test
`nix/tests/gamemode.nix` plays it through for `split_lock_mitigate`; the governor part is read
from the source only.)

## Known limits

- What GameCore remembers for this is kept in memory only. If the service is restarted while
  GameMode is in use, a value GameMode writes back later stays.
- While GameMode is in use, a setting both would change is at the value from before GameCore,
  not at the value both want: GameMode found it set already and wrote nothing, then GameCore
  put its own change back.
- A session bus that is not at `/run/user/<uid>/bus` (a session without systemd) cannot be
  asked; `gamemoded` then counts as in use for as long as it runs.

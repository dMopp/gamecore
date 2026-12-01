# Troubleshooting

Each section is one thing the GameCore window (or the command line) can show: what you see,
why, and what to do. The window links to these sections; their headings stay as they are.

The commands assume the default paths: the configuration `/etc/gamecore/config.toml`, the
socket `/run/gamecore/gamecore.sock`, the service `gamecore`. Where NixOS differs from an
installation from a package or from source, the section says so.

- [GameCore is not running](#gamecore-is-not-running)
- [GameCore is not installed](#gamecore-is-not-installed)
- [GameCore does not answer](#gamecore-does-not-answer)
- [GameCore runs, but its socket does not answer](#gamecore-runs-but-its-socket-does-not-answer)
- [GameCore gave an answer that cannot be shown](#gamecore-gave-an-answer-that-cannot-be-shown)
- [Profiles cannot be changed](#profiles-cannot-be-changed)
- [The configuration file is not valid](#the-configuration-file-is-not-valid)
- [GameCore cannot use its own profile file](#gamecore-cannot-use-its-own-profile-file)
- [Whether the wine template is in use cannot be told](#whether-the-wine-template-is-in-use-cannot-be-told)
- [A program is taken for a game](#a-program-is-taken-for-a-game)
- [No game is recognised at all](#no-game-is-recognised-at-all)
- [A game is not recognised](#a-game-is-not-recognised)
- [A setting has no effect or is not available](#a-setting-has-no-effect-or-is-not-available)
- [GameMode is in use](#gamemode-is-in-use)
- [The Hardware page shows an error](#the-hardware-page-shows-an-error)
- [The Advice page shows an error](#the-advice-page-shows-an-error)
- [Reporting a problem](#reporting-a-problem)

## GameCore is not running

**What you see:** the window says "GameCore is not running"; `gamecore status` says
`no status at /run/gamecore/status.json - is the gamecore service running?`. No game gets
its profile.

**Why:** the service is stopped, was never started, or failed at its start – most often
because the configuration is not valid (see
[The configuration file is not valid](#the-configuration-file-is-not-valid)).

**What to do:**

```bash
systemctl status gamecore          # running, stopped or failed, and the last lines of its log
journalctl -u gamecore -b          # its whole log since this boot
sudo systemctl start gamecore
```

- **Packages and from source:** `sudo systemctl enable --now gamecore` starts it now and at
  every boot. The Debian package enables it itself.
- **NixOS:** `services.gamecore.enable = true;` in the configuration, then `nixos-rebuild`.

## GameCore is not installed

**What you see:** the window says "GameCore is not installed": the program `gamecore` is not
on the `PATH` of the window, and there is no socket.

**What to do:** install GameCore and enable its service, as
[Installation](installation.md) says for your distribution. The window is a package of
its own (`gamecore-ui`) and needs the daemon.

- **NixOS:** `services.gamecore.enable = true;` – `services.gamecore.ui.enable = true;` alone
  installs the window without the service.

## GameCore does not answer

**What you see:** the window says "GameCore does not answer": the socket took the request but
gave no answer within the time limit. The window keeps asking.

**Why:** the daemon is stuck or the machine is very busy. The daemon serves the socket between
two looks at the running processes; it does not wait for any client.

**What to do:**

```bash
systemctl status gamecore
journalctl -u gamecore -b
gamecore call hello                # one request by hand; exits with 2 when no daemon answers
sudo systemctl restart gamecore    # running games keep their settings and are taken over
```

If it happens again, please [report it](#reporting-a-problem) with the log.

## GameCore runs, but its socket does not answer

**What you see:** the window shows games and settings, but the Profiles page says that profiles
can only be looked at here: GameCore runs, but nothing answers on its socket. The window then
reads what `gamecore status` says and the configuration file itself.

**Why:** the window looks at another path than the daemon, or the daemon is from before the
socket.

**What to do:**

```bash
ls -l /run/gamecore/gamecore.sock  # is it there?
gamecore call hello                # does the daemon answer on it?
gamecore --version
```

- The window takes another socket with `gamecore-ui --socket PATH`; without it, it uses
  `/run/gamecore/gamecore.sock`.
- A daemon without socket is older than the window: update GameCore, the daemon and the window
  together (see
  [GameCore gave an answer that cannot be shown](#gamecore-gave-an-answer-that-cannot-be-shown)).

## GameCore gave an answer that cannot be shown

**What you see:** the window says "GameCore gave an answer that cannot be shown", with what was
wrong below it – for instance
`it speaks version 3 of its protocol, this program understands versions 1 to 2`.

**Why:** almost always the window and the service are of different versions. The socket
protocol has a version (`docs/protocol.md`); the window understands the versions it was built
for.

**What to do:** see which versions you have, and install the window and the daemon of the same
release.

```bash
gamecore --version
gamecore-ui --version
systemctl status gamecore          # an update may need a restart of the service
```

- **NixOS:** both come from the same flake input; after `nix flake update gamecore` and
  `nixos-rebuild` they match.
- **Packages:** install `gamecore` and `gamecore-ui` of the same release.

If the versions match, please [report it](#reporting-a-problem), with the message the window
shows.

## Profiles cannot be changed

**What you see:** the buttons that change profiles are greyed out; the Profiles page says that
only root and members of a group may change them.

**Why:** a profile carries start and stop commands that run as whoever plays, so changing
profiles through the socket is for root and the members of one group: `wheel`, unless
`write_group` in the configuration names another one. The Debian package sets
`write_group = "sudo"`. Reading is for everyone.

**What to do:** see your groups, and the group GameCore wants:

```bash
id -nG
gamecore call hello                # "write" says whether this connection may change profiles
```

Then add yourself to that group and log in again – a running session keeps its old groups.

- **Packages and from source:** `sudo usermod -aG wheel alice` (with `sudo` instead of `wheel`
  on Debian and Ubuntu), or set another group: `sudo vi /etc/gamecore/config.toml`, a line
  `write_group = "games"` at the top level, then `sudo systemctl reload gamecore`.
- **NixOS:** `users.users.alice.extraGroups = [ "wheel" ];`, or
  `services.gamecore.settings.write_group = "games";`, then `nixos-rebuild`.

Whoever may edit `/etc/gamecore/config.toml` can always change everything there.

## The configuration file is not valid

**What you see:** without a running daemon the window reads the file itself and says it cannot
be read, with the place of the mistake. A daemon does not start with a file that is not valid
(see [GameCore is not running](#gamecore-is-not-running)); a running daemon that is told to
reload keeps the configuration it had and logs
`reload failed, keeping the previous configuration: …` – so a change to the file does not show.

**What to do:**

```bash
gamecore check /etc/gamecore/config.toml   # names line and column of the mistake
sudo vi /etc/gamecore/config.toml
sudo systemctl reload gamecore             # the daemon takes the file over
journalctl -u gamecore -b | tail           # "configuration reloaded" or why not
```

An unknown key or value is an error, not ignored. `gamecore check` also adds notes about
settings that do not fit this machine; those are no errors.

- **NixOS:** the module writes the file from `services.gamecore.settings` and checks it while
  the system is built: a configuration that is not valid fails `nixos-rebuild` and never
  reaches the machine. Fix it in the Nix configuration, not in `/etc`.

## GameCore cannot use its own profile file

**What you see:** the Profiles page says that GameCore cannot use its own profile file, so only
the declarative profiles apply.

**Why:** the profiles you make in the window are kept by the daemon in
`/var/lib/gamecore/profiles.toml`. That file is broken, or the daemon has no directory to write
to (`StateDirectory=gamecore` in its unit).

**What to do:**

```bash
journalctl -u gamecore -b          # why the file was not taken
sudo ls -l /var/lib/gamecore/
```

Importing profiles in the window with "Replace" writes the file anew. The declarative profiles
in `/etc/gamecore/config.toml` keep applying meanwhile.

## Whether the wine template is in use cannot be told

**What you see:** the Profiles page says "Cannot tell" next to "Known non-games (wine
template)".

**Why:** the window decides by the regex profiles (`[[regex]]`): a profile whose name, pattern, target and
`ignore` are those of a profile of the template comes from the template. A daemon that knows
the templates marks such profiles itself; otherwise the window compares them with the template
it was built with. It cannot tell only when it has no list of profiles to compare.

**What to do:** see whether the profiles can be read at all:

```bash
gamecore call profiles.list
gamecore template wine             # the template as GameCore has it built in
```

[How games are recognised](games.md#wine-and-proton-games-outside-steam) explains the template
and its lists.

## A program is taken for a game

**What you see:** under "Running games" a launcher or helper shows up as a game and gets a
profile.

**What to do:** see what decided:

```bash
gamecore scan                      # every game candidate and Windows program, and the profile that decided
```

Take it out with a game profile (`[games."KEY"]`) that says it is no game – in the window ("New" under Game
profiles, "Not a game"), or in the configuration:

```
[games."foolauncher.exe"]
ignore = true
```

A launcher that the wine template should have known is missing from its lists: please
[report it](#reporting-a-problem) with the names `gamecore scan` shows and the folder they run
from. [How games are recognised](games.md#where-the-lists-come-from-and-what-to-do-when-a-launcher-is-missing)
says where the lists come from.

## No game is recognised at all

**What you see:** "Running games" stays empty while you play – Steam games too – and
`gamecore scan` shows `(none)` under "Games running now".

Go through these in order:

1. **Is the service running?**

   ```bash
   systemctl status gamecore
   ```

   If not, see [GameCore is not running](#gamecore-is-not-running).

2. **Does the player's user have a uid below `min_uid`?** GameCore looks only at the processes
   of users whose uid is `min_uid` or above – 1000 unless the configuration says otherwise.
   The processes of other users are not read at all, Steam's included. Some systems give their
   users lower uids. As the user who plays:

   ```bash
   id -u
   ```

   If the number is lower, set `min_uid` at the top level of the configuration (before the
   first `[` table), check the file and reload:

   ```bash
   sudo vi /etc/gamecore/config.toml     # a line: min_uid = 500
   gamecore check /etc/gamecore/config.toml
   sudo systemctl reload gamecore
   ```

   On NixOS: `services.gamecore.settings.min_uid = 500;`, then `nixos-rebuild`. `min_uid`
   exists only in the declarative file; a profile made in the window cannot set it.

3. **Is Steam detection switched off?** With `detect_steam = false` a game Steam starts counts
   only when a game profile names its AppId. Remove the line or set it to `true` (on NixOS
   `services.gamecore.settings.detect_steam`), then `sudo systemctl reload gamecore`.

4. **Did the game just start?** GameCore looks at the running processes every
   `poll_interval` seconds, 3 unless the configuration says otherwise. A game counts from the
   next look on.

5. **Is it a native game that Steam does not start?** Such a program counts only when a game
   profile or a regex profile names it. Its key is the program name in lower case, without
   the folder. `gamecore scan --all` lists every program running now under that name – the
   name only, never its command line:

   ```bash
   gamecore scan --all
   ```

   Then give it a game profile, for instance `[games."factorio"]` (an empty one is enough), or
   use "New" under Game profiles in the window.

6. **What does the service see?** Every game it recognises gets a line `game started: …` in its
   log:

   ```bash
   journalctl -u gamecore -b
   ```

   For the reasons behind what it does, switch on its debug output: on NixOS
   `services.gamecore.verbose = true;`; otherwise add `--verbose` to the `ExecStart=` line of
   the unit (`gamecore run --verbose`) with `sudo SYSTEMD_EDITOR=vi systemctl edit --full gamecore`,
   then `sudo systemctl restart gamecore`.

7. **Nothing helped?** Please [report it](#reporting-a-problem), with the output of
   `gamecore scan` and `gamecore status` while the game runs.

## A game is not recognised

**What you see:** a game runs, but "Running games" says no game is running, or does not list
it.

**Why:** a game counts when Steam starts it, when a game profile names its program, or when a
regex profile matches it (the wine template makes every Windows program a game, apart from its
lists). A program Steam does not start, without a profile that names it, is not a game.

**What to do:**

```bash
gamecore scan                      # is it there, and what does GameCore make of it?
```

Give it a game profile – an empty one is enough. Its key is the Steam AppId for a game Steam
starts and the name of the `.exe` for a Windows program, both as `gamecore scan` shows them;
for any other program it is the name `gamecore scan --all` lists:

```
[games."mygame.exe"]
```

In the window: "Save as game profile" on a running game, or "New" under Game profiles.

## A setting has no effect or is not available

**What you see:** a setting is marked "No effect here", "Not available here", "Forced" or
"Wanted value skipped".

**Why:** GameCore looks at the processor and the system and writes a setting only where it
does something:

- **No effect here:** the setting exists but changes nothing on this machine – for instance
  split-lock mitigation on a processor that only reports bus locks, the I/O priority where
  every disk runs the I/O scheduler `none` (usual for NVMe), or `nice` where the kernel shares
  the CPU by session first (autogroups). It is not written; `gamecore hardware` names the
  remedy (the `bfq` scheduler, autogroups off), and GameCore looks again on a reload.
- **Not available here:** the machine does not have it – no X3D switch, or a power profile that
  power-profiles-daemon does not offer here.
- **Forced:** it has no effect here and is written anyway, because `force_settings` names it.
- **Wanted value skipped:** a running game wants a value this machine does not offer; nothing
  was written. `pin_cores = "cache"` on a processor whose L3 caches all have the same size is
  such a case, and so is a CPU list with a CPU that is not online.

**What to do:**

```bash
gamecore hardware                  # every setting, whether it fits this machine, and why
```

If you know a setting does work here, name it at the top level of the configuration:
`force_settings = ["disable_split_lock"]` (on NixOS
`services.gamecore.settings.force_settings`). A setting the machine does not have cannot be
forced. If the detection is wrong for your CPU, please
[report it](#reporting-a-problem) with the output of `gamecore hardware`.

## GameMode is in use

**What you see:** the Overview says "GameMode is in use" (or "may be in use"), and GameCore
changes no setting meanwhile.

**Why:** Feral GameMode changes some of the same settings; two programs switching them would
undo each other. GameCore steps aside while a game is registered with GameMode.

**What to do:** keep GameMode – GameCore applies its settings again as soon as no game is
registered – or start your games without it: remove `gamemoderun` from a game's launch options
in Steam (`gamemoderun %command%`) and switch GameMode off in Lutris, Heroic or Bottles. Where
GameCore cannot ask GameMode, a running `gamemoded` counts as in use:

```bash
systemctl --user stop gamemoded.service
```

[GameMode](gamemode.md#what-you-can-do) lists every launcher's switch.

## The Hardware page shows an error

**What you see:** the Hardware page shows an error instead of the processor and its settings.

**Why:** without a socket the window asks the `gamecore` program, and that failed or did not
answer in time.

**What to do:**

```bash
gamecore hardware                  # the same report on the command line
systemctl status gamecore
```

If `gamecore hardware` itself fails, please [report it](#reporting-a-problem) with its output.

## The Advice page shows an error

**What you see:** the Advice page shows an error instead of the tips.

**Why:** the window runs `gamecore advice --json` itself, as you, whether the service runs or
not. That failed: the `gamecore` program is missing or older than the window (`unknown command
'advice'`), it did not answer in time, or the file of hidden tips cannot be read.

**What to do:**

```bash
gamecore advice                    # the same tips on the command line
gamecore --version                 # the window and the program should be the same version
cat ~/.config/gamecore/advice.toml # the tips you hid; a broken file can be deleted
```

Deleting `~/.config/gamecore/advice.toml` only shows hidden tips again. If `gamecore advice`
itself fails, please [report it](#reporting-a-problem) with its output.

## Reporting a problem

Open an issue at <https://github.com/dMopp/gamecore/issues/new/choose>: "Bug report" when
GameCore does something wrong, "Hardware report" when it gets your processor wrong. Security
problems do not belong in an issue: see [SECURITY.md](../SECURITY.md).

Please add, as text:

```bash
gamecore --version
gamecore-ui --version
gamecore hardware
gamecore status
journalctl -u gamecore -b          # around the time it happened
```

and, for a program that is taken for a game or a game that is not recognised, `gamecore scan`.
The window's message, copied as it is, helps too.

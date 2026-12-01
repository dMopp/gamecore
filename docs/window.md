# The window

`gamecore-ui` is a GTK 4 / libadwaita program of its own. It talks to the daemon through its
socket and follows the system's light or dark style. It comes as the package `gamecore-ui`,
or on NixOS with `services.gamecore.ui.enable = true;`
([Installation](installation.md)), and is "GameCore" in the application menu.

| Overview | Profiles | Hardware |
|---|---|---|
| [![Overview: Brotato running; X3D mode Cache instead of Frequency, power profile Performance instead of Balanced, the screen kept on, nice -5, two units frozen and stopped by GameCore](images/overview.png)](images/overview.png) | [![Profiles: the general and regex profiles in a table, the game profiles as cards](images/profiles.png)](images/profiles.png) | [![Hardware: the processor in tiles and which settings do something on this machine](images/hardware.png)](images/hardware.png) |

| The editor | A new game profile | Detected games |
|---|---|---|
| [![The editor beside the profiles: its sections in a sidebar, the priorities of a game profile with where each inherited value comes from](images/editor.png)](images/editor.png) | [![The assistant for a new game profile: a step with the game's card and the settings set so far beside it](images/assistant.png)](images/assistant.png) | [![Detected games: games seen starting that have no profile, each with Add profile](images/detected.png)](images/detected.png) |

(The window of this version, 1920×1080, taken by
[`scripts/screenshots.sh`](../scripts/screenshots.sh) in a sandbox with a home of its own, so the
games show their initials instead of pictures. The overview talks to the window's stand-in
daemon, which reports a game as a running daemon would, with the configuration in
[`scripts/screenshots/overview.toml`](../scripts/screenshots/overview.toml). Profiles and
hardware talk to a daemon in a dry run with [`config.example.toml`](../config.example.toml); the
hardware page shows the development machine and is cut off above the rows a sandbox without
systemd shows as not available. The second row talks to the stand-in daemon with three games
seen once.)

The pages are in a sidebar on the left; a narrow window folds it into a list.

- **Overview:** a running game at the top – its picture, its profile, what GameCore changed for
  it, and *Save as game profile* – and below it *Settings right now*: every setting by group,
  what it is now, what it is without a game, which profile or the system it comes from, and a
  note where it has no effect or is not applied. Choosing a row shows its explanation beside
  the table. Apps Steam started that it calls an application or a tool (Wallpaper Engine,
  SteamVR) are named there as no games, each with *Treat as a game*, which opens a game profile
  for its AppId ([Steam apps that are no games](games.md#steam-apps-that-are-no-games)). Once
  there are results of [measurements](measuring.md), the last ones are shown too.
- **Profiles:** the general profile (`[default]` in the file) and the regex profiles
  (`[[regex]]`) in the order they are tried, in a table; the game profiles (`[games."KEY"]`) as
  cards with their picture, or as a list, with a filter, an order and two card sizes. Each says
  whether it is declarative or your own and how many settings it sets itself. Choosing one
  opens the editor beside it; a declarative profile is overridden, not edited. Create,
  duplicate, delete, import and export profiles. The regex editor shows the running programs a
  pattern matches while you type. A new game profile is made with an assistant that leads
  through the groups of settings, with the games GameCore has seen as suggestions for the key.
  For a [free setting](free-settings.md) a profile made here chooses among the values the
  declarative file offers; units and free settings are added in the file, and *Pin to cores*
  only in a game profile ([Where each setting is set](settings.md)).
- **Detected games** (on the Profiles page): the games GameCore saw start that have no profile
  of their own, from [`gamecore seen`](commands.md#gamecore-seen), each with *Add profile* or
  *Forget*.
- **Pictures** of the games come from where they already are on the machine, nothing is
  downloaded: a picture you chose for the game (*Choose picture…* on its card; kept in
  `~/.local/share/gamecore/covers`), Steam's cache of its library, Steam's grid pictures of
  shortcuts to games outside Steam, and the covers of Lutris and Faugus Launcher. A game none of
  them knows shows its initials.
- **Hardware:** the processor as GameCore sees it, on a laptop whether it runs on AC or on
  battery, and for each setting whether it does something on this machine.
- **Benchmark:** [measuring a setting](measuring.md#in-the-window) – whether MangoHud is
  installed and how to turn it on in a game, setting up its log on a click (with a backup and
  Undo), starting a measurement under the running game and following it, and the results so
  far, each of which can be deleted or, when one value measured better, put into the game's
  profile through the editor.
- **Advice:** what else could be set up for games on this machine, hints first, each with
  what was found, why it matters, what to do (with a button that copies the command or the
  NixOS line) and its sources; a hint can be hidden. The overview only says how many there
  are. See [Optimisation advice](advice.md).

Everyone can look; changing a profile is for root and members of the administrators' group
(`wheel`, or what `write_group` names; [Who may do what](service.md#who-may-do-what)), and the window
says so where it applies. When the daemon
is not running the window says that too, and does not hang.
Where something is wrong – the service is not running, profiles cannot be changed, a setting
has no effect – the window says what to do, and its "Troubleshooting" links lead to the
matching section of [docs/troubleshooting.md](troubleshooting.md).

Keys: <kbd>Alt</kbd>+<kbd>1</kbd>/<kbd>2</kbd>/<kbd>3</kbd>/<kbd>4</kbd>/<kbd>5</kbd> switch the page
(Overview, Profiles, Hardware, Advice, Benchmark),
<kbd>Ctrl</kbd>+<kbd>N</kbd> makes a game profile, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd>
a regex profile, <kbd>Ctrl</kbd>+<kbd>I</kbd> and <kbd>Ctrl</kbd>+<kbd>E</kbd> import and export,
<kbd>Ctrl</kbd>+<kbd>Q</kbd> or <kbd>Ctrl</kbd>+<kbd>W</kbd> close the window.
`gamecore-ui --socket PATH` talks to a daemon on another socket; `--config FILE` shows the
profiles of FILE when the daemon has no socket (an older daemon, asked through the `gamecore`
program).

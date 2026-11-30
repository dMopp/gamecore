# The window

`gamecore-ui` is a GTK 4 / libadwaita program of its own. It talks to the daemon through its
socket and follows the system's light or dark style. It comes as the package `gamecore-ui`,
or on NixOS with `services.gamecore.ui.enable = true;`
([Installation](installation.md)), and is "GameCore" in the application menu.

| Overview | Profiles | Hardware |
|---|---|---|
| [![Overview: running games and what each setting is right now](images/overview.png)](images/overview.png) | [![Profiles: general, regex and game profiles and where each comes from](images/profiles.png)](images/profiles.png) | [![Hardware: the processor and which settings do something on it](images/hardware.png)](images/hardware.png) |

(The window of this version talking to a daemon in a dry run with
[`config.example.toml`](../config.example.toml); the hardware page shows the development machine.
[`scripts/screenshots.sh`](../scripts/screenshots.sh) takes them. The Advice page has no picture
yet.)

- **Overview:** the games that are running, the profile each one has and why, and what every
  setting is at this moment. Apps Steam started that it calls an application or a tool
  (Wallpaper Engine, SteamVR) are named there as no games, each with *Treat as a game*, which
  opens a game profile for its AppId ([Steam apps that are no games](games.md#steam-apps-that-are-no-games)).
- **Profiles:** the general profile, the regex profiles in the order they are tried, the game
  profiles, and for each one whether it is declarative or your own. Create, edit, duplicate,
  delete, import and export profiles; a declarative profile is overridden, not edited. The
  regex editor shows the running programs a pattern matches while you type. For a
  [free setting](free-settings.md) a profile made here chooses among the values the
  declarative file offers.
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

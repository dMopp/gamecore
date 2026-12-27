# The window

`gamecore-ui` is a GTK 4 / libadwaita program of its own. It talks to the daemon through its
socket and follows the system's light or dark style. It comes as the package `gamecore-ui`,
or on NixOS with `services.gamecore.ui.enable = true;`
([Installation](installation.md)), and is "GameCore" in the application menu.

| Overview | Profiles | Hardware |
|---|---|---|
| [![Overview: Veloren running, its name large on a slanted field in the accent colour, beside it the picture of the game; below it six slanted tiles with the settings GameCore changed, each with the value it replaced; then every CPU as a slanted bar with its load and the table of all settings](images/overview.png)](images/overview.png) | [![Profiles: beside the title the covers of some games, cut at a slant; below it the general and regex profiles in a table and the game profiles as slanted cards with their covers](images/profiles.png)](images/profiles.png) | [![Hardware: the processor by name on a slanted field in the accent colour, beside it its CPUs as slanted bars with their load; below it the facts about it as tiles, and the table of settings, 8 of 10 working here](images/hardware.png)](images/hardware.png) |

| The editor | A new game profile | Detected games |
|---|---|---|
| [![The editor beside the profiles: its sections in a sidebar, the priorities of a game profile with where each inherited value comes from](images/editor.png)](images/editor.png) | [![The assistant for a new game profile: a step with the game's card and the settings set so far beside it](images/assistant.png)](images/assistant.png) | [![Detected games: games seen starting that have no profile, each a compact line with Add profile and a menu, and below them the ignored games](images/detected.png)](images/detected.png) |

The games in the pictures are free ones; [who made the artwork](https://github.com/dMopp/gamecore/blob/main/docs/images/README.md)
and under which licence.

(The window of this version, 1920×1080, taken by
[`scripts/screenshots.sh`](../scripts/screenshots.sh) in a sandbox with a home of its own, so the
games show their initials instead of pictures. The overview talks to the window's stand-in
daemon, which reports a game as a running daemon would, with the configuration in
[`scripts/screenshots/overview.toml`](../scripts/screenshots/overview.toml). The profiles page
talks to a daemon in a dry run with [`config.example.toml`](../config.example.toml). The
second row talks to the stand-in daemon, with three games seen once; it
reports the development machine's hardware as `gamecore hardware --json` gave it outside the
sandbox.)

The pages are named at the top of the window, whose narrowest is 640 pixels: this is a program
for the desktop. Each page opens with what matters at a glance, large, on a slanted field in your
accent colour, with your games or the CPUs beside it, and most have the main values as tiles
below; the longer words of a part are behind the *i* beside its heading, and the details of a
line open beside it when you choose it. The colours are those of your theme and its accent
colour, in light and in dark. A value in the accent colour is one that is tuned right now, or
that measured better. When another page opens, or a game starts or ends, a slanted edge wipes
over to what is new; with animations turned off in the system it changes at once.

- **Overview:** a running game at the top, over the whole width – its picture, its profile and
  *Save as game profile* –, below it the tiles: each setting GameCore changed for it, with the
  value it replaced. While no game runs, some of your games are there, others each time you open the page, and the
  tiles say what the next game gets from the general profile. A click on a value opens its
  details. Then the CPUs [with their load](#the-cpus-and-their-load), the
  number of hints on the Advice page, and *Settings right now*: every setting by group,
  what it is now, what it is without a game, which profile or the system it comes from, and a
  note where it has no effect or is not applied. Choosing a row shows its explanation beside
  the table. Apps Steam started that it calls an application or a tool (Wallpaper Engine,
  SteamVR) are named there as no games, each with *Treat as a game*, which opens a game profile
  for its AppId ([Steam apps that are no games](games.md#steam-apps-that-are-no-games)). Once
  there are results of [measurements](measuring.md), the last ones are shown too.
- **Profiles:** some of your games at the top, others each time; the general profile (`[default]` in the file) and the regex profiles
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
  of their own, from [`gamecore seen`](commands.md#gamecore-seen). *Add profile* opens a game
  profile for one, filled in; in its menu *Forget* takes it off the list until it starts again,
  and *Ignore* is for one that is no game – it writes a game profile with only `ignore = true`
  ([`ignore`](configuration.md#regex-profiles)), so GameCore leaves the program alone.
  *Ignored* lists every game profile that ignores its game, out of the cards of the games;
  *Stop ignoring* deletes such a profile when it holds nothing but `ignore`, and otherwise only
  switches `ignore` off and keeps the rest (for a declarative profile, a version of your own
  without `ignore` replaces it).
- **Pictures** of the games come from where they already are on the machine, nothing is
  downloaded: a picture you chose for the game (*Choose picture…* on its card; kept in
  `~/.local/share/gamecore/covers`), Steam's cache of its library, Steam's grid pictures of
  shortcuts to games outside Steam, and the covers of Lutris and Faugus Launcher. A game none of
  them knows shows its initials; under *Detected games* such a game is a compact line rather
  than a poster's card.
- **Hardware:** the processor as GameCore sees it, the rarer facts under *Other processor
  info*, on a laptop whether it runs on AC or on battery; its CPUs
  [with their load](#the-cpus-and-their-load), by the L3 cache they share or, on a hybrid
  processor, by kind of core; and for each setting whether it
  does something on this machine, how many do, and why in the details of its line.
- **Benchmark:** [measuring a setting](measuring.md#in-the-window) – whether MangoHud is
  installed and how to turn it on in a game, setting up its log on a click (with a backup and
  Undo), starting a measurement under the running game and following it, and the results so
  far – the newest at the top as frame rates: average, 1 % low and 0.1 % low of the better value
  against the other's, with the frame times they come from –, each of which can be deleted or, when one value measured better, put into the game's
  profile through the editor.
- **Advice:** what else could be set up for games on this machine, hints first, each with
  what was found and, opened, why it matters, what to do (with a button that copies the command or the
  NixOS line) and its sources; a hint can be hidden. The overview only says how many there
  are. See [Optimisation advice](advice.md).

## The CPUs and their load

Each slanted bar is a CPU, and it fills as far as that CPU is busy. The CPUs stand together as they
share an L3 cache or, on a hybrid processor, by kind of core. In the accent colour are those games
are steered to: the CPUs a running game is [pinned to](priorities.md), or else those the
[X3D mode](hardware.md) prefers right now. So you see whether the tuning arrives: while you play,
most of the load should be on the coloured side. Where nothing steers games, all have the accent.

The window reads the load from `/proc/stat` every two seconds, and not while it cannot be seen.
It is the load of the whole machine, not of the game alone. The curve beside the bars is the load
of each group over the last two minutes, now at the right.

## Who can change what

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

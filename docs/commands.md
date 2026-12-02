# Commands

`gamecore --help` prints this list:

```
gamecore run [--config FILE] [--dry-run] [--verbose] [--socket PATH]
                                           watch for games and apply their profiles
gamecore status [--json]                   what the running daemon is doing
gamecore scan [--config FILE] [--all]      games and Windows programs running right now;
                                           --all: every program, by the name profiles use
gamecore check [--no-hardware] [FILE]      validate a configuration file
gamecore template [NAME]                   print a ready-made part of a configuration
gamecore hardware [--json] [--config FILE] [--root DIR]
                                           the CPU and which settings fit it
gamecore advice [--json] [--all] [--root DIR]
                                           what else could be set up for games here
gamecore advice hide|unhide ID             do not show a tip, or show it again
gamecore seen [--json] [--socket PATH]     the games the daemon has seen starting, and
                                           which of them have no profile yet
gamecore seen forget KEY...                take games off that list (profile rights)
gamecore measure [--game KEY] [--rounds N] [--settle S] [--duration S] [--log FILE] [--delay S] [--json] SETTING [A B]
                                           switch a setting of the running game back and forth
                                           and compare MangoHud's frame times
gamecore restore-leftovers                 put back what a daemon that is gone had changed;
                                           the service runs it whenever the daemon ends
gamecore call [--socket PATH] [--follow] METHOD [PARAMS]
                                           ask the running daemon through its socket
```

The configuration is `/etc/gamecore/config.toml` unless `--config FILE` names another one.
Only `status`, `seen` and `call` need the running daemon; `scan`, `check` and `hardware` read the
files themselves (`scan` both configuration files), and `advice` only looks at the machine.

## `gamecore run`

The daemon; the service runs it. `--dry-run` changes nothing and only reports what it would
do, and needs no root. `--verbose` also logs why it does what it does
([Logging](service.md#logging)).

`gamecore run --socket PATH` listens there instead of in `/run/gamecore` – also in a dry run
without root, which is how to try the socket or develop against it without touching the
system: `STATE_DIRECTORY=/tmp/gc gamecore run --dry-run --socket /tmp/gc/gamecore.sock`. Whoever
runs such a daemon may change its profiles.

## `gamecore status`

The games the daemon looks after, the profile each one has and why
([Why a game has its profile](configuration.md#why-a-game-has-its-profile)), and every
setting. `--json` gives the same as JSON.

`gamecore status` reads the current value of each setting itself, at the moment it is called.
The daemon's part, `/run/gamecore/status.json`, only holds what the daemon knows – the games, the
value it set and the value it will restore – so the answer stays true when something else changes
a setting meanwhile (say, you pick another power profile on the desktop), and the daemon has
nothing to poll for it:

```
Settings:
  power_profile          power-saver    (GameCore set performance; something else changed it since)
  sched_ext              scx_lavd/gaming (will return to none)
  split_lock_mitigate    0              (will return to 1)
  x3d_mode               cache          (will return to frequency)
```

A setting that is not written on the machine – it does nothing there (see
[Hardware](hardware.md)), the machine lacks it, or it refuses the value – is marked as such in
the game's line in the log and in `gamecore status`, with why, as the window does:
`(no effect here, not written)`, `(not available here, not written)`, `(not set here: …)`. A
game that asks for a power profile the machine does not offer is looked after as usual; only
that setting is passed over, and the status says so:

```
  power_profile          balanced       (a game wants performance, which is not set: power-profiles-daemon offers only power-saver, balanced on this machine)
```

When a game starts while another runs that outdoes one of its wishes, its line in the log says
whose value has its way: `balanced profile (performance of World of Warcraft (wow.exe) wins)`.

While GameMode is in use, the status says that first ([GameMode](gamemode.md)). Under the
settings it says how many optimisation hints there are ([Optimisation advice](advice.md)).

## `gamecore scan`

The games and Windows programs that are running right now, whether each one counts as a game,
and the profile or rule that decided ([How games are recognised](games.md)). It reads the
configuration and the daemon's own profile file itself, so it works without a running daemon.

`gamecore scan --all` adds every program of a regular user (uid `min_uid` and above) under the
name a game profile (`[games."KEY"]`) would use for it – the way to find the key for a native game Steam does not
start. It shows names only, never a command line.

## `gamecore seen`

The games the daemon has seen starting, last started first: their key and name, how often and
when they last started, what made them a game (Steam, a game profile, a regex profile), who
played them, and whether they have a profile of their own yet – for one without, the line
says which table to add, and one whose game profile says `ignore = true` is marked
`ignored`. The window shows the games without a profile as *Detected games* below the
profiles, and the ignored ones under *Ignored*.

```
$ gamecore seen
Games seen starting, last started first (2 of at most 500; 1 without a profile):
  Transport Fever 3 (3493540)
      4 starts, last 2 h ago, by Steam, alice; no profile: [games.3493540]
  World of Warcraft (wow.exe)
      12 starts, last 1 day ago, by regex "wine-games", alice; has a profile
```

Only real starts count: a game the daemon takes over after a restart of the service is not
counted again, and what is no game never gets on the list – an ignored program, an app
Steam calls an application or a tool, Steam's install scripts. The list is kept in
`/var/lib/gamecore/seen.json` (only root can read it; everyone asks the daemon through the
socket), at most 500 games; the one started longest ago goes first. `--json` prints the
daemon's answer as it is ([`games.seen`](protocol.md#gamesseen)).

`gamecore seen forget KEY...` takes games off the list – for a key you have no use for; it
comes back with its next start. It needs the right to change profiles.

## `gamecore check`

Validates a configuration file: an unknown key or value, an invalid pattern or a file for a
newer GameCore is an error, and the command fails
([Errors and versions](configuration.md#errors-and-versions)). For a valid file it prints a
summary, the regex profiles (`[[regex]]`) in the order they are tried, the forced settings and the free
settings, and adds a note for every setting that does not fit this machine – never an error,
since one file may serve several machines
([One configuration for several machines](hardware.md#one-configuration-for-several-machines)).
`--no-hardware` leaves those notes out; the NixOS module checks with it while the system is
built.

```
$ gamecore check config.example.toml
config.example.toml: ok (format version 1), 3 game profile(s), 2 regex profile(s); default: x3d_mode=cache, split-lock mitigation off, performance profile
regex profiles, the first that matches applies:
  priority 100   launchers          name     ignore: ^(battle\.net|agent)\.exe$
  priority 0     blizzard           name     ^(wow|heroesofthestorm_x64)\.exe$
note: disable_split_lock (set by [default]) has no effect on this machine and is not written here: this processor reports bus-lock detection only, for which the kernel warns but never slows a program down
```

## `gamecore template`

Prints a ready-made part of a configuration. There is one, `wine`: the regex profiles for
Wine and Proton games outside Steam
([Wine and Proton games outside Steam](games.md#wine-and-proton-games-outside-steam)).

## `gamecore hardware`

The processor as GameCore sees it, and for each setting whether it does something on this
machine, with the reason and the remedy ([Hardware](hardware.md)). It reads the configuration
for its `force_settings`. `--json` gives the same with stable field names. `--root DIR` reads
`DIR/sys` and `DIR/proc` instead of this machine, such as a tree from
[`tests/fixtures/hardware`](../tests/fixtures/hardware); then only a configuration named with
`--config FILE` applies.

## `gamecore advice`

What else could be set up for games on this machine ([Optimisation advice](advice.md)). It
only reads and changes nothing; run it as the user who plays, since some tips are about that
user. `hide ID` and `unhide ID` hide a hint and bring it back, `--all` shows the hidden ones
too, `--json` prints everything, and `--root DIR` reads another tree, such as one from
[`tests/fixtures/advice`](../tests/fixtures/advice).

## `gamecore measure`

Switches one setting of the running game back and forth and compares the frame times
MangoHud logs; it has a page of its own: [Measuring a setting](measuring.md).

## `gamecore restore-leftovers`

Puts back what a daemon that is gone had changed, from `/run/gamecore/restore.json`: paused
units are thawed or started, settings get their value from before the game. The service runs
it after every end of the daemon (`ExecStopPost=`); after a clean stop there is nothing left.
It reads no configuration, needs root, and refuses while a daemon answers on the socket. What
it cannot put back stays in the file for the next daemon, and it then ends with an error.
See [What guarantees the units run again](quiet.md#what-guarantees-the-units-run-again).

## `gamecore call`

`gamecore call METHOD [PARAMS]` sends one request to the running daemon through its socket
([The socket](service.md#the-socket)) and prints the result; PARAMS is a JSON object, and
[docs/protocol.md](protocol.md) lists the methods:

```
gamecore call profiles.list
gamecore call profiles.effective '{"key":"wow.exe"}'
gamecore call regex.test '{"pattern":"^wow","target":"name"}'
gamecore call profiles.set '{"profile":{"kind":"game","key":"wow.exe","x3d_mode":"frequency"}}'
gamecore call profiles.delete '{"profile":{"kind":"game","key":"wow.exe"}}'
gamecore call profiles.export '{"source":"effective"}' | jq -r .text > profiles.toml
gamecore call --follow subscribe          # one line per event, until interrupted
```

It exits with 1 on an error and with 2 when no daemon is running. `--socket PATH` asks a
daemon on another socket.

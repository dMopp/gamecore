# GameCore documentation

One page per topic. The [README](../README.md) is the short version: what GameCore does, what
has been tested where, and a quick start.

| Page | What it answers |
|---|---|
| [Installation](installation.md) | How to install, update and remove GameCore on NixOS, the Arch, Fedora and Debian families, or from source; the NixOS module and its binary cache |
| [Where each setting is set](settings.md) | The general profile in the window is `[default]` in the file; which setting can be changed in the window, in which kind of profile, and why units, free settings and pinning are limited |
| [Configuration](configuration.md) | What `/etc/gamecore/config.toml` holds, the three kinds of profile and which one wins, regex profiles, why a game has its profile, profiles made in the window |
| [How games are recognised](games.md) | Which programs count as games, the Wine template for games outside Steam, and what to do when a launcher is taken for a game |
| [Hardware: what fits your CPU](hardware.md) | Which settings do something on this machine (X3D mode, split-lock mitigation, power profile), `force_settings`, one configuration for several machines, and the rules of the detection with their sources |
| [The sched_ext scheduler](sched-ext.md) | A sched_ext scheduler per game through scx_loader: what it needs, how it is set, several games at once, what a scheduler decides itself |
| [Next to ananicy-cpp](ananicy.md) | Why turning ananicy-cpp off is better, with sources; what GameCore leaves to it while it runs, and which sched_ext schedulers it then does not start |
| [Priorities and pinning to cores](priorities.md) | CPU and I/O priority of a game's threads, the CPU weight of its systemd unit, pinning a game to cores, and when each does something |
| [Free settings](free-settings.md) | Files below `/sys` and sysctls per game, and what profiles made in the window may choose |
| [Measuring a setting](measuring.md) | `gamecore measure`: which of two values of a setting runs a game better, by the frame times MangoHud logs, and whether the difference is larger than the noise |
| [Quiet while playing](quiet.md) | systemd units frozen or stopped while a game runs (a scrub, package builds), and logind's idle inhibitor against screen blanking |
| [Optimisation advice](advice.md) | `gamecore advice`: what else could be set up for games, and where each tip comes from |
| [The window](window.md) | The pages of `gamecore-ui`, who may change what there, its keys |
| [Commands](commands.md) | Every command of `gamecore`, and how to read `gamecore status` |
| [GameMode](gamemode.md) | Why GameCore changes nothing while Feral GameMode is in use, and what you can do |
| [The service](service.md) | systemd, reload, restart and stop while a game runs, where start and stop commands run, logging, what the service is allowed to do, who may do what, the socket |
| [Socket protocol](protocol.md) | The JSON-RPC methods of the socket, for the window and for scripts |
| [Resource use](performance.md) | What the daemon and the window cost in disk space, memory and processor time on the development machine, and why the daemon costs so little |
| [Troubleshooting](troubleshooting.md) | What a message of the window or the command line means and what to do |
| [Planned features](planned.md) | Ideas for later versions |

Release notes of each version are in [releases/](releases/).

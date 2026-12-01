# Planned features

Ideas for later versions. None of them has a date, and the details may still change.

- **A condition "on battery" in a profile.** A profile part that applies only while a laptop
  runs on battery – for example a game with `power_profile = "balanced"` on battery and
  `"performance"` on AC. Today the [`battery` tip](advice.md) only points out such a case.
- **Pausing units of a user's own systemd.** The `units` table reaches units of the system
  manager only; desktop indexers such as Baloo or LocalSearch run in the user's manager
  (`systemctl --user`) and cannot be paused yet ([Quiet while playing](quiet.md#a-quieter-background)).
- **Noticing processes more cheaply, and the end of a game at once.** Today the daemon reads
  every process in `/proc` every few seconds. Reading only new processes in full and, for the
  ones it knows, only their name (`comm`), and watching a running game's processes through a
  pidfd, measured on the development machine: 35 to 45 % less processor time for the watching
  (about 0.04 % of one core), the same games recognised, and the end of a game noticed within
  0.2 ms instead of up to 3 seconds – with no new rights for the service.
- **A package in the AUR**, once the AUR takes new registrations again. Until then the Arch
  packages are attached to each [release](https://github.com/dMopp/gamecore/releases)
  ([Installation](installation.md)).

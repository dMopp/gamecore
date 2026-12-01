# Planned features

Ideas for later versions. None of them has a date, and the details may still change.

- **A condition "on battery" in a profile.** A profile part that applies only while a laptop
  runs on battery – for example a game with `power_profile = "balanced"` on battery and
  `"performance"` on AC. Today the [`battery` tip](advice.md) only points out such a case.
- **Pausing units of a user's own systemd.** The `units` table reaches units of the system
  manager only; desktop indexers such as Baloo or LocalSearch run in the user's manager
  (`systemctl --user`) and cannot be paused yet ([Quiet while playing](quiet.md#a-quieter-background)).
- **A package in the AUR**, once the AUR takes new registrations again. Until then the Arch
  packages are attached to each [release](https://github.com/dMopp/gamecore/releases)
  ([Installation](installation.md)).

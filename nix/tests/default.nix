# System tests. Run one with: nix build .#checks.x86_64-linux.<name> -L
{ self, pkgs }:

{
  # Boots a NixOS VM with services.gamecore and plays through start, end, restart, crash and stop
  # of the daemon with sham games. See vm.py for the scenarios.
  vm = pkgs.testers.runNixOSTest (import ./vm.nix { inherit self; });

  # What the service and systemd agree on: readiness (Type=notify), reload instead of restart,
  # watchdog, and what the hardening leaves the daemon. See systemd.py.
  systemd = pkgs.testers.runNixOSTest (import ./systemd.nix { inherit self; });

  # GameCore next to a real Feral GameMode: it steps aside while a game is registered there, and
  # asks GameMode through systemd-run from inside the hardened service. See gamemode.nix.
  gamemode = pkgs.testers.runNixOSTest (import ./gamemode.nix { inherit self; });

  # The daemon's socket and the second configuration layer: who may read and write, a change
  # reaches a running game at once and survives a restart, misbehaving clients. See socket.py.
  socket = pkgs.testers.runNixOSTest (import ./socket.nix { inherit self; });

  # power_profile: each profile of power-profiles-daemon is set and put back, the strongest of
  # several games wins, a change reaches a running game, and a profile the machine does not
  # offer is passed over with a remark. See power-profile.py.
  power-profile = pkgs.testers.runNixOSTest (import ./power-profile.nix { inherit self; });

  # scx_scheduler: the real scx_loader starts and stops real sched_ext schedulers for the games,
  # puts back what ran before, keeps the first game's scheduler when several run, and survives
  # a restart and a kill of the service. See sched-ext.py.
  sched-ext = pkgs.testers.runNixOSTest (import ./sched-ext.nix { inherit self; });

  # Free settings: a sysfs file and a sysctl set and put back under the hardened unit, the first
  # game decides, restart, kill -9 and reload, and the socket refusing them. See free-settings.py.
  free-settings = pkgs.testers.runNixOSTest (import ./free-settings.nix { inherit self; });

  # A quieter background and no screen blanking: systemd units frozen and stopped for the games
  # and continued after the last one, also across restart and kill -9 of the service, and
  # logind's idle inhibitor held while a game wants it. See quiet.py.
  quiet = pkgs.testers.runNixOSTest (import ./quiet.nix { inherit self; });

  # gamecore measure: a setting switched back and forth under a sham game through the daemon,
  # the faster value found in a stand-in for MangoHud's log, and the profile back after the end,
  # Ctrl+C, kill -9 and a restart of the service. See measure.py.
  measure = pkgs.testers.runNixOSTest (import ./measure.nix { inherit self; });

  # Priorities and cores of a game's threads: nice, I/O priority and pinning set for every thread
  # and child, new ones followed, and put back after the game, a restart, a kill -9 and a new
  # profile; pinning refused outside a game's own profile. See cores-priorities.py.
  cores-priorities = pkgs.testers.runNixOSTest (import ./cores-priorities.nix { inherit self; });

  # The module validates services.gamecore.settings while the system is built.
  invalid-configuration = import ./invalid-configuration.nix { inherit self pkgs; };
}

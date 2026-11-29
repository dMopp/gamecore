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

  # The module validates services.gamecore.settings while the system is built.
  invalid-configuration = import ./invalid-configuration.nix { inherit self pkgs; };
}

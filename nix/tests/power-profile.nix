# NixOS VM test: the setting power_profile. The scenarios are in power-profile.py.
#
#   offered      `gamecore hardware` and the socket name the profiles power-profiles-daemon
#                offers, read from the real daemon
#   waking       power-profiles-daemon stopped and started by GameCore's call, 40 times
#   each         each of the three profiles is set for its game and put back afterwards;
#                "keep" changes nothing; `performance = true` is still read
#   several      with several games at once the strongest profile wins
#   change       another profile for a running game is switched at once (through the socket)
#   by hand      a profile chosen by hand while a game runs stays
#   missing      a profile the machine does not offer is passed over with a remark
#
# power-profiles-daemon runs with its test driver, which adds "performance" to the two profiles
# a VM has anyway; the last scenario takes the test driver away again. Without the daemon the
# CPU governor would stand in, but a VM has no CPU frequency driver: that way is covered by
# unit tests only.
{ self }:

{ pkgs, lib, ... }:

let
  # A "game": a process that does nothing until it is killed (same as in vm.nix).
  shamGame = pkgs.writeCBin "shamgame" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # gc-game UNIT ARGV0 [ARG...] - a sham game of bob with that command line
  game = pkgs.writeShellScriptBin "gc-game" ''
    set -eu
    unit=$1
    shift
    exec systemd-run --quiet --collect --unit="$unit" --uid=bob --property=Type=exec \
      --setenv=WAYLAND_DISPLAY=wayland-gc \
      ${pkgs.bash}/bin/bash -c 'exec -a "$0" ${shamGame}/bin/shamgame "$@"' "$@"
  '';
in
{
  name = "gamecore-power-profile";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 1024;
    virtualisation.cores = 2;

    users.users = {
      # may change profiles: a member of wheel
      alice = {
        isNormalUser = true;
        uid = 1000;
        extraGroups = [ "wheel" ];
      };
      # plays
      bob = {
        isNormalUser = true;
        uid = 1001;
      };
    };

    services.power-profiles-daemon.enable = true;
    security.polkit.enable = true;
    systemd.services.power-profiles-daemon.environment.POWER_PROFILE_DAEMON_FAKE_DRIVER = "1";

    environment.systemPackages = [ game ];

    services.gamecore = {
      enable = true;
      settings = {
        poll_interval = 1;
        grace = 1;
        games = {
          "quick.exe".power_profile = "performance";
          "medium.exe".power_profile = "balanced";
          "saver.exe".power_profile = "power-saver";
          "any.exe".power_profile = "keep";
          # the older spelling, as in configurations written before power_profile
          "legacy.exe".performance = true;
          "off.exe".performance = false;
        };
      };
    };
  };

  testScript = builtins.readFile ./power-profile.py;
}

# NixOS VM test: a quieter background and no screen blanking while playing. The scenarios are
# in quiet.py.
#
#   check       `gamecore check` and `gamecore hardware` name the units and the inhibitor
#   one game    a service is frozen, another stopped, one that does not run is left alone;
#               afterwards the frozen one is thawed and only the one that ran is started
#   started     a unit that starts during the game is paused too and continued after it
#   two games   a unit goes on only once the last game that wanted it has ended
#   restart     a restart of the service and a kill -9 while a game runs continue the units,
#               and the new daemon pauses them again for the game it takes over
#   oneshot     a running oneshot service cannot be frozen: said why, not touched
#   idle        logind's idle inhibitor is held while a game wants it, also across a restart
#               and a kill -9; with only an idle service that ignores it, it is "no effect"
#
# All of it under the hardened unit of the module: that the unit lets the daemon freeze, stop
# and start units through systemctl and take an inhibitor through systemd-inhibit is part of
# what is tested.
{ self }:

{ pkgs, lib, ... }:

let
  # A "game": a process that does nothing until it is killed (same as in vm.nix).
  shamGame = pkgs.writeCBin "shamgame" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # gc-game UNIT ARGV0 - a sham game of bob with that command line
  game = pkgs.writeShellScriptBin "gc-game" ''
    set -eu
    exec systemd-run --quiet --collect --unit="$1" --uid=bob --property=Type=exec \
      ${pkgs.bash}/bin/bash -c 'exec -a "$0" ${shamGame}/bin/shamgame' "$2"
  '';

  # idle services by the name of their process: the same sham under another name
  idleSham = name: pkgs.runCommand "sham-${name}" { } ''
    mkdir -p $out/bin
    cp ${shamGame}/bin/shamgame $out/bin/${name}
  '';

  # a background job: a service whose process counts up in a file while it is not frozen
  counter = pkgs.writeShellScript "gc-counter" ''
    n=0
    while true; do n=$((n + 1)); echo $n > /run/$1.count; sleep 0.2; done
  '';
  job = description: extra: {
    inherit description;
    serviceConfig = {
      ExecStart = "${counter} %N";
    } // extra;
  };
in
{
  name = "gamecore-quiet";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 1024;
    virtualisation.cores = 2;

    users.users = {
      alice = {
        isNormalUser = true;
        uid = 1000;
        extraGroups = [ "wheel" ];
      };
      bob = {
        isNormalUser = true;
        uid = 1001;
      };
    };

    environment.systemPackages = [ game (idleSham "swayidle") (idleSham "hypridle") ];

    # not started at boot; the test starts them
    systemd.services = {
      gc-scrub = job "a stand-in for a file system scrub" { };
      gc-build = job "a stand-in for package builds" { };
      gc-lazy = job "a job that does not run while the game does" { };
      gc-oneshot = job "a oneshot job" {
        Type = "oneshot";
        TimeoutStartSec = "infinity";
      };
    };

    services.gamecore = {
      enable = true;
      settings = {
        poll_interval = 1;
        grace = 1;
        default = {
          x3d_mode = "keep";
          disable_split_lock = false;
          power_profile = "keep";
        };
        games = {
          "quiet.exe" = {
            units = {
              "gc-scrub.service" = "frozen";
              "gc-build.service" = "stopped";
              "gc-lazy.service" = "stopped";
            };
          };
          "second.exe".units."gc-scrub.service" = "frozen";
          "oneshot.exe".units."gc-oneshot.service" = "frozen";
          "missing.exe".units."gc-missing.service" = "stopped";
          "pad.exe".inhibit_idle = true;
        };
      };
    };
  };

  testScript = builtins.readFile ./quiet.py;
}

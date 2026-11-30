# NixOS VM test: gamecore measure (A/B measurement, design 28). The scenarios are in measure.py.
#
#   measure     transparent huge pages switched between always and never under a sham game
#               through the daemon (overrides.set); the frame times of a stand-in for MangoHud's
#               log depend on that value, and the measurement finds the faster one
#   advice      the result is a tip of gamecore advice, until the profile has the value
#   Ctrl+C      an interrupted measurement leaves the game with its profile
#   kill -9     so does a killed one: the override ends with its connection
#   restart     a restart of the service ends it too; the new daemon knows of no override
#   no log      without a MangoHud log the command says what to set, and changes nothing
#   who         a user outside wheel may not measure
#   unit        a systemd unit (table units) is frozen for one value, and running again after
#               an interrupted measurement
#
# A VM has no X3D driver, so the setting switched is a free setting; everything else about the
# switching is the same for x3d_mode. All of it under the hardened unit of the module.
{ self }:

{ pkgs, lib, ... }:

let
  # A "game": a process that does nothing until it is killed (same as in vm.nix).
  shamGame = pkgs.writeCBin "shamgame" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # gc-game UNIT ARGV0 - a sham game of alice with that command line
  game = pkgs.writeShellScriptBin "gc-game" ''
    set -eu
    exec systemd-run --quiet --collect --unit="$1" --uid=alice --property=Type=exec \
      ${pkgs.bash}/bin/bash -c 'exec -a "$0" ${shamGame}/bin/shamgame' "$2"
  '';

  # gc-mangohud UNIT [SECONDS] - alice's stand-in for MangoHud logging into her home
  mangohud = pkgs.writeShellScriptBin "gc-mangohud" ''
    set -eu
    exec systemd-run --quiet --collect --unit="$1" --uid=alice --property=Type=exec \
      ${pkgs.python3}/bin/python3 ${./fake-mangohud.py} /home/alice meas.exe ''${2:-3600}
  '';

  thp = "/sys/kernel/mm/transparent_hugepage/enabled";
in
{
  name = "gamecore-measure";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 1024;
    virtualisation.cores = 2;

    users.users = {
      # plays, and may change settings: a member of wheel
      alice = {
        isNormalUser = true;
        uid = 1000;
        extraGroups = [ "wheel" ];
      };
      # may not
      bob = {
        isNormalUser = true;
        uid = 1001;
      };
    };

    environment.systemPackages = [ game mangohud ];

    # a stand-in for a background job; not started at boot, the test starts it
    systemd.services.gc-busy = {
      description = "a stand-in for a background job";
      serviceConfig.ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
    };

    services.gamecore = {
      enable = true;
      # the measurement is built in only with the feature `measure`; the packages leave it out
      package = pkgs.callPackage ../package.nix { features = [ "measure" ]; };
      settings = {
        poll_interval = 1;
        grace = 1;
        # only transparent huge pages change
        default = {
          x3d_mode = "keep";
          disable_split_lock = false;
          power_profile = "keep";
        };
        games = {
          "meas.exe".sysfs.${thp} = "always";
          # offers "never" as a choice outside the declarative file, and the unit
          "other.exe" = {
            sysfs.${thp} = "never";
            units."gc-busy.service" = "frozen";
          };
        };
      };
    };
  };

  testScript = builtins.readFile ./measure.py;
}

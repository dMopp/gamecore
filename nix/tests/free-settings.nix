# NixOS VM test: free settings, a sysfs file and a sysctl named in the declarative file. The
# scenarios are in free-settings.py.
#
#   check       `gamecore check` lists them and notes what the machine cannot take
#   one game    transparent huge pages and vm.compaction_proactiveness are set, and put back
#   several     the game that started first decides; "keep" asks for nothing
#   restart     a restart of the service and a kill -9 while a game runs leave nothing behind
#   reload      a changed value reaches the running game, a setting no longer named goes back
#   socket      the socket refuses free settings in every form; an override keeps them
#   refused     a sysctl of the service's own network namespace and a file without write
#               permission are not available and not written
#   capability  a sysctl whose handler asks for CAP_SYS_ADMIN is said to be not available
#               before a game wants it, found out by the service without changing it
#   one file    two names of one file (/sys/block and /sys/class/block) are one setting:
#               the first game keeps it, one value is put back, also after kill -9; a
#               profile that names it twice is refused by `gamecore check`
#
# All of it under the hardened unit of the module: that the unit lets the daemon write below
# /sys and /proc/sys is part of what is tested.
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

  thp = "/sys/kernel/mm/transparent_hugepage/enabled";
in
{
  name = "gamecore-free-settings";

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

    environment.systemPackages = [ game ];

    services.gamecore = {
      enable = true;
      settings = {
        poll_interval = 1;
        grace = 1;
        # only the free settings change
        default = {
          x3d_mode = "keep";
          disable_split_lock = false;
          power_profile = "keep";
          sysctl."vm.compaction_proactiveness" = 0;
        };
        games = {
          "thp.exe".sysfs.${thp} = "always";
          "other.exe" = {
            sysfs.${thp} = "never";
            sysctl."vm.compaction_proactiveness" = "keep";
          };
          # the service has a network namespace of its own (PrivateNetwork=)
          "net.exe".sysctl."net.core.somaxconn" = 1234;
          # a sysfs file that cannot be written at all (mode 0444)
          "ro.exe".sysfs."/sys/kernel/mm/transparent_hugepage/hpage_pmd_size" = "4096";
          # its handler asks for CAP_SYS_ADMIN, which the service does not keep
          "numa.exe".sysctl."kernel.numa_balancing" = 1;
          # one file of the disk by two names
          "ra1.exe".sysfs."/sys/block/vda/queue/read_ahead_kb" = 1024;
          "ra2.exe".sysfs."/sys/class/block/vda/queue/read_ahead_kb" = 2048;
        };
      };
    };
  };

  testScript = builtins.readFile ./free-settings.py;
}

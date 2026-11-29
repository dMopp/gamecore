# NixOS VM test: the daemon's socket and the second configuration layer. The scenarios are in
# socket.py.
#
#   rights       the socket is open to everyone, the daemon's own file is not
#   permission   reading as an ordinary user; writing as a member of wheel and as root is
#                allowed, as anyone else it is refused
#   effect       a running game gets a changed profile at once, without start or stop command
#   persistence  the change survives a restart of the service
#   robustness   clients that hang, flood or send rubbish do not delay the scan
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

  # gc-rogue-client MODE - a client that misbehaves, see the script
  rogueClient = pkgs.writeScriptBin "gc-rogue-client" ''
    #!${pkgs.python3}/bin/python3
    ${builtins.readFile ./socket-rogue-client.py}
  '';
in
{
  name = "gamecore-socket";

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
      # plays, and may only read
      bob = {
        isNormalUser = true;
        uid = 1001;
      };
    };

    # The setting the test watches: the power profile, as in systemd.nix.
    services.power-profiles-daemon.enable = true;
    security.polkit.enable = true;
    systemd.services.power-profiles-daemon.environment.POWER_PROFILE_DAEMON_FAKE_DRIVER = "1";

    environment.systemPackages = [ game rogueClient pkgs.jq ];

    services.gamecore = {
      enable = true;
      settings = {
        poll_interval = 1;
        grace = 2;
        games."one.exe" = {
          name = "One";
          start = "echo start >> /tmp/gc-commands";
          stop = "echo stop >> /tmp/gc-commands";
        };
      };
    };
  };

  testScript = builtins.readFile ./socket.py;
}

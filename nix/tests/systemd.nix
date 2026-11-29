# NixOS VM test: what the GameCore service and systemd agree on. The scenarios are in systemd.py.
#
#   readiness   Type=notify, and the boot does not wait for power-profiles-daemon
#   reload      a changed configuration is loaded by the running daemon (reloadTriggers), a
#               changed unit restarts it
#   watchdog    a daemon that hangs is killed and started again
#   hardening   what the sandbox still lets the daemon do, and what `systemd-analyze security`
#               makes of it
{ self }:

{ pkgs, lib, ... }:

let
  # A "game": a process that does nothing until it is killed (same as in vm.nix).
  shamGame = pkgs.writeCBin "shamgame" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # gc-game UNIT ARGV0 [ARG...] - a sham game of alice with that command line
  game = pkgs.writeShellScriptBin "gc-game" ''
    set -eu
    unit=$1
    shift
    exec systemd-run --quiet --collect --unit="$unit" --uid=alice --property=Type=exec \
      --setenv=WAYLAND_DISPLAY=wayland-gc \
      ${pkgs.bash}/bin/bash -c 'exec -a "$0" ${shamGame}/bin/shamgame "$@"' "$@"
  '';

  baseSettings = {
    poll_interval = 1;
    grace = 2;
    games."one.exe".name = "One";
  };
in
{
  name = "gamecore-systemd";

  nodes.machine =
    { config, ... }:
    let
      # Everything in the unit that restricts the service, as options for systemd-run: a command
      # started with them runs in the same sandbox as the daemon.
      notSandbox = [
        "Type" "NotifyAccess" "WatchdogSec" "ExecStart" "ExecReload"
        "ExecStopPost" "Restart" "RestartSec" "RuntimeDirectory" "RuntimeDirectoryPreserve"
        "Environment"
      ];
      toValue = v: if lib.isBool v then lib.boolToString v else toString v;
      # A list is several lines in the unit file, which systemd adds up. Handed over as
      # properties only the system call filter adds up; the other lists must be one value.
      toLines =
        name: v:
        let
          values = map toValue (lib.toList v);
        in
        if name == "SystemCallFilter" then values else [ (lib.concatStringsSep " " values) ];
      sandbox = lib.concatLists (
        lib.mapAttrsToList (
          name: v: map (single: "--property=${name}=${single}") (toLines name v)
        ) (lib.filterAttrs (name: _: !(lib.elem name notSandbox)) config.systemd.services.gamecore.serviceConfig)
      );
      likeService = pkgs.writeShellScriptBin "gc-like-service" ''
        exec systemd-run --quiet --wait --pipe --collect ${lib.escapeShellArgs sandbox} "$@"
      '';
    in
    {
      imports = [ self.nixosModules.default ];

      virtualisation.memorySize = 1024;
      virtualisation.cores = 2;
      system.switch.enable = true;

      users.users.alice = {
        isNormalUser = true;
        uid = 1000;
      };

      # As on a desktop: installed, started through the bus when someone asks for it, and
      # ordered after multi-user.target by its own unit.
      services.power-profiles-daemon.enable = true;
      security.polkit.enable = true;
      systemd.services.power-profiles-daemon.environment.POWER_PROFILE_DAEMON_FAKE_DRIVER = "1";

      environment.systemPackages = [ game likeService ];

      services.gamecore = {
        enable = true;
        settings = baseSettings;
      };
      # The unit for systems without this module; the test compares it with the module's.
      environment.etc."gc-example.service".source = ../../data/gamecore.service;

      # Only the configuration differs: the running daemon must load it.
      specialisation.changed.configuration.services.gamecore.settings = lib.mkForce (
        baseSettings
        // {
          games = {
            "one.exe".name = "One";
            "two.exe" = {
              name = "Two";
              disable_split_lock = false;
            };
          };
          regex = [
            {
              name = "three";
              pattern = "^three\\.exe$";
            }
          ];
        }
      );

      # The unit differs (another command line): the service must be restarted.
      specialisation.verbose.configuration.services.gamecore.verbose = true;
    };

  testScript = builtins.readFile ./systemd.py;
}

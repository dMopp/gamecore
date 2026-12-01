# NixOS VM test: the setting scx_scheduler (sched_ext), with the real scx_loader and real
# schedulers. The scenarios are in sched-ext.py.
#
#   offered      `gamecore hardware` and the socket name the schedulers scx_loader lists, and
#                per scheduler the modes it has arguments of its own for
#   waking       the call that starts an idle scx_loader through the bus is now and then lost;
#                GameCore asks again and gets the answer
#   each         a scheduler is started for its game and stopped after it when none ran before;
#                one that ran before comes back with its mode, or with its own arguments;
#                "none" stops a running one for the game; "keep" changes nothing
#   several      of several games the one that started first keeps its scheduler; a later wish
#                waits and is in the status
#   change       another mode for a running game is switched at once (through the socket)
#   restart      a restart and a kill -9 of the service with a game running
#   by hand      a scheduler switched by hand while a game runs stays
#   no modes     a mode that is no mode of the scheduler in scx_loader: the scheduler runs in
#                auto and the status says so; the socket refuses to save it with that scheduler
#   fresh        scx_loader restarted with another configuration while GameCore runs: the
#                command, the socket and the next game start have the new modes
#   missing      a scheduler scx_loader does not list, or lists but whose program is not
#                installed, is passed over with a remark - unless forced; without scx_loader
#                the setting is not applicable, with the reason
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

  # Three of the schedulers, so that scx_loader lists others whose program is not installed.
  # scx_pandemonium has no modes in scx_loader but auto. The module wants the names in
  # passthru.schedulers.
  someSchedulers = pkgs.runCommand "scx-some-schedulers"
    { passthru.schedulers = [ "scx_bpfland" "scx_lavd" "scx_pandemonium" ]; }
    ''
      mkdir -p $out/bin
      for name in scx_bpfland scx_lavd scx_pandemonium; do
        ln -s ${pkgs.scx.rustscheds}/bin/$name $out/bin/
      done
    '';
in
{
  name = "gamecore-sched-ext";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 2048;
    virtualisation.cores = 4;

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

    # scx_loader as a distribution ships it: started through the bus when first asked, no
    # scheduler of its own at boot. The module brings polkit, which scx_loader asks.
    services.scx-loader.enable = true;
    # Without a single value the module writes an empty /etc/scx_loader.toml, which scx_loader
    # refuses to start with ("The config file is empty!"). This is scx_loader's own default.
    services.scx-loader.config.default_mode = "Auto";
    services.scx-loader.schedsPackages = [ someSchedulers ];
    systemd.services.scx_loader.wantedBy = lib.mkForce [ ];

    environment.systemPackages = [ game ];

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
          "lavd.exe" = {
            scx_scheduler = "scx_lavd";
            scx_mode = "gaming";
          };
          "bpf.exe".scx_scheduler = "scx_bpfland";
          "none.exe".scx_scheduler = "none";
          "keep.exe".scx_scheduler = "keep";
          # no mode of scx_pandemonium; a declarative file may name it (one file, many machines)
          "pan.exe" = {
            scx_scheduler = "scx_pandemonium";
            scx_mode = "gaming";
          };
          # no such scheduler in scx_loader's list
          "unknown.exe".scx_scheduler = "scx_nothere";
          # in the list, but its program is not installed
          "rusty.exe".scx_scheduler = "scx_rusty";
        };
      };
    };
  };

  testScript = builtins.readFile ./sched-ext.py;
}

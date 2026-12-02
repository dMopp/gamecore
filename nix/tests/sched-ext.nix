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
#   locked       what a scheduler decides itself (nice, cores …) is not written for its game,
#                inherited or not; a profile that sets both is refused. While ananicy-cpp runs
#                with a rule that sets nice, no scheduler is started; once it stops, it is
#   x3d          the X3D mode (a stand-in for the driver's file) is set before the scheduler
#                starts and kept while it runs: another game's mode is held back; at the end
#                the scheduler goes first, the mode after it
#   missing      a scheduler scx_loader does not list, or lists but whose program is not
#                installed, is passed over with a remark - unless forced; without scx_loader
#                the setting is not applicable, with the reason
#   scx.service  scx.service (a stand-in for scx's own unit, which scxcli manages) runs a real
#                scheduler: GameCore names it in `gamecore hardware`, the socket and the advice,
#                does not wake scx_loader, and switches nothing against it, forced or not; what
#                is locked is locked for the scheduler that runs. Once it stops, GameCore
#                switches again. A scheduler started by hand is not switched against either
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

  # A stand-in for ananicy-cpp: a process of that name that does nothing. GameCore only looks
  # for the process and reads the rules below /etc/ananicy.d, as ananicy-cpp does.
  fakeAnanicy = pkgs.writeCBin "ananicy-cpp" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # Three of the schedulers, so that scx_loader lists others whose program is not installed.
  # scx_pandemonium has no modes in scx_loader but auto. The module wants the names in
  # passthru.schedulers. scx_cosmos is the second scheduler beside scx_lavd, not scx_bpfland:
  # in this VM (Linux 6.18) scx_bpfland 1.1.5 fails when it starts right after another
  # scheduler ("EDQ remove failed: -22", lib/edq.bpf.c:545, and stalls; scx_loader starts it
  # again and again). Not seen on Linux 7.3.6 on real hardware. sched-ext/scx's, not GameCore's:
  # https://github.com/sched-ext/scx/issues/4027
  someSchedulers = pkgs.runCommand "scx-some-schedulers"
    { passthru.schedulers = [ "scx_cosmos" "scx_lavd" "scx_pandemonium" ]; }
    ''
      mkdir -p $out/bin
      for name in scx_cosmos scx_lavd scx_pandemonium; do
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
    # an I/O scheduler that honours the I/O priority, switched on by the test (subtest locked)
    boot.kernelModules = [ "bfq" ];

    # ananicy-cpp, not started at boot, with a rule for some program that is no game (a line of
    # our own, in the form of CachyOS's rules): its nice reaches every scheduler as the weight.
    # Type=exec: "systemctl start" returns once the process is ananicy-cpp, not right after the
    # fork, so the test never looks for it too early
    systemd.services.ananicy-cpp.serviceConfig.ExecStart = "${fakeAnanicy}/bin/ananicy-cpp";
    systemd.services.ananicy-cpp.serviceConfig.Type = "exec";
    environment.etc."ananicy.d/10-tools/helper.rules".text = ''
      {"name": "helper", "nice": 10}
    '';

    # A stand-in for scx.service, the unit of sched-ext/scx (services/scx.service) that scxcli
    # and scxtui manage: the same name and kind of start, a real scheduler (scx_cosmos, the one
    # /etc/default/scx names upstream), not started at boot. The real one runs
    # `bash -c 'exec $SCX_SCHEDULER $SCX_FLAGS'` from /etc/default/scx; its main process is the
    # scheduler all the same. Type=exec as for ananicy-cpp above.
    systemd.services.scx = {
      description = "Start scx_scheduler (stand-in for sched-ext/scx's scx.service)";
      unitConfig.ConditionPathIsDirectory = "/sys/kernel/sched_ext";
      serviceConfig = {
        Type = "exec";
        ExecStart = "${pkgs.scx.rustscheds}/bin/scx_cosmos";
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
        # nice and the I/O priority for the game with the scheduler: nice is the scheduler's
        regex = [
          {
            name = "priorities";
            pattern = "locked\\.exe$";
            nice = -5;
            io_priority = "best-effort/0";
          }
        ];
        games = {
          "lavd.exe" = {
            scx_scheduler = "scx_lavd";
            scx_mode = "gaming";
          };
          "cosmos.exe".scx_scheduler = "scx_cosmos";
          "none.exe".scx_scheduler = "none";
          "keep.exe".scx_scheduler = "keep";
          # no mode of scx_pandemonium; a declarative file may name it (one file, many machines)
          "pan.exe" = {
            scx_scheduler = "scx_pandemonium";
            scx_mode = "gaming";
          };
          # no such scheduler in scx_loader's list
          "unknown.exe".scx_scheduler = "scx_nothere";
          # a scheduler of its own, the priorities from the regex profile below
          "locked.exe".scx_scheduler = "scx_lavd";
          # the X3D mode together with a scheduler, and another mode without one
          "x3d.exe" = {
            scx_scheduler = "scx_lavd";
            x3d_mode = "cache";
          };
          "freq.exe".x3d_mode = "frequency";
          # in the list, but its program is not installed
          "rusty.exe".scx_scheduler = "scx_rusty";
        };
      };
    };
  };

  testScript = builtins.readFile ./sched-ext.py;
}

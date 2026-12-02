# NixOS VM test: the priorities and cores of a game's threads (nice, io_priority, pin_cores).
# The scenarios are in cores-priorities.py.
#
#   detection   gamecore hardware: nice and pin_cores applicable, io_priority only with an I/O
#               scheduler that honours it - looked at again on reload
#   check       pin_cores only in a game's own profile; cores the machine lacks are a note
#   one game    every thread and every process it starts gets nice, I/O priority and cores,
#               new ones with the next scans, and all of it goes back
#   several     each game its own values; cores the machine lacks are skipped with a reason
#   restart     a restart of the service and a kill -9 while a game runs leave nothing behind
#   socket      a new profile reaches the running game; pinning in [default] is refused
#
# All of it under the hardened unit of the module: that CAP_SYS_NICE and the three calls of
# @resources let the daemon change another user's threads is part of what is tested.
{ self }:

{ pkgs, lib, ... }:

let
  # A "game" with threads: two besides the main one. SIGUSR1 starts one more thread, which
  # gives itself nice 3 and CPU 3 at once - values of its own, not inherited ones -, SIGUSR2
  # a child process; both do nothing until they are killed.
  shamGame = pkgs.writeCBin "shamgame" ''
    #define _GNU_SOURCE
    #include <pthread.h>
    #include <sched.h>
    #include <signal.h>
    #include <sys/resource.h>
    #include <unistd.h>

    static void *idle(void *unused) { for (;;) pause(); return unused; }

    static void *own(void *unused) {
      cpu_set_t set;
      CPU_ZERO(&set);
      CPU_SET(3, &set);
      sched_setaffinity(0, sizeof set, &set);
      setpriority(PRIO_PROCESS, 0, 3);
      for (;;) pause();
      return unused;
    }

    int main(void) {
      sigset_t wanted;
      sigemptyset(&wanted);
      sigaddset(&wanted, SIGUSR1);
      sigaddset(&wanted, SIGUSR2);
      /* every thread inherits the mask: only sigwait below takes the two signals */
      pthread_sigmask(SIG_BLOCK, &wanted, 0);
      pthread_t thread;
      for (int i = 0; i < 2; i++) pthread_create(&thread, 0, idle, 0);
      for (;;) {
        int signal;
        sigwait(&wanted, &signal);
        if (signal == SIGUSR1) pthread_create(&thread, 0, own, 0);
        else if (fork() == 0) for (;;) pause();
      }
    }
  '';

  # A stand-in for ananicy-cpp: a process of that name that does nothing. GameCore only looks
  # for the process and reads the rules below /etc/ananicy.d, as ananicy-cpp does.
  fakeAnanicy = pkgs.writeCBin "ananicy-cpp" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # A program that keeps one CPU busy, to measure what the CPU weight does.
  spin = pkgs.writeCBin "spin" ''
    int main(void) { volatile unsigned long n = 0; for (;;) n++; }
  '';

  # gc-scope-game UNIT ARGV0 - the same in a transient scope, which ends with its process
  scopeGame = pkgs.writeShellScriptBin "gc-scope-game" ''
    set -eu
    systemd-run --quiet --scope --unit="$1" --uid=bob \
      ${pkgs.bash}/bin/bash -c 'exec -a "$0" ${shamGame}/bin/shamgame' "$2" >/dev/null 2>&1 &
  '';

  # gc-game UNIT ARGV0 - a sham game of bob with that command line
  game = pkgs.writeShellScriptBin "gc-game" ''
    set -eu
    exec systemd-run --quiet --collect --unit="$1" --uid=bob --property=Type=exec \
      ${pkgs.bash}/bin/bash -c 'exec -a "$0" ${shamGame}/bin/shamgame' "$2"
  '';
in
{
  name = "gamecore-cores-priorities";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 1024;
    # four CPUs, so that a game can be pinned to part of them
    virtualisation.cores = 4;
    # the I/O scheduler that honours class and level, switched on by the test
    boot.kernelModules = [ "bfq" ];
    # nice orders the game against everything else only without autogroups (or with the
    # cgroup cpu controller); the VM is to show the plain case, the detection of the others
    # is a unit test
    boot.kernel.sysctl."kernel.sched_autogroup_enabled" = 0;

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
        # his own systemd runs from boot on, for a game in a unit of his own
        linger = true;
      };
    };

    environment.systemPackages = [ game scopeGame spin pkgs.util-linux pkgs.procps ];

    # ananicy-cpp with a rule for the game "ruled" (lines of our own, in the form of the
    # CachyOS rules); started by the test. Type=exec: "systemctl start" returns once the process
    # is ananicy-cpp, not right after the fork, so the test never looks for it too early
    systemd.services.ananicy-cpp.serviceConfig.ExecStart = "${fakeAnanicy}/bin/ananicy-cpp";
    systemd.services.ananicy-cpp.serviceConfig.Type = "exec";
    environment.etc."ananicy.d/00-types.types".text = ''
      {"type": "Game", "nice": 3, "latency_nice": -7}
    '';
    environment.etc."ananicy.d/10-games/test.rules".text = ''
      # a rule for the sham game, by its program name
      {"name": "ruled", "type": "Game"}
      {"name": "broken", "nice": }
    '';

    services.gamecore = {
      enable = true;
      settings = {
        poll_interval = 1;
        grace = 1;
        # only the settings of the threads change
        default = {
          x3d_mode = "keep";
          disable_split_lock = false;
          power_profile = "keep";
        };
        games = {
          "pin.exe" = {
            nice = -5;
            io_priority = "best-effort/0";
            pin_cores = "0-1";
          };
          # a CPU weight for the unit the game runs in
          "hog.exe".cpu_weight = 1000;
          "userhog.exe".cpu_weight = 1000;
          # a game ananicy-cpp has a rule for
          ruled = {
            nice = -5;
            pin_cores = "0-1";
          };
          # a game in a scope of its own, which goes with it
          "scoped.exe" = {
            nice = 5;
            cpu_weight = 200;
            pin_cores = "0-1";
          };
          # the VM's caches are all alike: there are no cores with a larger one
          "other.exe" = {
            nice = 5;
            pin_cores = "cache";
          };
        };
      };
    };
  };

  testScript = builtins.readFile ./cores-priorities.py;
}

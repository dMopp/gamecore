# NixOS VM test for the GameCore service. The scenarios are in vm.py.
#
# What the VM offers GameCore to switch:
#   split_lock_mitigate  /proc/sys/kernel/split_lock_mitigate, the real sysctl. Whether it does
#                        anything depends on the processor the VM passes through; the test
#                        configuration forces it (force_settings), see below.
#   power_profile        power-profiles-daemon over D-Bus. A VM has no platform driver, so the
#                        daemon would only offer "balanced" and "power-saver"; its own test driver
#                        (POWER_PROFILE_DAEMON_FAKE_DRIVER) adds "performance". GameCore talks to
#                        the real daemon through busctl either way.
#   x3d_mode             not present (no amd_x3d_vcache driver in a VM)
{ self }:

{ pkgs, lib, ... }:

let
  traces = "/var/lib/gc-traces";

  # A "game": a process that does nothing until it is killed. It ignores its arguments, so its
  # command line can be shaped freely (argv[0] through `exec -a`).
  shamGame = pkgs.writeCBin "shamgame" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # A program that renames itself on SIGUSR1, as Wine does after its start: it rewrites its
  # command line in place to $GC_RENAME_TO, and with $GC_RENAME_COMM set it also takes the last
  # part of that as its name (comm, PR_SET_NAME). Without $GC_RENAME_COMM only the command line
  # changes, which only a scan that reads every command line notices.
  shamRename = pkgs.writeCBin "shamrename" ''
    #include <signal.h>
    #include <stdlib.h>
    #include <string.h>
    #include <unistd.h>
    #include <sys/prctl.h>
    static volatile sig_atomic_t go;
    static void on_usr1(int sig) { (void)sig; go = 1; }
    int main(int argc, char **argv) {
      const char *to = getenv("GC_RENAME_TO");
      char *start = argv[0];
      char *end = argv[argc - 1] + strlen(argv[argc - 1]);
      signal(SIGUSR1, on_usr1);
      while (!go) pause();
      if (to) {
        size_t room = (size_t)(end - start);
        size_t length = strlen(to) < room ? strlen(to) : room;
        memset(start, 0, room);
        memcpy(start, to, length);
        if (getenv("GC_RENAME_COMM")) {
          const char *name = strrchr(to, '\\');
          prctl(PR_SET_NAME, name ? name + 1 : to, 0, 0, 0);
        }
      }
      for (;;) pause();
    }
  '';

  # gc-start-game UNIT USER exe ARGV0   - a program whose argv[0] is ARGV0
  # gc-start-game UNIT USER steam APPID - Steam's `reaper SteamLaunch AppId=APPID -- game`
  # gc-start-game UNIT USER steam-install APPID - the reaper of its install scripts (`Install=1`)
  # gc-start-game UNIT USER rename-argv ARGV0 - first `notyet…`, on SIGUSR1 the command line ARGV0
  # gc-start-game UNIT USER rename-comm ARGV0 - the same, and the name (comm) changes with it
  # Runs as a transient system service of USER; `systemctl stop UNIT` ends the game.
  startGame = pkgs.writeShellScriptBin "gc-start-game" ''
    set -eu
    unit=$1 user=$2 form=$3 value=$4
    uid=$(${pkgs.coreutils}/bin/id -u "$user")
    case "$form" in
      exe)
        set -- ${pkgs.bash}/bin/bash -c 'exec -a "$1" ${shamGame}/bin/shamgame' _ "$value"
        ;;
      steam)
        set -- ${pkgs.bash}/bin/bash -c \
          'exec -a "$HOME/.local/share/Steam/ubuntu12_32/reaper" ${shamGame}/bin/shamgame SteamLaunch "AppId=$1" -- /games/game' \
          _ "$value"
        ;;
      steam-install)
        set -- ${pkgs.bash}/bin/bash -c \
          'exec -a "$HOME/.local/share/Steam/ubuntu12_32/steamrt64/reaper" ${shamGame}/bin/shamgame SteamLaunch "AppId=$1" Install=1 -- /legacycompat/iscriptevaluator.exe' \
          _ "$value"
        ;;
      rename-argv)
        set -- ${pkgs.bash}/bin/bash -c \
          'export GC_RENAME_TO="$1"; exec -a notyet-a-program-with-room-for-a-new-name ${shamRename}/bin/shamrename' \
          _ "$value"
        ;;
      rename-comm)
        set -- ${pkgs.bash}/bin/bash -c \
          'export GC_RENAME_TO="$1" GC_RENAME_COMM=1; exec -a notyet-a-program-with-room-for-a-new-name ${shamRename}/bin/shamrename' \
          _ "$value"
        ;;
      *)
        echo "unknown form: $form" >&2
        exit 2
        ;;
    esac
    # The session variables are what a game started from a desktop session carries; vm.py expects
    # exactly these values in the environment of the start/stop commands.
    exec systemd-run --quiet --collect --unit="$unit" --uid="$user" --property=Type=exec \
      --setenv=DISPLAY=:7 \
      --setenv=WAYLAND_DISPLAY=wayland-gc \
      --setenv=XDG_RUNTIME_DIR="/run/user/$uid" \
      --setenv=DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus" \
      --setenv=XDG_CURRENT_DESKTOP=GcTest \
      --setenv=LANG=de_DE.UTF-8 \
      --setenv=PATH=/gc/gamepath:/run/current-system/sw/bin \
      --setenv=GC_ONLY_IN_GAME=secret \
      "$@"
  '';

  # Start/stop command that leaves a trace: who ran it, with which groups, cgroup and
  # environment. One file per run, ${traces}/<event>.<game>.<random>, complete once it has
  # that name. It ignores SIGTERM so that a command the daemon starts while it is being
  # stopped still shows up, instead of being killed half-way (it takes some 15 ms).
  trace = pkgs.writeShellScript "gc-trace" ''
    trap "" TERM
    c=${pkgs.coreutils}/bin
    new=$($c/mktemp ${traces}/.new.XXXXXX) || exit 1
    {
      echo "time=$($c/date +%s.%N)"
      echo "user=$($c/id -un)"
      echo "uid=$($c/id -ru)"
      echo "euid=$($c/id -u)"
      echo "gid=$($c/id -rg)"
      echo "egid=$($c/id -g)"
      echo "groups=$($c/id -Gn)"
      echo "cwd=$PWD"
      echo "cgroup=$(< /proc/self/cgroup)"
      $c/env -0 | while IFS= read -r -d "" entry; do echo "env.$entry"; done
    } > "$new"
    $c/mv "$new" "${traces}/''${GAMECORE_EVENT:-none}.''${GAMECORE_GAME:-none}.''${new##*.}"
  '';

  # services.gamecore.settings of the VM, without `force_settings` (see below)
  baseSettings = {
    # Short, so the test does not mostly wait
    poll_interval = 1;
    grace = 2;

    # Built-in defaults for the knobs: cache mode, split-lock mitigation off, performance
    default = {
      start = "${trace}";
      stop = "${trace}";
    };

    # The template for Wine games outside Steam, as a NixOS user would take it over, plus
    # a regex profile of our own. It outranks the template's catch-all (priority 0).
    regex = self.lib.templates.wine ++ [
      {
        name = "regex-games";
        pattern = "^regexgame[0-9]+\\.exe$";
        priority = 10;
        performance = false;
      }
    ];

    games = {
      # A game listed by program name
      "game.exe".name = "Testgame";

      # A game that only wants the split-lock mitigation off, to run next to another one
      "frugal.exe" = {
        name = "Frugal";
        performance = false;
      };

      # Exception: recognised, but nothing is changed
      "4242" = {
        name = "Exception";
        x3d_mode = "keep";
        disable_split_lock = false;
        performance = false;
      };

      # Not a game at all
      "4343" = {
        name = "Not a game";
        ignore = true;
      };

      # A command full of things systemd or a second shell could mangle on the way
      "chars.exe" = {
        name = "Characters";
        start = ''x="a b"; printf '%s|%s|%s|%s\n' "$GAMECORE_GAME" "$x" 'single "double"' "$$" > ${traces}/chars.out; ${pkgs.coreutils}/bin/id -un >> ${traces}/chars.out'';
        stop = "";
      };

      # Commands that take a while: the start command stays alive, the stop command needs 5 s
      "longrun.exe" = {
        name = "Longrunner";
        start = "echo $$ > ${traces}/longrun-start.pid; exec ${pkgs.coreutils}/bin/sleep 600";
        stop = "echo $$ > ${traces}/longrun-stop.begun; ${pkgs.coreutils}/bin/sleep 5; echo done > ${traces}/longrun-stop.done";
      };
    };
  };
in
{
  name = "gamecore-vm";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 1024;
    virtualisation.cores = 2;

    users.groups.gamers = { };
    users.groups.secondgroup = { };
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      extraGroups = [ "gamers" "video" ];
    };
    users.users.bob = {
      isNormalUser = true;
      uid = 1001;
      extraGroups = [ "secondgroup" ];
    };

    services.power-profiles-daemon.enable = true;
    # power-profiles-daemon asks polkit who may switch the profile; without polkit it refuses
    # even root ("Access denied")
    security.polkit.enable = true;
    systemd.services.power-profiles-daemon.environment.POWER_PROFILE_DAEMON_FAKE_DRIVER = "1";

    systemd.tmpfiles.rules = [ "d ${traces} 1777 root root -" ];
    environment.systemPackages = [ startGame ];

    services.gamecore = {
      enable = true;
      # The VM passes the host's processor through, and on most of them the detection says
      # split_lock_mitigate has no effect: the daemon would not write it. Forcing it keeps a
      # second setting the scenarios can watch, next to the power profile.
      settings = baseSettings // { force_settings = [ "disable_split_lock" ]; };
    };

    # The configuration without `force_settings`: what the daemon does on a machine where a
    # setting has no effect. vm.py starts the daemon with it for the scenarios that say so.
    specialisation.unforced.configuration = { lib, ... }: {
      services.gamecore.settings = lib.mkForce baseSettings;
    };

    # One scan a minute and no grace period: a game that ends is noticed at once only through
    # the pidfd of its process, not by a scan.
    specialisation.slow.configuration = { lib, ... }: {
      services.gamecore.settings = lib.mkForce (baseSettings // {
        force_settings = [ "disable_split_lock" ];
        poll_interval = 60;
        grace = 0;
      });
    };

    # The same system with a changed GameCore configuration. vm.py either points
    # /etc/gamecore/config.toml at this one and reloads the daemon, or activates the whole
    # specialisation the way `nixos-rebuild test` would.
    specialisation.changed.configuration.services.gamecore.settings.games = {
      # a running game gets another profile and other commands
      "game.exe" = {
        performance = false;
        start = "GC_VARIANT=new ${trace}";
        stop = "GC_VARIANT=new ${trace}";
      };
      # a Steam game that is no game any more
      "777".ignore = true;
      # a program that becomes a game
      newgame.name = "New game";
    };
  };

  testScript = builtins.readFile ./vm.py;
}

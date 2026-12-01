{ config, lib, pkgs, ... }:

let
  cfg = config.services.gamecore;
  toml = pkgs.formats.toml { };
  configFile = toml.generate "gamecore.toml" cfg.settings;
  # Validate at build time: a typo fails the rebuild instead of the service at the next boot
  checkedConfig = pkgs.runCommand "gamecore-config.toml" { } ''
    ${lib.getExe cfg.package} check --no-hardware ${configFile}
    cp ${configFile} $out
  '';
in
{
  options.services.gamecore = {
    enable = lib.mkEnableOption "GameCore, which recognises running games and tunes the system per game";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix { }";
      description = "The gamecore package.";
    };

    ui = {
      enable = lib.mkEnableOption "the GameCore window (`gamecore-ui`), installed for every user";

      package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.callPackage ./ui-package.nix { };
        defaultText = lib.literalExpression "pkgs.callPackage ./ui-package.nix { }";
        description = "The gamecore-ui package.";
      };
    };

    verbose = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Also log why GameCore does what it does (`gamecore run --verbose`, debug level in the
        journal). Meant for hunting a problem; changing it restarts the service.
      '';
    };

    settings = lib.mkOption {
      type = toml.type;
      default = { };
      example = lib.literalExpression ''
        {
          default = { x3d_mode = "cache"; disable_split_lock = true; power_profile = "performance"; };
          # regex profiles are a list, because their order matters
          regex = [
            { name = "launchers"; pattern = "^(battle\\.net|agent)\\.exe$"; priority = 100; ignore = true; }
            { name = "wine-games"; pattern = "\\.exe$"; }
          ];
          games = {
            # Steam games are keyed by AppId, everything else by program name
            "427520" = { name = "Factorio"; x3d_mode = "frequency"; };
            "wow.exe".name = "World of Warcraft";
          };
        }
      '';
      description = ''
        Contents of /etc/gamecore/config.toml; see config.example.toml in the GameCore
        repository for every key. Empty means: every game Steam starts gets the cache mode,
        split-lock mitigation off and the performance profile.

        Three kinds of profile, game > regex > general, laid over each other field by field:
        `default` (general), `regex` (a list of profiles for every program a pattern
        matches; the highest `priority` wins, on a tie the earlier list entry) and `games`
        (by Steam AppId or program name). The flake output `lib.templates.wine` is a
        ready-made `regex` list for Wine and Proton games that Steam does not start.

        `power_profile` is the profile of power-profiles-daemon a game runs with:
        `"performance"`, `"balanced"`, `"power-saver"` or `"keep"`. The older
        `performance = true` / `false` still means `"performance"` / `"keep"`.

        `scx_scheduler` is the sched_ext scheduler scx_loader runs while the game is on: a
        name scx_loader lists and finds installed (`gamecore hardware` shows them; on NixOS
        the packages of `services.scx-loader.schedsPackages`), `"none"` (none while the
        game runs) or `"keep"`, the default; `scx_mode` is its mode (`"auto"`, `"gaming"`,
        `"powersave"`, `"lowlatency"`, `"server"`). It needs `services.scx-loader.enable`
        and a kernel with sched_ext; the service needs no further rights for it.

        `nice` (-20 … 19 or `"keep"`) and `io_priority` (`"best-effort/0"` … `"/7"`,
        `"realtime/0"` … `"/7"`, `"idle"`, `"keep"`) are the CPU and I/O priority of every
        thread of the game and of what it starts. `pin_cores` (`"cache"`, `"p-cores"`, a CPU
        list such as `"0-7,16-23"`, `"keep"`) restricts a game to some cores; it is taken in
        a game's own profile only (`games.<key>.pin_cores`), never in `default` or `regex`.
        `x3d_mode = "cache"` only ranks the cores, pinning is a strict limit.
        `cpu_weight` (1 … 10000 or `"keep"`) is the CPU weight systemd gives the unit the
        game runs in, for a Steam game Steam's scope with all its games.

        `inhibit_idle = true` holds logind's idle inhibitor while the game runs, so that an
        idle service that honours it (hypridle, KDE Plasma, Noctalia, logind's IdleAction)
        does not blank or lock the screen; `gamecore hardware` says whether one does here.

        `sysfs`, `sysctl` and `units` in a profile are free settings: any file below /sys by
        its path, any sysctl by its name, with the value it has while the game runs, e.g.
        `default.sysctl."vm.compaction_proactiveness" = 0;`, and systemd units by their name
        with `"frozen"` or `"stopped"`, e.g. `default.units."btrfs-scrub@-.service" =
        "frozen";`. They are restored like the built-in settings; a unit is continued only
        if it ran. Only this file brings new ones; the window and the socket can only
        choose among the settings and values named here, or "keep". `descriptions` (a table
        by setting name) says in your words what one is for.

        `force_settings` lists settings (`"x3d_mode"`, `"disable_split_lock"`,
        `"power_profile"`, `"scx_scheduler"`, `"inhibit_idle"`) that are written although GameCore's hardware detection says they
        have no effect on the machine; `gamecore hardware` shows what it found. Naming one
        that works anyway changes nothing, so the list can be shared between machines.

        The file is checked while the system is built: an unknown key, an invalid pattern
        or a `version` newer than the package understands fails the build.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ] ++ lib.optional cfg.ui.enable cfg.ui.package;
    environment.etc."gamecore/config.toml".source = checkedConfig;

    systemd.services.gamecore = {
      description = "GameCore: per-game system tuning";
      wantedBy = [ "multi-user.target" ];
      # No After=power-profiles-daemon.service: that unit is itself ordered after
      # multi-user.target, which this service is part of. Where a distribution starts it at
      # boot the two orders would form a cycle; here it is started through the bus when first
      # asked. GameCore picks the way to the power profile when a game starts, so it does not
      # need it earlier.
      # busctl, to talk to power-profiles-daemon and scx_loader; systemd-run, to run
      # start/stop commands as units of their own, outside this service; systemctl, to pause
      # units; systemd-inhibit, for the idle inhibitor
      path = [ config.systemd.package ];
      # A changed configuration is loaded by the running daemon (SIGHUP); a restart would put
      # every setting back and apply it again under the games that are running. Only a change
      # to the unit itself, such as a new package, restarts the service.
      reloadTriggers = [ checkedConfig ];
      serviceConfig = {
        # The daemon tells systemd when it is ready (configuration loaded, running games taken
        # over, first scan done), when it reloads and when it stops. Type=notify-reload would
        # do without ExecReload, but needs systemd 253; this way one unit fits every version.
        Type = "notify";
        NotifyAccess = "main";
        # ... and that it is alive. A daemon that hangs is killed and started again, which
        # puts the settings back and takes the running games over. Two minutes, because one
        # scan may legitimately wait for the bus that long (two bus names, 25 s each, twice).
        WatchdogSec = "2min";
        ExecStart = "${lib.getExe cfg.package} run" + lib.optionalString cfg.verbose " --verbose";
        ExecReload = "${pkgs.coreutils}/bin/kill -HUP $MAINPID";
        Restart = "on-failure";
        RestartSec = 2;
        # Stopping: SIGTERM goes to the daemon alone, not to every process of the unit. On
        # its way out the daemon puts the settings back, the power profile and the sched_ext
        # scheduler through busctl - a child that would otherwise be hit by the same SIGTERM,
        # leaving the setting where the game had it. What is left when the daemon has exited
        # is killed.
        KillMode = "mixed";
        # status.json for `gamecore status`, restore.json and threads.json to clean up after
        # a crash, games.json so that the next daemon takes over the games that are running.
        # Kept across a stop as well, so that stopping and starting later behaves like a
        # restart; /run is empty after a reboot anyway.
        RuntimeDirectory = "gamecore";
        RuntimeDirectoryPreserve = "yes";
        # /var/lib/gamecore, for profiles.toml: the profiles made in the UI, which the daemon
        # writes itself. It is the one place outside /run the service may write to.
        StateDirectory = "gamecore";
        # After every end of the daemon, a failed one included: what it left changed is put
        # back - the units it paused above all - should it have died without doing so (a
        # crash, a kill, a start that fails, systemd's start limit); after a clean stop there
        # is nothing left to do. Then: the daemon removes its status and its socket when it
        # exits; should it die without doing so, neither must stay behind and stand for a
        # daemon that is not running.
        ExecStopPost = [
          "${lib.getExe cfg.package} restore-leftovers"
          "${pkgs.coreutils}/bin/rm -f %t/gamecore/status.json %t/gamecore/gamecore.sock"
        ];

        # --- Least privilege -------------------------------------------------------------
        # The daemon stays root: it reads /proc/<pid>/environ of the players' processes and
        # Steam's app manifest and app info cache in their homes, and writes root-owned files
        # in /sys and /proc/sys. Everything else root could do is taken away below. docs/service.md,
        # "What the service is allowed to do", gives the reason for every line and for every
        # option that is deliberately not set.

        # Of root's capabilities three are left: reading files regardless of their owner (the
        # manifest and app info cache in a home that is 0700, environ files that are 0400), reading the
        # environment of another user's process, and setting the priorities and cores of
        # another user's threads (nice, io_priority, pin_cores). Writing sysfs and sysctl
        # needs none: the files belong to root. Changing user is systemd's job
        # (systemd-run --uid), not ours.
        CapabilityBoundingSet = [ "CAP_DAC_READ_SEARCH" "CAP_SYS_PTRACE" "CAP_SYS_NICE" ];
        NoNewPrivileges = true;

        # File system: read-only except /run/gamecore, /var/lib/gamecore, /sys and /proc.
        # ProtectKernelTunables
        # is out of the question, it would make exactly the files read-only that the daemon
        # is there to write.
        ProtectSystem = "strict";
        ProtectHome = "read-only";
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectControlGroups = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectClock = true;
        ProtectHostname = true;

        # No network. Unix sockets remain: the system bus (busctl), systemd (systemd-run, the
        # readiness notification), user lookups, and the daemon's own socket in
        # /run/gamecore for the UI. That socket is open to everyone; who may change something
        # the daemon decides per request from the credentials the kernel gives it.
        PrivateNetwork = true;
        IPAddressDeny = "any";
        RestrictAddressFamilies = [ "AF_UNIX" ];

        # System calls: what an ordinary service needs, minus the privileged ones, minus
        # resource control, minus everything that attaches to another process. The last
        # group matters because of CAP_SYS_PTRACE above: it is wanted for reading environ
        # files, not for ptrace(). Of resource control the three calls that set a game's
        # priorities and cores are given back; the scheduling policy, memory policy and
        # resource limits stay out of reach. A refused call fails with EPERM instead of
        # killing the daemon.
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged @resources @debug"
          "~process_vm_readv process_vm_writev"
          "setpriority ioprio_set sched_setaffinity"
        ];
        SystemCallErrorNumber = "EPERM";
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        KeyringMode = "private";
      };
    };
  };
}

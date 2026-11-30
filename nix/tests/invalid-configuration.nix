# The NixOS module runs `gamecore check` on the generated configuration while the system is
# built. This check proves it: for each invalid `services.gamecore.settings` below, building the
# file that becomes /etc/gamecore/config.toml must fail, and the build log must name the problem.
# A valid configuration is built alongside, so the check cannot pass because everything fails.
{ self, pkgs }:

let
  inherit (pkgs) lib;

  # The derivation behind /etc/gamecore/config.toml of a NixOS system with these settings
  configFile = settings:
    (pkgs.nixos {
      imports = [ self.nixosModules.default ];
      services.gamecore = {
        enable = true;
        inherit settings;
      };
      system.stateVersion = lib.trivial.release;
    }).config.environment.etc."gamecore/config.toml".source;

  valid = configFile {
    default.x3d_mode = "frequency";
    default.power_profile = "balanced";
    games."game.exe".name = "Testgame";
    # the older spelling of power_profile = "performance" stays valid
    games."old.exe".performance = true;
  };

  # name -> settings and the words the error message has to contain
  invalid = {
    unknown-key = {
      settings.default.disable_splitlock = true;
      message = [ "gamecore:" "disable_splitlock" ];
    };
    unknown-value = {
      settings.default.x3d_mode = "turbo";
      message = [ "gamecore:" "turbo" ];
    };
    wrong-type = {
      settings.games."game.exe".performance = "yes";
      message = [ "gamecore:" "performance" ];
    };
    unknown-power-profile = {
      settings.games."game.exe".power_profile = "turbo";
      message = [ "gamecore:" "turbo" ];
    };
    power-profile-in-both-spellings = {
      settings.games."game.exe" = { performance = true; power_profile = "balanced"; };
      message = [ "gamecore:" "games.game.exe" "are the same setting" ];
    };
    unknown-forced-setting = {
      settings.force_settings = [ "disable_splitlock" ];
      message = [ "gamecore:" "force_settings" "disable_splitlock" ];
    };
    poll-interval-zero = {
      settings.poll_interval = 0;
      message = [ "gamecore:" "poll_interval: must be more than 0 and at most 3600 seconds" ];
    };
    name-in-default-profile = {
      settings.default.name = "All";
      message = [ "gamecore:" "default: 'name' and 'ignore' only make sense for a single game" ];
    };
  };

  check = name: case: ''
    echo "--- ${name}"
    log=${pkgs.testers.testBuildFailure (configFile case.settings)}/testBuildFailure.log
    cat "$log"
    ${lib.concatMapStringsSep "\n" (word: ''
      grep -qF -- ${lib.escapeShellArg word} "$log" \
        || { echo "FAILED ${name}: the build fails, but does not name '${word}'"; exit 1; }
    '') case.message}
  '';
in
pkgs.runCommand "gamecore-invalid-configuration" { } ''
  echo "--- valid configuration is built: ${valid}"
  grep -q 'x3d_mode = "frequency"' ${valid}
  grep -q 'power_profile = "balanced"' ${valid}
  grep -q 'performance = true' ${valid}
  ${lib.concatStringsSep "\n" (lib.mapAttrsToList check invalid)}
  touch $out
''

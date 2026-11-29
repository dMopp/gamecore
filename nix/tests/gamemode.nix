# NixOS VM test: GameCore next to a real Feral GameMode.
#
# What it shows, with the service running as root the way the module starts it:
#   - a gamemoded without a registered game does not keep GameCore from its work
#   - a game registering with GameMode makes GameCore put its settings back, warn once and say
#     so in the status; the last game leaving GameMode makes it apply the profile again
#   - GameCore's question does not start a gamemoded that was stopped
#   - a gamemoded that cannot be asked (a user without a session bus) counts as in use
#
#   - GameMode takes GameCore's value for the original one when a game registers while
#     GameCore has it set, and writes it back when the game leaves; GameCore still returns
#     to the value from before. This part needs GameCore to write split_lock_mitigate, the
#     one setting both change. A VM's processor has no split-lock detection, so GameCore
#     leaves the setting alone there and the part is skipped (the test says so); with
#     `force_settings = [ "disable_split_lock" ]` in the settings below it runs.
#
# What the VM offers GameCore to switch: the power profile (power-profiles-daemon with its
# test driver, which adds "performance"), and split_lock_mitigate as described.
#
# Use it like the other system tests (nix/tests/default.nix):
#   gamemode = pkgs.testers.runNixOSTest (import ./gamemode.nix { inherit self; });
# or on its own, from the repository:
#   nix build --impure --no-link -L --expr "let f = builtins.getFlake \"git+file://$PWD\"; in
#     f.inputs.nixpkgs.legacyPackages.x86_64-linux.testers.runNixOSTest
#       (import (f.outPath + \"/nix/tests/gamemode.nix\") { self = f; })"
{ self }:

{ pkgs, ... }:

let
  # A "game", and a stand-in for a gamemoded nobody can ask: a process that does nothing until
  # it is killed. Its command line is shaped through `exec -a`.
  shamGame = pkgs.writeCBin "shamgame" ''
    #include <unistd.h>
    int main(void) { for (;;) pause(); }
  '';

  # gc-process UNIT USER ARGV0: a process of USER whose argv[0] is ARGV0, as a transient unit
  process = pkgs.writeShellScriptBin "gc-process" ''
    set -eu
    exec systemd-run --quiet --collect --unit="$1" --uid="$2" --property=Type=exec \
      ${pkgs.bash}/bin/bash -c 'exec -a "$1" ${shamGame}/bin/shamgame' _ "$3"
  '';

  # gc-as-alice COMMAND…: run a command in alice's session, the way her own programs do
  asAlice = pkgs.writeShellScriptBin "gc-as-alice" ''
    exec ${pkgs.util-linux}/bin/runuser -u alice -- ${pkgs.coreutils}/bin/env \
      XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus "$@"
  '';
in
{
  name = "gamecore-gamemode";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    virtualisation.memorySize = 1024;
    virtualisation.cores = 2;

    programs.gamemode.enable = true;

    services.power-profiles-daemon.enable = true;
    systemd.services.power-profiles-daemon.environment.POWER_PROFILE_DAEMON_FAKE_DRIVER = "1";

    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      extraGroups = [ "gamemode" ];
      # a user manager and a session bus without anyone logging in
      linger = true;
    };
    # no session, no session bus: whatever runs as bob cannot be asked
    users.users.bob = {
      isNormalUser = true;
      uid = 1001;
    };

    environment.systemPackages = [ process asAlice ];

    services.gamecore = {
      enable = true;
      settings = {
        poll_interval = 1;
        grace = 1;
        detect_steam = false;
        # built-in profile: performance profile, split-lock mitigation off
        games."gc-game".name = "Testgame";
      };
    };
  };

  testScript = ''
    import json

    GM = "com.feralinteractive.GameMode /com/feralinteractive/GameMode com.feralinteractive.GameMode"

    def status():
        return json.loads(machine.succeed("gamecore status --json"))

    def wait_for_status(what, check):
        def ok(_):
            try:
                return check(status())
            except Exception:
                return False
        with machine.nested(f"waiting for the status: {what}"):
            retry(ok, 30)

    def split_lock():
        return machine.succeed("cat /proc/sys/kernel/split_lock_mitigate").strip()

    def journal(text):
        return int(machine.succeed(f"journalctl -u gamecore.service -o cat | grep -c -F '{text}' || true").strip())

    def clients():
        return machine.succeed(f"gc-as-alice busctl --user get-property {GM} ClientCount").strip()

    def power_profile():
        return status()["settings"]["power_profile"]["current"]

    def applied(s):
        return s["settings"]["power_profile"]["set"] == "performance"

    def gamecore_sets_split_lock(s):
        return s["settings"]["split_lock_mitigate"]["set"] == "0"

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("gamecore.service")
    machine.wait_for_file("/run/user/1000/bus")
    machine.wait_for_unit("power-profiles-daemon.service")
    original = split_lock()
    print(f"split_lock_mitigate at boot: {original}")
    assert original != "0", "the test needs a value GameCore would change"
    assert power_profile() == "balanced", status()

    with subtest("a gamemoded without a registered game does not keep GameCore from its work"):
        machine.succeed("gc-as-alice systemctl --user start gamemoded.service")
        machine.succeed("pgrep -x gamemoded -u alice")
        assert clients() == "i 0", clients()
        machine.succeed("gc-process gc-game alice gc-game")
        wait_for_status("the game with its setting", lambda s: len(s["games"]) == 1 and applied(s))
        s = status()
        assert s["gamemode"] is None, s
        assert power_profile() == "performance"
        # does GameCore write the setting GameMode writes as well? (see the head of this file)
        both = gamecore_sets_split_lock(s)
        print(f"GameCore writes split_lock_mitigate here: {both}")
        assert split_lock() == ("0" if both else original)
        assert journal("GameMode") == 0, "nothing to say about a GameMode that is not in use"

    game = machine.succeed("systemctl show -p MainPID --value gc-game.service").strip()

    with subtest("a game registering with GameMode takes the settings back, with one warning"):
        machine.succeed(f"gc-as-alice busctl --user call {GM} RegisterGameByPID ii {game} {game}")
        assert clients() == "i 1", clients()
        wait_for_status("GameMode in use", lambda s: s["gamemode"] is not None)
        s = status()
        assert s["gamemode"]["clients"] == 1, s
        assert s["gamemode"]["users"] == ["alice"], s
        assert len(s["games"]) == 1, s
        assert all(v["set"] is None and v["restore"] is None for v in s["settings"].values()), s
        assert not machine.succeed("ls /run/gamecore").count("restore.json")
        text = machine.succeed("gamecore status")
        assert text.startswith("GameMode is in use: 1 game is registered with gamemoded of alice"), text
        assert "remove 'gamemoderun' from the game's launch options" in text, text
        # several scans later it is still one warning
        machine.sleep(5)
        assert journal("GameMode is in use: 1 game is registered with gamemoded of alice") == 1
        assert journal("What you can do:") == 1
        assert journal("power_profile: performance -> balanced (restored)") == 1
        assert power_profile() == "balanced"
        print(machine.succeed("journalctl -u gamecore.service -o cat | grep -F -A12 'GameMode is in use'"))

    with subtest("the last game leaving GameMode applies the profile again"):
        machine.succeed(f"gc-as-alice busctl --user call {GM} UnregisterGameByPID ii {game} {game}")
        assert clients() == "i 0", clients()
        wait_for_status("GameMode out of use", lambda s: s["gamemode"] is None and applied(s))
        assert power_profile() == "performance"
        assert journal("GameMode is no longer in use: GameCore applies the profiles of the running games again") == 1
        machine.succeed("pgrep -x gamemoded -u alice")
        # GameMode has written back the 0 it took for the original value (the journal of
        # pkexec shows the call); GameCore knows better what to return to
        if both:
            assert split_lock() == "0"
            gamemode_wrote = int(machine.succeed("journalctl -o cat | grep -c 'procsysctl split_lock_mitigate 0' || true").strip())
            assert gamemode_wrote >= 1, "GameMode did not write the sysctl back, so this run does not show what it is meant to"
            assert status()["settings"]["split_lock_mitigate"]["restore"] == original, status()
        else:
            print("SKIPPED: GameMode writing back GameCore's value - GameCore does not write split_lock_mitigate on this machine")

    with subtest("asking does not start a gamemoded that was stopped"):
        machine.succeed("gc-as-alice systemctl --user stop gamemoded.service")
        machine.fail("pgrep -x gamemoded")
        machine.sleep(5)
        machine.fail("pgrep -x gamemoded")
        s = status()
        assert s["gamemode"] is None and applied(s), s

    with subtest("a gamemoded that cannot be asked counts as in use"):
        machine.succeed("gc-process gc-mute bob /usr/bin/gamemoded")
        wait_for_status("GameMode assumed in use", lambda s: s["gamemode"] is not None)
        s = status()
        assert s["gamemode"]["clients"] is None, s
        assert s["gamemode"]["users"] == ["bob"], s
        assert all(v["set"] is None for v in s["settings"].values()), s
        assert journal("GameMode may be in use: gamemoded is running for bob") == 1
        assert machine.succeed("gamecore status").startswith("GameMode may be in use: gamemoded is running for bob"), "status"
        machine.succeed("systemctl stop gc-mute.service")
        wait_for_status("GameMode out of use again", lambda s: s["gamemode"] is None and applied(s))

    with subtest("in the end the setting is back at the value from before GameCore and GameMode"):
        machine.succeed("systemctl stop gc-game.service")
        wait_for_status("no game", lambda s: len(s["games"]) == 0)
        wait_for_status("the power profile from before", lambda s: s["settings"]["power_profile"]["current"] == "balanced")
        machine.wait_until_succeeds(f"test \"$(cat /proc/sys/kernel/split_lock_mitigate)\" = {original}", timeout=30)
        # ... and it stays there: nothing writes it late
        machine.sleep(3)
        assert split_lock() == original, f"split_lock_mitigate ends with {split_lock()}, at boot it was {original}"
        assert power_profile() == "balanced"
        print(machine.succeed("journalctl -u gamecore.service -o cat | grep -F -e split_lock -e power_profile -e GameMode | grep -v -F '  - '"))
  '';
}

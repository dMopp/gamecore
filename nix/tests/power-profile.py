# System test: the setting power_profile (set-up: power-profile.nix).
#
# Expected: docs/protocol.md ("What version 2 changed") and docs/hardware.md ("Power profile"). The test
# aborts at the first failure: the steps build on each other.
#
# alice is a member of wheel and may change profiles, the games belong to bob.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
PPD = (
    "org.freedesktop.UPower.PowerProfiles /org/freedesktop/UPower/PowerProfiles "
    "org.freedesktop.UPower.PowerProfiles"
)
ALL = ["performance", "balanced", "power-saver"]


def journal() -> str:
    return machine.succeed(f"journalctl -u {SERVICE} -o cat --no-pager")


def lines(pattern: str) -> list[str]:
    return [line for line in journal().splitlines() if re.search(pattern, line)]


def wait_for(description: str, condition: Callable[[], bool], timeout: float = 20.0) -> None:
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if condition():
            return
        time.sleep(0.25)
    raise Exception(f"did not happen within {timeout:.0f} s: {description}\n{journal()[-3000:]}")


def profile() -> str:
    """The profile that power-profiles-daemon reports right now."""
    answer = machine.succeed(f"busctl --system get-property {PPD} ActiveProfile")
    return answer.strip().split('"')[1]


def choose(name: str) -> None:
    """Choose the profile by hand, as through the switch of the desktop environment."""
    machine.succeed(f"busctl --system set-property {PPD} ActiveProfile s {name}")
    assert profile() == name


def call(user: str, method: str, parameters: dict[str, Any] | None = None) -> tuple[int, str]:
    argument = shlex.quote(json.dumps(parameters or {}))
    return machine.execute(f"runuser -u {user} -- gamecore call {method} {argument} 2>&1")


def result(user: str, method: str, parameters: dict[str, Any] | None = None) -> Any:
    status, output = call(user, method, parameters)
    assert status == 0, f"{method} as {user}: status {status}\n{output}"
    return json.loads(output)


def refused(user: str, method: str, parameters: dict[str, Any], error: str) -> None:
    status, output = call(user, method, parameters)
    assert status == 1 and f"({error}," in output, f"{method} as {user}: status {status}\n{output}"


def setting() -> dict[str, Any]:
    return result("bob", "status")["settings"]["power_profile"]


def count(event: str, game: str) -> int:
    return len(lines(rf"^game {event}: {re.escape(game)}\.exe"))


def start_game(game: str) -> None:
    before = count("started", game)
    machine.succeed(f"gc-game gc-{game} 'C:\\Game\\{game}.exe'")
    wait_for(f"game {game}.exe recognised", lambda: count("started", game) == before + 1)


def end_game(game: str) -> None:
    before = count("ended", game)
    machine.succeed(f"systemctl stop gc-{game}")
    wait_for(f"game {game}.exe ended", lambda: count("ended", game) == before + 1)


def main_pid() -> str:
    return machine.succeed(f"systemctl show -p MainPID --value {SERVICE}").strip()


machine.wait_for_unit("multi-user.target")
machine.wait_for_unit("power-profiles-daemon.service")
wait_for("daemon ready", lambda: len(lines(r"^settings now: ")) == 1, 60)

with subtest("Offered: hardware names the profiles of power-profiles-daemon"):
    raw = machine.succeed(f"busctl --system --json=short get-property {PPD} Profiles").strip()
    machine.log(f"Profiles according to busctl: {raw}")
    assert result("bob", "hello")["protocol"] == 2
    # the daemon asks the bus only once it is ready
    wait_for(
        "the daemon knows the three profiles",
        lambda: result("bob", "hardware")["settings"]["power_profile"].get("values") == ALL,
    )
    state = result("bob", "hardware")["settings"]["power_profile"]
    assert state["state"] == "applicable" and state["profile_key"] == "power_profile", state
    command = json.loads(machine.succeed("gamecore hardware --json"))["settings"]
    assert command["power_profile"]["values"] == ALL, command
    assert "values" not in command["split_lock_mitigate"], command
    assert "-> offers: performance, balanced, power-saver" in machine.succeed("gamecore hardware")
    assert result("bob", "status")["settings"]["power_profile"]["support"]["values"] == ALL
    # only power_profile is given out, even where the file still says performance
    listing = result("bob", "profiles.list")
    assert listing["builtin"]["power_profile"] == "performance" and "performance" not in listing["builtin"], listing
    listed = {p["key"]: p for p in listing["profiles"]}
    assert all("performance" not in p for p in listed.values()), listing
    assert listed["legacy.exe"]["power_profile"] == "performance", listing
    assert listed["off.exe"]["power_profile"] == "keep", listing
    assert listed["saver.exe"]["power_profile"] == "power-saver", listing
    assert 'power_profile = "performance"' in result("bob", "profiles.export", {"source": "config"})["text"]
    assert profile() == "balanced"

with subtest("Waking: the call that starts a stopped power-profiles-daemon through the bus"):
    # GameCore gives it a few seconds and asks once more without an answer (as scx_loader,
    # whose waking call is lost now and then; power-profiles-daemon lost none of 80)
    for attempt in range(40):
        machine.succeed("systemctl stop power-profiles-daemon.service")
        begin = time.monotonic()
        woken = json.loads(machine.succeed("gamecore hardware --json"))["settings"]["power_profile"]
        took = time.monotonic() - begin
        assert woken["state"] == "applicable" and woken.get("values") == ALL, f"attempt {attempt}: {woken}"
        if took > 2:
            machine.log(f"attempt {attempt}: asked again, {took:.1f} s")
    assert profile() == "balanced"

with subtest("Each profile is set for its game and put back afterwards"):
    # (game, profile before the game, profile during the game); legacy.exe says performance = true
    for game, before, expected in [
        ("quick", "balanced", "performance"),
        ("medium", "power-saver", "balanced"),
        ("saver", "balanced", "power-saver"),
        ("legacy", "power-saver", "performance"),
    ]:
        choose(before)
        start_game(game)
        wait_for(f"{game}: profile {expected}", lambda: profile() == expected, 5)
        state = setting()
        assert (state["set"], state["restore"]) == (expected, before) and "skipped" not in state, state
        restored = len(lines(rf"^power_profile: {expected} -> {before} \(restored\)"))
        end_game(game)
        wait_for(f"{game}: back to {before}", lambda: profile() == before, 5)
        assert len(lines(rf"^power_profile: {expected} -> {before} \(restored\)")) == restored + 1
        assert setting()["set"] is None
    # "keep" and performance = false: the profile stays as it is
    for game in ["any", "off"]:
        choose("power-saver")
        start_game(game)
        time.sleep(2)
        assert profile() == "power-saver", f"{game}.exe has changed the profile"
        state = setting()
        assert state["set"] is None and "skipped" not in state, state
        end_game(game)
        assert profile() == "power-saver"

with subtest("Several games at once: the strongest profile wins"):
    choose("balanced")
    start_game("any")
    assert profile() == "balanced"
    start_game("saver")
    wait_for("only saver: power-saver", lambda: profile() == "power-saver", 5)
    start_game("medium")
    wait_for("medium added: balanced", lambda: profile() == "balanced", 5)
    start_game("quick")
    wait_for("quick added: performance", lambda: profile() == "performance", 5)
    assert setting()["restore"] == "balanced"
    # always the strongest of the remaining ones
    end_game("quick")
    wait_for("without quick: balanced", lambda: profile() == "balanced", 5)
    end_game("medium")
    wait_for("without medium: power-saver", lambda: profile() == "power-saver", 5)
    # the last game with a wish ends: back to the state before the first
    end_game("saver")
    wait_for("without saver: balanced again", lambda: profile() == "balanced", 5)
    assert setting()["set"] is None
    end_game("any")

with subtest("Another profile for a running game is switched at once"):
    choose("balanced")
    start_game("quick")
    wait_for("quick: performance", lambda: profile() == "performance", 5)
    pid = main_pid()

    def change(value: dict[str, Any]) -> Any:
        return result("alice", "profiles.set", {"profile": {"kind": "game", "key": "quick.exe", **value}})

    begin = time.monotonic()
    was_set = change({"power_profile": "power-saver"})
    assert was_set["overrides"] is True and was_set["profile"]["power_profile"] == "power-saver", was_set
    # at once: not only with the next scan after poll_interval
    wait_for("switched to power-saver", lambda: profile() == "power-saver", 5)
    machine.log(f"change in effect after {time.monotonic() - begin:.2f} s")
    change({"power_profile": "balanced"})
    wait_for("switched to balanced", lambda: profile() == "balanced", 5)
    # the older spelling as input: read, answered in the new one
    old = change({"performance": True})
    assert old["profile"]["power_profile"] == "performance" and "performance" not in old["profile"], old
    wait_for("switched to performance", lambda: profile() == "performance", 5)
    refused(
        "alice",
        "profiles.set",
        {"profile": {"kind": "game", "key": "quick.exe", "performance": True, "power_profile": "balanced"}},
        "invalid_profile",
    )
    refused(
        "alice",
        "profiles.set",
        {"profile": {"kind": "game", "key": "quick.exe", "power_profile": "turbo"}},
        "invalid_profile",
    )
    assert profile() == "performance"
    file = machine.succeed("cat /var/lib/gamecore/profiles.toml")
    assert 'power_profile = "performance"' in file and "performance =" not in file, file
    # "keep": nobody wants anything any more, the profile goes to the state before the game
    change({"power_profile": "keep"})
    wait_for("back to balanced", lambda: profile() == "balanced", 5)
    assert setting()["set"] is None
    fields = result("bob", "status")["games"][0]["why"]["fields"]
    assert fields["power_profile"] == {"kind": "game", "key": "quick.exe"} and "performance" not in fields, fields
    # the own entry gone: the declarative one applies again
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "quick.exe"}})
    wait_for("performance again", lambda: profile() == "performance", 5)
    assert count("started", "quick") - count("ended", "quick") == 1, "the game ran through"
    assert main_pid() == pid, "no restart"
    end_game("quick")
    wait_for("balanced after the game", lambda: profile() == "balanced", 5)

with subtest("Chosen by hand: the profile stays, at the end and when the wish changes"):
    choose("balanced")
    start_game("quick")
    wait_for("quick: performance", lambda: profile() == "performance", 5)
    choose("power-saver")
    end_game("quick")
    time.sleep(2)
    assert profile() == "power-saver", "the profile chosen by hand was overwritten"
    assert len(lines(r"^power_profile: left at 'power-saver' \(changed by someone else while a game was running\)$")) == 1

    # chosen by hand during the game, then the wish of the game changes
    start_game("quick")
    wait_for("quick: performance", lambda: profile() == "performance", 5)
    choose("balanced")
    result("alice", "profiles.set", {"profile": {"kind": "game", "key": "quick.exe", "power_profile": "power-saver"}})
    wait_for(
        "journal names the profile that was left alone",
        lambda: len(lines(r"^power_profile: left at 'balanced' .*'power-saver' is not set$")) == 1,
    )
    time.sleep(2)
    assert profile() == "balanced"
    end_game("quick")
    time.sleep(2)
    assert profile() == "balanced"
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "quick.exe"}})

with subtest("Not offered: a profile the machine does not have is a note with a reason"):
    # without the test driver power-profiles-daemon offers only balanced and power-saver in the VM
    machine.succeed(
        "mkdir -p /run/systemd/system/power-profiles-daemon.service.d && "
        "printf '[Service]\\nUnsetEnvironment=POWER_PROFILE_DAEMON_FAKE_DRIVER\\n' "
        "> /run/systemd/system/power-profiles-daemon.service.d/without-test-driver.conf && "
        "systemctl daemon-reload && systemctl restart power-profiles-daemon.service"
    )
    wait_for(
        "power-profiles-daemon answers again",
        lambda: machine.execute(f"busctl --system get-property {PPD} ActiveProfile")[0] == 0,
    )
    raw = machine.succeed(f"busctl --system --json=short get-property {PPD} Profiles").strip()
    machine.log(f"Profiles without the test driver: {raw}")
    assert '"performance"' not in raw and '"balanced"' in raw, raw
    assert profile() == "balanced"
    fewer = ["balanced", "power-saver"]
    # the command looks when it is called; the daemon with the next reload
    assert json.loads(machine.succeed("gamecore hardware --json"))["settings"]["power_profile"]["values"] == fewer
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for(
        "the daemon knows only two profiles any more",
        lambda: result("bob", "hardware")["settings"]["power_profile"].get("values") == fewer,
    )

    checked = machine.succeed("gamecore check /etc/gamecore/config.toml")
    machine.log(checked)
    note = [line for line in checked.splitlines() if line.startswith('note: power_profile = "performance"')]
    assert len(note) == 1, checked
    assert 'game "legacy.exe", game "quick.exe"' in note[0], note
    assert "is skipped on this machine, which offers only balanced, power-saver" in note[0], note

    start_game("quick")
    wait_for("the status names the skipped wish", lambda: "skipped" in setting(), 5)
    state = setting()
    assert state["set"] is None and state["current"] == "balanced", state
    assert state["skipped"]["value"] == "performance", state
    # in the order in which power-profiles-daemon names its profiles
    assert state["skipped"]["reason"] in (
        "power-profiles-daemon offers only power-saver, balanced on this machine",
        "power-profiles-daemon offers only balanced, power-saver on this machine",
    ), state
    assert "a game wants performance, which is not set" in machine.succeed("gamecore status")
    # a second game with a profile that exists: the strongest wish applies, nothing takes
    # its place
    start_game("saver")
    time.sleep(3)
    assert profile() == "balanced", "a weaker wish was set as a substitute"
    # said once, not with every scan, and no warning
    assert len(lines(r"^power_profile: 'performance' is not set: power-profiles-daemon offers only")) == 1
    assert lines(r"cannot set 'performance'") == [], journal()[-2000:]
    end_game("quick")
    wait_for("only saver left: power-saver", lambda: profile() == "power-saver", 5)
    assert "skipped" not in setting()
    end_game("saver")
    wait_for("back to balanced", lambda: profile() == "balanced", 5)
    assert machine.succeed(f"systemctl show -p NRestarts --value {SERVICE}").strip() == "0"
    assert machine.succeed(f"systemctl is-active {SERVICE}").strip() == "active"

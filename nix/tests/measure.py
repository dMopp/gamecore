# System test: gamecore measure (set-up: measure.nix).
#
# Expected: docs/measuring.md and docs/protocol.md (overrides.set, overrides.clear).
# The test aborts at the first failure: the steps build on each other.
#
# alice plays and is a member of wheel; bob is not.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
THP = "/sys/kernel/mm/transparent_hugepage/enabled"
MEASURE = f"gamecore measure --game meas.exe --settle 1 --duration 3 {THP} always never"


def journal(unit: str = SERVICE) -> str:
    return machine.succeed(f"journalctl -u {unit} -o cat --no-pager")


def lines(pattern: str) -> list[str]:
    return [line for line in journal().splitlines() if re.search(pattern, line)]


def wait_for(description: str, condition: Callable[[], bool], timeout: float = 30.0) -> None:
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if condition():
            return
        time.sleep(0.25)
    raise Exception(f"did not happen within {timeout:.0f} s: {description}\n{journal()[-3000:]}")


def thp() -> str:
    """The word in brackets: what transparent huge pages are set to."""
    text = machine.succeed(f"cat {THP}")
    marked = re.search(r"\[(\w+)\]", text)
    assert marked is not None, text
    return marked.group(1)


def status() -> Any:
    return json.loads(machine.succeed("runuser -u bob -- gamecore call status"))


def override() -> Any:
    games = status()["games"]
    return games[0].get("override") if games else None


def as_alice(command: str) -> tuple[int, str]:
    return machine.execute(
        f"runuser -u alice -- env HOME=/home/alice bash -c {shlex.quote(command)} 2>&1"
    )


def in_background(unit: str, command: str) -> None:
    """A measurement of alice's as a unit of its own, to be interrupted or killed."""
    machine.succeed(
        f"systemd-run --quiet --unit={unit} --uid=alice --property=Type=exec "
        f"--setenv=HOME=/home/alice {command}"
    )


def unit_result(unit: str) -> tuple[str, str]:
    """(state, exit status) of a unit that has finished."""
    state = machine.succeed(f"systemctl show -P ActiveState {unit}").strip()
    code = machine.succeed(f"systemctl show -P ExecMainStatus {unit}").strip()
    return state, code


def start_logging(unit: str = "gc-log") -> None:
    machine.succeed(f"gc-mangohud {unit}")
    wait_for(
        "the log is written",
        lambda: machine.execute("ls /home/alice/meas.exe_*.csv")[0] == 0,
    )


def stop_logging(unit: str = "gc-log") -> None:
    machine.succeed(f"systemctl stop {unit}")
    machine.succeed("rm -f /home/alice/meas.exe_*.csv")


machine.wait_for_unit(SERVICE)
machine.succeed("echo madvise > " + THP)
assert thp() == "madvise"

with subtest("the game gets its profile: always"):
    machine.succeed("gc-game gc-meas 'C:\\Game\\meas.exe'")
    wait_for("always", lambda: thp() == "always")

with subtest("who: a user outside wheel may not measure"):
    code, output = machine.execute(f"runuser -u bob -- {MEASURE} 2>&1")
    assert code == 1, f"{code}\n{output}"
    assert "only root and members of the group wheel may switch settings" in output, output
    assert thp() == "always"

with subtest("no log: the command says what MangoHud needs, and changes nothing"):
    code, output = as_alice(f"{MEASURE} --wait 2")
    assert code == 1, f"{code}\n{output}"
    for words in [
        "No MangoHud log is being written",
        "/home/alice",
        "Shift_L+F2",
        "log_interval=0",
        "GameCore changes nothing in MangoHud's configuration",
        "no MangoHud log appeared",
        "the game has its profile again",
    ]:
        assert words in output, f"{words!r} missing:\n{output}"
    wait_for("always again", lambda: thp() == "always")
    assert override() is None
    assert machine.execute("ls /home/alice/.config/MangoHud")[0] != 0, "nothing was written there"

with subtest("measure: the faster value is found, and the profile applies afterwards"):
    start_logging()
    code, output = as_alice(f"{MEASURE} --rounds 3 --json")
    assert code == 0, f"{code}\n{output}"
    # stdout is the JSON alone; what is said for people went to stderr, which is mixed in here
    record = json.loads(output[output.index("{\n") : output.rindex("}") + 1])
    print(json.dumps(record["comparisons"], indent=1))
    assert record["game"] == "meas.exe", record
    assert record["verdict"] == {"better": "a"}, record["verdict"]
    mean = record["comparisons"][0]
    assert mean["measure"] == "mean" and mean["rounds"] == 3, mean
    # never is 5 ms against 4 ms for always: B 25 % slower, give or take what the VM adds
    assert 10 < mean["change"] < 40, mean
    assert all(stretch["figures"]["every_frame"] for stretch in record["stretches"]), record
    assert [(s["round"], s["side"]) for s in record["stretches"]] == [
        (0, "a"), (0, "b"), (1, "b"), (1, "a"), (2, "a"), (2, "b")
    ]
    assert "measured better" in record["summary"], record["summary"]
    assert "The override is cleared" in output, output
    assert thp() == "always"
    assert override() is None
    # the daemon switched, as it says; and nothing went into its file
    assert len(lines(r"^temporary override for meas\.exe by uid 1000: .*=never")) == 3
    assert lines(r"^temporary override for meas\.exe ended \(cleared\)")
    machine.fail("test -e /var/lib/gamecore/profiles.toml")
    saved = json.loads(machine.succeed("cat /home/alice/.local/state/gamecore/measurements.json"))
    assert len(saved) == 1 and saved[0]["verdict"] == {"better": "a"}, saved

with subtest("advice: the result is told, and the profile has the value already"):
    code, output = as_alice("gamecore advice --json")
    assert code == 0, output
    tips = {tip["id"]: tip for tip in json.loads(output)["tips"]}
    measured = tips["measured"]
    assert measured["outcome"] == "fine", measured
    assert "always measured better than never" in measured["found"], measured
    assert measured["found"].endswith("its profile has it"), measured

with subtest("Ctrl+C: an interrupted measurement leaves the game with its profile"):
    in_background("gc-measure-int", MEASURE)
    wait_for("B is measured", lambda: thp() == "never")
    machine.succeed("systemctl kill -s INT gc-measure-int")
    wait_for("the measurement ended", lambda: unit_result("gc-measure-int")[0] != "active")
    assert unit_result("gc-measure-int")[1] == "130", unit_result("gc-measure-int")
    assert "Interrupted: nothing was saved" in journal("gc-measure-int")
    wait_for("always again", lambda: thp() == "always", timeout=5)
    assert override() is None

with subtest("kill -9: the override ends with the connection"):
    in_background("gc-measure-kill", MEASURE)
    wait_for("B is measured", lambda: thp() == "never")
    machine.succeed("systemctl kill -s KILL gc-measure-kill")
    wait_for("always again", lambda: thp() == "always", timeout=5)
    assert override() is None
    assert lines(r"^temporary override for meas\.exe ended \(its connection closed\)")

with subtest("restart: the service ends the override, the new daemon knows of none"):
    in_background("gc-measure-restart", MEASURE)
    wait_for("B is measured", lambda: thp() == "never")
    machine.succeed(f"systemctl restart {SERVICE}")
    machine.wait_for_unit(SERVICE)
    wait_for("the measurement gave up", lambda: unit_result("gc-measure-restart")[0] != "active")
    assert unit_result("gc-measure-restart")[1] == "1", unit_result("gc-measure-restart")
    said = journal("gc-measure-restart")
    assert "the daemon was stopped or restarted" in said, said
    assert "Nothing was saved" in said, said
    wait_for("always again", lambda: thp() == "always", timeout=10)
    assert override() is None
    # only the first measurement was kept
    saved = json.loads(machine.succeed("cat /home/alice/.local/state/gamecore/measurements.json"))
    assert len(saved) == 1, saved

with subtest("unit: a systemd unit is frozen for one value, and runs again afterwards"):
    def freezer() -> str:
        return machine.succeed("systemctl show -P FreezerState gc-busy").strip()

    machine.succeed("systemctl start gc-busy")
    assert freezer() == "running"
    in_background(
        "gc-measure-unit",
        "gamecore measure --game meas.exe --settle 1 --duration 3 gc-busy.service frozen keep",
    )
    wait_for("A: the unit is frozen", lambda: freezer() == "frozen")
    machine.succeed("systemctl kill -s INT gc-measure-unit")
    wait_for("the measurement ended", lambda: unit_result("gc-measure-unit")[0] != "active")
    assert unit_result("gc-measure-unit")[1] == "130", unit_result("gc-measure-unit")
    wait_for("the unit runs again", lambda: freezer() == "running", timeout=10)
    assert machine.succeed("systemctl is-active gc-busy").strip() == "active"
    assert override() is None
    # inhibit_idle is no value to measure
    code, output = as_alice("gamecore measure --game meas.exe inhibit_idle true false")
    assert code == 1 and "inhibit_idle is not measured" in output, f"{code}\n{output}"
    machine.succeed("systemctl stop gc-busy")

with subtest("after the game, transparent huge pages are as before it"):
    stop_logging()
    machine.succeed("systemctl stop gc-meas")
    wait_for("madvise again", lambda: thp() == "madvise")

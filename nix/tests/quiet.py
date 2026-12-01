# System test: a quieter background and no screen blanking while playing (set-up: quiet.nix).
#
# Expected: docs/quiet.md ("A quieter background", "No screen blanking while playing", "What the
# service needs for it") and docs/protocol.md. The test aborts at the first failure: the
# steps build on each other.
#
# The games belong to bob. gc-scrub, gc-build and gc-lazy are background jobs; quiet.exe
# freezes the first, stops the second and the third, second.exe freezes the first as well.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
CONFIG = "/etc/gamecore/config.toml"
SCRUB, BUILD, LAZY, ONESHOT = (f"gc-{name}.service" for name in ["scrub", "build", "lazy", "oneshot"])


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


def unit(name: str) -> str:
    """running, frozen or stopped, as systemd has it."""
    shown = machine.succeed(f"systemctl show -p ActiveState,FreezerState --value {name}").split()
    active, freezer = shown[0], shown[1]
    if freezer.startswith("frozen"):
        return "frozen"
    return "running" if active in ("active", "activating") else "stopped"


def units() -> tuple[str, str, str]:
    return unit(SCRUB), unit(BUILD), unit(LAZY)


def counting(name: str) -> bool:
    """Does the job's process get to run?"""
    path = f"/run/{name.removesuffix('.service')}.count"
    before = machine.succeed(f"cat {path}").strip()
    time.sleep(1)
    return machine.succeed(f"cat {path}").strip() != before


def call(user: str, method: str, parameters: dict[str, Any] | None = None) -> tuple[int, str]:
    argument = shlex.quote(json.dumps(parameters or {}))
    return machine.execute(f"runuser -u {user} -- gamecore call {method} {argument} 2>&1")


def result(user: str, method: str, parameters: dict[str, Any] | None = None) -> Any:
    status, output = call(user, method, parameters)
    assert status == 0, f"{method} as {user}: status {status}\n{output}"
    return json.loads(output)


def settings() -> dict[str, Any]:
    return result("bob", "status")["settings"]


def count(event: str, game: str) -> int:
    return len(lines(rf"^game {event}: {re.escape(game)}\.exe"))


def start_game(game: str) -> None:
    before = count("started", game)
    machine.succeed(f"gc-game game-{game} 'C:\\Game\\{game}.exe'")
    wait_for(f"game {game}.exe recognised", lambda: count("started", game) == before + 1)


def end_game(game: str) -> None:
    before = count("ended", game)
    machine.succeed(f"systemctl stop game-{game}")
    wait_for(f"game {game}.exe ended", lambda: count("ended", game) == before + 1)


def main_pid() -> str:
    return machine.succeed(f"systemctl show -p MainPID --value {SERVICE}").strip()


def show(prop: str) -> str:
    return machine.succeed(f"systemctl show -p {prop} --value {SERVICE}").strip()


def leftovers() -> bool:
    return machine.execute("test -e /run/gamecore/restore.json")[0] == 0


DECLARED = ""  # the declarative file, read once the machine is up


def break_config() -> None:
    """A configuration the daemon cannot load, as after a botched update."""
    machine.succeed(f"rm {CONFIG} && echo 'this is = = not toml' > {CONFIG}")


def mend_config() -> None:
    machine.succeed(f"rm {CONFIG} && cat > {CONFIG} <<'TOML'\n{DECLARED}\nTOML")


def limit_starts() -> None:
    """systemd's start limit, reached after three starts: with RestartSec=2 the default (five
    within ten seconds) is never reached by a daemon that fails at once, it would go on
    starting it every two seconds."""
    machine.succeed(
        "mkdir -p /run/systemd/system/gamecore.service.d && printf '[Unit]\\nStartLimitIntervalSec=120\\n"
        "StartLimitBurst=3\\n' > /run/systemd/system/gamecore.service.d/limit.conf"
        f" && systemctl daemon-reload && systemctl reset-failed {SERVICE}"
    )


def start_again() -> None:
    """Back to the daemon of the test: the file it was given, no limit, started."""
    mend_config()
    machine.succeed(
        "rm -rf /run/systemd/system/gamecore.service.d && systemctl daemon-reload"
        f" && systemctl reset-failed {SERVICE} && systemctl start {SERVICE}"
    )


def inhibitors() -> list[str]:
    """The idle inhibitors GameCore holds, as logind lists them."""
    listed = machine.succeed("systemd-inhibit --list --no-legend --no-pager")
    return [line for line in listed.splitlines() if "GameCore" in line and "idle" in line]


def held() -> bool:
    return len(inhibitors()) == 1


machine.wait_for_unit("multi-user.target")
wait_for("daemon ready", lambda: len(lines(r"^settings now: ")) == 1, 60)
DECLARED = machine.succeed(f"cat {CONFIG}")
machine.succeed(f"systemctl start {SCRUB} {BUILD}")
IDLE = ("running", "running", "stopped")
assert units() == IDLE, units()
assert counting(SCRUB)

with subtest("check and hardware: the units and the inhibitor"):
    checked = machine.succeed(f"gamecore check {CONFIG}")
    machine.log(checked)
    assert f'  units  {SCRUB} = "frozen": game "quiet.exe", game "second.exe"' in checked, checked
    assert "note: units gc-missing.service is skipped on this machine: there is no unit gc-missing.service here" in checked, checked
    hardware = machine.succeed("gamecore hardware")
    machine.log(hardware)
    assert re.search(r"units\s+applicable\s+systemd can freeze and stop units here \(unified cgroup hierarchy, cgroup v2\)", hardware), hardware
    assert re.search(r"idle_inhibitor\s+applicable\s+no idle service GameCore knows runs right now", hardware), hardware
    state = settings()
    assert state[SCRUB]["current"] == "running" and state[SCRUB]["set"] is None, state[SCRUB]
    assert state["idle_inhibitor"]["current"] == "off", state["idle_inhibitor"]

with subtest("one game: frozen, stopped, and one that does not run left alone"):
    start_game("quiet")
    wait_for("paused", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    assert not counting(SCRUB), "the frozen job still runs"
    state = settings()
    assert (state[SCRUB]["set"], state[SCRUB]["restore"]) == ("frozen", "running"), state[SCRUB]
    assert (state[BUILD]["set"], state[BUILD]["restore"]) == ("stopped", "running"), state[BUILD]
    assert state[LAZY]["restore"] == "stopped", state[LAZY]
    assert lines(rf"^{re.escape(SCRUB)}: running -> frozen$"), journal()[-2000:]
    assert lines(rf"^{re.escape(BUILD)}: running -> stopped$"), journal()[-2000:]
    end_game("quiet")
    wait_for("continued", lambda: units() == IDLE, 10)
    assert counting(SCRUB), "the thawed job does not run"
    assert lines(rf"^{re.escape(SCRUB)}: frozen -> running \(restored\)$")
    assert not lines(rf"{re.escape(LAZY)}: .* -> running"), "a unit that did not run was started"
    assert machine.execute("test -e /run/gamecore/restore.json")[0] != 0, "restore.json left behind"

with subtest("started during the game: paused too, and continued after it"):
    machine.succeed(f"systemctl stop {SCRUB}")
    start_game("quiet")
    wait_for("the running one paused", lambda: units() == ("stopped", "stopped", "stopped"), 5)
    # a timer would start these now
    machine.succeed(f"systemctl start {SCRUB} {LAZY}")
    wait_for("paused as well", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    assert settings()[LAZY]["restore"] == "running", settings()[LAZY]
    end_game("quiet")
    wait_for("both continued", lambda: units() == ("running", "running", "running"), 10)
    machine.succeed(f"systemctl stop {LAZY}")
    assert units() == IDLE

with subtest("two games: a unit goes on once the last game that wanted it has ended"):
    start_game("quiet")
    wait_for("paused", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    start_game("second")
    end_game("quiet")
    wait_for("the builds go on", lambda: unit(BUILD) == "running", 10)
    time.sleep(2)
    assert unit(SCRUB) == "frozen", "the scrub went on while second.exe still wants it"
    end_game("second")
    wait_for("the scrub goes on", lambda: units() == IDLE, 10)

with subtest("restart and kill -9 while a game runs: continued, then paused again"):
    start_game("quiet")
    wait_for("paused", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    old = main_pid()
    machine.succeed(f"systemctl restart {SERVICE}")
    assert main_pid() != old
    assert lines(rf"^{re.escape(SCRUB)}: frozen -> running \(restored\)$")
    wait_for("taken over and paused again", lambda: units() == ("frozen", "stopped", "stopped"), 10)
    assert lines(r"^taking over from the previous run, no start command: quiet\.exe")
    old = main_pid()
    machine.succeed(f"kill -9 {old}")
    # the dead daemon put nothing back; ExecStopPost (gamecore restore-leftovers) did, before
    # systemd started the next one
    wait_for("systemd started a new daemon", lambda: main_pid() not in ("0", old), 20)
    wait_for(
        "the leftovers were continued, once",
        lambda: len(lines(rf"^restoring {re.escape(SCRUB)} to 'running' \(left over from a previous run\)$")) == 1
        and len(lines(rf"^restoring {re.escape(BUILD)} to 'running' \(left over from a previous run\)$")) == 1,
    )
    wait_for("paused again for the running game", lambda: units() == ("frozen", "stopped", "stopped"), 10)
    end_game("quiet")
    wait_for("continued", lambda: units() == IDLE, 10)
    assert machine.execute("test -e /run/gamecore/restore.json")[0] != 0, "restore.json left behind"

with subtest("killed and left stopped: the units run again without a daemon"):
    start_game("quiet")
    wait_for("paused", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    machine.succeed(f"systemctl kill -s KILL {SERVICE} && systemctl stop {SERVICE}")
    wait_for("the service is down", lambda: show("ActiveState") in ("inactive", "failed"), 10)
    wait_for("continued without a daemon", lambda: units() == IDLE, 10)
    assert not leftovers(), "restore.json left behind"
    time.sleep(3)
    assert show("ActiveState") in ("inactive", "failed") and units() == IDLE
    # started again, the daemon takes the game over and pauses the units again
    machine.succeed(f"systemctl start {SERVICE}")
    wait_for("paused again", lambda: units() == ("frozen", "stopped", "stopped"), 10)
    end_game("quiet")
    wait_for("continued", lambda: units() == IDLE, 10)

with subtest("crash loop up to the start limit: the units run again"):
    start_game("quiet")
    wait_for("paused", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    limit_starts()
    # killed, and every new daemon fails at once: a configuration it cannot load
    break_config()
    restored = len(lines(rf"^restoring {re.escape(SCRUB)} to 'running'"))
    machine.succeed(f"kill -9 {main_pid()}")
    wait_for("systemd gave up", lambda: show("Result") == "start-limit-hit", 60)
    assert show("ActiveState") == "failed"
    assert units() == IDLE, units()
    assert not leftovers(), "restore.json left behind"
    assert len(lines(rf"^restoring {re.escape(SCRUB)} to 'running'")) == restored + 1
    assert lines(r"/etc/gamecore/config\.toml"), journal()[-2000:]
    start_again()
    wait_for("the game taken over and paused again", lambda: units() == ("frozen", "stopped", "stopped"), 10)
    end_game("quiet")
    wait_for("continued", lambda: units() == IDLE, 10)

with subtest("a configuration that no longer loads, then a restart: the units run again"):
    start_game("quiet")
    wait_for("paused", lambda: units() == ("frozen", "stopped", "stopped"), 5)
    limit_starts()
    break_config()
    status, output = machine.execute(f"systemctl restart {SERVICE}")
    machine.log(f"restart with a broken configuration: {status} {output}")
    wait_for("continued", lambda: units() == IDLE, 10)
    wait_for("systemd gave up", lambda: show("Result") == "start-limit-hit", 60)
    assert units() == IDLE and not leftovers()
    start_again()
    wait_for("paused again", lambda: units() == ("frozen", "stopped", "stopped"), 10)
    end_game("quiet")
    wait_for("continued", lambda: units() == IDLE, 10)

with subtest("oneshot: a running oneshot service cannot be frozen; said why, not touched"):
    machine.succeed(f"systemctl start --no-block {ONESHOT}")
    wait_for("the oneshot runs", lambda: unit(ONESHOT) == "running", 10)
    # what systemd itself says to a freeze of it
    status, said = machine.execute(f"systemctl freeze {ONESHOT} 2>&1")
    machine.log(f"systemctl freeze of a running oneshot: {status}: {said}")
    assert status != 0 and "pending job" in said, said
    start_game("oneshot")
    wait_for("skipped with the reason", lambda: "skipped" in settings().get(ONESHOT, {}), 10)
    skipped = settings()[ONESHOT]["skipped"]
    assert "oneshot service" in skipped["reason"] and '"stopped"' in skipped["reason"], skipped
    assert unit(ONESHOT) == "running"
    end_game("oneshot")
    machine.succeed(f"systemctl stop {ONESHOT}")

with subtest("idle: the inhibitor is held while a game wants it, across restart and kill -9"):
    assert not inhibitors(), inhibitors()
    start_game("pad")
    wait_for("held", held, 5)
    machine.log(machine.succeed("systemd-inhibit --list --no-pager"))
    state = settings()["idle_inhibitor"]
    assert (state["current"], state["set"], state["restore"]) == ("on", "on", "off"), state
    assert "no screen blanking" in result("bob", "status")["games"][0]["profile"]
    machine.succeed(f"systemctl restart {SERVICE}")
    wait_for("held again by the new daemon", held, 10)
    old = main_pid()
    machine.succeed(f"kill -9 {old}")
    wait_for("systemd started a new daemon", lambda: main_pid() not in ("0", old), 20)
    wait_for("held once, by the new daemon", held, 10)
    end_game("pad")
    wait_for("released", lambda: not inhibitors(), 5)

with subtest("idle: no effect where only an idle service runs that ignores it"):
    machine.succeed("systemd-run --quiet --collect --unit=gc-swayidle --uid=bob swayidle")
    hardware = machine.succeed("gamecore hardware")
    assert re.search(r"idle_inhibitor\s+no effect\s+the idle service of the session ignores logind's idle inhibitor: swayidle", hardware), hardware
    start_game("pad")
    wait_for("skipped with the reason", lambda: "skipped" in settings()["idle_inhibitor"], 10)
    skipped = settings()["idle_inhibitor"]["skipped"]
    assert skipped["reason"].startswith("no effect here: the idle service of the session ignores"), skipped
    profile = result("bob", "status")["games"][0]["profile"]
    assert "no screen blanking (no effect here: " in profile and profile.endswith(", not written)"), profile
    assert not inhibitors(), "taken although it does nothing"
    end_game("pad")
    # hypridle honours it: with it as well, the inhibitor is taken
    machine.succeed("systemd-run --quiet --collect --unit=gc-hypridle --uid=bob hypridle")
    start_game("pad")
    wait_for("held", held, 5)
    end_game("pad")
    wait_for("released", lambda: not inhibitors(), 5)
    machine.succeed("systemctl stop gc-swayidle gc-hypridle")

# nothing went wrong on the way
assert not lines(r"cannot set"), lines(r"cannot set")

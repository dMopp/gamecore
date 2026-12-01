# System test: priorities and cores of a game's threads (set-up: cores-priorities.nix).
#
# Expected: docs/priorities.md, docs/service.md ("What the service is allowed to do"),
# docs/hardware.md and docs/protocol.md. The test aborts at the first failure: the steps build
# on each other.
#
# alice is a member of wheel and may change profiles, the games belong to bob.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
CONFIG = "/etc/gamecore/config.toml"
ALL_CPUS = "0-3"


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


def call(user: str, method: str, parameters: dict[str, Any] | None = None) -> tuple[int, str]:
    argument = shlex.quote(json.dumps(parameters or {}))
    return machine.execute(f"runuser -u {user} -- gamecore call {method} {argument} 2>&1")


def result(user: str, method: str, parameters: dict[str, Any] | None = None) -> Any:
    status, output = call(user, method, parameters)
    assert status == 0, f"{method} as {user}: status {status}\n{output}"
    return json.loads(output)


def game_pid(game: str) -> str:
    return machine.succeed(f"systemctl show -p MainPID --value gc-{game}").strip()


def tids(pid: str) -> list[str]:
    """The threads of a process and of every process it started."""
    pids = [pid] + machine.succeed(f"pgrep -P {pid} || true").split()
    found: list[str] = []
    for one in pids:
        found += machine.succeed(f"ls /proc/{one}/task").split()
    return sorted(found, key=int)


def nice(tid: str) -> str:
    # field 19 of stat; the fields are counted after the program name in parentheses
    stat = machine.succeed(f"cat /proc/{tid}/stat")
    return stat[stat.rindex(")") + 2 :].split()[16]


def cpus(tid: str) -> str:
    out = machine.succeed(f"taskset -cp {tid}")
    return out.rsplit(":", 1)[1].strip()


def io(tid: str) -> str:
    out = machine.succeed(f"ionice -p {tid}").strip()
    # "best-effort: prio 0"; a thread without a priority of its own says "none: prio N"
    found = re.match(r"([\w-]+): prio (\d)", out)
    assert found is not None, out
    klass, prio = found.groups()
    return "none" if klass == "none" else f"{klass}/{prio}"


def threads_of(game: str) -> list[tuple[str, str, str]]:
    """nice, CPUs and I/O priority of every thread of the game."""
    return [(nice(tid), cpus(tid), io(tid)) for tid in tids(game_pid(game))]


def all_are(game: str, values: tuple[str, str, str]) -> bool:
    found = threads_of(game)
    return bool(found) and all(one == values for one in found)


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


def hardware() -> dict[str, Any]:
    return json.loads(machine.succeed("gamecore hardware --json"))["settings"]


def game_status(key: str) -> dict[str, Any]:
    games = result("bob", "status")["games"]
    return next(game for game in games if game["key"] == key)


PINNED = ("-5", "0,1", "best-effort/0")

machine.wait_for_unit("multi-user.target")
wait_for("daemon ready", lambda: len(lines(r"^settings now: ")) == 1, 60)
# taskset writes a list such as 0-3 or 0,1; what the kernel gives
ALL_CPUS = machine.succeed("taskset -cp 1").rsplit(":", 1)[1].strip()
IDLE = ("0", ALL_CPUS, "none")
disk = machine.succeed("lsblk -dno NAME | grep -E '^(vd|sd|nvme)' | head -n1").strip()
assert disk, "no disk in the VM"
machine.succeed(f"echo none > /sys/block/{disk}/queue/scheduler")
machine.succeed(f"systemctl reload {SERVICE}")
time.sleep(2)

with subtest("detection: nice and pin_cores apply, io_priority only with a scheduler that honours it"):
    settings = hardware()
    assert settings["nice"]["state"] == "applicable", settings["nice"]
    assert "every other program" in settings["nice"]["reason"] or "cgroup" in settings["nice"]["reason"], settings["nice"]
    assert settings["pin_cores"]["state"] == "applicable", settings["pin_cores"]
    # the VM's L3 caches (if any) are all alike, and it is no hybrid processor
    assert settings["pin_cores"]["values"] == [], settings["pin_cores"]
    assert settings["cpu_weight"]["state"] == "applicable", settings["cpu_weight"]
    assert settings["io_priority"]["state"] == "no_effect", settings["io_priority"]
    assert f"{disk} (none)" in settings["io_priority"]["reason"], settings["io_priority"]
    machine.succeed(f"echo bfq > /sys/block/{disk}/queue/scheduler")
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for(
        "the daemon looked again",
        lambda: len(lines(r"^io_priority: now applicable on this machine: the I/O scheduler bfq on ")) == 1,
    )
    assert hardware()["io_priority"]["state"] == "applicable"

with subtest("check: pinning only in a game's own profile, missing cores are a note"):
    checked = machine.succeed(f"gamecore check {CONFIG}")
    machine.log(checked)
    assert 'note: pin_cores = "cache" (set by game "other.exe") is skipped on this machine' in checked, checked
    for table in ["[default]", '[[regex]]\nname = "wine"\npattern = "exe$"']:
        machine.succeed(f"cat > /tmp/pinned.toml <<'TOML'\n{table}\npin_cores = \"0-1\"\nTOML")
        status, output = machine.execute("gamecore check /tmp/pinned.toml 2>&1")
        assert status != 0 and "pin_cores: only a game's own profile" in output, output

with subtest("one game: every thread and child is set, new ones with the next scans, all goes back"):
    start_game("pin")
    pid = game_pid("pin")
    wait_for("three threads pinned, reniced, I/O priority set", lambda: all_are("pin", PINNED) and len(tids(pid)) == 3, 10)
    # ...from the hardened service, for bob's threads
    # one line when they are set; how many it names depends on whether the threads were
    # there yet (the others inherit the values then)
    assert lines(r"^nice: '-5' for [1-3] thread\(s\) of pin\.exe$"), journal()[-2000:]
    state = game_status("pin.exe")["settings"]
    assert state["nice"]["set"] == "-5" and state["nice"]["restore"] == ["0"], state
    assert state["pin_cores"]["set"] == "0-1" and state["pin_cores"]["threads"] == 3, state
    assert state["io_priority"]["set"] == "best-effort/0", state
    text = machine.succeed("gamecore status")
    assert "nice: -5 for 3 thread(s), will return to 0" in text, text
    # a thread that gives itself values of its own as it starts, and a process that inherits
    machine.succeed(f"kill -USR1 {pid}")
    machine.succeed(f"kill -USR2 {pid}")
    wait_for("the new thread and the child are set", lambda: len(tids(pid)) == 5 and all_are("pin", PINNED), 10)
    wait_for("counted", lambda: game_status("pin.exe")["settings"]["nice"]["threads"] == 5)
    assert lines(r"^nice: '-5' for 1 thread\(s\) of pin\.exe$"), journal()[-2000:]
    assert game_status("pin.exe")["settings"]["nice"]["restore"] == ["0", "3"]
    # the daemon stops: every thread goes back to what it had, the new one to its own values
    machine.succeed(f"systemctl stop {SERVICE}")
    own_values = {(nice(tid), cpus(tid)) for tid in tids(pid)}
    assert own_values == {("0", ALL_CPUS), ("3", "3")}, own_values
    machine.succeed(f"systemctl start {SERVICE}")
    wait_for("set again", lambda: all_are("pin", PINNED), 15)
    # the game chooses cores for one of its threads itself: that stays
    own = tids(pid)[1]
    machine.succeed(f"runuser -u bob -- taskset -cp 1 {own}")
    time.sleep(2)
    assert cpus(own) == "1", cpus(own)
    end_game("pin")
    wait_for("threads.json gone", lambda: machine.execute("test -e /run/gamecore/threads.json")[0] != 0)

with subtest("several games: each gets its own values; cores the machine lacks are skipped"):
    start_game("pin")
    start_game("other")
    wait_for("pin.exe set", lambda: all_are("pin", PINNED), 10)
    wait_for("other.exe: nice 5 alone", lambda: all_are("other", ("5", ALL_CPUS, "none")), 10)
    skipped = game_status("other.exe")["settings"]["pin_cores"]["skipped"]
    assert skipped["value"] == "cache", skipped
    assert "same size" in skipped["reason"] or "cannot be read" in skipped["reason"], skipped
    assert "not set here" in game_status("other.exe")["profile"]
    end_game("other")
    assert all_are("pin", PINNED)

with subtest("restart and kill -9 while a game runs: the values come back, nothing is left over"):
    pid = game_pid("pin")
    machine.succeed(f"systemctl stop {SERVICE}")
    # the daemon put them back on its way out; the game keeps running
    assert all_are("pin", IDLE), threads_of("pin")
    machine.succeed(f"systemctl start {SERVICE}")
    wait_for("taken over and set again", lambda: all_are("pin", PINNED), 15)
    assert game_pid("pin") == pid
    old = main_pid()
    machine.succeed(f"kill -9 {old}")
    wait_for("systemd started a new daemon", lambda: main_pid() not in ("0", old), 20)
    wait_for(
        "the new daemon put the leftovers back",
        lambda: len(lines(r"^nice: 3 thread\(s\) back to '0' \(left over from a previous run\)$")) == 1,
    )
    wait_for("set again for the running game", lambda: all_are("pin", PINNED), 15)

with subtest("socket: a new profile reaches the running game; pinning in [default] is refused"):
    # the second layer replaces the declarative entry as a whole: only the cores are left
    result("alice", "profiles.set", {"profile": {"kind": "game", "key": "pin.exe", "pin_cores": "1"}})
    wait_for("nice and I/O priority back, the cores follow", lambda: all_are("pin", ("0", "1", "none")), 10)
    for profile in [
        {"kind": "general", "pin_cores": "0-1"},
        {"kind": "regex", "name": "wine", "pattern": "exe$", "pin_cores": "0"},
    ]:
        status, output = call("alice", "profiles.set", {"profile": profile})
        assert status == 1 and "(invalid_profile," in output, output
        assert "only a game's own profile" in output, output
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "pin.exe"}})
    wait_for("the declarative profile again", lambda: all_are("pin", PINNED), 10)
    end_game("pin")
    wait_for("nothing left to put back", lambda: machine.execute("test -e /run/gamecore/threads.json")[0] != 0)
    warnings = machine.succeed(f"journalctl -u {SERVICE} -p warning -o cat --no-pager")
    assert "cannot set" not in warnings, warnings


SPIN = "/run/current-system/sw/bin/spin"


def weight(unit: str, user: str | None = None) -> str:
    if user is None:
        return machine.succeed(f"systemctl show -p CPUWeight --value {unit}").strip()
    uid = machine.succeed(f"id -u {user}").strip()
    return machine.succeed(
        f"runuser -u {user} -- env XDG_RUNTIME_DIR=/run/user/{uid} systemctl --user show -p CPUWeight --value {unit}"
    ).strip()


def ticks(pid: str) -> int:
    """CPU time of a process so far, utime and stime, in clock ticks."""
    stat = machine.succeed(f"cat /proc/{pid}/stat")
    fields = stat[stat.rindex(")") + 2 :].split()
    return int(fields[11]) + int(fields[12])


def share(first: str, second: str, seconds: float = 4.0) -> float:
    """What part of the CPU time of both the first process got meanwhile."""
    a, b = ticks(first), ticks(second)
    time.sleep(seconds)
    a, b = ticks(first) - a, ticks(second) - b
    return a / (a + b)


def unit_pid(unit: str) -> str:
    return machine.succeed(f"systemctl show -p MainPID --value {unit}").strip()


with subtest("cpu_weight: the game's unit gets the weight, and it shows in the share of the CPU"):
    # two programs that keep CPU 0 busy, each in a unit of its own: the game and a rival
    machine.succeed(f"systemd-run --quiet --unit=gc-rival --property=CPUAffinity=0 {SPIN}")
    machine.succeed(
        "systemd-run --quiet --collect --unit=gc-hog --uid=bob --property=Type=exec "
        f"--property=CPUAffinity=0 /run/current-system/sw/bin/bash -c 'exec -a \"$0\" {SPIN}' 'C:\\Game\\hog.exe'"
    )
    wait_for("game hog.exe recognised", lambda: count("started", "hog") == 1)
    wait_for("the weight is set", lambda: weight("gc-hog.service") == "1000", 10)
    assert weight("gc-rival.service") == "[not set]", weight("gc-rival.service")
    hog, rival = unit_pid("gc-hog.service"), unit_pid("gc-rival.service")
    with_weight = share(hog, rival)
    machine.log(f"share of hog.exe with CPUWeight=1000 against 100: {with_weight:.2f}")
    # 1000 against the default 100 is 10/11 = 0.91
    assert with_weight > 0.8, with_weight
    state = game_status("hog.exe")["settings"]["cpu_weight"]
    assert state["set"] == "1000" and state["restore"] == ["[not set]"], state
    assert state["unit"] == "gc-hog.service" and state["processes"] == 1, state
    assert lines(r"^cpu_weight: gc-hog\.service \[not set\] -> 1000 for hog\.exe \(the unit holds 1 process"), journal()[-2000:]
    # without it, through a profile on the socket: back to the unit's own value, half and half
    result("alice", "profiles.set", {"profile": {"kind": "game", "key": "hog.exe", "cpu_weight": "keep"}})
    wait_for("the unit's own value again", lambda: weight("gc-hog.service") == "[not set]", 10)
    without = share(hog, rival)
    machine.log(f"share of hog.exe without a weight of its own: {without:.2f}")
    assert 0.35 < without < 0.65, without
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "hog.exe"}})
    wait_for("set again", lambda: weight("gc-hog.service") == "1000", 10)

with subtest("cpu_weight: restart and kill -9 put it back, the end of the game too"):
    machine.succeed(f"systemctl stop {SERVICE}")
    assert weight("gc-hog.service") == "[not set]", weight("gc-hog.service")
    machine.succeed(f"systemctl start {SERVICE}")
    wait_for("taken over and set again", lambda: weight("gc-hog.service") == "1000", 15)
    old = main_pid()
    machine.succeed(f"kill -9 {old}")
    wait_for("systemd started a new daemon", lambda: main_pid() not in ("0", old), 20)
    wait_for(
        "the new daemon put the leftover back",
        lambda: len(lines(r"^cpu_weight: gc-hog\.service back to \[not set\] \(left over from a previous run\)$")) == 1,
    )
    wait_for("set again for the running game", lambda: weight("gc-hog.service") == "1000", 15)
    before = count("ended", "hog")
    machine.succeed("systemctl stop gc-hog")
    wait_for("game hog.exe ended", lambda: count("ended", "hog") == before + 1)
    wait_for("weights.json gone", lambda: machine.execute("test -e /run/gamecore/weights.json")[0] != 0)
    machine.succeed("systemctl stop gc-rival")
    # a later unit of the same name starts with no weight of its own
    machine.succeed("systemd-run --quiet --unit=gc-hog --property=Type=exec sleep 30")
    assert weight("gc-hog.service") == "[not set]", weight("gc-hog.service")
    machine.succeed("systemctl stop gc-hog")

with subtest("cpu_weight: a unit of bob's own systemd is reached through systemd-run --uid"):
    machine.wait_for_unit("user@1001.service")
    bus = "XDG_RUNTIME_DIR=/run/user/1001"
    machine.succeed(
        f"runuser -u bob -- env {bus} systemd-run --user --quiet --unit=gc-userhog "
        f"/run/current-system/sw/bin/bash -c 'exec -a \"$0\" {SPIN}' 'C:\\Game\\userhog.exe'"
    )
    wait_for("game userhog.exe recognised", lambda: count("started", "userhog") == 1)
    wait_for("the weight of bob's unit is set", lambda: weight("gc-userhog.service", "bob") == "1000", 15)
    state = game_status("userhog.exe")["settings"]["cpu_weight"]
    assert state["unit"] == "gc-userhog.service (user 1001)", state
    # the system manager does not know the unit at all
    status, output = machine.execute("systemctl set-property --runtime gc-userhog.service CPUWeight=5 2>&1")
    assert status != 0, output
    machine.log(f"the system manager on bob's unit: {output.strip()}")
    machine.succeed(f"runuser -u bob -- env {bus} systemctl --user stop gc-userhog")
    wait_for("game userhog.exe ended", lambda: count("ended", "userhog") == 1)
    warnings = machine.succeed(f"journalctl -u {SERVICE} -p warning -o cat --no-pager")
    assert "cannot set" not in warnings and "cannot read" not in warnings, warnings


with subtest("a game whose scope goes with it: nothing to say and nothing to put back"):
    before = len(journal().splitlines())
    machine.succeed("gc-scope-game gc-scoped 'C:\\Game\\scoped.exe'")
    wait_for("game scoped.exe recognised", lambda: count("started", "scoped") == 1)
    scope = "/sys/fs/cgroup/system.slice/gc-scoped.scope"
    pid = machine.succeed(f"cat {scope}/cgroup.procs").split()[0]
    wait_for("its scope has the weight", lambda: weight("gc-scoped.scope") == "200", 10)
    wait_for("its threads are set", lambda: all(
        (nice(tid), cpus(tid)) == ("5", "0,1") for tid in machine.succeed(f"ls /proc/{pid}/task").split()
    ), 10)
    # the process ends: the scope goes with it, and so does what GameCore had set there
    machine.succeed(f"kill {pid}")
    wait_for("the scope is gone", lambda: machine.execute(f"test -d {scope}")[0] != 0, 10)
    wait_for("game scoped.exe ended", lambda: count("ended", "scoped") == 1)
    wait_for("nothing left to put back", lambda: machine.execute(
        "test -e /run/gamecore/weights.json || test -e /run/gamecore/threads.json")[0] != 0)
    since = journal().splitlines()[before:]
    said = [line for line in since if "scoped" in line and ("is not set" in line or "cannot" in line or "restored" in line)]
    assert not said, said
    warnings = machine.succeed(f"journalctl -u {SERVICE} -p warning -o cat --no-pager")
    assert "cannot" not in warnings, warnings


with subtest("next to ananicy-cpp: what its rules set for a game is left to it, the rest is set"):
    machine.succeed("systemctl start ananicy-cpp")
    hw = machine.succeed("gamecore hardware")
    assert "Ananicy:  ananicy-cpp runs" in hw and "1 rule in /etc/ananicy.d" in hw, hw
    checked = machine.succeed(f"gamecore check {CONFIG}")
    assert "note: games.ruled: ananicy-cpp is running and has a rule for ruled: GameCore leaves nice of it" in checked, checked
    machine.succeed("gc-game gc-ruled /opt/games/ruled")
    wait_for("game ruled recognised", lambda: len(lines(r"^game started: ruled ")) == 1)
    pid = game_pid("ruled")
    wait_for("pinned as asked", lambda: all(cpus(tid) == "0,1" for tid in tids(pid)), 10)
    time.sleep(2)
    # nice is ananicy-cpp's (the stand-in sets nothing, so it stays as it was)
    assert all(nice(tid) == "0" for tid in tids(pid)), [nice(tid) for tid in tids(pid)]
    setting = game_status("ruled")["settings"]["nice"]
    assert setting.get("set") is None, setting
    reason = setting["skipped"]["reason"]
    assert reason.startswith("ananicy-cpp sets this for ruled (rule in /etc/ananicy.d/10-games/test.rules, type Game)"), reason
    assert "not set here: ananicy-cpp sets this for ruled" in game_status("ruled")["profile"]
    assert lines(r"^ananicy-cpp is running \(pid \d+, 1 rule in /etc/ananicy\.d\)"), journal()[-2000:]
    # said once, not with every scan
    said = lines(r"^nice: '-5' for ruled is not set: ananicy-cpp sets this")
    assert len(said) == 1, said
    # a game without a rule is set as before, also while ananicy-cpp runs
    start_game("pin")
    wait_for("pin.exe gets its nice", lambda: all_are("pin", PINNED), 10)
    end_game("pin")
    # the advice says it, as a hint for the user
    advice = json.loads(machine.succeed("runuser -u bob -- gamecore advice --json"))
    tip = next(t for t in advice["tips"] if t["id"] == "ananicy")
    assert tip["outcome"] == "hint" and "for 1 game it sets priorities" in tip["found"], tip
    # ananicy-cpp stops; with the next look (a reload) GameCore sets nice itself
    machine.succeed("systemctl stop ananicy-cpp")
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for("nice set once ananicy-cpp is gone", lambda: all(nice(tid) == "-5" for tid in tids(pid)), 15)
    machine.succeed("systemctl stop gc-ruled")
    wait_for("game ruled ended", lambda: len(lines(r"^game ended: ruled$")) == 1)

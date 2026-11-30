# System test: free settings (set-up: free-settings.nix).
#
# Expected: docs/free-settings.md, docs/service.md ("What the service is allowed to do") and docs/protocol.md.
# The test aborts at the first failure: the steps build on each other.
#
# alice is a member of wheel and may change profiles, the games belong to bob.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
THP = "/sys/kernel/mm/transparent_hugepage/enabled"
COMPACTION = "vm.compaction_proactiveness"
CONFIG = "/etc/gamecore/config.toml"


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


def thp() -> str:
    """The word in brackets: what transparent huge pages are set to."""
    text = machine.succeed(f"cat {THP}")
    marked = re.search(r"\[(\w+)\]", text)
    assert marked is not None, text
    return marked.group(1)


def compaction() -> str:
    return machine.succeed("cat /proc/sys/vm/compaction_proactiveness").strip()


def values() -> tuple[str, str]:
    return thp(), compaction()


def call(user: str, method: str, parameters: dict[str, Any] | None = None) -> tuple[int, str]:
    argument = shlex.quote(json.dumps(parameters or {}))
    return machine.execute(f"runuser -u {user} -- gamecore call {method} {argument} 2>&1")


def result(user: str, method: str, parameters: dict[str, Any] | None = None) -> Any:
    status, output = call(user, method, parameters)
    assert status == 0, f"{method} as {user}: status {status}\n{output}"
    return json.loads(output)


def refused(user: str, method: str, parameters: dict[str, Any]) -> None:
    status, output = call(user, method, parameters)
    assert status == 1 and "(invalid_profile," in output, f"{method}: status {status}\n{output}"
    assert "can only choose among the free settings" in output, output


def settings() -> dict[str, Any]:
    return result("bob", "status")["settings"]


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
wait_for("daemon ready", lambda: len(lines(r"^settings now: ")) == 1, 60)
# a known state to start from; the kernel's default may be any of the three
machine.succeed(f"echo madvise > {THP}")
IDLE = values()
machine.log(f"before any game: {IDLE}")
assert IDLE[0] == "madvise" and IDLE[1] != "0", IDLE

with subtest("check: the free settings are listed, and what does not fit is noted"):
    checked = machine.succeed(f"gamecore check {CONFIG}")
    machine.log(checked)
    assert "free settings, by the profiles that set them (others can only choose among these values):" in checked
    assert f'  sysctl {COMPACTION} = "0": [default]' in checked, checked
    assert f'  sysfs  {THP} = "always": game "thp.exe"' in checked, checked
    assert "note: sysctl net.core.somaxconn is skipped by the service as it is packaged" in checked
    assert re.search(r"hpage_pmd_size is skipped on this machine: not available here: the file cannot be written at all", checked), checked
    # the line of the start log names them as well
    assert any(THP in line and COMPACTION in line for line in lines(r"^settings now: ")), lines(r"^settings now: ")

with subtest("idle: the status lists them with their current value and nothing to restore"):
    state = settings()
    assert state[THP]["current"] == "madvise" and state[THP]["set"] is None, state[THP]
    assert state[THP]["support"] is None, state[THP]
    assert state[COMPACTION]["current"] == IDLE[1] and state[COMPACTION]["restore"] is None
    listed = result("bob", "profiles.list")["profiles"]
    general = next(p for p in listed if p["kind"] == "general")
    assert general["sysctl"] == {COMPACTION: "0"}, general

with subtest("one game: both are set while it runs and put back after it"):
    start_game("thp")
    wait_for("thp.exe: always and 0", lambda: values() == ("always", "0"), 5)
    state = settings()
    assert (state[THP]["set"], state[THP]["restore"]) == ("always", "madvise"), state[THP]
    assert (state[COMPACTION]["set"], state[COMPACTION]["restore"]) == ("0", IDLE[1]), state[COMPACTION]
    game = result("bob", "status")["games"][0]
    assert game["why"]["fields"]["free"][THP] == {"kind": "game", "key": "thp.exe"}, game
    assert f"{THP}=always" in game["profile"], game
    assert lines(rf"^{re.escape(THP)}: madvise -> always$"), journal()[-2000:]
    end_game("thp")
    wait_for("back to what it was", lambda: values() == IDLE, 5)
    assert lines(rf"^{COMPACTION}: 0 -> {IDLE[1]} \(restored\)$")
    assert settings()[THP]["set"] is None

with subtest("several games: the one that started first decides, keep asks for nothing"):
    start_game("thp")
    wait_for("thp.exe: always", lambda: values() == ("always", "0"), 5)
    start_game("other")
    time.sleep(2)
    assert values() == ("always", "0"), "the second game took the file over"
    end_game("thp")
    # other.exe alone: its file value, and it keeps compaction as it was
    wait_for("other.exe alone: never and back", lambda: values() == ("never", IDLE[1]), 5)
    end_game("other")
    wait_for("back to what it was", lambda: values() == IDLE, 5)

with subtest("restart and kill -9 while a game runs: the values come back, nothing is left over"):
    start_game("thp")
    wait_for("thp.exe: always", lambda: values() == ("always", "0"), 5)
    old = main_pid()
    machine.succeed(f"systemctl restart {SERVICE}")
    assert main_pid() != old
    wait_for("taken over and set again", lambda: values() == ("always", "0"), 10)
    assert lines(r"^taking over from the previous run, no start command: thp\.exe")
    old = main_pid()
    machine.succeed(f"kill -9 {old}")
    wait_for("systemd started a new daemon", lambda: main_pid() not in ("0", old), 20)
    wait_for(
        "the new daemon put the leftovers back",
        lambda: len(lines(rf"^restoring {re.escape(THP)} to 'madvise' \(left over from a previous run\)$")) == 1,
    )
    wait_for("set again for the running game", lambda: values() == ("always", "0"), 10)
    end_game("thp")
    wait_for("back to what it was", lambda: values() == IDLE, 5)
    assert machine.execute("test -e /run/gamecore/restore.json")[0] != 0, "restore.json left behind"

with subtest("reload: a new value reaches the running game, one no longer named goes back"):
    start_game("thp")
    wait_for("thp.exe: always", lambda: values() == ("always", "0"), 5)
    declared = machine.succeed(f"cat {CONFIG}")
    changed = f"""
poll_interval = 1
grace = 1
[default]
x3d_mode = "keep"
disable_split_lock = false
power_profile = "keep"
[default.sysctl]
"{COMPACTION}" = 5
[games."thp.exe"]
"""
    machine.succeed(f"rm {CONFIG} && cat > {CONFIG} <<'TOML'\n{changed}\nTOML")
    pid = main_pid()
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for("the new values", lambda: values() == ("madvise", "5"), 10)
    assert main_pid() == pid, "the service was restarted"
    assert THP not in settings(), "a setting no longer named is still listed"
    # the value to return to is still the one from before the game
    assert settings()[COMPACTION]["restore"] == IDLE[1]
    end_game("thp")
    wait_for("back to what it was", lambda: values() == IDLE, 5)
    machine.succeed(f"rm {CONFIG} && cat > {CONFIG} <<'TOML'\n{declared}\nTOML")
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for("the declared file again", lambda: THP in settings(), 10)

with subtest("socket: only a setting and a value the declarative file names can be chosen"):
    # not named in the declarative file: never, not even "keep"; a value it does not give: never
    for profile in [
        {"kind": "general", "sysctl": {"vm.swappiness": "10"}},
        {"kind": "game", "key": "new.exe", "sysctl": {"kernel.sysrq": "keep"}},
        {"kind": "game", "key": "thp.exe", "sysfs": {THP: "madvise"}},
        {"kind": "regex", "name": "all", "pattern": ".", "sysctl": {COMPACTION: "5"}},
    ]:
        refused("alice", "profiles.set", {"profile": profile})
        refused("alice", "profiles.check", {"profile": profile})
    for text in [f'[default.sysctl]\n"{COMPACTION}" = 7\n', '[games.1.sysfs]\n"/sys/kernel/mm/ksm/run" = "1"\n']:
        refused("alice", "profiles.import", {"text": text})
        refused("alice", "profiles.import", {"text": text, "dry_run": True})
        refused("alice", "profiles.import", {"text": text, "mode": "replace"})
    assert machine.execute("test -e /var/lib/gamecore/profiles.toml")[0] != 0
    # what profiles.list offers to choose from
    free = result("bob", "profiles.list")["free"]
    assert free[THP]["values"] == ["always", "never"], free[THP]
    assert free[COMPACTION]["values"] == ["0"], free[COMPACTION]
    assert free[COMPACTION]["docs"].endswith("vm.html#compaction-proactiveness"), free[COMPACTION]
    assert free[COMPACTION]["about"].startswith("How eagerly"), free[COMPACTION]

    # a choice: thp.exe gets the value other.exe has, and leaves compaction alone
    start_game("thp")
    wait_for("thp.exe: always and 0", lambda: values() == ("always", "0"), 5)
    result(
        "alice",
        "profiles.set",
        {"profile": {"kind": "game", "key": "thp.exe", "sysfs": {THP: "never"}, "sysctl": {COMPACTION: "keep"}}},
    )
    wait_for("the choice reaches the running game", lambda: values() == ("never", IDLE[1]), 5)
    file = machine.succeed("cat /var/lib/gamecore/profiles.toml")
    assert '"keep"' in file and "never" in file, file
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "thp.exe"}})
    wait_for("the declarative profile again", lambda: values() == ("always", "0"), 5)
    end_game("thp")
    wait_for("back to what it was", lambda: values() == IDLE, 5)

    # a value in the daemon's file the declarative file does not offer is not used
    by_hand = f'[games."thp.exe".sysctl]\n"{COMPACTION}" = 77\n'
    machine.succeed(f"cat > /var/lib/gamecore/profiles.toml <<'TOML'\n{by_hand}TOML")
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for(
        "a warning names it",
        lambda: len(lines(rf'{COMPACTION}" = "77".*that free setting is not in use')) >= 1,
    )
    start_game("thp")
    # the entry of the daemon's file applies without that value: [default] gives 0, nothing 77
    wait_for("thp.exe: 0 from [default]", lambda: compaction() == "0", 5)
    time.sleep(2)
    assert values() == ("madvise", "0"), values()
    end_game("thp")
    wait_for("back to what it was", lambda: values() == IDLE, 5)
    machine.succeed("rm /var/lib/gamecore/profiles.toml")
    machine.succeed(f"systemctl reload {SERVICE}")

with subtest("refused: a network sysctl and a file without write permission are not written"):
    host = machine.succeed("sysctl -n net.core.somaxconn").strip()
    start_game("net")
    start_game("ro")
    wait_for(
        "both are skipped with the reason",
        lambda: all("skipped" in settings().get(name, {}) for name in ["net.core.somaxconn", "/sys/kernel/mm/transparent_hugepage/hpage_pmd_size"]),
        10,
    )
    state = settings()
    net = state["net.core.somaxconn"]["skipped"]
    assert net["value"] == "1234" and "PrivateNetwork=" in net["reason"], net
    ro = state["/sys/kernel/mm/transparent_hugepage/hpage_pmd_size"]["skipped"]
    assert ro["reason"].startswith("not available here: the file cannot be written at all"), ro
    assert machine.succeed("sysctl -n net.core.somaxconn").strip() == host
    assert state["net.core.somaxconn"]["set"] is None
    # the games' lines do not name them as applied
    described = {game["key"]: game["profile"] for game in result("bob", "status")["games"]}
    assert "net.core.somaxconn=1234 (not available here: GameCore runs in a net namespace" in described["net.exe"], described
    assert described["net.exe"].startswith("net.core.somaxconn=1234 (") and "value, not written)" in described["net.exe"], described
    assert "hpage_pmd_size" in described["ro.exe"] and "(not available here: the file cannot be written at all, not written)" in described["ro.exe"], described
    end_game("net")
    end_game("ro")
    assert values() == IDLE
    # nothing went wrong on the way
    assert not lines(r"cannot set"), lines(r"cannot set")

with subtest("capability: a sysctl that needs CAP_SYS_ADMIN is not available, said beforehand"):
    NUMA = "kernel.numa_balancing"
    NEEDS = "not available here: needs CAP_SYS_ADMIN, which the service does not have"
    before = machine.succeed(f"sysctl -n {NUMA}").strip()
    # the service found it out itself: a write of no bytes, answered with EPERM
    assert result("bob", "profiles.list")["free"][NUMA]["unavailable"] == NEEDS
    assert result("bob", "hardware")["free"][NUMA] == NEEDS
    assert machine.succeed(f"sysctl -n {NUMA}").strip() == before, "the try changed the value"
    # outside the service: by the list from the kernel sources
    checked = machine.succeed(f"gamecore check {CONFIG}")
    assert f"note: sysctl {NUMA} is skipped by the service as it is packaged: {NEEDS}" in checked, checked
    described = machine.succeed("gamecore hardware")
    assert "Free settings of the configuration that are not used here:" in described, described
    assert f"  {NUMA}\n    {NEEDS}\n" in described, described
    hardware = json.loads(machine.succeed("gamecore hardware --json"))
    assert hardware["free"][NUMA] == NEEDS, hardware["free"]
    # a game that wants it: skipped with the same words, nothing written, nothing failed
    start_game("numa")
    wait_for("skipped with the reason", lambda: "skipped" in settings().get(NUMA, {}), 10)
    assert settings()[NUMA]["skipped"] == {"value": "1", "reason": NEEDS}, settings()[NUMA]
    assert settings()[NUMA]["set"] is None
    end_game("numa")
    assert machine.succeed(f"sysctl -n {NUMA}").strip() == before
    assert not lines(r"Operation not permitted"), lines(r"Operation not permitted")
    assert not lines(rf"cannot set {NUMA}"), lines(rf"cannot set {NUMA}")

with subtest("one file: two names of one file are one setting, the first game keeps it"):
    BLOCK = "/sys/block/vda/queue/read_ahead_kb"
    CLASS = "/sys/class/block/vda/queue/read_ahead_kb"
    FILE = machine.succeed(f"readlink -f {BLOCK}").strip()
    assert FILE.startswith("/sys/devices/") and FILE == machine.succeed(f"readlink -f {CLASS}").strip(), FILE
    checked = machine.succeed(f"gamecore check {CONFIG}")
    assert f"note: {BLOCK} and {CLASS} lead to the same file here ({FILE}): one setting, the game that started first keeps it" in checked, checked
    ahead = lambda: machine.succeed(f"cat {FILE}").strip()
    ORIGINAL = ahead()
    assert ORIGINAL not in ("1024", "2048"), ORIGINAL

    def left_over() -> list[str]:
        status, text = machine.execute("cat /run/gamecore/restore.json")
        return sorted(json.loads(text)) if status == 0 else []

    start_game("ra1")
    wait_for("ra1.exe: 1024", lambda: ahead() == "1024", 5)
    start_game("ra2")
    time.sleep(2)
    assert ahead() == "1024", "the second game took the file over"
    state = settings()
    # one setting, by the file's own path, with the value from before the first game
    assert state[FILE]["restore"] == ORIGINAL, state[FILE]
    assert BLOCK not in state and CLASS not in state, sorted(state)
    # [default] gives the games vm.compaction_proactiveness as well
    assert [name for name in left_over() if name.startswith("/sys/")] == [FILE], left_over()
    second = next(game for game in result("bob", "status")["games"] if game["key"] == "ra2.exe")
    assert f"{CLASS}=2048" in second["profile"], second
    assert lines(rf"^game started: ra2\.exe .*{re.escape(CLASS)}=2048 \(1024 of ra1\.exe wins\)"), journal()[-2000:]
    end_game("ra1")
    wait_for("ra2.exe now: 2048", lambda: ahead() == "2048", 5)
    assert settings()[FILE]["restore"] == ORIGINAL, "the value to return to changed"
    end_game("ra2")
    wait_for("back to what it was", lambda: ahead() == ORIGINAL, 5)
    assert left_over() == []

    # kill -9 while the second name holds it: the new daemon puts the file back once
    start_game("ra2")
    wait_for("ra2.exe: 2048", lambda: ahead() == "2048", 5)
    old = main_pid()
    machine.succeed(f"kill -9 {old}")
    wait_for("systemd started a new daemon", lambda: main_pid() not in ("0", old), 20)
    wait_for(
        "the new daemon put the file back, by its own path",
        lambda: len(lines(rf"^restoring {re.escape(FILE)} to '{ORIGINAL}' \(left over from a previous run\)$")) == 1,
    )
    wait_for("set again for the running game", lambda: ahead() == "2048", 10)
    end_game("ra2")
    wait_for("back to what it was", lambda: ahead() == ORIGINAL, 5)
    wait_for("nothing left over", lambda: left_over() == [], 5)
    assert not lines(rf"^restoring {re.escape(BLOCK)}|^restoring {re.escape(CLASS)}"), lines(r"^restoring ")

    # a profile that names the file twice: an error of the configuration on this machine
    twice = f'[games."ra.exe".sysfs]\n"{BLOCK}" = 1024\n"{CLASS}" = 2048\n'
    machine.succeed(f"cat > /tmp/twice.toml <<'TOML'\n{twice}TOML")
    status, output = machine.execute("gamecore check /tmp/twice.toml 2>&1")
    assert status != 0, output
    assert f'games.ra.exe: sysfs "{BLOCK}" and "{CLASS}" lead to the same file here ({FILE}); a profile names a file once' in output, output
    # and through the socket
    status, output = call(
        "alice",
        "profiles.check",
        {"profile": {"kind": "game", "key": "ra1.exe", "sysfs": {BLOCK: "1024", CLASS: "2048"}}},
    )
    assert status == 1 and "a profile names a file once" in output, output

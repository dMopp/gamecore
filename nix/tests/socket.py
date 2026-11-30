# System test: the daemon's socket and the second configuration layer (set-up: socket.nix).
#
# Expected: docs/configuration.md, "Profiles made while the daemon runs", and docs/service.md,
# "The socket" (two layers; apply only what changed, no start or stop commands; anyone may
# read, only wheel may change), and docs/protocol.md. The test aborts at the first failure:
# the steps build on each other.
#
# alice is a member of wheel, bob is not. The game belongs to bob.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
SOCKET = "/run/gamecore/gamecore.sock"
FILE = "/var/lib/gamecore/profiles.toml"
COMMANDS = "/tmp/gc-commands"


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
    answer = machine.succeed(
        "busctl --system get-property org.freedesktop.UPower.PowerProfiles "
        "/org/freedesktop/UPower/PowerProfiles org.freedesktop.UPower.PowerProfiles ActiveProfile"
    )
    return answer.strip().split('"')[1]


def call(user: str, method: str, parameters: dict[str, Any] | None = None) -> tuple[int, str]:
    """gamecore call as this user, with that user's groups as after a login."""
    argument = shlex.quote(json.dumps(parameters or {}))
    return machine.execute(f"runuser -u {user} -- gamecore call {method} {argument} 2>&1")


def result(user: str, method: str, parameters: dict[str, Any] | None = None) -> Any:
    status, output = call(user, method, parameters)
    assert status == 0, f"{method} as {user}: status {status}\n{output}"
    return json.loads(output)


def refused(user: str, method: str, parameters: dict[str, Any], error: str) -> None:
    status, output = call(user, method, parameters)
    assert status == 1 and f"({error}," in output, f"{method} as {user}: status {status}\n{output}"


def commands() -> str:
    return machine.succeed(f"cat {COMMANDS} 2>/dev/null || true")


def main_pid() -> str:
    return machine.succeed(f"systemctl show -p MainPID --value {SERVICE}").strip()


def listen(file: str) -> None:
    """bob follows the events; afterwards each line of the file is an event."""
    machine.succeed(
        "systemd-run --quiet --collect --unit=gc-listener --uid=bob "
        f"--property=StandardOutput=file:{file} "
        "/run/current-system/sw/bin/gamecore call --follow subscribe"
    )
    wait_for("listener subscribed", lambda: "subscribed" in machine.succeed(f"cat {file}"))


def events(file: str) -> list[str]:
    text = machine.succeed(f"cat {file}")
    return [json.loads(line)["event"] for line in text.splitlines() if line.startswith('{"data"')]


machine.wait_for_unit("multi-user.target")
wait_for("daemon ready", lambda: len(lines(r"^settings now: ")) == 1, 60)

with subtest("Rights: the socket is open to everyone, the daemon's file is not"):
    assert machine.succeed(f"stat -c '%a %U %F' {SOCKET}").strip() == "666 root socket"
    assert machine.succeed("stat -c '%a %U' /run/gamecore").strip() == "755 root"
    assert machine.succeed("stat -c '%a %U' /var/lib/gamecore").strip() == "755 root"
    machine.fail(f"test -e {FILE}")
    machine.fail("runuser -u bob -- touch /var/lib/gamecore/profiles.toml")
    machine.fail("runuser -u alice -- touch /var/lib/gamecore/profiles.toml")

with subtest("Reading as an ordinary user"):
    hello = result("bob", "hello")
    assert hello["protocol"] == 2 and hello["write"] is False, hello
    assert hello["write_group"] == "wheel" and hello["dry_run"] is False, hello
    assert result("alice", "hello")["write"] is True
    assert result("root", "hello")["write"] is True
    status = result("bob", "status")
    assert status["games"] == [] and status["gamemode"] is None, status
    assert status["settings"]["power_profile"]["current"] == "balanced", status
    assert status["settings"]["power_profile"]["support"]["state"] == "applicable", status
    hardware = result("bob", "hardware")
    assert hardware["settings"]["split_lock_mitigate"]["profile_key"] == "disable_split_lock", hardware
    listing = result("bob", "profiles.list")
    assert [(p["kind"], p["source"]) for p in listing["profiles"]] == [("game", "config")], listing
    assert listing["sources"]["state"] == {"path": FILE, "present": False, "error": None}, listing
    effective = result("bob", "profiles.effective", {"key": "one.exe"})
    assert effective["name"] == "One" and effective["profile"]["power_profile"] == "performance", effective
    assert result("bob", "profiles.export", {"source": "config"})["count"] == 1
    assert result("bob", "regex.test", {"pattern": "^one"})["total"] == 0
    checked = result("bob", "profiles.check", {"profile": {"kind": "game", "key": "x.exe"}})
    assert checked["created"] is True, checked

with subtest("Writing: allowed as a member of wheel and as root, refused otherwise"):
    # "performance": the older spelling of power_profile, still valid as input
    new = {"profile": {"kind": "regex", "name": "two", "pattern": r"^two\.exe$", "performance": False}}
    refused("bob", "profiles.set", new, "permission_denied")
    refused("bob", "profiles.delete", {"profile": {"kind": "game", "key": "one.exe"}}, "permission_denied")
    refused("bob", "profiles.import", {"text": "[games.1]"}, "permission_denied")
    refused("nobody", "profiles.set", new, "permission_denied")
    machine.fail(f"test -e {FILE}")
    assert result("bob", "hello")["revision"] == 1

    was_set = result("alice", "profiles.set", new)
    assert was_set["created"] is True and was_set["revision"] == 2, was_set
    assert machine.succeed(f"stat -c '%a %U' {FILE}").strip() == "644 root"
    assert 'name = "two"' in machine.succeed(f"cat {FILE}")
    wait_for("journal names the change", lambda: len(lines(r'regex profile "two" added \(through the socket, by uid 1000\)')) == 1)
    deleted = result("root", "profiles.delete", {"profile": {"kind": "regex", "name": "two"}})
    assert deleted["revision"] == 3 and deleted["uncovered"] is False, deleted
    # a declarative entry cannot be deleted, not even by root
    refused("root", "profiles.delete", {"profile": {"kind": "game", "key": "one.exe"}}, "read_only")
    refused("alice", "profiles.set", {"profile": {"kind": "regex", "name": "x", "pattern": "("}}, "invalid_pattern")
    refused("alice", "profiles.set", {"profile": {"kind": "game", "key": "x", "bogus": 1}}, "invalid_profile")
    refused("alice", "profiles.set", {"profile": {"kind": "general"}, "if_revision": 1}, "conflict")

with subtest("A running game gets the change at once, without start and stop command"):
    listen("/tmp/gc-events-1")
    machine.succeed(r"gc-game gc-one 'C:\Game\One.exe'")
    wait_for("game 'One' recognised", lambda: len(lines(r"^game started: One")) == 1)
    wait_for("power profile switched", lambda: profile() == "performance")
    wait_for("start command has run", lambda: commands() == "start\n")
    pid = main_pid()
    # bob sees his game, with the profile that decides
    processes = result("bob", "processes.list", {"games_only": True})
    assert processes["total"] == 1 and processes["processes"][0]["game"]["by"] == "profile", processes
    assert processes["processes"][0]["game"]["running"] is True, processes
    assert result("alice", "regex.test", {"pattern": "^one"})["total"] == 1
    # nobody does not see other users' processes
    assert result("nobody", "processes.list")["total"] == 0

    different = {"kind": "game", "key": "one.exe", "name": "One", "performance": False,
                 "start": "echo start-new >> /tmp/gc-commands", "stop": "echo stop-new >> /tmp/gc-commands"}
    preview = result("bob", "profiles.check", {"profile": different})
    assert preview["overrides"] is True and preview["affected"][0]["key"] == "one.exe", preview
    assert profile() == "performance", "a check in advance changes nothing"
    begin = time.monotonic()
    was_set = result("alice", "profiles.set", {"profile": different})
    assert was_set["overrides"] is True and was_set["created"] is True, was_set
    # at once: not only with the next scan after poll_interval
    wait_for("power profile back", lambda: profile() == "balanced", 5)
    machine.log(f"change in effect after {time.monotonic() - begin:.2f} s")
    wait_for("journal names the new profile", lambda: len(lines(r"^new profile for running game One")) == 1)
    time.sleep(3)
    assert commands() == "start\n", commands()
    assert len(lines(r"^game started: ")) == 1 and len(lines(r"^game ended: ")) == 0
    assert main_pid() == pid, "no restart"
    status = result("bob", "status")
    assert status["games"][0]["why"]["fields"]["power_profile"] == {"kind": "game", "key": "one.exe"}, status
    assert status["settings"]["power_profile"]["set"] is None, status
    sequence = events("/tmp/gc-events-1")
    assert sequence[:2] == ["game_started", "setting_changed"], sequence
    assert sequence[2:] == ["config_changed", "game_changed", "setting_changed"], sequence

with subtest("The change survives a restart of the service"):
    machine.succeed(f"systemctl restart {SERVICE}")
    wait_for("game taken over", lambda: len(lines(r"^taking over from the previous run, no start command: One")) == 1)
    wait_for("socket is back", lambda: call("bob", "hello")[0] == 0)
    assert main_pid() != pid
    # Whoever was connected is disconnected: the listener ends instead of waiting forever. For
    # the restart itself there is no event, a client connects again and reads the state.
    wait_for("listener disconnected by the restart", lambda: machine.execute("systemctl is-active gc-listener")[0] != 0)
    assert events("/tmp/gc-events-1") == sequence
    listing = result("bob", "profiles.list")
    sources = [(p["key"], p["source"], p["shadowed"]) for p in listing["profiles"]]
    assert sources == [("one.exe", "config", True), ("one.exe", "state", False)], listing
    assert listing["revision"] == 1 and listing["sources"]["state"]["present"] is True, listing
    effective = result("bob", "profiles.effective", {"key": "one.exe"})
    assert effective["running"] is True and effective["profile"]["power_profile"] == "keep", effective
    assert effective["profile"]["stop"] == "echo stop-new >> /tmp/gc-commands", effective
    time.sleep(3)
    assert profile() == "balanced", "the overriding profile applies after the restart as well"
    assert commands() == "start\n", commands()

with subtest("Rogue clients: clients that hang, flood or send garbage do not delay the scan"):
    # bob takes more slots than one user may have and leaves requests unfinished; alice
    # sends requests at the same time, as fast as possible, and reads no answer
    for mode, user in [("hang", "bob"), ("flood", "alice")]:
        machine.succeed(
            f"systemd-run --quiet --collect --unit=gc-{mode} --uid={user} "
            f"--property=StandardOutput=file:/tmp/gc-{mode} gc-rogue-client {mode}"
        )
    time.sleep(2)
    begin = time.monotonic()
    # bob has taken all his slots and gets no further one; alice gets through all the same
    status, output = call("bob", "hello")
    assert status == 1 and "(too_many_connections," in output, (status, output)
    assert result("alice", "hello")["write"] is True
    assert time.monotonic() - begin < 3, "answer under load too late"
    # under load: an entry turns a running program into a game, the scan notices it
    machine.succeed(r"gc-game gc-three 'C:\Game\Three.exe'")
    result("alice", "profiles.set", {"profile": {"kind": "game", "key": "three.exe", "performance": False}})
    wait_for("game 'three.exe' recognised under load", lambda: len(lines(r"^game started: three\.exe")) == 1, 6)
    wait_for("rogue clients finished", lambda: machine.execute("systemctl is-active gc-hang gc-flood")[0] != 0, 30)
    hang = json.loads(machine.succeed("cat /tmp/gc-hang"))
    # 16 slots per user: of 24 connections 8 are refused; the 16 accepted ones end after
    # the timeout for a line
    assert hang == {"refused": 8, "timed_out": 16}, hang
    flood = json.loads(machine.succeed("cat /tmp/gc-flood"))
    machine.log(f"flood: {flood}")
    assert flood["sent"] > 100000, flood
    garbage = [json.loads(z) for z in machine.succeed("runuser -u bob -- gc-rogue-client garbage").splitlines()]
    assert garbage[0] == {"errors": ["parse_error", "invalid_request", "parse_error"], "hello": [2]}, garbage
    assert garbage[1] == {"too_long": ["too_large"]}, garbage
    assert machine.succeed(f"systemctl show -p NRestarts --value {SERVICE}").strip() == "0"
    assert machine.succeed(f"systemctl is-active {SERVICE}").strip() == "active"
    machine.succeed("systemctl stop gc-three")
    # wait for the end first: as long as the game hangs in the grace period, deleting its
    # profile would give it the general one for these seconds
    wait_for("game 'three.exe' ended", lambda: len(lines(r"^game ended: three\.exe")) == 1)
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "three.exe"}})
    assert profile() == "balanced"

with subtest("Deleting brings the declarative entry back; in the end the stop command then in force runs"):
    listen("/tmp/gc-events-2")
    deleted = result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "one.exe"}})
    assert deleted["uncovered"] is True, deleted
    wait_for("power profile performance again", lambda: profile() == "performance", 5)
    assert commands() == "start\n", commands()
    machine.succeed("systemctl stop gc-one")
    wait_for("stop command has run", lambda: commands() == "start\nstop\n")
    wait_for("everything put back", lambda: profile() == "balanced")
    sequence = events("/tmp/gc-events-2")
    assert sequence == ["config_changed", "game_changed", "setting_changed", "game_ended", "setting_changed"], sequence

with subtest("Hardening: rating by systemd-analyze security, sandbox unchanged"):
    rating = machine.succeed(f"systemd-analyze security --no-pager {SERVICE}")
    overall = re.search(r"Overall exposure level for \S+: ([0-9.]+) (\S+)", rating)
    assert overall is not None, rating[-400:]
    machine.log(f"systemd-analyze security: {overall.group(1)} {overall.group(2)}")
    # before the socket: 1.6 OK; 1.8 since three calls of @resources are allowed for the
    # priorities and cores of a game's threads (systemd-analyze weighs @resources 0.2)
    assert float(overall.group(1)) <= 1.8, overall.group(0)
    capabilities = machine.succeed(f"grep CapBnd /proc/{main_pid()}/status").split()[1]
    # CAP_DAC_READ_SEARCH, CAP_SYS_PTRACE, CAP_SYS_NICE
    assert int(capabilities, 16) == (1 << 2) | (1 << 19) | (1 << 23), capabilities
    assert machine.succeed(f"systemctl show -p StateDirectory --value {SERVICE}").strip() == "gamecore"

with subtest("Without the daemon: no socket, and the command says so"):
    machine.succeed(f"systemctl stop {SERVICE}")
    machine.fail(f"test -e {SOCKET}")
    status, output = call("bob", "hello")
    assert status == 2 and "is the gamecore service running" in output, (status, output)
    # the other commands do what they always did without a daemon
    machine.succeed("gamecore check /etc/gamecore/config.toml")
    machine.succeed("gamecore scan")
    machine.succeed("gamecore hardware")
    machine.fail("gamecore status")
    # the daemon's file stays
    machine.succeed(f"test -e {FILE}")

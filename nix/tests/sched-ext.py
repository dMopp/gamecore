# System test: the setting scx_scheduler, sched_ext through scx_loader (set-up: sched-ext.nix).
#
# Expected: docs/sched-ext.md and docs/protocol.md. The test aborts at the first failure:
# the steps build on each other.
#
# alice is a member of wheel and may change profiles, the games belong to bob.

import json
import re
import shlex
import time
from typing import Any, Callable

SERVICE = "gamecore.service"
LOADER = "org.scx.Loader /org/scx/Loader"
MODES = {"auto": 0, "gaming": 1, "powersave": 2, "lowlatency": 3, "server": 4}
# the schedulers whose program the VM has (sched-ext.nix); offered in scx_loader's order
INSTALLED = {"scx_cosmos", "scx_lavd", "scx_pandemonium"}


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


def loader() -> dict[str, Any]:
    """What scx_loader says about itself right now."""
    raw = machine.succeed(
        f"busctl --system --json=short call {LOADER} org.freedesktop.DBus.Properties GetAll s org.scx.Loader"
    )
    return {name: value["data"] for name, value in json.loads(raw)["data"][0].items()}


def running() -> str:
    """The scheduler as GameCore writes it: none, scx_lavd/gaming or scx_cosmos/[args]."""
    state = loader()
    if state["CurrentScheduler"] == "unknown":
        return "none"
    if state["CurrentSchedulerArgs"]:
        return state["CurrentScheduler"] + "/" + json.dumps(state["CurrentSchedulerArgs"], separators=(",", ":"))
    mode = [name for name, number in MODES.items() if number == state["SchedulerMode"]][0]
    return f"{state['CurrentScheduler']}/{mode}"


def kernel() -> str:
    """sched_ext as the kernel sees it: enabled while a scheduler is loaded."""
    return machine.succeed("cat /sys/kernel/sched_ext/state").strip()


def switch(name: str, mode: str) -> None:
    """Switch by hand, as scxctl does."""
    machine.succeed(f"busctl --system call {LOADER} org.scx.Loader SwitchScheduler su {name} {MODES[mode]}")
    assert running() == f"{name}/{mode}"


def stop() -> None:
    machine.succeed(f"busctl --system call {LOADER} org.scx.Loader StopScheduler")
    wait_for("no scheduler loaded", lambda: kernel() == "disabled")


def call(user: str, method: str, parameters: dict[str, Any] | None = None) -> tuple[int, str]:
    argument = shlex.quote(json.dumps(parameters or {}))
    return machine.execute(f"runuser -u {user} -- gamecore call {method} {argument} 2>&1")


def result(user: str, method: str, parameters: dict[str, Any] | None = None) -> Any:
    status, output = call(user, method, parameters)
    assert status == 0, f"{method} as {user}: status {status}\n{output}"
    return json.loads(output)


def setting() -> dict[str, Any]:
    return result("bob", "status")["settings"]["sched_ext"]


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

with subtest("Offered: hardware names the schedulers scx_loader lists"):
    machine.log(machine.succeed("uname -r; cat /sys/kernel/sched_ext/state"))
    supported = loader()["SupportedSchedulers"]
    machine.log(f"SupportedSchedulers: {supported}")
    assert "scx_lavd" in supported and "scx_cosmos" in supported, supported
    modes_raw = machine.succeed(f"busctl --system --json=short call {LOADER} org.scx.Loader SchedulerModes s scx_cosmos")
    machine.log(f"SchedulerModes of scx_cosmos according to busctl: {modes_raw}")
    hardware = result("bob", "hardware")["settings"]["sched_ext"]
    assert hardware["state"] == "applicable" and hardware["profile_key"] == "scx_scheduler", hardware
    # of scx_loader's list only what is installed in the PATH of its unit
    assert len(supported) > len(INSTALLED), supported
    offered = [name for name in supported if name in INSTALLED]
    missing = [name for name in supported if name not in INSTALLED]
    assert set(offered) == INSTALLED, supported
    assert hardware["values"] == offered, hardware
    assert hardware["not_installed"] == missing, hardware
    assert "gaming" in hardware["modes"]["scx_cosmos"], hardware
    # a scheduler without modes of its own in scx_loader: auto only
    assert hardware["modes"]["scx_pandemonium"] == ["auto"], hardware
    assert "scx_rusty" not in hardware["modes"], hardware
    command = json.loads(machine.succeed("gamecore hardware --json"))["settings"]["sched_ext"]
    assert command["values"] == offered, command
    text = machine.succeed("gamecore hardware")
    assert "-> offers: " + ", ".join(offered) + "\n" in text, text
    assert "-> not installed, not offered: " + ", ".join(missing) in text, text
    assert "-> modes with arguments of their own: " in text, text
    assert result("bob", "status")["settings"]["sched_ext"]["support"]["values"] == offered
    # nothing runs, and GameCore started nothing by asking
    assert running() == "none" and kernel() == "disabled"
    listing = result("bob", "profiles.list")
    assert listing["builtin"]["scx_scheduler"] == "keep" and listing["builtin"]["scx_mode"] == "auto", listing

with subtest("Waking: the call that starts an idle scx_loader through the bus is answered"):
    # That call is lost now and then (about one in 40 with busctl alone); GameCore asks again
    # after a few seconds instead of waiting 25 and calling scx_loader missing.
    for attempt in range(40):
        machine.succeed("systemctl stop scx_loader.service")
        begin = time.monotonic()
        woken = json.loads(machine.succeed("gamecore hardware --json"))["settings"]["sched_ext"]
        took = time.monotonic() - begin
        assert woken["state"] == "applicable", f"attempt {attempt}: {woken}"
        if took > 2:
            machine.log(f"attempt {attempt}: asked again, {took:.1f} s")
    # the daemon is not bothered: it still answers
    assert result("bob", "hardware")["settings"]["sched_ext"]["state"] == "applicable"

with subtest("Each: started for its game, put back the way it was afterwards"):
    # none before: the scheduler is stopped again at the end
    start_game("lavd")
    wait_for("lavd: scx_lavd in gaming mode", lambda: running() == "scx_lavd/gaming", 5)
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)
    state = setting()
    assert (state["set"], state["restore"]) == ("scx_lavd/gaming", "none"), state
    assert "scx_lavd scheduler (gaming mode)" in result("bob", "status")["games"][0]["profile"]
    end_game("lavd")
    wait_for("lavd: no scheduler again", lambda: running() == "none", 5)
    wait_for("the kernel's own scheduler again", lambda: kernel() == "disabled", 30)
    assert len(lines(r"^sched_ext: scx_lavd/gaming -> none \(restored\)$")) == 1
    assert setting()["set"] is None

    # another scheduler ran before, in a mode of its own: it comes back in that mode
    switch("scx_cosmos", "powersave")
    start_game("lavd")
    wait_for("lavd over cosmos", lambda: running() == "scx_lavd/gaming", 5)
    end_game("lavd")
    wait_for("cosmos in powersave again", lambda: running() == "scx_cosmos/powersave", 5)
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)

    # started with arguments of its own: it comes back with them
    # "--": the arguments begin with a dash, busctl would take them for options of its own
    machine.succeed(f"busctl --system -- call {LOADER} org.scx.Loader SwitchSchedulerWithArgs sas scx_cosmos 2 -m all")
    with_args = 'scx_cosmos/["-m","all"]'
    assert running() == with_args, running()
    start_game("lavd")
    wait_for("lavd over cosmos with arguments", lambda: running() == "scx_lavd/gaming", 5)
    assert setting()["restore"] == with_args, setting()
    end_game("lavd")
    wait_for("cosmos with its arguments again", lambda: running() == with_args, 5)

    # none stops the one that runs, for the length of the game
    switch("scx_cosmos", "auto")
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)
    start_game("none")
    wait_for("none: stopped", lambda: running() == "none", 5)
    wait_for("the kernel's own scheduler", lambda: kernel() == "disabled", 30)
    end_game("none")
    wait_for("cosmos again", lambda: running() == "scx_cosmos/auto", 5)

    # keep changes nothing
    start_game("keep")
    time.sleep(2)
    assert running() == "scx_cosmos/auto"
    assert setting()["set"] is None
    end_game("keep")
    stop()

with subtest("Several games: the first keeps its scheduler, a later wish waits"):
    start_game("lavd")
    wait_for("lavd", lambda: running() == "scx_lavd/gaming", 5)
    start_game("cosmos")
    wait_for("the wish of cosmos.exe waits", lambda: "waiting" in setting(), 5)
    assert running() == "scx_lavd/gaming", "switched under the first game"
    assert setting()["waiting"] == [{"key": "cosmos.exe", "name": "cosmos.exe", "value": "scx_cosmos/auto"}], setting()
    assert len(lines(r"^sched_ext: 'scx_cosmos/auto' for cosmos\.exe waits until lavd\.exe ends")) == 1
    assert "waiting: cosmos.exe wants scx_cosmos/auto" in machine.succeed("gamecore status")
    end_game("lavd")
    wait_for("now cosmos.exe has its way", lambda: running() == "scx_cosmos/auto", 5)
    assert "waiting" not in setting()
    end_game("cosmos")
    wait_for("back to none", lambda: running() == "none", 5)

with subtest("Change: another mode for a running game is switched at once"):
    start_game("lavd")
    wait_for("lavd", lambda: running() == "scx_lavd/gaming", 5)
    pid = main_pid()
    begin = time.monotonic()
    # an own game profile replaces the declarative one as a whole, so it names the scheduler too
    own = {"kind": "game", "key": "lavd.exe", "scx_scheduler": "scx_lavd", "scx_mode": "lowlatency"}
    result("alice", "profiles.set", {"profile": own})
    wait_for("lowlatency", lambda: running() == "scx_lavd/lowlatency", 5)
    machine.log(f"change in effect after {time.monotonic() - begin:.2f} s")
    assert setting()["restore"] == "none", setting()
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "lavd.exe"}})
    wait_for("gaming again", lambda: running() == "scx_lavd/gaming", 5)
    assert main_pid() == pid, "no restart"
    end_game("lavd")
    wait_for("back to none", lambda: running() == "none", 5)

def game_pid(game: str) -> str:
    return machine.succeed(f"systemctl show -p MainPID --value gc-{game}").strip()


def nice_of(pid: str) -> str:
    # field 19 of stat; the fields are counted after the program name in parentheses
    stat = machine.succeed(f"cat /proc/{pid}/stat")
    return stat[stat.rindex(")") + 2 :].split()[16]


def game_status(key: str) -> dict[str, Any]:
    games = [game for game in result("bob", "status")["games"] if game["key"] == key]
    assert len(games) == 1, games
    return games[0]


with subtest("X3D: set before the scheduler starts, kept while it runs, back after it"):
    # a stand-in for the driver's file: the VM's processor has no X3D cache
    mode = "/sys/bus/platform/drivers/amd_x3d_vcache/AMDI0101:00/amd_x3d_mode"
    machine.succeed(
        "mount -t tmpfs x3d /sys/bus/platform/drivers && "
        "mkdir -p /sys/bus/platform/drivers/amd_x3d_vcache/AMDI0101:00 && "
        f"echo frequency > {mode}"
    )
    # a new mount namespace for the service: one that has the file (a reload would not see it)
    machine.succeed(f"systemctl restart {SERVICE}")
    machine.wait_for_unit(SERVICE)

    def x3d_state() -> str:
        status, output = call("bob", "hardware")
        return json.loads(output)["settings"]["x3d_mode"]["state"] if status == 0 else ""

    wait_for("the X3D mode can be set", lambda: x3d_state() == "applicable", 30)
    seen = len(journal().splitlines())

    def since(pattern: str) -> int:
        """Where the first line after `seen` that matches is, among the lines after it."""
        new = journal().splitlines()[seen:]
        found = [index for index, line in enumerate(new) if re.search(pattern, line)]
        assert found, f"no line {pattern!r}:\n" + "\n".join(new[-40:])
        return found[0]

    # at the start: the mode first, then the scheduler, in the same scan
    start_game("x3d")
    wait_for("scx_lavd for x3d.exe", lambda: running() == "scx_lavd/auto", 10)
    # what GameCore holds back goes by the scheduler the kernel runs; scx_lavd 1.1.5 takes a
    # few seconds to attach
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)
    assert machine.succeed(f"cat {mode}").strip() == "cache"
    assert since(r"^x3d_mode: frequency -> cache$") < since(r"^sched_ext: none -> scx_lavd/auto$")
    # while it runs another game's mode is held back, with why
    start_game("freq")
    time.sleep(2)
    assert machine.succeed(f"cat {mode}").strip() == "cache"
    held = game_status("freq.exe")["settings"]["x3d_mode"]["skipped"]
    assert held["value"] == "frequency", held
    assert held["reason"].startswith("not while scx_lavd runs: the X3D mode is set before"), held
    end_game("freq")
    # at the end: the scheduler first, the mode after it
    end_game("x3d")
    wait_for("back to none", lambda: running() == "none", 5)
    wait_for("the mode back", lambda: machine.succeed(f"cat {mode}").strip() == "frequency", 10)
    assert since(r"^sched_ext: scx_lavd/auto -> none \(restored\)$") < since(
        r"^x3d_mode: cache -> frequency \(restored\)$"
    )
    machine.succeed("umount /sys/bus/platform/drivers")
    machine.succeed(f"systemctl restart {SERVICE}")
    machine.wait_for_unit(SERVICE)
    wait_for("the X3D mode gone again", lambda: x3d_state() not in ("applicable", ""), 30)

with subtest("Restart: a restart and a kill of the service with a game running"):
    switch("scx_cosmos", "server")
    start_game("lavd")
    wait_for("lavd", lambda: running() == "scx_lavd/gaming", 5)
    machine.succeed(f"systemctl restart {SERVICE}")
    wait_for("taken over", lambda: len(lines(r"^taking over from the previous run, no start command: lavd\.exe")) == 1, 30)
    wait_for("lavd again", lambda: running() == "scx_lavd/gaming", 10)
    assert setting()["restore"] == "scx_cosmos/server", setting()
    old = main_pid()
    machine.succeed(f"systemctl kill -s KILL {SERVICE}")
    wait_for("started again", lambda: main_pid() not in ("0", old), 30)
    wait_for("taken over after the kill", lambda: len(lines(r"^taking over from the previous run, no start command: lavd\.exe")) == 2, 30)
    wait_for("lavd after the kill", lambda: running() == "scx_lavd/gaming", 10)
    assert setting()["restore"] == "scx_cosmos/server", setting()
    end_game("lavd")
    wait_for("cosmos in server mode again", lambda: running() == "scx_cosmos/server", 5)

with subtest("By hand: a scheduler switched while a game runs stays"):
    switch("scx_cosmos", "auto")
    start_game("lavd")
    wait_for("lavd", lambda: running() == "scx_lavd/gaming", 5)
    switch("scx_cosmos", "lowlatency")
    end_game("lavd")
    time.sleep(2)
    assert running() == "scx_cosmos/lowlatency", "the choice made by hand was overwritten"
    assert len(lines(r"^sched_ext: left at 'scx_cosmos/lowlatency' \(changed by someone else while a game was running\)$")) == 1
    stop()

with subtest("No modes: a mode the scheduler has not in scx_loader runs as auto"):
    # why: scx_loader starts it as in auto, yet reports the mode it was asked for
    switch("scx_pandemonium", "gaming")
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)
    stop()

    checked = machine.succeed("gamecore check /etc/gamecore/config.toml")
    machine.log(checked)
    assert (
        'note: scx_mode = "gaming" with scx_scheduler = "scx_pandemonium" (set by game "pan.exe") '
        "is not a mode of scx_pandemonium in scx_loader on this machine: scx_pandemonium runs in "
        "auto here"
    ) in checked.splitlines(), checked
    start_game("pan")
    wait_for("pan: scx_pandemonium in auto", lambda: running() == "scx_pandemonium/auto", 5)
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)
    state = setting()
    assert (state["set"], state["restore"]) == ("scx_pandemonium/auto", "none"), state
    said = "scx_pandemonium scheduler (gaming mode) (scx_pandemonium has no gaming mode in scx_loader, so it runs in auto)"
    assert said in result("bob", "status")["games"][0]["profile"], result("bob", "status")
    assert said in lines(r"^game started: pan\.exe")[-1], journal()[-2000:]
    # what is written is what runs
    assert len(lines(r"^sched_ext: none -> scx_pandemonium/auto$")) == 1, journal()[-2000:]
    end_game("pan")
    wait_for("back to none", lambda: running() == "none", 5)

    # what ran before goes back as it was read, its mode included
    switch("scx_pandemonium", "gaming")
    start_game("lavd")
    wait_for("lavd", lambda: running() == "scx_lavd/gaming", 5)
    assert setting()["restore"] == "scx_pandemonium/gaming", setting()
    end_game("lavd")
    wait_for("pandemonium in gaming again", lambda: running() == "scx_pandemonium/gaming", 5)
    stop()

    # the socket does not save a mode with a scheduler that has it not
    revision = result("alice", "hello")["revision"]
    refused = {"kind": "game", "key": "pan2.exe", "scx_scheduler": "scx_pandemonium", "scx_mode": "gaming"}
    for method in ["profiles.check", "profiles.set"]:
        status, output = call("alice", method, {"profile": refused})
        assert status != 0, output
        assert 'scx_mode = "gaming" is not a mode of scx_pandemonium: scx_loader has only auto for it on this machine' in output, output
    lavd_modes = result("bob", "hardware")["settings"]["sched_ext"]["modes"]["scx_lavd"]
    machine.log(f"modes of scx_lavd: {lavd_modes}")
    for mode in [mode for mode in MODES if mode not in lavd_modes]:
        status, output = call("alice", "profiles.set", {"profile": {**refused, "scx_scheduler": "scx_lavd", "scx_mode": mode}})
        assert status != 0 and "is not a mode of scx_lavd" in output, output
    assert result("alice", "hello")["revision"] == revision, "nothing saved"
    # auto, or a mode left to the profiles below, is fine
    for profile in [{**refused, "scx_mode": "auto"}, {"kind": "game", "key": "pan2.exe", "scx_scheduler": "scx_pandemonium"}]:
        result("alice", "profiles.set", {"profile": profile})
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "pan2.exe"}})

with subtest("Fresh: scx_loader restarted with another configuration, GameCore not"):
    pid = main_pid()
    # gaming arguments for scx_pandemonium, which had none
    machine.succeed(
        "rm /etc/scx_loader.toml && "
        "printf 'default_mode = \"Auto\"\\n[scheds.scx_pandemonium]\\ngaming_mode = [\"--no-adaptive\"]\\n' "
        "> /etc/scx_loader.toml && systemctl restart scx_loader.service"
    )
    modes_raw = machine.succeed(f"busctl --system --json=short call {LOADER} org.scx.Loader SchedulerModes s scx_pandemonium")
    assert json.loads(modes_raw)["data"][0] == [0, 1], modes_raw
    # the command reads it at once, the socket within a few seconds
    command = json.loads(machine.succeed("gamecore hardware --json"))["settings"]["sched_ext"]
    assert command["modes"]["scx_pandemonium"] == ["auto", "gaming"], command
    wait_for(
        "the socket offers gaming for scx_pandemonium",
        lambda: result("bob", "hardware")["settings"]["sched_ext"]["modes"]["scx_pandemonium"] == ["auto", "gaming"],
        10,
    )
    support = result("bob", "status")["settings"]["sched_ext"]["support"]
    assert support["modes"]["scx_pandemonium"] == ["auto", "gaming"], support
    assert lines(r"^sched_ext: scx_loader offers now .*scx_pandemonium \(gaming\)"), journal()[-2000:]
    # the next game start uses it
    start_game("pan")
    wait_for("pan: scx_pandemonium in gaming", lambda: running() == "scx_pandemonium/gaming", 5)
    wait_for("the kernel runs it", lambda: kernel() == "enabled", 30)
    state = setting()
    assert (state["set"], state["restore"]) == ("scx_pandemonium/gaming", "none"), state
    line = lines(r"^game started: pan\.exe")[-1]
    assert "scx_pandemonium scheduler (gaming mode)" in line and "runs in auto" not in line, line
    end_game("pan")
    wait_for("back to none", lambda: running() == "none", 5)
    # the socket saves gaming with it now
    gaming = {"kind": "game", "key": "pan2.exe", "scx_scheduler": "scx_pandemonium", "scx_mode": "gaming"}
    result("alice", "profiles.set", {"profile": gaming})
    result("alice", "profiles.delete", {"profile": {"kind": "game", "key": "pan2.exe"}})
    assert main_pid() == pid, "GameCore was not restarted"

with subtest("Locked: what the scheduler decides itself is not written; ananicy-cpp keeps one off"):
    # a profile that names a scheduler and sets what it decides itself: refused, with the way out
    machine.succeed(
        "printf '[games.\"x.exe\"]\\nscx_scheduler = \"scx_lavd\"\\nnice = -5\\npin_cores = \"0-1\"\\n' "
        "> /tmp/both.toml"
    )
    status, output = machine.execute("gamecore check /tmp/both.toml --no-hardware 2>&1")
    assert status != 0, output
    assert (
        'scx_scheduler = "scx_lavd" and nice, pin_cores in one profile: scx_lavd decides these itself' in output
    ), output
    status, output = call(
        "alice",
        "profiles.set",
        {"profile": {"kind": "game", "key": "x.exe", "scx_scheduler": "scx_lavd", "nice": -5}},
    )
    assert status == 1 and "(invalid_profile," in output, output
    assert "scx_lavd decides it itself" in output, output
    # inherited: noted by the check, not written while the scheduler runs; the I/O priority is
    check = machine.succeed("gamecore check /etc/gamecore/config.toml --no-hardware")
    assert (
        "note: games.locked.exe: nice is not applied: not with "
        "scx_lavd: it decides this itself" in check
    ), check
    # the I/O priority needs an I/O scheduler that honours it; the disk gets one
    machine.succeed("echo bfq > /sys/block/vda/queue/scheduler")
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for(
        "io_priority applicable",
        lambda: len(lines(r"^io_priority: now applicable on this machine: the I/O scheduler bfq on ")) == 1,
    )
    start_game("locked")
    wait_for("scx_lavd for locked.exe", lambda: running() == "scx_lavd/auto", 10)
    pid = game_pid("locked")
    wait_for("the I/O priority is set", lambda: machine.succeed(f"ionice -p {pid}").strip() == "best-effort: prio 0", 5)
    time.sleep(2)
    assert nice_of(pid) == "0", "nice is the scheduler's"
    game = game_status("locked.exe")
    skipped = game["settings"]["nice"]["skipped"]
    assert skipped["value"] == "-5", skipped
    assert skipped["reason"].startswith("not with scx_lavd: it decides this itself"), skipped
    assert "nice -5 (not applied: not with scx_lavd" in game["profile"], game["profile"]
    said = lines(r"^nice: '-5' for locked\.exe is not set: not with scx_lavd: it decides this itself")
    assert len(said) == 1, said
    end_game("locked")
    wait_for("back to none", lambda: running() == "none", 5)

    # ananicy-cpp runs, and a rule of it sets nice (for a program that is no game): every
    # scheduler reads that as the weight, so none is started, and it is said why
    machine.succeed("systemctl start ananicy-cpp")
    hardware = json.loads(machine.succeed("gamecore hardware --json"))["ananicy"]
    assert hardware["sets"]["nice"].startswith("for helper (rule in /etc/ananicy.d/10-tools/helper.rules"), hardware
    assert set(hardware["schedulers"]) == INSTALLED, hardware["schedulers"]
    tip = [t for t in json.loads(machine.succeed("gamecore advice --json"))["tips"] if t["id"] == "ananicy"][0]
    assert tip["outcome"] == "hint" and "Turn it off" in tip["remedy"]["text"], tip
    assert "note: games.lavd.exe: scx_lavd is not started while ananicy-cpp runs" in machine.succeed(
        "gamecore check /etc/gamecore/config.toml"
    )
    start_game("lavd")
    time.sleep(3)
    assert running() == "none", running()
    assert setting()["set"] is None, setting()
    skipped = game_status("lavd.exe")["settings"]["sched_ext"]["skipped"]
    assert skipped["value"] == "scx_lavd/gaming", skipped
    assert skipped["reason"].startswith(
        "scx_lavd is not started while ananicy-cpp runs: ananicy-cpp sets nice for helper (rule in "
    ), skipped
    said = lines(r"^sched_ext: 'scx_lavd/gaming' for lavd\.exe is not set: scx_lavd is not started while ananicy-cpp")
    assert len(said) == 1, said
    # ananicy-cpp stops: with the next look the scheduler starts, without a restart of GameCore
    machine.succeed("systemctl stop ananicy-cpp")
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for("scx_lavd once ananicy-cpp is gone", lambda: running() == "scx_lavd/gaming", 15)
    end_game("lavd")
    wait_for("back to none", lambda: running() == "none", 5)

with subtest("Missing: a scheduler scx_loader does not list, and no scx_loader at all"):
    checked = machine.succeed("gamecore check /etc/gamecore/config.toml")
    machine.log(checked)
    note = [line for line in checked.splitlines() if line.startswith('note: scx_scheduler = "scx_nothere"')]
    assert len(note) == 1 and 'set by game "unknown.exe"' in note[0], checked
    start_game("unknown")
    wait_for("the status names the skipped wish", lambda: "skipped" in setting(), 5)
    state = setting()
    assert state["set"] is None and state["skipped"]["value"] == "scx_nothere/auto", state
    assert state["skipped"]["reason"].startswith("scx_loader offers only "), state
    # the game's line does not name it as applied
    line = result("bob", "status")["games"][0]["profile"]
    assert "scx_nothere scheduler (not set here: scx_loader offers only " in line, line
    time.sleep(2)
    assert running() == "none"
    assert len(lines(r"^sched_ext: 'scx_nothere/auto' is not set: scx_loader offers only ")) == 1
    assert lines(r"cannot set") == [], journal()[-2000:]
    end_game("unknown")

    # in scx_loader's list, but its program is not where scx_loader looks
    rusty = [line for line in checked.splitlines() if line.startswith('note: scx_scheduler = "scx_rusty"')]
    assert rusty == [
        'note: scx_scheduler = "scx_rusty" (set by game "rusty.exe") is not available here: '
        "scx_rusty is not installed where scx_loader looks for it"
    ], checked
    start_game("rusty")
    wait_for("the status names the skipped wish", lambda: "skipped" in setting(), 5)
    state = setting()
    assert state["set"] is None and state["skipped"]["value"] == "scx_rusty/auto", state
    assert state["skipped"]["reason"] == f"scx_rusty is not installed (scx_loader offers only {', '.join(offered)} on this machine)", state
    time.sleep(2)
    assert running() == "none"
    end_game("rusty")

    # force_settings: handed to scx_loader all the same
    machine.succeed(
        "target=$(readlink -f /etc/gamecore/config.toml) && "
        "{ echo 'force_settings = [\"scx_scheduler\"]'; cat \"$target\"; } > /etc/gamecore/config.toml.new && "
        "mv -f /etc/gamecore/config.toml.new /etc/gamecore/config.toml"
    )
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for("forced", lambda: result("bob", "hardware")["settings"]["sched_ext"]["forced"], 10)
    assert "scx_rusty" not in machine.succeed("gamecore check /etc/gamecore/config.toml")
    start_game("rusty")
    wait_for("scx_rusty handed to scx_loader", lambda: running() == "scx_rusty/auto", 5)
    assert setting()["set"] == "scx_rusty/auto", setting()
    end_game("rusty")
    wait_for("back to none", lambda: running() == "none", 5)

    # scx_loader gone: not applicable, with the reason
    # (a runtime mask would not do: the unit in /etc/systemd/system comes first, and the bus
    # starts it again at the next question)
    machine.succeed(
        "mkdir -p /run/systemd/system/scx_loader.service.d && "
        "printf '[Service]\\nExecStart=\\nExecStart=/run/current-system/sw/bin/false\\n' "
        "> /run/systemd/system/scx_loader.service.d/gone.conf && "
        "systemctl daemon-reload && systemctl stop scx_loader.service"
    )
    assert machine.execute(f"busctl --system call {LOADER} org.freedesktop.DBus.Peer Ping")[0] != 0
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for(
        "the daemon knows scx_loader is gone",
        lambda: result("bob", "hardware")["settings"]["sched_ext"]["state"] == "not_applicable",
    )
    # scx.service is installed in this machine (stopped): it is named as the way schedulers
    # are managed here, and that GameCore uses scx_loader only
    gone = json.loads(machine.succeed("gamecore hardware --json"))["settings"]["sched_ext"]
    assert gone["reason"] == (
        "schedulers are managed by scx.service (scxcli), GameCore switches them only through scx_loader"
    ), gone
    assert gone["hint"].startswith("to let GameCore switch per game, install scx_loader"), gone
    # (forced since the step above, which the line says too)
    assert lines(r"^sched_ext: now not applicable on this machine.*: schedulers are managed by scx\.service"), journal()[-2000:]
    start_game("lavd")
    time.sleep(2)
    assert setting()["set"] is None
    # neither the status nor the log name it as applied
    line = result("bob", "status")["games"][0]["profile"]
    assert "scx_lavd scheduler (gaming mode) (not available here, not written)" in line, line
    started = lines(r"^game started: lavd\.exe")[-1]
    assert "(not available here, not written)" in started, started
    end_game("lavd")
    machine.succeed("rm -r /run/systemd/system/scx_loader.service.d && systemctl daemon-reload")
    assert machine.succeed(f"systemctl show -p NRestarts --value {SERVICE}").strip() == "1", "only the kill"
    assert machine.succeed(f"systemctl is-active {SERVICE}").strip() == "active"


def ops() -> str:
    """The kernel's name for the scheduler that runs (`cosmos_1.1.4_…`), empty for none."""
    return machine.succeed("cat /sys/kernel/sched_ext/root/ops 2>/dev/null || true").strip()


def daemon_hardware() -> dict[str, Any]:
    return result("bob", "hardware")["settings"]["sched_ext"]


def is_active(unit: str) -> str:
    return machine.execute(f"systemctl is-active {unit}")[1].strip()


def advice_tip(tip: str) -> dict[str, Any]:
    tips = json.loads(machine.succeed("runuser -u alice -- gamecore advice --json"))["tips"]
    return [found for found in tips if found["id"] == tip][0]


CONFLICT = "two programs start sched_ext schedulers here: scx.service runs one, and scx_loader is installed too"

with subtest("scx.service: named, never switched against, scx_loader left asleep"):
    # (force_settings names scx_scheduler since the step above: forced or not, nothing is
    # switched against scx.service)
    machine.succeed("systemctl stop scx_loader.service")
    wait_for("no scheduler loaded", lambda: kernel() == "disabled")
    machine.succeed("systemctl start scx.service")
    wait_for("scx_cosmos attached", lambda: kernel() == "enabled" and ops().startswith("cosmos"))
    service_pid = machine.succeed("systemctl show -p MainPID --value scx.service").strip()

    # named alike in `gamecore hardware`, its text and the socket; scx_loader is installed here
    # (not applicable already since the step above, for another reason: wait for this one)
    wait_for("the daemon names scx.service", lambda: daemon_hardware()["reason"].startswith(CONFLICT), 15)
    found = json.loads(machine.succeed("gamecore hardware --json"))["settings"]["sched_ext"]
    assert found["reason"].startswith(CONFLICT), found
    assert found["hint"].startswith("use one of the two: to let GameCore switch per game, stop and disable scx.service"), found
    assert daemon_hardware()["reason"] == found["reason"], daemon_hardware()
    text = machine.succeed("gamecore hardware")
    assert CONFLICT in text, text
    # the advice: scx.service on its own so far
    tip = advice_tip("scx-service")
    assert tip["outcome"] == "fine" and tip["found"].startswith("scx.service runs scx_cosmos (pid "), tip

    # a scheduler, "none", and one with priorities the scheduler decides: nothing is switched
    for game, value in [("lavd", "scx_lavd/gaming"), ("none", "none"), ("locked", "scx_lavd/auto")]:
        start_game(game)
        wait_for(f"{game}.exe: skipped", lambda: (setting().get("skipped") or {}).get("value") == value, 10)
        skipped = setting()["skipped"]
        assert skipped["reason"].startswith(CONFLICT), skipped
        assert setting()["set"] is None, setting()
        if game == "locked":
            # what is locked is locked for the scheduler that runs, not the one asked for (from
            # the scan after the one that found the scheduler not started)
            nice = lambda: game_status("locked.exe")["settings"]["nice"]["skipped"]["reason"]
            wait_for("nice locked for scx_cosmos", lambda: nice().startswith("scx_cosmos is running (not started by GameCore)"), 5)
        time.sleep(2)
        end_game(game)
        time.sleep(1)
        # the same scheduler, the same process of scx.service; scx_loader still asleep
        assert ops().startswith("cosmos"), ops()
        assert machine.succeed("systemctl show -p MainPID --value scx.service").strip() == service_pid
        # (failed, not inactive: the step above made it fail on purpose, and a stop keeps that)
        assert is_active("scx_loader.service") in ("inactive", "failed"), is_active("scx_loader.service")
    said = lines(rf"^sched_ext: 'scx_lavd/gaming' is not set: {re.escape(CONFLICT)}")
    assert len(said) == 1, said
    assert lines(r"cannot set") == [], journal()[-2000:]

    # scx_loader woken by someone else: two programs that start schedulers, a hint
    machine.succeed(f"busctl --system call {LOADER} org.freedesktop.DBus.Peer Ping")
    wait_for("scx_loader runs", lambda: is_active("scx_loader.service") == "active", 10)
    tip = advice_tip("scx-service")
    assert tip["outcome"] == "hint" and "and scx_loader runs too (pid " in tip["found"], tip
    assert ops().startswith("cosmos"), ops()

    # scx.service stopped (scxcli stop does that): GameCore switches through scx_loader again
    machine.succeed("systemctl stop scx.service")
    wait_for("no scheduler loaded", lambda: kernel() == "disabled")
    wait_for("applicable again", lambda: daemon_hardware()["state"] == "applicable", 15)
    reason = daemon_hardware()["reason"]
    assert reason.endswith("(scx.service is installed too: while it runs, GameCore switches nothing)"), reason
    start_game("lavd")
    wait_for("scx_lavd for lavd.exe", lambda: running() == "scx_lavd/gaming", 10)
    end_game("lavd")
    wait_for("back to none", lambda: running() == "none", 5)

    # a scheduler started by hand, outside scx.service and scx_loader: not switched against
    cosmos = re.search(r"path=([^ ;]+)", machine.succeed("systemctl show -p ExecStart --value scx.service"))
    assert cosmos, "the stand-in's program"
    machine.succeed(f"systemd-run --unit=by-hand --property=Type=exec {cosmos.group(1)}")
    wait_for("scx_cosmos by hand", lambda: kernel() == "enabled" and ops().startswith("cosmos"))
    start_game("lavd")
    wait_for("lavd.exe: skipped", lambda: (setting().get("skipped") or {}).get("value") == "scx_lavd/gaming", 10)
    reason = setting()["skipped"]["reason"]
    assert reason.startswith(
        "scx_cosmos is running (not started by GameCore), and not through scx_loader either"
    ), reason
    time.sleep(2)
    assert ops().startswith("cosmos") and running() == "none", (ops(), running())
    end_game("lavd")
    machine.succeed("systemctl stop by-hand")
    wait_for("no scheduler loaded", lambda: kernel() == "disabled")
    assert machine.succeed(f"systemctl is-active {SERVICE}").strip() == "active"

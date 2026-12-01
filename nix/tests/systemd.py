# System test: what the GameCore service and systemd agree on (set-up: systemd.nix).
#
# Expected: docs/service.md (Type=notify, Restart=on-failure, least
# privilege, hardening) and "Commands" (reload without restart; while a game is running, apply
# only what changed). Unlike vm.py this test aborts at the first failure: the steps build on each
# other.

import re
import time
from typing import Callable

SERVICE = "gamecore.service"
SPLIT = "/proc/sys/kernel/split_lock_mitigate"
# What tells the test whether the daemon has applied or put back something is the power
# profile. The daemon leaves split_lock_mitigate alone in a VM whose processor reports no
# split-lock detection (the switch does nothing there).


def show(property_name: str) -> str:
    return machine.succeed(f"systemctl show -p {property_name} --value {SERVICE}").strip()


def main_pid() -> int:
    return int(show("MainPID"))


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
    # s "balanced"
    answer = machine.succeed(
        "busctl --system get-property org.freedesktop.UPower.PowerProfiles "
        "/org/freedesktop/UPower/PowerProfiles org.freedesktop.UPower.PowerProfiles ActiveProfile"
    )
    return answer.strip().split('"')[1]


machine.wait_for_unit("multi-user.target")
# The booted system; after a switch /run/current-system points at the new one, and that has
# no specialisations of its own any more.
BASE = machine.succeed("readlink -f /run/current-system").strip()

with subtest("Readiness: Type=notify, and the boot does not wait for power-profiles-daemon"):
    assert show("Type") == "notify", show("Type")
    assert show("NotifyAccess") == "main", show("NotifyAccess")
    assert show("ActiveState") == "active", show("ActiveState")
    assert show("NRestarts") == "0", show("NRestarts")
    # From the start of the process to READY=1. power-profiles-daemon is ordered after
    # multi-user.target; if the daemon asked for the power profile before reporting its
    # readiness, it would wait here for something that waits for it (25 s per bus name).
    begun = int(show("InactiveExitTimestampMonotonic"))
    ready = int(show("ActiveEnterTimestampMonotonic"))
    duration = (ready - begun) / 1e6
    machine.log(f"start to readiness: {duration:.2f} s")
    assert 0 <= duration < 5, f"start to readiness took {duration:.1f} s"
    # The values of the settings are in the journal as soon as power-profiles-daemon has been
    # started through the bus; the power profile comes from there.
    wait_for("journal names the settings", lambda: len(lines(r"^settings now: ")) == 1, 60)
    values = lines(r"^settings now: ")[0]
    assert "power_profile=balanced" in values and "split_lock_mitigate=1" in values, values
    start = lines(r"^gamecore .* started")[0]
    assert "1 game profile(s), 0 regex profile(s)" in start, start

with subtest("Hardening: the daemon still reads in the player's home and environment"):
    # Steam's manifest in a home that only alice can enter
    machine.succeed(
        "install -d -m 700 -o alice -g users /home/alice",
        "install -d -o alice -g users /home/alice/.local /home/alice/.local/share "
        "/home/alice/.local/share/Steam /home/alice/.local/share/Steam/steamapps",
        "printf '\"AppState\"\\n{\\n\\t\"appid\"\\t\"7\"\\n\\t\"name\"\\t\"Seven Dwarfs\"\\n}\\n' "
        "> /home/alice/.local/share/Steam/steamapps/appmanifest_7.acf",
        "chown alice:users /home/alice/.local/share/Steam/steamapps/appmanifest_7.acf",
        "chmod 600 /home/alice/.local/share/Steam/steamapps/appmanifest_7.acf",
    )
    machine.succeed("gc-game gc-steam /home/alice/.local/share/Steam/ubuntu12_32/reaper SteamLaunch AppId=7 -- /game")
    wait_for("Steam game recognised", lambda: len(lines(r"^game started: ")) == 1)
    started = lines(r"^game started: ")[0]
    assert started.startswith("game started: Seven Dwarfs (Steam 7)"), started
    wait_for("power profile switched", lambda: profile() == "performance")
    assert len(lines(r"^power_profile: balanced -> performance")) == 1
    # The session variable from /proc/<pid>/environ of the game (owned by alice) has arrived
    remembered = machine.succeed("cat /run/gamecore/games.json")
    assert "wayland-gc" in remembered, remembered
    machine.succeed("systemctl stop gc-steam.service")
    wait_for("everything put back", lambda: profile() == "balanced" and len(lines(r"^game ended: ")) == 1)

with subtest("Hardening: what the sandbox allows and what it does not"):
    # the same restrictions as the service, through systemd-run (gc-like-service)
    capabilities = machine.succeed("gc-like-service grep CapBnd /proc/self/status").split()[1]
    # bit 2 CAP_DAC_READ_SEARCH, bit 19 CAP_SYS_PTRACE, bit 23 CAP_SYS_NICE
    assert int(capabilities, 16) == (1 << 2) | (1 << 19) | (1 << 23), capabilities
    # priorities and cores of another user's process: the three calls given back from
    # @resources, with CAP_SYS_NICE; the rest of the group stays refused
    machine.succeed("systemd-run --quiet --unit=gc-sleeper --uid=alice sleep 1000")
    sleeper = machine.succeed("systemctl show --property=MainPID --value gc-sleeper").strip()
    machine.succeed(f"gc-like-service renice -n -5 -p {sleeper}")
    machine.succeed(f"gc-like-service ionice -c 2 -n 0 -p {sleeper}")
    machine.succeed(f"gc-like-service taskset -p 1 {sleeper}")
    assert machine.succeed(f"ps -o ni= -p {sleeper}").strip() == "-5"
    # sched_setscheduler (here SCHED_BATCH, which RestrictRealtime= does not cover)
    status, output = machine.execute(f"gc-like-service chrt --batch -p 0 {sleeper} 2>&1")
    assert status != 0 and "not permitted" in output, output
    machine.succeed("systemctl stop gc-sleeper")
    # sysfs and sysctl: files owned by root, writable without any capability. The X3D switch
    # and the governor are in /sys as well; the VM has neither.
    machine.succeed("gc-like-service sh -c 'echo 1 > /sys/devices/system/cpu/cpu1/online'")
    machine.succeed(f"gc-like-service sh -c 'echo 1 > {SPLIT}'")
    machine.succeed("gc-like-service cat /home/alice/.local/share/Steam/steamapps/appmanifest_7.acf")
    # ... and nothing else: no writing outside /run/gamecore, no network, no change of user,
    # no ptrace
    for forbidden in [
        "touch /etc/gc-probe",
        "touch /var/lib/gc-probe",
        "touch /home/alice/gc-probe",
        "touch /root/gc-probe",
        "sh -c 'echo 1 > /sys/fs/cgroup/gc-probe'",
        "ip link set lo down",
        "chown alice /run/gamecore",
        "setpriv --reuid=alice --regid=users --clear-groups true",
        "head -c1 /dev/kmsg",
    ]:
        status, output = machine.execute(f"gc-like-service {forbidden} 2>&1")
        assert status != 0, f"succeeded in the sandbox: {forbidden}\n{output}"
    network = machine.succeed("gc-like-service ls /sys/class/net").split()
    assert network == ["lo"], network

with subtest("Hardening: rating by systemd-analyze security"):
    rating = machine.succeed(f"systemd-analyze security --no-pager {SERVICE}")
    print(rating)
    overall = re.search(r"Overall exposure level for \S+: ([0-9.]+) (\S+)", rating)
    assert overall is not None, rating[-400:]
    machine.log(f"systemd-analyze security: {overall.group(1)} {overall.group(2)}")
    # Value before the hardening: 9.1 UNSAFE. The threshold is just above the value the unit
    # reaches; whoever drops an option is meant to notice it here.
    assert float(overall.group(1)) <= 3.5, overall.group(0)

with subtest("The example unit for systems without the NixOS module says the same as the module"):
    # Lines of the section [Service]; what depends on where the programs are stays out
    def service_lines(file: str) -> set[str]:
        text = machine.succeed(f"cat {file}")
        section = text.split("[Service]")[1].split("[Install]")[0]
        lines_ = {z.strip() for z in section.splitlines() if "=" in z and not z.startswith("#")}
        return {z for z in lines_ if not re.match(r"Environment=|Exec(Start|Reload|StopPost)=", z)}

    module = service_lines("/etc/systemd/system/gamecore.service")
    example = service_lines("/etc/gc-example.service")
    assert module == example, f"only in the module: {sorted(module - example)}, only in the example: {sorted(example - module)}"
    assert len(module) > 30, module
    # and both put back what a daemon that is gone left changed, before the status goes
    for file in ["/etc/systemd/system/gamecore.service", "/etc/gc-example.service"]:
        posts = re.findall(r"^ExecStopPost=(.*)$", machine.succeed(f"cat {file}"), re.M)
        assert len(posts) == 2 and posts[0].endswith("/gamecore restore-leftovers"), (file, posts)

with subtest("Reload: the running daemon loads a changed configuration"):
    machine.succeed(r"gc-game gc-one 'C:\Game\One.exe'")
    wait_for("game 'One' recognised", lambda: len(lines(r"^game started: One")) == 1)
    wait_for("power profile switched", lambda: profile() == "performance")
    pid = main_pid()
    before = len(journal().splitlines())

    output = machine.succeed(f"{BASE}/specialisation/changed/bin/switch-to-configuration test 2>&1")
    machine.log(output)
    reloaded = re.search(r"^reloading the following units: .*\bgamecore\.service", output, re.M)
    assert reloaded is not None, output
    # first /etc, then the signal
    assert 0 <= output.find("setting up /etc") < reloaded.start(), output
    for line in output.splitlines():
        if re.match(r"(re)?starting the following units|stopping the following units", line):
            assert SERVICE not in line, line

    # Exactly one message, and it names the new configuration: when the signal came,
    # /etc/gamecore/config.toml already pointed at the new file.
    wait_for("daemon has reloaded", lambda: len(lines(r"^configuration reloaded: ")) == 1)
    loaded = lines(r"^configuration reloaded: ")[0]
    assert loaded == "configuration reloaded: 2 game profile(s), 1 regex profile(s)", loaded
    assert "two.exe" in machine.succeed("cat /etc/gamecore/config.toml")
    assert main_pid() == pid, f"daemon was restarted: PID {pid} -> {main_pid()}"
    assert show("NRestarts") == "0"
    assert show("ActiveState") == "active"
    # The running game keeps its settings; nothing was put back and applied again
    time.sleep(2)
    since = journal().splitlines()[before:]
    assert profile() == "performance"
    assert not [z for z in since if "->" in z or z.startswith("game ")], since

    # by hand it works the same way; systemd sees the state "reloading" come and go
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_for("second reload", lambda: len(lines(r"^configuration reloaded: ")) == 2)
    wait_for("service active again", lambda: show("ActiveState") == "active")
    assert main_pid() == pid

with subtest("Restart: a changed unit restarts the service, the game is taken over"):
    output = machine.succeed(f"{BASE}/specialisation/verbose/bin/switch-to-configuration test 2>&1")
    machine.log(output)
    wait_for("new daemon is running", lambda: show("ActiveState") == "active" and main_pid() not in (0, pid))
    assert "--verbose" in show("ExecStart")
    wait_for("game taken over", lambda: len(lines(r"^taking over from the previous run, no start command: One")) == 1)
    wait_for("power profile is at performance again", lambda: profile() == "performance")
    # the debug level is on: messages with level 7, and only there
    level7 = machine.succeed(f"journalctl -u {SERVICE} -p 7..7 -o cat --no-pager")
    assert "to systemd: READY=1" in level7 and "configuration: " in level7, level7
    info = machine.succeed(f"journalctl -u {SERVICE} -p 0..6 -o cat --no-pager")
    assert "to systemd:" not in info

with subtest("Watchdog: a daemon that hangs is killed and started again"):
    assert show("WatchdogUSec") == "2min", show("WatchdogUSec")
    # For the test a short timeout instead of the module's two minutes
    machine.succeed(
        "mkdir -p /run/systemd/system/gamecore.service.d",
        "printf '[Service]\\nWatchdogSec=8s\\nTimeoutAbortSec=5s\\n' > /run/systemd/system/gamecore.service.d/short.conf",
        "systemctl daemon-reload",
        f"systemctl restart {SERVICE}",
    )
    assert show("WatchdogUSec") == "8s", show("WatchdogUSec")
    taken_over = r"^taking over from the previous run, no start command: One"
    wait_for("game taken over", lambda: len(lines(taken_over)) == 2)
    pid = main_pid()
    restarts = int(show("NRestarts"))
    # 20 s without disturbance, more than twice the timeout: the keep-alives arrive
    time.sleep(20)
    assert main_pid() == pid and int(show("NRestarts")) == restarts, journal()[-2000:]
    machine.succeed(f"kill -STOP {pid}")
    wait_for("systemd has replaced the hanging daemon", lambda: int(show("NRestarts")) == restarts + 1 and show("ActiveState") == "active", 40)
    assert main_pid() != pid
    message = machine.succeed(f"journalctl -u {SERVICE} -o cat --no-pager | grep -i 'watchdog timeout'")
    machine.log(message)
    # the new daemon cleans up and takes the game over, without a start command
    wait_for("game taken over after the watchdog", lambda: len(lines(taken_over)) == 3)
    wait_for("power profile is at performance again", lambda: profile() == "performance")

with subtest("Stopping: STOPPING=1, afterwards everything is put back"):
    machine.succeed(f"systemctl stop {SERVICE}")
    assert profile() == "balanced"
    level7 = machine.succeed(f"journalctl -u {SERVICE} -p 7..7 -o cat --no-pager")
    assert "to systemd: STOPPING=1" in level7, level7[-1500:]
    assert show("Result") == "success", show("Result")
    # SIGTERM goes to the daemon only (KillMode=mixed). If it went to all processes of the
    # unit, it would also hit the busctl with which the daemon puts the power profile back
    # while stopping, as soon as it reacts to the signal fast enough - and the profile would
    # stay. Several rounds, because this is a race.
    assert show("KillMode") == "mixed", show("KillMode")
    for round_ in range(5):
        # systemd does not otherwise allow that many starts in ten seconds (StartLimitBurst)
        machine.succeed(f"systemctl reset-failed {SERVICE}; systemctl start {SERVICE}")
        wait_for(f"round {round_}: game taken over, power profile applied", lambda: profile() == "performance")
        machine.succeed(f"systemctl stop {SERVICE}")
        assert profile() == "balanced", f"round {round_}: power profile not put back after stopping"
    assert not lines(r"busctl ended with signal"), lines(r"busctl ended with signal")
    machine.succeed("systemctl stop gc-one.service")

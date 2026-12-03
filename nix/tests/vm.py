# System test for the GameCore service in a NixOS VM (set-up: vm.nix).
#
# Each scenario runs on its own: before it the service is stopped, all sham games are ended,
# the knobs are set to their initial values and the service is started again. A red scenario
# does not abort the run; at the end there is a table, and the test fails if at least one
# scenario is red.
#
# What is expected is written down in docs/. The note on a scenario names the page and the
# section there that it checks.

import base64
import json
import re
import struct
import time
import tomllib
from collections.abc import Callable
from typing import Any

TRACES = "/var/lib/gc-traces"
SPLIT = "/proc/sys/kernel/split_lock_mitigate"
PPD = (
    "org.freedesktop.UPower.PowerProfiles /org/freedesktop/UPower/PowerProfiles "
    "org.freedesktop.UPower.PowerProfiles"
)
SERVICE = "gamecore.service"

# argv[0] of a Wine program; the configured name is "game.exe"
EXE = r"C:\Game\Game.exe"
EXE_LONGRUN = r"C:\Game\Longrun.exe"

# What a game with the default profile changes in this VM (there is no x3d_mode here)
APPLIED = {"split_lock_mitigate": "0", "power_profile": "performance"}
# Initial values; read from the freshly booted VM when taking stock
BASE: dict[str, str] = {}
# Where /etc/gamecore/config.toml points after booting
ETC_TARGET = ""
# The same system with a changed GameCore configuration (vm.nix: specialisation.changed)
CHANGED = "/run/booted-system/specialisation/changed"

# Session variables that gc-start-game hands the sham game
GAME_ENVIRONMENT = {
    "DISPLAY": ":7",
    "WAYLAND_DISPLAY": "wayland-gc",
    "XDG_CURRENT_DESKTOP": "GcTest",
    "LANG": "de_DE.UTF-8",
    "PATH": "/gc/gamepath:/run/current-system/sw/bin",
}


class Failure(Exception):
    pass


class Skipped(Exception):
    """The VM does not meet a scenario's precondition; that is no fault of the service."""


class Scenario:
    def __init__(self, ident: str, title: str, spec: str) -> None:
        self.ident = ident
        self.title = title
        self.spec = spec
        self.failures: list[str] = []
        self.skipped = ""
        self.duration = 0.0

    def skip(self, reason: str) -> None:
        raise Skipped(reason)

    def require(self, met: bool, message: str) -> None:
        """Without this the scenario cannot go on."""
        if not met:
            raise Failure(message)

    def check(self, met: bool, message: str) -> None:
        """Record it and keep checking."""
        if not met:
            machine.log(f"RED {self.ident}: {message}")
            self.failures.append(message)


results: list[Scenario] = []
# What a scenario counted, so that the following one can judge it
counted: dict[str, int] = {}
game_number = 0


# --- Reading the state ------------------------------------------------------------------------


def knobs() -> dict[str, str]:
    _, split = machine.execute(f"cat {SPLIT}")
    _, profile = machine.execute(f"busctl --system get-property {PPD} ActiveProfile")
    return {
        "split_lock_mitigate": split.strip(),
        "power_profile": profile.strip().removeprefix('s "').removesuffix('"'),
    }


def status() -> dict[str, Any] | None:
    """`gamecore status --json`, None as long as the service writes no status."""
    code, text = machine.execute("gamecore status --json 2>/dev/null")
    if code != 0 or not text.strip():
        return None
    try:
        read: dict[str, Any] = json.loads(text)
    except ValueError:
        return None
    return read


def games() -> dict[str, dict[str, Any]] | None:
    """The games from `gamecore status` by key, None without a status."""
    state = status()
    if state is None:
        return None
    return {game["key"]: game for game in state["games"]}


def restore_values() -> dict[str, Any]:
    """The value the service wants to put each knob back to (None: nothing changed)."""
    state = status()
    if state is None:
        return {}
    return {name: state["settings"][name]["restore"] for name in BASE}


def main_pid() -> int:
    return int(machine.succeed(f"systemctl show -p MainPID --value {SERVICE}").strip())


def restarts() -> int:
    return int(machine.succeed(f"systemctl show -p NRestarts --value {SERVICE}").strip())


def situation() -> str:
    _, journal = machine.execute(f"journalctl -u {SERVICE} -n 15 --no-pager -o cat")
    _, active = machine.execute(f"systemctl is-active {SERVICE}")
    return (
        f"  service: {active.strip()}\n"
        f"  knobs: {knobs()}\n"
        f"  status: {json.dumps(status())}\n"
        f"  journal (last lines):\n    " + "\n    ".join(journal.splitlines())
    )


def traces(event: str, game: str) -> list[dict[str, str]]:
    """What the start/stop commands left behind, oldest first."""
    _, raw = machine.execute(
        f"cd {TRACES} && for f in {event}.{game}.*; do "
        '[ -f "$f" ] && { cat "$f"; echo ==END==; }; done; true'
    )
    entries = []
    for block in raw.split("==END==\n"):
        if not block.strip():
            continue
        entry = {}
        for line in block.splitlines():
            name, _, value = line.partition("=")
            entry[name] = value
        entries.append(entry)
    return sorted(entries, key=lambda e: float(e.get("time", "0")))


# --- Waiting and acting -----------------------------------------------------------------------


def wait_for(description: str, condition: Callable[[], bool], timeout: float = 20.0) -> None:
    end = time.monotonic() + timeout
    while not condition():
        if time.monotonic() > end:
            raise Failure(f"{description}: did not happen within {timeout:.0f} s.\n{situation()}")
        time.sleep(0.25)


def start_game(form: str, value: str, user: str = "alice") -> tuple[str, int]:
    """Starts a sham game; returns the unit and the PID of the game process."""
    global game_number
    game_number += 1
    unit = f"gc-game-{game_number}.service"
    machine.succeed(f"gc-start-game {unit} {user} {form} '{value}'")
    pid = int(machine.succeed(f"systemctl show -p MainPID --value {unit}").strip())
    expected = {
        "steam": f"reaper SteamLaunch AppId={value} ",
        "steam-install": f"reaper SteamLaunch AppId={value} Install=1 ",
        "rename-argv": "notyet-",
        "rename-comm": "notyet-",
    }.get(form, value)
    wait_for(
        f"sham game {unit} has the expected command line ({expected})",
        lambda: expected in machine.execute(f"tr '\\0' ' ' < /proc/{pid}/cmdline")[1],
        5,
    )
    return unit, pid


def end_game(unit: str) -> None:
    machine.succeed(f"systemctl stop {unit}")


def is_running(pid: int) -> bool:
    return machine.execute(f"kill -0 {pid}")[0] == 0


def reset(configuration: str = "") -> None:
    """As freshly booted: service running, no game, knobs at their initial values, no traces.

    configuration: name of a specialisation from vm.nix whose GameCore configuration the
    service starts with; empty for that of the booted system.
    """
    target = ETC_TARGET
    if configuration:
        target = f'"$(readlink -f /run/booted-system/specialisation/{configuration}/etc/gamecore/config.toml)"'
    machine.succeed(
        # If a scenario activated the changed configuration, back to the booted system
        'if [ "$(readlink -f /run/current-system)" != "$(readlink -f /run/booted-system)" ]; then '
        "/run/booted-system/bin/switch-to-configuration test >&2; fi; "
        f"systemctl stop {SERVICE}; "
        f"ln -sfn {target} /etc/gamecore/config.toml; "
        "systemctl stop 'gc-game-*.service'; "
        # Sham games and commands that are still running
        "pkill -KILL -U alice,bob || true; "
        f"echo {BASE['split_lock_mitigate']} > {SPLIT}; "
        f"busctl --system set-property {PPD} ActiveProfile s {BASE['power_profile']}; "
        f"rm -f {TRACES}/* {TRACES}/.new.*; "
        # What the service remembered belongs to the previous scenario (/run is empty after booting)
        "rm -rf /run/gamecore; "
        f"systemctl reset-failed {SERVICE} 2>/dev/null || true; "
        f"systemctl start {SERVICE}"
    )
    wait_for("service ready: 'gamecore status' without games", lambda: games() == {})
    if knobs() != BASE:
        raise Failure(f"Cannot establish the initial state.\n{situation()}")


def wait_applied(key: str) -> None:
    wait_for(
        f"game '{key}' is listed in 'gamecore status'",
        lambda: key in (games() or {}),
    )
    wait_for(f"knobs are at the game values {APPLIED}", lambda: knobs() == APPLIED)


def wait_restored() -> None:
    wait_for("'gamecore status' names no game any more", lambda: games() == {})
    wait_for(f"knobs are back at the initial values {BASE}", lambda: knobs() == BASE)


def only_split() -> dict[str, str]:
    """The knobs when only the split-lock mitigation is off."""
    return {**BASE, "split_lock_mitigate": "0"}


def wait_knobs(expected: dict[str, str]) -> None:
    wait_for(f"knobs are at {expected}", lambda: knobs() == expected)


def scan() -> dict[str, list[str]]:
    """`gamecore scan`, split into its sections: games, excluded, steam, windows."""
    names = {
        "Games running now": "games",
        "Not games, by Steam": "steam",
        "Not games": "excluded",
        "Windows programs": "windows",
    }
    sections: dict[str, list[str]] = {short: [] for short in names.values()}
    current = ""
    for line in machine.succeed("gamecore scan").splitlines():
        if line and not line.startswith(" "):
            current = next((short for start, short in names.items() if line.startswith(start)), "")
        elif line.strip() and current:
            sections[current].append(line.strip())
    return sections


def scan_line(section: str, key: str) -> str:
    """The line for this key in a section of `gamecore scan`, otherwise empty."""
    for line in scan()[section]:
        if line.split(" pids ")[0].strip() == key:
            return line
    return ""


def origin(game: dict[str, Any]) -> list[str]:
    """The profile layers of a game from `why`, weakest first: general, regex:NAME, game:KEY."""
    layers = []
    for layer in game.get("why", {}).get("layers", []):
        suffix = layer.get("name") or layer.get("key")
        layers.append(layer["kind"] + (f":{suffix}" if suffix else ""))
    return layers


def journal_cursor() -> str:
    """Position in the service's journal from which journal_since reads."""
    output = machine.succeed(f"journalctl -u {SERVICE} -n 0 --show-cursor --no-pager")
    return output.strip().rsplit("-- cursor: ", 1)[1]


def journal_since(cursor: str) -> list[str]:
    return machine.succeed(f"journalctl -u {SERVICE} --after-cursor='{cursor}' -o cat --no-pager").splitlines()


def written(lines: list[str], name: str) -> list[str]:
    """The journal lines with which the daemon reports a change of this knob's value ("NAME: old -> new")."""
    return [line for line in lines if re.match(rf"{re.escape(name)}: \S+ -> ", line)]


def load_configuration(name: str) -> None:
    """Points /etc/gamecore/config.toml at the configuration of this specialisation; the daemon reloads (SIGHUP)."""
    source = f"/run/booted-system/specialisation/{name}/etc/gamecore/config.toml"
    machine.succeed(
        f'ln -sfn "$(readlink -f {source})" /etc/gamecore/config.toml && systemctl reload {SERVICE}'
    )


def load_changed_configuration() -> None:
    load_configuration("changed")


def count_traces(s: Scenario, event: str, key: str, expected: int, when: str) -> list[dict[str, str]]:
    """Waits briefly for the expected number of traces and records it if there is another number in the end."""
    try:
        wait_for("command has left its trace", lambda: len(traces(event, key)) >= expected, 10)
    except Failure:
        pass
    time.sleep(1)
    found = traces(event, key)
    s.check(
        len(found) == expected,
        f"{when}: {len(found)} {event} trace(s) for {key} instead of {expected}",
    )
    return found


def scenario(
    ident: str, title: str, spec: str = "", fresh: bool = True, configuration: str = ""
) -> Callable[[Callable[[Scenario], None]], None]:
    """Runs the function below it as a scenario at once and records the result."""

    def run(body: Callable[[Scenario], None]) -> None:
        s = Scenario(ident, title, spec)
        results.append(s)
        begin = time.monotonic()
        with machine.nested(f"scenario {ident}: {title}"):
            try:
                if fresh:
                    reset(configuration)
                body(s)
            except Skipped as reason:
                s.skipped = str(reason)
            except Failure as failure:
                s.failures.append(str(failure))
            except Exception as error:  # a scenario must not abort the run
                s.failures.append(f"unexpected error: {error!r}\n{situation()}")
            s.duration = time.monotonic() - begin
            if s.failures:
                machine.log(f"scenario {ident} RED: " + " | ".join(s.failures))
            elif s.skipped:
                machine.log(f"scenario {ident} skipped: {s.skipped}")
            else:
                machine.log(f"scenario {ident} green")

    return run


# --- Boot -------------------------------------------------------------------------------------

machine.wait_for_unit("multi-user.target")

@scenario("a", "After booting the service runs, without a login and without a UI", fresh=False)
def boot(s: Scenario) -> None:
    # Up to here the test has started nothing: whatever runs comes from the boot.
    enabled = machine.execute(f"systemctl is-enabled {SERVICE}")[1].strip()
    s.check(enabled == "enabled", f"systemctl is-enabled says '{enabled}' instead of 'enabled'")
    active = machine.execute(f"systemctl is-active {SERVICE}")[1].strip()
    s.require(active == "active", f"service is '{active}' after booting instead of 'active'.\n{situation()}")
    s.check(restarts() == 0, f"service was restarted {restarts()} time(s) since booting")
    user = machine.succeed(f"ps -o user= -p {main_pid()}").strip()
    s.check(user == "root", f"daemon runs as '{user}' instead of root")
    sessions = machine.succeed("loginctl list-sessions --no-legend").strip()
    s.check(sessions == "", f"someone is logged in: {sessions}")
    graphical = machine.execute("systemctl is-active graphical.target")[1].strip()
    s.check(graphical != "active", "graphical.target is active, the VM should have no desktop")
    display_manager = machine.execute("systemctl is-active display-manager.service")[1].strip()
    s.check(display_manager != "active", "a display manager is running")
    restart_policy = machine.succeed(f"systemctl show -p Restart --value {SERVICE}").strip()
    s.check(restart_policy == "on-failure", f"Restart={restart_policy} instead of on-failure")
    s.check(games() == {}, f"'gamecore status' does not report 'running, no game': {status()}")

@scenario("a2", "The service reports its readiness to systemd (Type=notify)", "docs/service.md", fresh=False)
def readiness(s: Scenario) -> None:
    kind = machine.succeed(f"systemctl show -p Type --value {SERVICE}").strip()
    s.require(kind == "notify", f"Type={kind} instead of notify")

# --- Taking stock: which knobs can the service switch in this VM? -------------------------------

with machine.nested("taking stock of the knobs"):
    state = status()
    assert state is not None, f"nothing goes on without a running service:\n{situation()}"
    present = {name: value["current"] for name, value in state["settings"].items()}
    profiles = machine.succeed(f"busctl --system get-property {PPD} Profiles")
    machine.log(f"knobs according to 'gamecore status': {present}")
    machine.log(f"profiles of power-profiles-daemon: {profiles.strip()}")
    assert present.get("split_lock_mitigate") is not None, f"{SPLIT} is missing in the VM"
    assert present.get("power_profile") is not None, "power-profiles-daemon cannot be reached"
    assert '"performance"' in profiles, "power-profiles-daemon does not offer 'performance'"
    assert present.get("x3d_mode") is None, "unexpected: the VM has an X3D switch"
    BASE.update(knobs())
    ETC_TARGET = machine.succeed("readlink /etc/gamecore/config.toml").strip()
    machine.log(f"initial values: {BASE}, game values: {APPLIED}")
    for name in APPLIED:
        assert BASE[name] != APPLIED[name], f"{name} is already at the game value {APPLIED[name]}"

# --- A game starts and ends ---------------------------------------------------------------------


def start_and_end(s: Scenario, form: str, value: str, key: str, name: str) -> None:
    unit, pid = start_game(form, value)
    wait_applied(key)

    entry = (games() or {})[key]
    s.check(pid in entry["pids"], f"status names the PIDs {entry['pids']}, the game has {pid}")
    text = machine.succeed("gamecore status")
    s.check(name in text, f"'gamecore status' does not name '{name}':\n{text}")
    s.check(
        restore_values() == BASE,
        f"status remembers {restore_values()} as the values to restore, before the game it was {BASE}",
    )

    end_game(unit)
    wait_restored()
    empty = {knob_name: None for knob_name in BASE}
    s.check(restore_values() == empty, f"values to restore still pending after the game ended: {restore_values()}")


@scenario("b1", "Game by program name: the start applies the settings, the end puts them back")
def program_name(s: Scenario) -> None:
    start_and_end(s, "exe", EXE, "game.exe", "Testgame")

@scenario("b2", "Steam game without an entry (default profile): the start applies, the end puts back")
def steam_default_profile(s: Scenario) -> None:
    start_and_end(s, "steam", "777", "777", "Steam app 777")

# --- Exceptions ---------------------------------------------------------------------------------

@scenario("c1", "Exception profile without changes: recognised, nothing changed")
def exception_without_changes(s: Scenario) -> None:
    unit, pid = start_game("steam", "4242")
    wait_for("exception '4242' is listed in 'gamecore status'", lambda: "4242" in (games() or {}))
    # Wait two more polling rounds: if anything is changed at all, then after the detection
    time.sleep(2.5)
    entry = (games() or {})["4242"]
    s.check(pid in entry["pids"], f"status names the PIDs {entry['pids']}, the game has {pid}")
    s.check(entry["profile"] == "no changes", f"profile according to status: {entry['profile']}")
    s.check(knobs() == BASE, f"knobs changed: {knobs()} instead of {BASE}")
    empty = {name: None for name in BASE}
    s.check(restore_values() == empty, f"the service has noted something to restore: {restore_values()}")
    end_game(unit)
    wait_restored()

@scenario("c2", "ignore = true: 'gamecore scan' names it, the service leaves it alone")
def ignored(s: Scenario) -> None:
    ignored, _ = start_game("steam", "4343")
    # `gamecore scan` lists what the configuration excludes in a section of its own and names
    # there the profile that decided
    line = scan_line("excluded", "4343")
    s.check(
        'game profile "4343"' in line,
        f"'gamecore scan' does not list 4343 as excluded by the game profile: {scan()}",
    )
    s.check(scan_line("games", "4343") == "", f"'gamecore scan' lists 4343 as a game: {scan()}")
    # The exception 4242 starts afterwards: once it is in the status, the service has polled
    # since then and has seen 4343 while doing so.
    witness, _ = start_game("steam", "4242")
    wait_for("witness '4242' is listed in 'gamecore status'", lambda: "4242" in (games() or {}))
    time.sleep(1.5)
    s.check("4343" not in (games() or {}), f"status lists the ignored program: {games()}")
    s.check(knobs() == BASE, f"knobs changed: {knobs()} instead of {BASE}")
    s.check(traces("start", "4343") == [], "a start command ran for the ignored program")
    end_game(ignored)
    end_game(witness)
    wait_restored()
    s.check(traces("stop", "4343") == [], "a stop command ran for the ignored program")

def steam_app_info(apps: dict[int, str]) -> bytes:
    """Steam's app info cache `appinfo.vdf` of version 41 with these apps and their types."""
    strings: list[str] = []

    def key(name: str) -> bytes:
        if name not in strings:
            strings.append(name)
        return struct.pack("<I", strings.index(name))

    body = b""
    for appid, kind in apps.items():
        blob = (
            b"\x00" + key("appinfo")
            + b"\x02" + key("appid") + struct.pack("<I", appid)
            + b"\x00" + key("common")
            + b"\x01" + key("type") + kind.encode() + b"\x00"
            + b"\x08\x08\x08"
        )
        entry = struct.pack("<IIQ", 2, 0, 0) + b"\x00" * 20 + struct.pack("<I", 1) + b"\x00" * 20 + blob
        body += struct.pack("<II", appid, len(entry)) + entry
    body += struct.pack("<I", 0)
    table = struct.pack("<I", len(strings)) + b"".join(s.encode() + b"\x00" for s in strings)
    return struct.pack("<IIq", 0x07564429, 1, 16 + len(body)) + body + table


@scenario("c3", "An app Steam calls a tool is no game: read from the player's 0700 home, named by 'gamecore scan'", "docs/games.md: Steam apps that are no games")
def steam_tool(s: Scenario) -> None:
    cache = "/home/alice/.local/share/Steam/appcache"
    data = base64.b64encode(steam_app_info({250820: "Tool", 4242: "Game"})).decode()
    machine.succeed(
        f"install -d -o alice -g users -m 700 /home/alice/.local /home/alice/.local/share "
        f"/home/alice/.local/share/Steam {cache}; "
        f"echo {data} | base64 -d > {cache}/appinfo.vdf; "
        f"chown alice {cache}/appinfo.vdf; chmod 600 {cache}/appinfo.vdf; chmod 700 /home/alice"
    )
    try:
        tool, _ = start_game("steam", "250820")
        line = scan_line("steam", "250820")
        s.check("Steam: Tool" in line, f"'gamecore scan' does not name 250820 as a Steam tool: {scan()}")
        s.check(scan_line("games", "250820") == "", f"'gamecore scan' lists 250820 as a game: {scan()}")
        # the exception 4242 starts afterwards: once it is in the status, the service has polled
        # since then and has seen 250820 while doing so
        witness, _ = start_game("steam", "4242")
        wait_for("witness '4242' is listed in 'gamecore status'", lambda: "4242" in (games() or {}))
        time.sleep(1.5)
        s.check("250820" not in (games() or {}), f"status lists the Steam tool: {games()}")
        s.check(knobs() == BASE, f"knobs changed: {knobs()} instead of {BASE}")
        s.check(traces("start", "250820") == [], "a start command ran for the Steam tool")
        end_game(tool)
        end_game(witness)
        wait_restored()
    finally:
        machine.succeed("rm -rf /home/alice/.local/share/Steam/appcache")

@scenario("c4", "Steam's install scripts (reaper with Install=1) are no game; the game started meanwhile is", "docs/games.md: Steam")
def steam_install_scripts(s: Scenario) -> None:
    cursor = journal_cursor()
    # 777 has no entry and gets the default profile: as a game it would change the knobs
    scripts, _ = start_game("steam-install", "777")
    s.check(scan_line("games", "777") == "", f"'gamecore scan' lists the install scripts as a game: {scan()}")
    # the exception 4242 starts afterwards: once it is in the status, the service has polled
    # since then and has seen the install scripts while doing so
    witness, _ = start_game("steam", "4242")
    wait_for("witness '4242' is listed in 'gamecore status'", lambda: "4242" in (games() or {}))
    time.sleep(1.5)
    s.check("777" not in (games() or {}), f"status lists the install scripts: {games()}")
    s.check(knobs() == BASE, f"knobs changed: {knobs()} instead of {BASE}")
    s.check(traces("start", "777") == [], "a start command ran for the install scripts")
    s.check(
        not [line for line in journal_since(cursor) if "game started: Steam app 777" in line],
        "the journal names the install scripts as a game",
    )
    # Steam starts the game while the scripts still run: the game is the game, by its reaper
    game, pid = start_game("steam", "777")
    wait_for("game '777' is listed in 'gamecore status'", lambda: "777" in (games() or {}))
    pids = (games() or {})["777"]["pids"]
    s.check(pids == [pid], f"the game has the PIDs {pids}, not {pid}")
    end_game(scripts)
    end_game(game)
    end_game(witness)
    wait_restored()

@scenario("c5", "Games seen starting: a real start is noted and kept across a restart; ignored programs and install scripts are not", "docs/protocol.md: games.seen")
def games_seen(s: Scenario) -> None:
    # a list of its own: what earlier scenarios started is not part of this one
    machine.succeed(f"systemctl stop {SERVICE}; rm -f /var/lib/gamecore/seen.json; systemctl start {SERVICE}")
    wait_for("service ready: 'gamecore status' without games", lambda: games() == {})

    def seen() -> dict[str, dict[str, Any]]:
        answer = json.loads(machine.succeed("gamecore seen --json"))
        return {game["key"]: game for game in answer["games"]}

    scripts, _ = start_game("steam-install", "778")
    ignored, _ = start_game("steam", "4343")
    game, _ = start_game("steam", "779")
    wait_for("game '779' is listed in 'gamecore status'", lambda: "779" in (games() or {}))
    end_game(game)
    wait_restored()
    found = seen()
    s.check("779" in found, f"the game that started is not among the games seen: {found}")
    if "779" in found:
        entry = found["779"]
        s.check(
            (entry["kind"], entry["by"], entry["starts"], entry["user"], entry["has_profile"])
            == ("steam", "steam", 1, "alice", False),
            f"the entry of 779 says something else: {entry}",
        )
    s.check("778" not in found, f"the install scripts are among the games seen: {found}")
    s.check("4343" not in found, f"the ignored program is among the games seen: {found}")
    mode = machine.succeed("stat -c %a /var/lib/gamecore/seen.json").strip()
    s.check(mode == "600", f"seen.json has the mode {mode}, not 600")

    # a restart of the service keeps the list
    machine.succeed(f"systemctl restart {SERVICE}")
    wait_for("service ready after the restart", lambda: games() == {})
    s.check("779" in seen(), f"after a restart the game is gone from the list: {seen()}")

    # forgetting takes it off; 'gamecore seen' says so
    out = machine.succeed("gamecore seen forget 779")
    s.check("forgotten: 779" in out, f"'gamecore seen forget 779' says: {out!r}")
    s.check("779" not in seen(), f"the game is still on the list after forgetting it: {seen()}")
    # a user without profile rights may read the list, not change it
    machine.succeed("su alice -c 'gamecore seen'")
    refused = machine.execute("su bob -c 'gamecore seen forget 4343'")
    s.check(refused[0] != 0, f"bob, who may not change profiles, could forget games: {refused}")
    end_game(scripts)
    end_game(ignored)

# --- Restart of the service while a game is running ---------------------------------------------


@scenario("d", "systemctl restart while a game is running: afterwards the settings are right again")
def restart(s: Scenario) -> None:
    unit, pid = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
    old = main_pid()

    machine.succeed(f"systemctl restart {SERVICE}")
    s.require(main_pid() not in (0, old), f"no new daemon is running after restart (PID {main_pid()}, before {old})")
    s.check(is_running(pid), "the game did not survive the restart of the service")
    wait_applied("game.exe")
    s.check(
        restore_values() == BASE,
        f"the new daemon will later restore {restore_values()}, before the game it was {BASE}",
    )
    # Give the new daemon time to start commands, in case it does
    time.sleep(2)
    counted["d_starts"] = len(traces("start", "game.exe"))
    counted["d_stops_before_end"] = len(traces("stop", "game.exe"))

    end_game(unit)
    wait_restored()
    time.sleep(2)
    counted["d_stops_after_end"] = len(traces("stop", "game.exe"))

@scenario("d3", "What the service remembers about running games can only be read by root", "docs/service.md: games.json")
def remembered_games(s: Scenario) -> None:
    unit, _ = start_game("exe", EXE)
    wait_applied("game.exe")
    # The file contains the session variables of the game (display, D-Bus address)
    code, mode = machine.execute("stat -c '%a %U' /run/gamecore/games.json")
    s.require(code == 0, "/run/gamecore/games.json is missing while a game is running")
    s.check(mode.strip() == "600 root", f"games.json has mode/owner '{mode.strip()}' instead of '600 root'")
    end_game(unit)
    wait_restored()

@scenario("d2", "restart while a game is running: start/stop commands do not run for it", "docs/service.md: Restarting or stopping the service while a game runs", fresh=False)
def restart_commands(s: Scenario) -> None:
    s.require("d_stops_after_end" in counted, "cannot be checked, scenario d aborted before")
    s.check(counted["d_starts"] == 1, f"start command ran {counted['d_starts']} time(s) (game start + restart) instead of once")
    s.check(counted["d_stops_before_end"] == 0, f"stop command ran {counted['d_stops_before_end']} time(s) although the game was still running")
    s.check(counted["d_stops_after_end"] == 1, f"after the game ended there are {counted['d_stops_after_end']} stop traces instead of one")

# --- Crash of the daemon while a game is running ------------------------------------------------


@scenario("e", "kill -9 while a game is running: systemd restarts, the state is right, after the game ended everything is back")
def crash(s: Scenario) -> None:
    unit, pid = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
    old, before = main_pid(), restarts()

    machine.succeed(f"kill -9 {old}")
    wait_for(
        "systemd has restarted the daemon",
        lambda: machine.execute(f"systemctl is-active {SERVICE}")[1].strip() == "active"
        and main_pid() not in (0, old),
    )
    s.check(restarts() == before + 1, f"NRestarts is {restarts()}, expected {before + 1}")
    wait_applied("game.exe")
    # The crashed daemon has put nothing back. Without recovery from the runtime directory
    # the new one would take the game values for the initial values.
    s.check(
        restore_values() == BASE,
        f"the new daemon will later restore {restore_values()}, before the game it was {BASE}",
    )
    time.sleep(2)
    counted["e_starts"] = len(traces("start", "game.exe"))
    counted["e_stops_before_end"] = len(traces("stop", "game.exe"))

    end_game(unit)
    wait_restored()
    time.sleep(2)
    counted["e_stops_after_end"] = len(traces("stop", "game.exe"))

@scenario("e2", "kill -9 while a game is running: start/stop commands do not run for it", "docs/service.md: Restarting or stopping the service while a game runs", fresh=False)
def crash_commands(s: Scenario) -> None:
    s.require("e_stops_after_end" in counted, "cannot be checked, scenario e aborted before")
    s.check(counted["e_starts"] == 1, f"start command ran {counted['e_starts']} time(s) (game start + restart) instead of once")
    s.check(counted["e_stops_before_end"] == 0, f"stop command ran {counted['e_stops_before_end']} time(s) although the game was still running")
    s.check(counted["e_stops_after_end"] == 1, f"after the game ended there are {counted['e_stops_after_end']} stop traces instead of one")

@scenario("e3", "kill -9, the game ends before systemd restarts: everything is put back, by ExecStopPost before the new daemon", "docs/service.md: Restarting or stopping the service while a game runs")
def crash_game_ends(s: Scenario) -> None:
    unit, pid = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
    old = main_pid()

    # In one go, so that the game is certainly gone before the new daemon (RestartSec=2) polls
    machine.succeed(f"kill -9 {old}; systemctl stop {unit}")
    # the dead daemon put nothing back; `gamecore restore-leftovers` (ExecStopPost=) does,
    # before systemd starts the next one
    wait_for("put back without a daemon", lambda: knobs() != APPLIED, 5)
    wait_for(
        "systemd has restarted the daemon",
        lambda: machine.execute(f"systemctl is-active {SERVICE}")[1].strip() == "active"
        and main_pid() not in (0, old),
    )
    wait_restored()
    # Whether the new daemon makes up for the stop command is judged by e4
    try:
        wait_for("stop command made up for", lambda: len(traces("stop", "game.exe")) >= 1, 10)
    except Failure:
        pass
    time.sleep(1)
    counted["e3_starts"] = len(traces("start", "game.exe"))
    counted["e3_stops"] = len(traces("stop", "game.exe"))

@scenario("e4", "A game ends while no daemon is running: the next one makes up for the stop command", "docs/service.md: Restarting or stopping the service while a game runs", fresh=False)
def crash_stop_made_up(s: Scenario) -> None:
    s.require("e3_stops" in counted, "cannot be checked, scenario e3 aborted before")
    s.check(counted["e3_stops"] == 1, f"stop command ran {counted['e3_stops']} time(s) instead of once")
    s.check(counted["e3_starts"] == 1, f"start command ran {counted['e3_starts']} time(s) instead of once")

@scenario("e5", "kill -9: until systemd restarts, 'gamecore status' shows no game of the dead daemon", "docs/commands.md: gamecore status")
def crash_status(s: Scenario) -> None:
    unit, _ = start_game("exe", EXE)
    wait_applied("game.exe")
    old = main_pid()

    # In one go: the gap until the restart (RestartSec=2) is short
    output = machine.succeed(
        f"kill -9 {old}; sleep 0.7; systemctl show -p SubState --value {SERVICE}; gamecore status 2>&1 || true"
    )
    substate, _, text = output.partition("\n")
    s.require(
        substate.strip() == "auto-restart",
        f"precondition not met: 0.7 s after kill -9 the service is '{substate.strip()}' instead of 'auto-restart'",
    )
    s.check("Testgame" not in text, f"'gamecore status' shows the game of the dead daemon:\n{text}")

    wait_for(
        "systemd has restarted the daemon",
        lambda: machine.execute(f"systemctl is-active {SERVICE}")[1].strip() == "active"
        and main_pid() not in (0, old),
    )
    end_game(unit)
    wait_restored()

# --- Stopping the service while a game is running -----------------------------------------------


@scenario("f", "systemctl stop while a game is running: everything put back")
def stop(s: Scenario) -> None:
    unit, pid = start_game("exe", EXE)
    wait_applied("game.exe")

    machine.succeed(f"systemctl stop {SERVICE}")
    s.check(knobs() == BASE, f"after stop the knobs are at {knobs()} instead of {BASE}")
    active_state = machine.execute(f"systemctl is-active {SERVICE}")[1].strip()
    s.check(active_state == "inactive", f"service is '{active_state}' after stop instead of 'inactive'")
    s.check(is_running(pid), "the game was ended together with the service")
    text = machine.execute("gamecore status 2>&1")[1]
    s.check("Testgame" not in text, f"'gamecore status' still names the game after stop:\n{text}")
    leftovers = machine.execute("cd /run/gamecore 2>/dev/null && ls status.json restore.json 2>/dev/null")[1].split()
    s.check(leftovers == [], f"after stop there is still a status or values to restore in /run/gamecore: {leftovers}")
    time.sleep(3)
    s.check(knobs() == BASE, f"3 s after stop the knobs are at {knobs()} instead of {BASE}")
    counted["f_stops"] = len(traces("stop", "game.exe"))

@scenario("f2", "systemctl stop while a game is running: no stop command", "docs/service.md: Restarting or stopping the service while a game runs", fresh=False)
def stop_commands(s: Scenario) -> None:
    s.require("f_stops" in counted, "cannot be checked, scenario f aborted before")
    s.check(counted["f_stops"] == 0, f"the stop command ran when the service was stopped ({counted['f_stops']} trace(s))")

@scenario("f3", "systemctl stop and a later start while a game is running: taken over as after a restart", "docs/service.md: Restarting or stopping the service while a game runs")
def stop_and_start(s: Scenario) -> None:
    unit, pid = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)

    machine.succeed(f"systemctl stop {SERVICE}")
    s.require(knobs() == BASE, f"after stop the knobs are at {knobs()} instead of {BASE}")
    time.sleep(3)
    machine.succeed(f"systemctl start {SERVICE}")
    wait_applied("game.exe")
    s.check(
        restore_values() == BASE,
        f"the new daemon will later restore {restore_values()}, before the game it was {BASE}",
    )
    time.sleep(2)
    starts = len(traces("start", "game.exe"))
    stops = len(traces("stop", "game.exe"))
    s.check(starts == 1, f"start command ran {starts} time(s) (game start + start of the service) instead of once")
    s.check(stops == 0, f"stop command ran {stops} time(s) although the game was still running")

    end_game(unit)
    wait_restored()
    try:
        wait_for("stop command after the game ended", lambda: len(traces("stop", "game.exe")) >= 1 + stops, 10)
    except Failure:
        pass
    time.sleep(1)
    afterwards = len(traces("stop", "game.exe"))
    s.check(afterwards == 1, f"after the game ended there are {afterwards} stop traces instead of one")

# --- Start/stop commands ------------------------------------------------------------------------

g_traces: list[tuple[str, int, int, dict[str, str]]] = []

@scenario("g", "Start/stop commands run as the playing user with that user's groups")
def commands_user(s: Scenario) -> None:
    for player in ["alice", "bob"]:
        uid = machine.succeed(f"id -u {player}").strip()
        gid = machine.succeed(f"id -g {player}").strip()
        groups = sorted(machine.succeed(f"id -Gn {player}").split())
        machine.succeed(f"rm -f {TRACES}/*")

        unit, pid = start_game("exe", EXE, player)
        wait_for(f"start command for {player} has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
        end_game(unit)
        wait_for(f"stop command for {player} has left its trace", lambda: len(traces("stop", "game.exe")) >= 1)
        wait_restored()

        for event in ["start", "stop"]:
            trace = traces(event, "game.exe")[0]
            who = f"{event} command for the game of {player}"
            s.check(trace["user"] == player, f"{who} ran as '{trace['user']}'")
            s.check(
                (trace["uid"], trace["euid"]) == (uid, uid),
                f"{who}: uid/euid {trace['uid']}/{trace['euid']} instead of {uid}",
            )
            s.check(
                (trace["gid"], trace["egid"]) == (gid, gid),
                f"{who}: gid/egid {trace['gid']}/{trace['egid']} instead of {gid}",
            )
            s.check(
                sorted(trace["groups"].split()) == groups,
                f"{who}: groups '{trace['groups']}' instead of '{' '.join(groups)}'",
            )
            g_traces.append((player, pid, int(uid), trace))

@scenario("g2", "Environment of the commands: GAMECORE_* variables, user and session variables of the game", fresh=False)
def commands_environment(s: Scenario) -> None:
    s.require(len(g_traces) == 4, f"cannot be checked, scenario g delivered {len(g_traces)} of 4 traces")
    for player, pid, uid_number, trace in g_traces:
        event = trace.get("env.GAMECORE_EVENT", "?")
        who = f"{event} command ({player})"
        expected = {
            "GAMECORE_GAME": "game.exe",
            "GAMECORE_NAME": "Testgame (game.exe)",
            "GAMECORE_PID": str(pid),
            "HOME": f"/home/{player}",
            "USER": player,
            "LOGNAME": player,
            "XDG_RUNTIME_DIR": f"/run/user/{uid_number}",
            "DBUS_SESSION_BUS_ADDRESS": f"unix:path=/run/user/{uid_number}/bus",
            **GAME_ENVIRONMENT,
        }
        s.check(event in ("start", "stop"), f"GAMECORE_EVENT is '{event}'")
        for name, value in expected.items():
            has = trace.get(f"env.{name}")
            s.check(has == value, f"{who}: {name}={has!r} instead of {value!r}")
        s.check(trace["cwd"] == f"/home/{player}", f"{who}: working directory {trace['cwd']}")
        s.check(
            "env.GC_ONLY_IN_GAME" not in trace,
            f"{who}: got a variable of the game that is no session variable",
        )
    example = g_traces[0][3]
    machine.log("environment of a start command: " + json.dumps({k: v for k, v in example.items() if k.startswith("env.")}))
    machine.log(f"cgroup of a start command: {example['cgroup']}")

@scenario("g3", "The command text arrives in the shell unchanged ($VAR, $$, quotes, ;, %s)")
def command_unchanged(s: Scenario) -> None:
    unit, _ = start_game("exe", r"C:\Game\Chars.exe")
    wait_for(
        "start command of chars.exe has written its two lines",
        lambda: machine.execute(f"test $(wc -l < {TRACES}/chars.out) -ge 2")[0] == 0,
    )
    lines = machine.succeed(f"cat {TRACES}/chars.out").splitlines()
    parts = lines[0].split("|")
    s.check(
        parts[:3] == ["chars.exe", "a b", 'single "double"'],
        f"first line is {lines[0]!r}, expected 'chars.exe|a b|single \"double\"|<PID>'",
    )
    s.check(len(parts) == 4 and parts[3].isdigit(), f"$$ did not yield a PID: {lines[0]!r}")
    s.check(lines[1] == "alice", f"the command ran as '{lines[1]}' instead of as alice")
    end_game(unit)
    wait_restored()

@scenario("i", "Commands run outside the service and survive its restart", "docs/service.md: Where start and stop commands run")
def commands_outside(s: Scenario) -> None:
    unit, pid = start_game("exe", EXE_LONGRUN)
    wait_for("start command of longrun.exe is running", lambda: machine.execute(f"test -s {TRACES}/longrun-start.pid")[0] == 0)
    command = int(machine.succeed(f"cat {TRACES}/longrun-start.pid").strip())
    s.require(is_running(command), f"the start command (PID {command}) is no longer running even before the restart")
    cgroup = machine.succeed(f"cat /proc/{command}/cgroup").strip()
    s.check(SERVICE not in cgroup, f"the start command runs in the cgroup of the service: {cgroup}")
    owner = machine.succeed(f"ps -o user= -p {command}").strip()
    s.check(owner == "alice", f"the start command runs as '{owner}'")

    machine.succeed(f"systemctl restart {SERVICE}")
    wait_for("game 'longrun.exe' is listed in 'gamecore status' again after the restart", lambda: "longrun.exe" in (games() or {}))
    s.check(is_running(command), f"the start command (PID {command}) did not survive 'systemctl restart'")

    # Traces of a stop command that the restart might have triggered do not count here
    machine.succeed(f"rm -f {TRACES}/longrun-stop.*")
    end_game(unit)
    wait_for(
        "stop command of longrun.exe has begun after the game ended",
        lambda: machine.execute(f"test -s {TRACES}/longrun-stop.begun")[0] == 0,
    )
    machine.succeed(f"systemctl restart {SERVICE}")
    try:
        wait_for(
            "stop command (5 s) runs to its end despite the restart of the service",
            lambda: machine.execute(f"test -s {TRACES}/longrun-stop.done")[0] == 0,
            12,
        )
    except Failure as failure:
        s.check(False, str(failure))

# --- Regex profiles and the Wine template -------------------------------------------------------

@scenario("j", "A game only a regex profile recognises: profile from [default] and the regex, the status says why", "docs/configuration.md: Regex profiles")
def regex_profile(s: Scenario) -> None:
    # No entry in [games]. Two regex profiles match: regex-games (priority 10,
    # performance = false) and the template's catch-all wine-games (priority 0).
    key = "regexgame7.exe"
    unit, pid = start_game("exe", r"C:\Games\RegexGame7.exe")
    wait_for(f"game '{key}' is listed in 'gamecore status'", lambda: key in (games() or {}))
    wait_knobs(only_split())
    time.sleep(1.5)
    s.check(knobs() == only_split(), f"knobs are at {knobs()} instead of {only_split()}")

    entry = (games() or {})[key]
    s.check(pid in entry["pids"], f"status names the PIDs {entry['pids']}, the game has {pid}")
    s.check(
        origin(entry) == ["general", "regex:regex-games"],
        f"profile layers according to status: {origin(entry)} instead of [default] < regex-games",
    )
    fields = entry.get("why", {}).get("fields", {})
    s.check(
        fields.get("power_profile") == {"kind": "regex", "name": "regex-games"},
        f"power_profile comes from {fields.get('power_profile')} according to status",
    )
    s.check(
        fields.get("disable_split_lock") == {"kind": "builtin"},
        f"disable_split_lock comes from {fields.get('disable_split_lock')} according to status",
    )
    s.check(fields.get("start") == {"kind": "general"}, f"start comes from {fields.get('start')} according to status")
    text = machine.succeed("gamecore status")
    s.check('[default] < regex "regex-games"' in text, f"'gamecore status' does not name the rule:\n{text}")
    count_traces(s, "start", key, 1, "after the game started")

    end_game(unit)
    wait_restored()
    count_traces(s, "stop", key, 1, "after the game ended")

@scenario("k1", "Wine template: a Windows program without an entry is a game and gets [default]", "docs/games.md: Wine and Proton games outside Steam")
def wine_game(s: Scenario) -> None:
    unit, pid = start_game("exe", r"C:\Program Files\Adventure\Adventure.exe")
    wait_applied("adventure.exe")
    entry = (games() or {})["adventure.exe"]
    s.check(pid in entry["pids"], f"status names the PIDs {entry['pids']}, the game has {pid}")
    s.check(
        origin(entry) == ["general", "regex:wine-games"],
        f"profile layers according to status: {origin(entry)} instead of [default] < wine-games",
    )
    end_game(unit)
    wait_restored()

@scenario("k2", "Wine template: launchers, Wine's own programs and the .exe of a Steam game (also from a drive's root) are no games", "docs/games.md: Wine and Proton games outside Steam")
def wine_exceptions(s: Scenario) -> None:
    cases = [
        ("battle.net.exe", "wine-launchers", r"C:\Program Files (x86)\Battle.net\Battle.net.exe"),
        ("explorer.exe", "wine-system", r"C:\windows\system32\explorer.exe"),
        ("game2.exe", "wine-steam", r"Z:\home\alice\.local\share\Steam\steamapps\common\Game\Game2.exe"),
        # a Steam library in the root of a drive (Oaken Tower, Steam 3400960)
        ("oakentower.exe", "wine-steam", r"S:\steamapps\common\Oaken Tower\oakenTower.exe"),
    ]
    units = [start_game("exe", path)[0] for _, _, path in cases]
    # The exception 4242 starts afterwards: once it is in the status, the service has seen the others.
    witness, _ = start_game("steam", "4242")
    wait_for("witness '4242' is listed in 'gamecore status'", lambda: "4242" in (games() or {}))
    time.sleep(1.5)
    s.check(set(games() or {}) == {"4242"}, f"status lists more than the witness: {sorted(games() or {})}")
    s.check(knobs() == BASE, f"knobs changed: {knobs()} instead of {BASE}")
    for key, rule, _ in cases:
        line = scan_line("excluded", key)
        s.check(f'regex "{rule}"' in line, f"'gamecore scan' does not name the rule {rule} for {key}: {scan()}")
        s.check(traces("start", key) == [], f"a start command ran for {key}")
    for unit in [*units, witness]:
        end_game(unit)
    wait_restored()

@scenario("k3", "'gamecore template wine' prints a valid template, the same as lib.templates.wine")
def wine_template(s: Scenario) -> None:
    machine.succeed("gamecore template wine > /tmp/wine.toml")
    code, output = machine.execute("gamecore check /tmp/wine.toml 2>&1")
    s.check(code == 0, f"'gamecore check' rejects its own template: {output}")
    template = tomllib.loads(machine.succeed("cat /tmp/wine.toml"))["regex"]
    # The test configuration begins with lib.templates.wine (vm.nix)
    active = tomllib.loads(machine.succeed("cat /etc/gamecore/config.toml"))["regex"]
    s.check(len(template) >= 1, "the template contains no regex profile")
    s.check(
        active[: len(template)] == template,
        f"lib.templates.wine differs from 'gamecore template wine': {[r['name'] for r in active]} "
        f"against {[r['name'] for r in template]}",
    )

# --- Change of the configuration while a game is running ----------------------------------------
#
# The changed configuration (vm.nix): game.exe without performance and with other commands
# (GC_VARIANT=new), Steam 777 is no game any more, the program "newgame" becomes one.


def after_the_change(s: Scenario, unit: str) -> None:
    """game.exe is running, the changed configuration applies: what has to be right now, until the game ends."""
    entry = (games() or {}).get("game.exe", {})
    s.check(
        "performance" not in entry.get("profile", "performance"),
        f"status still shows the old profile for game.exe: {entry.get('profile')}",
    )
    expected = {"split_lock_mitigate": BASE["split_lock_mitigate"], "power_profile": None}
    s.check(restore_values() == expected, f"values to restore {restore_values()} instead of {expected}")
    time.sleep(2)
    starts = len(traces("start", "game.exe"))
    stops = len(traces("stop", "game.exe"))
    s.check(starts == 1, f"start command ran {starts} time(s) (game start + change) instead of once")
    s.check(stops == 0, f"stop command ran {stops} time(s) although the game was still running")

    end_game(unit)
    wait_restored()
    ran = count_traces(s, "stop", "game.exe", 1 + stops, "after the game ended")
    s.check(len(ran) == 1, f"after the game ended there are {len(ran)} stop traces instead of one")
    if ran:
        s.check(
            ran[-1].get("env.GC_VARIANT") == "new",
            "in the end it was not the stop command of the configuration then in force that ran",
        )


@scenario("l1", "Reloading the configuration while a game is running: only what changed, no commands, no restart", "docs/service.md: Reloading the configuration")
def reload(s: Scenario) -> None:
    unit, _ = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
    daemon, cursor = main_pid(), journal_cursor()

    load_changed_configuration()
    wait_knobs(only_split())
    s.check(main_pid() == daemon, "the daemon was restarted instead of reloading")
    touched = written(journal_since(cursor), "split_lock_mitigate")
    s.check(touched == [], f"split_lock_mitigate was written although it did not change: {touched}")
    after_the_change(s, unit)

@scenario("l2", "NixOS switch (switch-to-configuration) while a game is running: the new profile applies, no commands", "docs/service.md: Reloading the configuration")
def nixos_switch(s: Scenario) -> None:
    unit, _ = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
    daemon, cursor = main_pid(), journal_cursor()

    # What `nixos-rebuild test` does after a change to services.gamecore.settings
    machine.succeed(f"{CHANGED}/bin/switch-to-configuration test >&2")
    wait_for(
        "service is running after the switch",
        lambda: machine.execute(f"systemctl is-active {SERVICE}")[1].strip() == "active",
    )
    wait_for("game 'game.exe' is listed in 'gamecore status' after the switch", lambda: "game.exe" in (games() or {}))
    wait_knobs(only_split())
    counted["l2_restarted"] = int(main_pid() != daemon)
    counted["l2_split_written"] = len(written(journal_since(cursor), "split_lock_mitigate"))
    after_the_change(s, unit)

@scenario("l3", "NixOS switch while a game is running: the daemon reloads instead of restarting, what did not change stays", "docs/service.md: Reloading the configuration", fresh=False)
def nixos_switch_without_restart(s: Scenario) -> None:
    s.require("l2_split_written" in counted, "cannot be checked, scenario l2 aborted before")
    s.check(counted["l2_restarted"] == 0, "the switch restarted the daemon (restartTriggers) instead of having it reload")
    s.check(
        counted["l2_split_written"] == 0,
        f"split_lock_mitigate was written {counted['l2_split_written']} time(s) although it did not change",
    )

@scenario("l4", "Reload: a program becomes a game (start command runs), a game is none any more (no stop command)", "docs/service.md: Reloading the configuration")
def reload_other_games(s: Scenario) -> None:
    steam, _ = start_game("steam", "777")
    wait_applied("777")
    wait_for("start command for 777 has left its trace", lambda: len(traces("start", "777")) >= 1)
    new, pid = start_game("exe", "/opt/games/newgame")
    time.sleep(1.5)
    s.require("newgame" not in (games() or {}), "precondition not met: newgame counts as a game even before the change")

    load_changed_configuration()
    wait_for(
        "after the change the status lists newgame and no longer 777",
        lambda: set(games() or {}) == {"newgame"},
    )
    # newgame gets [default] and wants the same settings: they stay
    s.check(knobs() == APPLIED, f"knobs are at {knobs()} instead of {APPLIED}")
    s.check(pid in (games() or {})["newgame"]["pids"], "status does not name the PID of newgame")
    count_traces(s, "start", "newgame", 1, "after the change")
    s.check(traces("stop", "777") == [], "the stop command ran for the game that is none any more")

    end_game(steam)
    end_game(new)
    wait_restored()
    count_traces(s, "stop", "newgame", 1, "after newgame ended")
    s.check(traces("stop", "777") == [], "after 777 ended its stop command ran after all")

# --- Two games at once --------------------------------------------------------------------------

@scenario("m", "Two games at once: merged, and each setting goes back with the last game that wanted it", "docs/configuration.md: Three kinds of profile, one rule")
def two_games(s: Scenario) -> None:
    # frugal.exe only wants the split-lock mitigation off, game.exe the power profile as well
    frugal, _ = start_game("exe", r"C:\Game\Frugal.exe")
    wait_for("game 'frugal.exe' is listed in 'gamecore status'", lambda: "frugal.exe" in (games() or {}))
    wait_knobs(only_split())
    full, _ = start_game("exe", EXE)
    wait_applied("game.exe")
    s.check(set(games() or {}) == {"frugal.exe", "game.exe"}, f"status lists {sorted(games() or {})}")
    s.check(restore_values() == BASE, f"values to restore {restore_values()} instead of {BASE}")

    end_game(full)
    wait_for("status lists only frugal.exe any more", lambda: set(games() or {}) == {"frugal.exe"})
    wait_knobs(only_split())
    expected = {"split_lock_mitigate": BASE["split_lock_mitigate"], "power_profile": None}
    s.check(restore_values() == expected, f"values to restore {restore_values()} instead of {expected}")

    end_game(frugal)
    wait_restored()
    for key in ["frugal.exe", "game.exe"]:
        count_traces(s, "start", key, 1, "in the end")
        count_traces(s, "stop", key, 1, "in the end")

# --- Settings that have no effect on this machine -----------------------------------------------
#
# The daemon does not write a setting that, according to its detection, has no effect here. In
# the VM that mostly concerns split_lock_mitigate (the host's processor is passed through).
# The test configuration therefore forces it with force_settings; the configuration
# "unforced" (vm.nix) does not.


def split_lock_according_to_detection(s: Scenario) -> dict[str, Any]:
    """What `gamecore hardware` says about split_lock_mitigate; skips if it has an effect here."""
    hardware = json.loads(machine.succeed("gamecore hardware --json"))
    info: dict[str, Any] = hardware["settings"]["split_lock_mitigate"]
    if info["state"] != "no_effect":
        s.skip(
            f"the detection takes split_lock_mitigate in this VM for '{info['state']}' "
            f"({info['reason']}); it is without effect only on a host without split-lock detection"
        )
    return info


def line_for(text: str, name: str) -> str:
    """The line of an output that begins with this name, with its indented continuation lines."""
    hits: list[str] = []
    for line in text.splitlines():
        if line.strip().startswith(name):
            hits.append(line.strip())
        elif hits and line.startswith("      "):
            hits.append(line.strip())
        elif hits:
            break
    return " ".join(hits)


def names_forced(text: str) -> bool:
    return "forc" in text.lower()


@scenario("n", "Without force_settings: a setting without effect here is not written, status, hardware and check name the reason", "docs/hardware.md", configuration="unforced")
def without_effect(s: Scenario) -> None:
    info = split_lock_according_to_detection(s)
    reason = info["reason"]
    s.check(not info.get("forced", False), "'gamecore hardware --json' calls split_lock_mitigate forced")
    cursor = journal_cursor()
    only_profile = {**BASE, "power_profile": APPLIED["power_profile"]}

    unit, _ = start_game("exe", EXE)
    wait_for("game 'game.exe' is listed in 'gamecore status'", lambda: "game.exe" in (games() or {}))
    # The power profile has an effect and is still switched
    wait_knobs(only_profile)
    time.sleep(2.5)
    s.check(knobs() == only_profile, f"knobs are at {knobs()} instead of {only_profile}")
    touched = written(journal_since(cursor), "split_lock_mitigate")
    s.check(touched == [], f"split_lock_mitigate was written: {touched}")
    # the game's line names what is applied, and marks the setting that is not
    marked = "split-lock mitigation off (no effect here, not written)"
    described = ((games() or {}).get("game.exe") or {}).get("profile", "")
    s.check(marked in described, f"the game's line in the status does not mark it: {described!r}")
    started = [z for z in journal_since(cursor) if z.startswith("game started:") and "game.exe" in z]
    s.check(any(marked in z for z in started), f"the 'game started' line does not mark it: {started}")

    entry = (status() or {"settings": {}})["settings"].get("split_lock_mitigate", {})
    s.check(
        entry.get("set") is None and entry.get("restore") is None,
        f"status lists a set value or a value to restore for split_lock_mitigate: {entry}",
    )
    s.check(
        (entry.get("support") or {}).get("state") == "no_effect",
        f"status --json does not say 'no_effect' for split_lock_mitigate: {entry.get('support')}",
    )
    in_status = line_for(machine.succeed("gamecore status"), "split_lock_mitigate")
    s.check(
        "no effect on this machine" in in_status and reason in in_status,
        f"'gamecore status' does not name the reason: {in_status!r}",
    )
    in_hardware = line_for(machine.succeed("gamecore hardware"), "split_lock_mitigate")
    s.check(
        "no effect" in in_hardware and reason in in_hardware,
        f"'gamecore hardware' does not name the reason: {in_hardware!r}",
    )
    s.check(
        not names_forced(in_status) and not names_forced(in_hardware),
        f"status or hardware call the setting forced: {in_status!r} / {in_hardware!r}",
    )
    notes = [z for z in machine.succeed("gamecore check 2>&1").splitlines() if "disable_split_lock" in z]
    s.check(
        # set by the built-in default alone it shares one note with the other such defaults
        any(
            "has no effect on this machine and is not written here" in z
            or ("built-in default" in z and "nothing on this machine" in z and "not written here" in z)
            for z in notes
        ),
        f"'gamecore check' does not give the note on the setting without effect: {notes}",
    )

    end_game(unit)
    wait_restored()
    s.check(
        written(journal_since(cursor), "split_lock_mitigate") == [],
        "split_lock_mitigate was written when the game ended",
    )

@scenario("o", "force_settings: the forced setting is written, and status, hardware and check say that it is forced", "docs/hardware.md: Forcing a setting")
def forced(s: Scenario) -> None:
    info = split_lock_according_to_detection(s)
    s.check(info.get("forced") is True, f"'gamecore hardware --json' does not call split_lock_mitigate forced: {info}")
    unit, _ = start_game("exe", EXE)
    # that it is written every other scenario shows already; here once more explicitly
    wait_applied("game.exe")

    in_status = line_for(machine.succeed("gamecore status"), "split_lock_mitigate")
    s.check(names_forced(in_status), f"'gamecore status' does not say that the setting is forced: {in_status!r}")
    in_hardware = line_for(machine.succeed("gamecore hardware"), "split_lock_mitigate")
    s.check(names_forced(in_hardware), f"'gamecore hardware' does not say that the setting is forced: {in_hardware!r}")
    output = machine.succeed("gamecore check 2>&1")
    notes = [z for z in output.splitlines() if "disable_split_lock" in z]
    s.check(
        any(names_forced(z) for z in notes),
        f"'gamecore check' gives no note on the forced setting:\n{output}",
    )
    s.check(
        not any("is not written here" in z for z in notes),
        f"'gamecore check' claims the forced setting is not written: {notes}",
    )
    machine.log(f"o: status: {in_status!r} | hardware: {in_hardware!r} | check: {notes}")

    end_game(unit)
    wait_restored()

@scenario("p", "force_settings is dropped on reload while a game is running: the setting goes back, nothing else changes", "docs/service.md: Reloading the configuration; docs/hardware.md: Forcing a setting")
def forcing_dropped(s: Scenario) -> None:
    split_lock_according_to_detection(s)
    unit, _ = start_game("exe", EXE)
    wait_applied("game.exe")
    wait_for("start command has left its trace", lambda: len(traces("start", "game.exe")) >= 1)
    daemon = main_pid()

    load_configuration("unforced")
    only_profile = {**BASE, "power_profile": APPLIED["power_profile"]}
    wait_knobs(only_profile)
    s.check(main_pid() == daemon, "the daemon was restarted instead of reloading")
    expected = {"split_lock_mitigate": None, "power_profile": BASE["power_profile"]}
    s.check(restore_values() == expected, f"values to restore {restore_values()} instead of {expected}")
    time.sleep(2)
    s.check(knobs() == only_profile, f"knobs are at {knobs()} instead of {only_profile}")
    starts, stops = len(traces("start", "game.exe")), len(traces("stop", "game.exe"))
    s.check(starts == 1, f"start command ran {starts} time(s) instead of once")
    s.check(stops == 0, f"stop command ran {stops} time(s) although the game was still running")

    end_game(unit)
    wait_restored()
    count_traces(s, "stop", "game.exe", 1, "after the game ended")

# --- Advice -------------------------------------------------------------------------------------


@scenario("q", "Advice: read-only checks as the user who asks, a NixOS remedy, hiding per user; the service is untouched", "docs/advice.md", fresh=False)
def advice(s: Scenario) -> None:
    before, pid = knobs(), main_pid()
    cursor = journal_cursor()
    found = json.loads(machine.succeed("su alice -c 'gamecore advice --json'"))
    s.check(found["distribution"]["family"] == "nixos", f"distribution {found['distribution']}")
    tips = {tip["id"]: tip for tip in found["tips"]}
    machine.log(f"q: outcomes in the VM: { {id: tip['outcome'] for id, tip in tips.items()} }")
    expected = ["ntsync", "fd-limit", "max-map-count", "dirty-writeback", "zram-tuning",
                "cpufreq-driver", "nvidia-modeset", "resizable-bar", "shader-cache", "competitors",
                "ananicy", "scx-service", "background-load", "battery", "nmi-watchdog",
                "measuring", "measured"]
    s.require(list(tips) == expected, f"tips {list(tips)} instead of {expected}")
    # the VM has no MangoHud, and alice has measured nothing
    s.check(tips["measuring"]["outcome"] == "hint", f"measuring: {tips['measuring']}")
    copy = (tips["measuring"]["remedy"] or {}).get("copy")
    s.check(copy == "environment.systemPackages = [ pkgs.mangohud ];", f"measuring: {copy!r}")
    s.check(tips["measured"]["outcome"] == "not-applicable", f"measured: {tips['measured']}")
    for id, tip in tips.items():
        s.check(tip["sources"] and all(source["url"].startswith("https://") for source in tip["sources"]),
                f"{id} has no source")
        s.check(tip["outcome"] in ("hint", "fine", "not-applicable"), f"{id}: outcome {tip['outcome']}")
        s.check((tip["remedy"] is not None) == (tip["outcome"] == "hint"), f"{id}: remedy {tip['remedy']}")
        copy = (tip["remedy"] or {}).get("copy") or ""
        if id != "background-load":
            s.check("sudo" not in copy and "/etc/" not in copy, f"{id}: a command on NixOS: {copy!r}")
    # NixOS sets vm.max_map_count to 1048576 by default
    s.check(tips["max-map-count"]["outcome"] == "fine", f"max-map-count: {tips['max-map-count']}")
    # the VM has no battery
    s.check(tips["battery"]["outcome"] == "not-applicable", f"battery: {tips['battery']}")
    # nor ananicy-cpp
    s.check(tips["ananicy"]["outcome"] == "not-applicable", f"ananicy: {tips['ananicy']}")
    # nor scx.service
    s.check(tips["scx-service"]["outcome"] == "not-applicable", f"scx-service: {tips['scx-service']}")
    # nor graphics by AMD, Intel or NVIDIA (and no game runs): the shader cache is not guessed
    s.check(tips["shader-cache"]["outcome"] == "not-applicable", f"shader-cache: {tips['shader-cache']}")

    # hiding is the user's own: a file in their home, nothing anywhere else
    machine.succeed("su alice -c 'gamecore advice hide max-map-count'")
    owner = machine.succeed("stat -c %U /home/alice/.config/gamecore/advice.toml").strip()
    s.check(owner == "alice", f"advice.toml belongs to {owner}")
    hidden = json.loads(machine.succeed("su alice -c 'gamecore advice --json'"))
    s.check([t["id"] for t in hidden["tips"] if t["hidden"]] == ["max-map-count"], "hidden tip not marked")
    other = json.loads(machine.succeed("su bob -c 'gamecore advice --json'"))
    s.check(not any(t["hidden"] for t in other["tips"]), "bob sees alice's hidden tips")
    machine.succeed("su alice -c 'gamecore advice unhide max-map-count'")

    last = machine.succeed("gamecore status").rstrip().splitlines()[-1]
    s.check(last.startswith("Advice:  "), f"'gamecore status' ends with {last!r}")
    count = json.loads(machine.succeed("gamecore status --json")).get("advice", {}).get("hints")
    s.check(isinstance(count, int), f"'gamecore status --json' has no advice count: {count}")

    s.check(knobs() == before, f"knobs changed from {before} to {knobs()}")
    s.check(main_pid() == pid, "the daemon was restarted")
    lines = journal_since(cursor)
    s.check(not any("advice" in line for line in lines), f"the daemon logged advice: {lines}")

# --- When a start and an end are noticed ---------------------------------------------------------


@scenario("r1", "The end of a game is noticed at once (pidfd), not with the next scan a minute later", "docs/games.md: When a start and an end are noticed", configuration="slow")
def end_at_once(s: Scenario) -> None:
    unit, _ = start_game("exe", EXE)
    # one scan a minute: the reload scans at once
    machine.succeed(f"systemctl reload {SERVICE}")
    wait_applied("game.exe")
    began = time.monotonic()
    end_game(unit)
    wait_restored()
    took = time.monotonic() - began
    s.check(took < 5, f"the end was noticed after {took:.1f} s instead of at once (the next scan was up to 60 s away)")


def renamed(s: Scenario, form: str) -> float:
    """Starts a program that is no game yet and renames itself to Game.exe; the seconds from the rename until the service lists the game."""
    unit, pid = start_game(form, EXE)
    # a few scans see it as what it was
    time.sleep(2.5)
    s.require(games() == {}, f"recognised before it renamed itself: {games()}")
    began = time.monotonic()
    machine.succeed(f"kill -USR1 {pid}")
    wait_for(
        "the command line is that of the game",
        lambda: machine.execute(f"tr '\\0' ' ' < /proc/{pid}/cmdline")[1].startswith(EXE + " "),
        5,
    )
    wait_for("game 'game.exe' is listed in 'gamecore status'", lambda: "game.exe" in (games() or {}), 20)
    took = time.monotonic() - began
    comm = machine.succeed(f"cat /proc/{pid}/comm").strip()
    s.check(
        comm == ("Game.exe" if form == "rename-comm" else "shamrename"),
        f"the program's name is '{comm}' after the rename",
    )
    end_game(unit)
    wait_restored()
    return took


@scenario("r2", "A program that renames itself (command line and name, as Wine does) is recognised with the next scan", "docs/games.md: When a start and an end are noticed")
def rename_with_name(s: Scenario) -> None:
    took = renamed(s, "rename-comm")
    s.check(took < 4, f"recognised {took:.1f} s after the rename; poll_interval is 1 s")


@scenario("r3", "A program that rewrites only its command line is recognised within 9 s (the safety net)", "docs/games.md: When a start and an end are noticed")
def rename_argv_only(s: Scenario) -> None:
    took = renamed(s, "rename-argv")
    s.check(took < 12, f"recognised {took:.1f} s after the rewrite; the safety net reads every command line every 9 s")


# --- Result -------------------------------------------------------------------------------------

lines = ["", "GameCore system test: result per scenario", ""]
for s in results:
    spec = f"  [spec: {s.spec}]" if s.spec else ""
    verdict = "RED  " if s.failures else "---- " if s.skipped else "green"
    lines.append(f"{verdict}  {s.ident:<3} {s.title}{spec}  ({s.duration:.0f} s)")
    if s.skipped and not s.failures:
        lines.append(f"        skipped: {s.skipped}")
    for message in s.failures:
        for number, line in enumerate(message.splitlines()):
            lines.append(("        - " if number == 0 else "          ") + line)
lines.append("")
print("\n".join(lines))

red = [s.ident for s in results if s.failures]
if red:
    raise Exception(f"{len(red)} of {len(results)} scenarios red: {', '.join(red)} (table above)")

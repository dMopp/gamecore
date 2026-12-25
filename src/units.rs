//! systemd units that are frozen or stopped while a game runs, and continued afterwards
//! (docs/quiet.md, "A quieter background"): a file system scrub, package builds, an indexer.
//!
//! A unit is a free setting (`free.rs`): named in the table `units` of a profile of the
//! declarative file, with the state it is to be in while the game runs - `frozen` or `stopped`.
//! Outside the declarative file a profile can only choose among those, as for the other free
//! settings: stopping a service is as much root's decision as writing a file below `/sys`.
//!
//! The value of the setting is the state of the unit: `running`, `frozen` or `stopped`. It
//! changes by itself (a timer starts a scrub in the middle of a game), so the knob is enforced
//! and follows drift (`Knob::follows_drift`): a unit that starts while it is to be quiet is
//! frozen or stopped at the next scan and continued after the game. One that does not run
//! needs nothing (`Knob::fits`) and is left alone afterwards, so only a unit that ran is
//! started again. The remembered states go to `restore.json` like every other setting.
//!
//! GameCore asks the system manager through `systemctl` (the private socket of systemd, which
//! lets root in without polkit). Freezing is systemd's freezer (`systemctl freeze`, systemd 246
//! and later), which needs the unified cgroup hierarchy (cgroup v2).

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::knobs::Knob;

/// The unit types GameCore pauses: the ones that hold processes and that systemd can freeze.
const TYPES: [&str; 3] = ["service", "scope", "slice"];

/// What a unit is while the game runs.
pub const FROZEN: &str = "frozen";
pub const STOPPED: &str = "stopped";
/// What it is when it runs and is not frozen.
pub const RUNNING: &str = "running";

/// How long a call to systemd may take before the scan goes on without it. A freeze waits for
/// every process of the unit to stop; one that sits in a long system call stops only when the
/// call returns.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long what systemd said about a unit stands. The window asks for the status, the
/// hardware and the profiles one after the other, each of which looks at every unit; within
/// this time that is one `systemctl show`, not three. A scan comes every few seconds and so
/// always asks anew, and whatever GameCore does to the unit forgets the answer at once.
const SEEN_FRESH: Duration = Duration::from_millis(250);

/// Units that are never paused, with the reason. The game, GameCore and what both need to
/// work run in them.
const REFUSED: [(&str, &str); 10] = [
    ("gamecore.service", "GameCore itself runs in it"),
    (
        "-.slice",
        "it holds every unit, GameCore and the games among them",
    ),
    (
        "system.slice",
        "it holds every system service, GameCore among them",
    ),
    ("init.scope", "it is systemd itself"),
    (
        "user.slice",
        "the sessions of the users, and so the games, run in it",
    ),
    (
        "dbus.service",
        "the system bus; GameCore and the desktop need it",
    ),
    (
        "dbus-broker.service",
        "the system bus; GameCore and the desktop need it",
    ),
    (
        "polkit.service",
        "the desktop needs it to ask for permissions",
    ),
    (
        "display-manager.service",
        "the graphical session depends on it",
    ),
    (
        "machine.slice",
        "it holds virtual machines and containers as a whole; name the one",
    ),
];

/// Does `name` end in the type of a unit GameCore pauses? Says nothing about the rest of it.
pub fn has_unit_type(name: &str) -> bool {
    !name.starts_with('/')
        && TYPES.iter().any(|kind| {
            name.strip_suffix(kind)
                .is_some_and(|rest| rest.ends_with('.'))
        })
}

/// Check the key of a `units` table: the full name of a unit of the system manager, as
/// `systemctl` writes it (`btrfs-scrub@-.service`), of a type that can be paused, and none of
/// the units the session or GameCore itself depend on.
pub fn unit_name(key: &str) -> Result<String, String> {
    let wrong = |why: &str| Err(format!("units \"{key}\": {why}"));
    if key.len() > 255 {
        return wrong("a unit name is at most 255 characters long");
    }
    // systemd's own rule (unit-name.c): letters, digits and ":-_.\" plus '@' for an instance
    if let Some(c) = key
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || ":-_.\\@".contains(*c)))
    {
        return wrong(&format!(
            "'{c}' is no character of a unit name; write the name as systemctl shows it \
             (systemd-escape makes one from a path)"
        ));
    }
    let Some((stem, kind)) = key.rsplit_once('.') else {
        return wrong("name the unit with its type, e.g. nix-daemon.service");
    };
    if !TYPES.contains(&kind) {
        return wrong(&format!(
            "a .{kind} cannot be paused; name a service, a scope or a slice (for a timer, the \
             service it starts)"
        ));
    }
    if stem.is_empty() {
        return wrong("the name before the type is empty");
    }
    match stem.split_once('@') {
        Some((_, instance)) if instance.contains('@') => {
            return wrong("a unit name holds at most one '@'")
        }
        Some(("", _)) => return wrong("the name before '@' is empty"),
        Some((_, "")) => {
            return wrong(&format!(
                "a template cannot run; name an instance of it, e.g. {}foo.{kind}",
                &key[..key.len() - kind.len() - 1]
            ))
        }
        Some(_) if kind == "slice" => return wrong("a slice has no instances"),
        _ => {}
    }
    if let Some((_, why)) = REFUSED.iter().find(|(name, _)| *name == key) {
        return wrong(&format!("refused: {why}"));
    }
    let refused_family = [
        (
            "user-",
            ".slice",
            "the session of a user, and so the games, run in it",
        ),
        (
            "user@",
            ".service",
            "the session of a user, and so the games, run in it",
        ),
        ("session-", ".scope", "a login session; the games run in it"),
        ("systemd-", "", "a part of systemd itself"),
    ];
    if let Some((_, _, why)) = refused_family
        .iter()
        .find(|(start, end, _)| key.starts_with(start) && key.ends_with(end))
    {
        return wrong(&format!("refused: {why}"));
    }
    Ok(key.to_string())
}

/// Check the value of a `units` entry.
pub fn check_value(value: &str) -> Result<(), String> {
    if value == FROZEN || value == STOPPED {
        Ok(())
    } else {
        Err(format!(
            "\"{value}\" is no state for a unit while a game runs: \"frozen\" (paused, it \
             continues where it was), \"stopped\" (started again afterwards) or \"keep\""
        ))
    }
}

/// Is a unit in state `current` as quiet as `want` asks? One that does not run is as quiet as
/// a frozen one.
pub fn fits(current: &str, want: &str) -> bool {
    current == want || (want == FROZEN && current == STOPPED)
}

/// A unit of the system manager, as a setting.
pub struct UnitKnob {
    name: String,
    /// The program that talks to systemd, and the arguments it always gets.
    command: Vec<String>,
    /// Where `/sys/fs/cgroup` is, to tell cgroup v1 from v2.
    cgroup: PathBuf,
    /// The control group GameCore runs in (`/proc/self/cgroup`), so it never freezes itself.
    own_cgroup: Option<String>,
    /// What systemd said about the unit last, and when; stands for `fresh_for`.
    seen: Option<(Instant, Said)>,
    fresh_for: Duration,
}

/// The properties of a unit as systemd gave them; as the error, why it could not be asked.
type Said = Result<BTreeMap<String, String>, String>;

impl UnitKnob {
    /// The knob of the unit `name`; None for a name that is no valid unit name.
    pub fn new(name: &str) -> Option<UnitKnob> {
        let knob = UnitKnob::with_command(name, &["systemctl"], PathBuf::from("/sys/fs/cgroup"))?;
        Some(knob.fresh_for(SEEN_FRESH))
    }

    /// Take what systemd said about the unit for `time` instead of asking again (`SEEN_FRESH`;
    /// without it, as in the tests, every look asks).
    pub fn fresh_for(mut self, time: Duration) -> UnitKnob {
        self.fresh_for = time;
        self
    }

    /// The same, talking to systemd through `command` and looking for cgroups below `cgroup`
    /// (tests).
    pub fn with_command(name: &str, command: &[&str], cgroup: PathBuf) -> Option<UnitKnob> {
        let name = unit_name(name).ok()?;
        let own_cgroup = std::fs::read_to_string("/proc/self/cgroup")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("0::").map(str::to_string))
            });
        Some(UnitKnob {
            name,
            command: command.iter().map(|part| part.to_string()).collect(),
            cgroup,
            own_cgroup,
            seen: None,
            fresh_for: Duration::ZERO,
        })
    }

    #[cfg(test)]
    pub fn with_own_cgroup(mut self, cgroup: &str) -> UnitKnob {
        self.own_cgroup = Some(cgroup.to_string());
        self
    }

    /// Run the systemd program with `args` and the unit's name, waiting [`CALL_TIMEOUT`] at
    /// most. What it printed; as the error what it complained about.
    fn call(&self, args: &[&str]) -> io::Result<String> {
        let (program, always) = self
            .command
            .split_first()
            .ok_or_else(|| io::Error::other("no program to call"))?;
        let mut child = Command::new(program)
            .args(always)
            .args(args)
            .arg("--")
            .arg(&self.name)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| io::Error::other(format!("{program} cannot be started: {error}")))?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        // `systemctl show` is done in a few milliseconds: look again soon at first, then less
        // often, so that the daemon, which waits here, is not held up longer than the call
        let mut pause = Duration::from_millis(1);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "{program} {} did not finish within {} s; systemd goes on with it",
                            args.first().unwrap_or(&""),
                            CALL_TIMEOUT.as_secs()
                        ),
                    ));
                }
            }
        }
        let output = child
            .wait_with_output()
            .map_err(|error| io::Error::other(format!("{program}: {error}")))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said: Vec<&str> = said
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if said.is_empty() {
            Err(io::Error::other(format!(
                "{program} ended with {}",
                output.status
            )))
        } else {
            Err(io::Error::other(said.join("; ")))
        }
    }

    /// What systemd says about the unit: the properties GameCore looks at.
    fn properties(&mut self) -> Said {
        if let Some((when, said)) = &self.seen {
            if when.elapsed() < self.fresh_for {
                return said.clone();
            }
        }
        let said = self
            .call(&[
                "show",
                "--property=LoadState,ActiveState,FreezerState,CanFreeze,ControlGroup",
            ])
            .map(|out| {
                out.lines()
                    .filter_map(|line| line.split_once('='))
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect()
            })
            .map_err(|error| error.to_string());
        if !self.fresh_for.is_zero() {
            self.seen = Some((Instant::now(), said.clone()));
        }
        said
    }

    /// The unit's state as a value of the setting; Err: why the unit is not there.
    fn state(&mut self) -> Result<(String, BTreeMap<String, String>), String> {
        let properties = self.properties()?;
        let get = |key: &str| properties.get(key).map(String::as_str).unwrap_or_default();
        match get("LoadState") {
            "loaded" | "masked" => {}
            "not-found" | "" => return Err(format!("there is no unit {} here", self.name)),
            other => return Err(format!("systemd cannot load {}: {other}", self.name)),
        }
        // `frozen-by-parent` and the like (systemd 256) count as frozen as well
        let freezer = get("FreezerState");
        let state = if freezer.starts_with("frozen") || freezer.starts_with("freezing") {
            FROZEN
        } else {
            match get("ActiveState") {
                // a oneshot service (a scrub, a garbage collection) is activating as it runs
                "active" | "activating" | "reloading" | "refreshing" => RUNNING,
                _ => STOPPED,
            }
        };
        Ok((state.to_string(), properties))
    }

    /// Why the unit cannot be paused here at all, in words; None where it can.
    pub fn trouble(&mut self) -> Option<String> {
        self.state().err()
    }

    /// Does this machine use the unified cgroup hierarchy (cgroup v2)?
    fn unified(&self) -> bool {
        self.cgroup.join("cgroup.controllers").exists()
    }

    /// Why a unit with these properties may not be paused: GameCore or the users' sessions
    /// run in its control group.
    fn refused(&self, properties: &BTreeMap<String, String>) -> Option<String> {
        let group = properties
            .get("ControlGroup")
            .filter(|group| !group.is_empty())?;
        let inside = |path: &str| {
            path == group || path.starts_with(&format!("{}/", group.trim_end_matches('/')))
        };
        if self.own_cgroup.as_deref().is_some_and(inside) {
            return Some("refused: GameCore itself runs in this unit".to_string());
        }
        if inside("/user.slice") || group.starts_with("/user.slice/") {
            return Some(
                "refused: it holds the sessions of the users, where the games run".to_string(),
            );
        }
        None
    }
}

impl Knob for UnitKnob {
    fn unavailable(&mut self) -> Option<String> {
        self.trouble()
    }

    fn read(&mut self) -> Option<String> {
        self.state()
            .map_err(|reason| crate::log::debug(|| format!("{}: {reason}", self.name)))
            .ok()
            .map(|(state, _)| state)
    }

    fn look(&mut self) -> Result<Option<String>, String> {
        // an error of `state` after systemd answered means that there is no such unit
        self.properties()?;
        Ok(self.read())
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        // what is done to the unit is decided on what systemd says now, and changes it
        self.seen = None;
        let action: &[&str] = match value {
            FROZEN => &["freeze"],
            // the stop and the start are jobs of systemd: queued, not waited for
            STOPPED => &["stop", "--no-block"],
            RUNNING => {
                let frozen = self.read().as_deref() == Some(FROZEN);
                if frozen {
                    &["thaw"]
                } else {
                    &["start", "--no-block"]
                }
            }
            other => return Err(io::Error::other(format!("'{other}' is no state of a unit"))),
        };
        self.seen = None;
        self.call(action).map(|_| ())
    }

    /// Can the unit be brought to `value` here? Freezing needs cgroup v2 and a systemd that
    /// can freeze the unit; nothing is done to a unit GameCore or the sessions run in.
    fn offers(&mut self, value: &str) -> Result<(), String> {
        check_value(value)?;
        let (_, properties) = match self.state() {
            Ok(state) => state,
            Err(reason) => return Err(format!("not available here: {reason}")),
        };
        if let Some(why) = self.refused(&properties) {
            return Err(why);
        }
        if value == FROZEN {
            // systemd freezes a unit only while it is active and has no job: a oneshot
            // service is activating, with its start job, for as long as it runs
            if properties.get("ActiveState").map(String::as_str) == Some("activating") {
                return Err(
                    "not available here: the unit is starting, and systemd freezes only a unit \
                     that is active (a oneshot service stays starting while it runs); use \
                     \"stopped\""
                        .to_string(),
                );
            }
            match properties.get("CanFreeze").map(String::as_str) {
                Some("yes") => {}
                _ if !self.unified() => {
                    return Err(
                        "not available here: systemd freezes units only on the unified cgroup \
                         hierarchy (cgroup v2), and this machine uses cgroup v1; use \"stopped\""
                            .to_string(),
                    )
                }
                Some(_) => {
                    return Err(
                        "not available here: systemd says it cannot freeze this unit; use \
                         \"stopped\""
                            .to_string(),
                    )
                }
                None => {
                    return Err(
                        "not available here: this systemd cannot freeze units (that came with \
                         systemd 246); use \"stopped\""
                            .to_string(),
                    )
                }
            }
        }
        Ok(())
    }

    fn fits(&self, current: &str, want: &str) -> bool {
        fits(current, want)
    }

    fn follows_drift(&self) -> bool {
        true
    }
}

/// Can systemd freeze units on this machine at all? For `gamecore hardware`: the reason, and
/// whether freezing works. `sys`: where `/sys` is; `systemd`: whether systemd is the service
/// manager (`/run/systemd/system`).
pub fn freezing(sys: &std::path::Path, systemd: bool) -> (bool, &'static str) {
    if !systemd {
        return (
            false,
            "systemd is not the service manager here, so there are no units to pause",
        );
    }
    if !sys.join("fs/cgroup").is_dir() {
        return (
            true,
            "systemd can stop units here; whether it can freeze them (cgroup v2) does not show \
             without /sys/fs/cgroup",
        );
    }
    if sys.join("fs/cgroup/cgroup.controllers").exists() {
        (
            true,
            "systemd can freeze and stop units here (unified cgroup hierarchy, cgroup v2)",
        )
    } else {
        (
            false,
            "systemd can stop units here, but not freeze them: that needs the unified cgroup \
             hierarchy (cgroup v2), and this machine uses cgroup v1",
        )
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::knobs::Tuner;
    use crate::testutil::TempDir;
    use std::collections::BTreeSet;
    use std::fs;

    #[test]
    fn a_unit_is_named_as_systemctl_names_it() {
        for ok in [
            "nix-daemon.service",
            "btrfs-scrub@-.service",
            "btrfs-scrub@mnt-data.service",
            "builds.slice",
            "run-u12.scope",
            "plocate-updatedb.service",
            "foo\\x2dbar.service",
        ] {
            assert_eq!(unit_name(ok).unwrap(), ok);
        }
        for (wrong, why) in [
            ("nix-daemon", "with its type"),
            ("fstrim.timer", "cannot be paused"),
            ("-.mount", "cannot be paused"),
            (".service", "is empty"),
            ("btrfs-scrub@.service", "template"),
            ("a@b@c.service", "at most one"),
            ("x@y.slice", "no instances"),
            ("nix daemon.service", "no character"),
            ("*.service", "no character"),
            ("--force.service", ""),
            ("gamecore.service", "GameCore itself"),
            ("system.slice", "GameCore"),
            ("user.slice", "games"),
            ("user-1000.slice", "games"),
            ("user@1000.service", "games"),
            ("session-2.scope", "games"),
            ("systemd-journald.service", "systemd itself"),
            ("dbus.service", "system bus"),
        ] {
            // a unit beginning with dashes would be taken for an option; it is a valid name,
            // and GameCore puts "--" before every name it passes
            if wrong.starts_with("--") {
                assert!(unit_name(wrong).is_ok());
                continue;
            }
            let error = unit_name(wrong).unwrap_err();
            assert!(
                error.starts_with(&format!("units \"{wrong}\"")) && error.contains(why),
                "{wrong}: {error}"
            );
        }
        assert!(has_unit_type("x.service") && has_unit_type("y.slice"));
        assert!(!has_unit_type("vm.swappiness") && !has_unit_type("/sys/x.service"));
        assert!(!has_unit_type(".service.x"));
    }

    #[test]
    fn a_unit_is_frozen_or_stopped_and_nothing_else() {
        assert!(check_value("frozen").is_ok() && check_value("stopped").is_ok());
        assert!(check_value("running").unwrap_err().contains("\"keep\""));
    }

    /// A stand-in for systemctl: the unit's properties are files in `dir`, and every call is
    /// written to `dir/calls`. It is run through `/bin/sh`: a file just written cannot be
    /// started while another test thread forks ("Text file busy"). `freeze`, `thaw`, `stop` and `start` change the files the way
    /// systemd would.
    pub fn fake_systemctl(dir: &std::path::Path) -> PathBuf {
        let script = dir.join("systemctl");
        fs::write(
            &script,
            format!(
                r#"#!/bin/sh
d='{d}'
echo "$*" >> "$d/calls"
verb=$1
for unit; do :; done
u="$d/units/$unit"
[ -d "$u" ] || {{ [ "$verb" = show ] && printf 'LoadState=not-found\nActiveState=inactive\nFreezerState=running\nCanFreeze=no\nControlGroup=\n'; [ "$verb" = show ] && exit 0; echo "Unit $unit not loaded." >&2; exit 5; }}
[ -e "$u/silent" ] && {{ echo "Failed to connect to bus" >&2; exit 1; }}
[ -e "$u/fail" ] && [ "$verb" != show ] && {{ cat "$u/fail" >&2; exit 1; }}
case $verb in
  show) printf 'LoadState=loaded\nActiveState=%s\nFreezerState=%s\nCanFreeze=%s\nControlGroup=%s\n' \
          "$(cat $u/active)" "$(cat $u/freezer)" "$(cat $u/canfreeze)" "$(cat $u/cgroup)";;
  freeze) [ "$(cat $u/active)" = active ] || {{ echo "Unit $unit is not active." >&2; exit 1; }}; echo frozen > $u/freezer
          [ ! -e "$u/late" ] || {{ echo "Connection timed out" >&2; exit 1; }};;
  thaw) echo running > $u/freezer;;
  stop) echo running > $u/freezer; echo inactive > $u/active;;
  start) echo active > $u/active;;
esac
"#,
                d = dir.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(dir.join("units")).unwrap();
        fs::create_dir_all(dir.join("cgroup")).unwrap();
        fs::write(dir.join("cgroup/cgroup.controllers"), "cpu io memory").unwrap();
        script
    }

    /// A unit for [`fake_systemctl`] in `state` "active" or "inactive".
    pub fn fake_unit(dir: &std::path::Path, name: &str, active: &str) {
        let unit = dir.join("units").join(name);
        fs::create_dir_all(&unit).unwrap();
        fs::write(unit.join("active"), active).unwrap();
        fs::write(unit.join("freezer"), "running").unwrap();
        fs::write(unit.join("canfreeze"), "yes").unwrap();
        fs::write(unit.join("cgroup"), format!("/system.slice/{name}")).unwrap();
    }

    pub fn set_unit(dir: &std::path::Path, name: &str, file: &str, value: &str) {
        fs::write(dir.join("units").join(name).join(file), value).unwrap();
    }

    pub fn unit_value(dir: &std::path::Path, name: &str, file: &str) -> String {
        fs::read_to_string(dir.join("units").join(name).join(file))
            .unwrap()
            .trim()
            .to_string()
    }

    pub fn calls(dir: &std::path::Path) -> Vec<String> {
        fs::read_to_string(dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn knob(dir: &std::path::Path, name: &str) -> UnitKnob {
        let script = fake_systemctl(dir);
        UnitKnob::with_command(
            name,
            &["/bin/sh", script.to_str().unwrap()],
            dir.join("cgroup"),
        )
        .unwrap()
        .with_own_cgroup("/system.slice/gamecore.service")
    }

    fn tuner(dir: &std::path::Path) -> Tuner {
        let script = fake_systemctl(dir);
        let cgroup = dir.join("cgroup");
        let state = dir.join("restore.json");
        Tuner::new(Vec::new(), Some(state), false).with_free_knobs(Box::new(move |name| {
            let command = ["/bin/sh", script.to_str().unwrap()];
            let knob = UnitKnob::with_command(name, &command, cgroup.clone())?
                .with_own_cgroup("/system.slice/gamecore.service");
            Some(Box::new(knob) as Box<dyn Knob>)
        }))
    }

    fn wish(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    const SCRUB: &str = "btrfs-scrub@-.service";
    const NIX: &str = "nix-daemon.service";

    #[test]
    fn the_state_of_a_unit_is_running_frozen_or_stopped() {
        let dir = TempDir::new("unit-state");
        let mut unit = knob(dir.path(), SCRUB);
        assert_eq!(unit.read(), None, "a unit that is not there");
        assert!(unit.trouble().unwrap().contains("no unit"));
        assert!(unit
            .offers(FROZEN)
            .unwrap_err()
            .starts_with("not available here"));
        fake_unit(dir.path(), SCRUB, "active");
        assert_eq!(unit.read().as_deref(), Some(RUNNING));
        assert_eq!(unit.trouble(), None);
        set_unit(dir.path(), SCRUB, "active", "activating");
        assert_eq!(unit.read().as_deref(), Some(RUNNING), "a oneshot that runs");
        set_unit(dir.path(), SCRUB, "freezer", "frozen-by-parent");
        assert_eq!(unit.read().as_deref(), Some(FROZEN));
        set_unit(dir.path(), SCRUB, "freezer", "running");
        set_unit(dir.path(), SCRUB, "active", "failed");
        assert_eq!(unit.read().as_deref(), Some(STOPPED));
        // the name always comes after "--"
        assert!(calls(dir.path())
            .iter()
            .all(|call| call.ends_with(&format!("-- {SCRUB}"))));
    }

    #[test]
    fn what_systemd_said_stands_for_a_moment_and_what_gamecore_does_forgets_it() {
        let dir = TempDir::new("unit-fresh");
        let mut unit = knob(dir.path(), SCRUB).fresh_for(Duration::from_secs(60));
        let shows = |dir: &std::path::Path| {
            calls(dir)
                .iter()
                .filter(|call| call.starts_with("show"))
                .count()
        };
        fake_unit(dir.path(), SCRUB, "active");
        // the status, the hardware and the profiles of one look of the window: one question
        assert_eq!(unit.read().as_deref(), Some(RUNNING));
        assert_eq!(unit.unavailable(), None);
        unit.offers(STOPPED).unwrap();
        assert_eq!(shows(dir.path()), 1);
        // GameCore stops it: what follows asks again and sees the unit stopped
        unit.write(STOPPED).unwrap();
        assert_eq!(unit.read().as_deref(), Some(STOPPED));
        unit.write(RUNNING).unwrap();
        assert_eq!(unit.read().as_deref(), Some(RUNNING));
        assert_eq!(calls(dir.path()).last().unwrap(), &format!("show --property=LoadState,ActiveState,FreezerState,CanFreeze,ControlGroup -- {SCRUB}"));
        // without the time, as in the other tests, every look asks
        let mut plain = knob(dir.path(), SCRUB);
        let before = shows(dir.path());
        plain.read();
        plain.read();
        assert_eq!(shows(dir.path()), before + 2);
    }

    #[test]
    fn freezing_needs_cgroup_v2_and_a_unit_systemd_can_freeze() {
        let dir = TempDir::new("unit-freeze");
        let mut unit = knob(dir.path(), NIX);
        fake_unit(dir.path(), NIX, "active");
        unit.offers(FROZEN).unwrap();
        set_unit(dir.path(), NIX, "canfreeze", "no");
        let why = unit.offers(FROZEN).unwrap_err();
        assert!(why.contains("cannot freeze this unit"), "{why}");
        fs::remove_file(dir.path().join("cgroup/cgroup.controllers")).unwrap();
        let why = unit.offers(FROZEN).unwrap_err();
        assert!(
            why.starts_with("not available here") && why.contains("cgroup v1"),
            "{why}"
        );
        // stopping works all the same
        unit.offers(STOPPED).unwrap();
    }

    #[test]
    fn a_unit_gamecore_or_the_sessions_run_in_is_refused() {
        let dir = TempDir::new("unit-refused");
        let mut unit = knob(dir.path(), "background.slice");
        fake_unit(dir.path(), "background.slice", "active");
        set_unit(dir.path(), "background.slice", "cgroup", "/system.slice");
        assert!(unit
            .offers(STOPPED)
            .unwrap_err()
            .contains("GameCore itself"));
        set_unit(
            dir.path(),
            "background.slice",
            "cgroup",
            "/user.slice/user-1000.slice",
        );
        assert!(unit.offers(FROZEN).unwrap_err().contains("sessions"));
        set_unit(
            dir.path(),
            "background.slice",
            "cgroup",
            "/background.slice",
        );
        unit.offers(FROZEN).unwrap();
    }

    #[test]
    fn a_running_unit_is_frozen_while_wanted_and_thawed_after() {
        let dir = TempDir::new("unit-tuner-freeze");
        fake_unit(dir.path(), SCRUB, "active");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([SCRUB.to_string()]));
        tuner.apply(&wish(&[(SCRUB, FROZEN)]));
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "frozen");
        assert_eq!(tuner.changed()[SCRUB].saved, RUNNING);
        assert!(dir.path().join("restore.json").exists());
        // nothing more while it stays frozen
        let before = calls(dir.path()).len();
        tuner.apply(&wish(&[(SCRUB, FROZEN)]));
        assert!(calls(dir.path())[before..]
            .iter()
            .all(|c| c.starts_with("show")));
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
        assert_eq!(unit_value(dir.path(), SCRUB, "active"), "active");
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_stopped_unit_is_started_again_only_when_it_ran_before() {
        let dir = TempDir::new("unit-tuner-stop");
        fake_unit(dir.path(), NIX, "active");
        fake_unit(dir.path(), SCRUB, "inactive");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([NIX.to_string(), SCRUB.to_string()]));
        tuner.apply(&wish(&[(NIX, STOPPED), (SCRUB, STOPPED)]));
        assert_eq!(unit_value(dir.path(), NIX, "active"), "inactive");
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), NIX, "active"), "active");
        assert_eq!(unit_value(dir.path(), SCRUB, "active"), "inactive");
        assert!(
            !calls(dir.path())
                .iter()
                .any(|c| c.starts_with("start") && c.contains(SCRUB)),
            "{:?}",
            calls(dir.path())
        );
    }

    #[test]
    fn a_unit_that_starts_during_the_game_is_paused_and_continued_after_it() {
        let dir = TempDir::new("unit-tuner-drift");
        fake_unit(dir.path(), SCRUB, "inactive");
        fake_unit(dir.path(), NIX, "inactive");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([SCRUB.to_string(), NIX.to_string()]));
        let wanted = wish(&[(SCRUB, FROZEN), (NIX, STOPPED)]);
        tuner.apply(&wanted);
        // nothing to do for units that do not run, and nothing said about them every scan
        assert!(calls(dir.path()).iter().all(|c| c.starts_with("show")));
        // a timer starts both
        set_unit(dir.path(), SCRUB, "active", "active");
        set_unit(dir.path(), NIX, "active", "active");
        tuner.apply(&wanted);
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "frozen");
        assert_eq!(unit_value(dir.path(), NIX, "active"), "inactive");
        assert_eq!(tuner.changed()[SCRUB].saved, RUNNING);
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
        assert_eq!(unit_value(dir.path(), NIX, "active"), "active");
    }

    #[test]
    fn a_unit_someone_stopped_by_hand_is_not_started_again() {
        let dir = TempDir::new("unit-tuner-hand");
        fake_unit(dir.path(), SCRUB, "active");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([SCRUB.to_string()]));
        tuner.apply(&wish(&[(SCRUB, FROZEN)]));
        // systemctl stop on the frozen unit
        set_unit(dir.path(), SCRUB, "freezer", "running");
        set_unit(dir.path(), SCRUB, "active", "inactive");
        tuner.apply(&wish(&[(SCRUB, FROZEN)]));
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), SCRUB, "active"), "inactive");
        assert!(!calls(dir.path()).iter().any(|c| c.starts_with("start")));
    }

    #[test]
    fn a_frozen_unit_left_by_a_dead_run_is_thawed_and_a_stopped_one_started() {
        let dir = TempDir::new("unit-tuner-recover");
        fake_unit(dir.path(), SCRUB, "active");
        fake_unit(dir.path(), NIX, "active");
        let mut first = tuner(dir.path());
        first.set_free(BTreeSet::from([SCRUB.to_string(), NIX.to_string()]));
        first.apply(&wish(&[(SCRUB, FROZEN), (NIX, STOPPED)]));
        drop(first); // killed: nothing put back
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "frozen");
        // the configuration names neither any more
        let mut second = tuner(dir.path());
        second.recover();
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
        assert_eq!(unit_value(dir.path(), NIX, "active"), "active");
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_pause_systemd_refuses_is_not_remembered() {
        let dir = TempDir::new("unit-tuner-refused");
        fake_unit(dir.path(), SCRUB, "active");
        set_unit(dir.path(), SCRUB, "fail", "Access denied");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([SCRUB.to_string()]));
        tuner.apply(&wish(&[(SCRUB, FROZEN)]));
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
        assert!(tuner.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_unit_that_cannot_be_put_back_stays_remembered_for_the_next_try() {
        let dir = TempDir::new("unit-tuner-retry");
        fake_unit(dir.path(), SCRUB, "active");
        let mut first = tuner(dir.path());
        first.set_free(BTreeSet::from([SCRUB.to_string()]));
        first.apply(&wish(&[(SCRUB, FROZEN)]));
        drop(first);
        // systemd does not answer for a moment
        set_unit(dir.path(), SCRUB, "fail", "Failed to connect to bus");
        let mut second = tuner(dir.path());
        second.recover();
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "frozen");
        assert_eq!(second.changed()[SCRUB].saved, RUNNING);
        assert!(dir.path().join("restore.json").exists());
        // the next one puts it back
        fs::remove_file(dir.path().join("units").join(SCRUB).join("fail")).unwrap();
        let mut third = tuner(dir.path());
        third.recover();
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
        assert!(third.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_unit_that_cannot_be_put_back_after_the_game_is_tried_again() {
        for trouble in ["fail", "silent"] {
            let dir = TempDir::new("unit-tuner-later");
            fake_unit(dir.path(), SCRUB, "active");
            let mut tuner = tuner(dir.path());
            tuner.set_free(BTreeSet::from([SCRUB.to_string()]));
            tuner.apply(&wish(&[(SCRUB, FROZEN)]));
            set_unit(dir.path(), SCRUB, trouble, "Failed to connect to bus");
            tuner.apply(&BTreeMap::new());
            assert_eq!(tuner.changed()[SCRUB].saved, RUNNING, "{trouble}");
            assert!(dir.path().join("restore.json").exists());
            // not at every scan: each try may hold up the daemon
            let before = calls(dir.path()).len();
            tuner.apply(&BTreeMap::new());
            assert_eq!(calls(dir.path()).len(), before);
            fs::remove_file(dir.path().join("units").join(SCRUB).join(trouble)).unwrap();
            // the daemon ends
            tuner.restore_all();
            assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
            assert!(!dir.path().join("restore.json").exists());
        }
    }

    #[test]
    fn a_unit_systemd_says_nothing_about_stays_held_and_remembered() {
        let dir = TempDir::new("unit-tuner-silent");
        fake_unit(dir.path(), SCRUB, "active");
        let mut first = tuner(dir.path());
        first.set_free(BTreeSet::from([SCRUB.to_string()]));
        let wanted = wish(&[(SCRUB, FROZEN)]);
        first.apply(&wanted);
        set_unit(dir.path(), SCRUB, "silent", "");
        first.apply(&wanted);
        assert_eq!(first.changed()[SCRUB].saved, RUNNING);
        drop(first); // killed
        let mut second = tuner(dir.path());
        second.recover();
        assert!(dir.path().join("restore.json").exists());
        fs::remove_file(dir.path().join("units").join(SCRUB).join("silent")).unwrap();
        second.restore_all();
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
    }

    #[test]
    fn a_unit_that_is_gone_is_forgotten() {
        let dir = TempDir::new("unit-tuner-gone");
        fake_unit(dir.path(), SCRUB, "active");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([SCRUB.to_string()]));
        tuner.apply(&wish(&[(SCRUB, FROZEN)]));
        fs::remove_dir_all(dir.path().join("units").join(SCRUB)).unwrap();
        tuner.apply(&BTreeMap::new());
        assert!(tuner.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_pause_that_came_about_although_it_failed_is_taken_back() {
        let dir = TempDir::new("unit-tuner-late");
        fake_unit(dir.path(), SCRUB, "active");
        set_unit(dir.path(), SCRUB, "late", "");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([SCRUB.to_string()]));
        let wanted = wish(&[(SCRUB, FROZEN)]);
        tuner.apply(&wanted);
        tuner.apply(&wanted);
        assert_eq!(tuner.changed()[SCRUB].saved, RUNNING);
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), SCRUB, "freezer"), "running");
    }

    #[test]
    fn a_stopped_unit_a_later_wish_would_freeze_is_started_again() {
        let dir = TempDir::new("unit-tuner-stop-freeze");
        fake_unit(dir.path(), NIX, "active");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([NIX.to_string()]));
        tuner.apply(&wish(&[(NIX, STOPPED)]));
        tuner.apply(&wish(&[(NIX, FROZEN)]));
        assert_eq!(unit_value(dir.path(), NIX, "active"), "inactive");
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), NIX, "active"), "active");
    }

    #[test]
    fn a_dead_run_does_not_start_a_unit_someone_stopped_since() {
        let dir = TempDir::new("unit-tuner-recover-hand");
        fake_unit(dir.path(), SCRUB, "active");
        fake_unit(dir.path(), NIX, "inactive");
        let mut first = tuner(dir.path());
        first.set_free(BTreeSet::from([SCRUB.to_string(), NIX.to_string()]));
        first.apply(&wish(&[(SCRUB, FROZEN), (NIX, FROZEN)]));
        drop(first);
        set_unit(dir.path(), SCRUB, "freezer", "running");
        set_unit(dir.path(), SCRUB, "active", "inactive");
        // and a timer started the one that did not run
        set_unit(dir.path(), NIX, "active", "active");
        tuner(dir.path()).recover();
        assert_eq!(unit_value(dir.path(), SCRUB, "active"), "inactive");
        assert_eq!(unit_value(dir.path(), NIX, "active"), "active");
        assert!(!calls(dir.path())
            .iter()
            .any(|c| c.starts_with("start") || c.starts_with("stop")));
    }

    #[test]
    fn a_unit_that_cannot_be_frozen_says_why_and_is_not_touched() {
        let dir = TempDir::new("unit-tuner-cannot");
        fake_unit(dir.path(), NIX, "active");
        set_unit(dir.path(), NIX, "canfreeze", "no");
        let mut tuner = tuner(dir.path());
        fs::remove_file(dir.path().join("cgroup/cgroup.controllers")).unwrap();
        tuner.set_free(BTreeSet::from([NIX.to_string()]));
        let wanted = wish(&[(NIX, FROZEN)]);
        tuner.apply(&wanted);
        assert_eq!(unit_value(dir.path(), NIX, "freezer"), "running");
        let why = &tuner.not_written(&wanted)[NIX];
        assert!(
            why.contains("cgroup v1") && why.ends_with("not written"),
            "{why}"
        );
    }

    #[test]
    fn the_first_wish_decides_and_a_later_one_takes_over_from_it() {
        // frozen for the first game, stopped for the one still running after it
        let dir = TempDir::new("unit-tuner-two");
        fake_unit(dir.path(), NIX, "active");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from([NIX.to_string()]));
        tuner.apply(&wish(&[(NIX, FROZEN)]));
        tuner.apply(&wish(&[(NIX, STOPPED)]));
        assert_eq!(unit_value(dir.path(), NIX, "active"), "inactive");
        assert_eq!(tuner.changed()[NIX].saved, RUNNING);
        tuner.apply(&BTreeMap::new());
        assert_eq!(unit_value(dir.path(), NIX, "active"), "active");
    }

    #[test]
    fn a_oneshot_service_that_runs_cannot_be_frozen_but_stopped() {
        let dir = TempDir::new("unit-oneshot");
        fake_unit(dir.path(), "nix-gc.service", "activating");
        let mut tuner = tuner(dir.path());
        tuner.set_free(BTreeSet::from(["nix-gc.service".to_string()]));
        let wanted = wish(&[("nix-gc.service", FROZEN)]);
        tuner.apply(&wanted);
        assert!(!calls(dir.path()).iter().any(|c| c.starts_with("freeze")));
        let why = &tuner.not_written(&wanted)["nix-gc.service"];
        assert!(
            why.contains("oneshot") && why.contains("\"stopped\""),
            "{why}"
        );
        tuner.apply(&wish(&[("nix-gc.service", STOPPED)]));
        assert_eq!(
            unit_value(dir.path(), "nix-gc.service", "active"),
            "inactive"
        );
    }

    #[test]
    fn freezing_on_this_machine_is_judged_by_the_cgroup_hierarchy() {
        let dir = TempDir::new("unit-hardware");
        assert!(!freezing(dir.path(), false).0);
        // a captured tree without cgroups cannot tell
        assert!(freezing(dir.path(), true).1.contains("does not show"));
        fs::create_dir_all(dir.path().join("fs/cgroup")).unwrap();
        let (works, why) = freezing(dir.path(), true);
        assert!(!works && why.contains("cgroup v1"));
        fs::write(dir.path().join("fs/cgroup/cgroup.controllers"), "cpu").unwrap();
        assert!(freezing(dir.path(), true).0);
    }
}

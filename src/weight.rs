//! The CPU weight of the systemd unit a game runs in (`cpu_weight`).
//!
//! Where the cgroup `cpu` controller is on, processes share the CPU by cgroup first and by
//! nice only within one (docs/hardware.md, "nice"). The weight of the game's cgroup is what
//! counts against the other programs, and systemd owns it: GameCore asks systemd to change the
//! property `CPUWeight=` of the unit, for the running system only
//! (`systemctl set-property --runtime`), and puts the value it found back afterwards.
//!
//! The unit is the one `/proc/<pid>/cgroup` names for the game's first process. That is often
//! more than the game: a Steam game runs in Steam's scope, so Steam and all its games share the
//! weight. Units below `user@<uid>.service` belong to that user's own systemd, which the system
//! manager does not reach and whose private socket only that user may open; GameCore asks it
//! through `systemd-run --uid`, as it asks GameMode. A unit that holds a whole login session or
//! a user's systemd itself is never changed.
//!
//! Several games in one unit: the game that started first decides, until it ends. What was
//! changed goes to a state file, so that a daemon that died can put it back on its next start.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::knobs::{Changed, Retry, Skipped};
use crate::log;
use crate::tasks::GameSetting;

/// The name of the setting, the same as the key in a profile.
pub const CPU_WEIGHT: &str = "cpu_weight";

/// What `systemctl show --property=CPUWeight` says while the unit has no weight of its own.
pub const NOT_SET: &str = "[not set]";

/// A systemd unit: which systemd it belongs to, and its name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Unit {
    /// None: the system manager; else the uid whose own systemd (`user@<uid>.service`) it is.
    pub user: Option<u32>,
    pub name: String,
    /// The unit's cgroup below `/sys/fs/cgroup`, as `/proc/<pid>/cgroup` gives it.
    pub cgroup: String,
}

impl std::fmt::Display for Unit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.user {
            None => f.write_str(&self.name),
            Some(uid) => write!(f, "{} (user {uid})", self.name),
        }
    }
}

/// The unit a process is in, from the text of `/proc/<pid>/cgroup`, or why there is none that
/// GameCore may change.
pub fn unit_of(cgroup_file: &str) -> Result<Unit, String> {
    let path = cgroup_file
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .ok_or("the process is in no cgroup of the unified hierarchy (cgroup v2)")?;
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let is_unit = |part: &&str| part.ends_with(".service") || part.ends_with(".scope");
    let index = parts
        .iter()
        .rposition(is_unit)
        .ok_or_else(|| format!("its cgroup {path} belongs to no service or scope"))?;
    let name = parts[index].to_string();
    // the unit's own cgroup ends with its name; what lies below is the unit's own business
    let cgroup = format!("/{}", parts[..=index].join("/"));
    let manager = parts[..index].iter().rev().find_map(|part| {
        part.strip_prefix("user@")?
            .strip_suffix(".service")?
            .parse()
            .ok()
    });
    if name == "init.scope"
        || (name.starts_with("user@") && name.ends_with(".service"))
        || (name.starts_with("session-") && name.ends_with(".scope"))
        || name == "gamecore.service"
    {
        let what = if name.starts_with("session-") {
            "a login session's scope, which holds the whole session"
        } else if name == "gamecore.service" {
            "GameCore's own service"
        } else {
            "the scope or the service of a systemd itself"
        };
        return Err(format!(
            "the game runs in {name}, {what}; its weight is left alone"
        ));
    }
    Ok(Unit {
        user: manager,
        name,
        cgroup,
    })
}

/// Reads and changes `CPUWeight=` of a unit.
pub trait Systemd {
    /// The value as `systemctl show` gives it: a number, `idle`, or [`NOT_SET`].
    fn get(&mut self, unit: &Unit) -> Result<String, String>;
    /// Set it for the running system only; [`NOT_SET`] takes the unit's own value back.
    fn set(&mut self, unit: &Unit, value: &str) -> Result<(), String>;
}

/// `systemctl`, for a unit of a user's systemd through `systemd-run --uid`.
pub struct Systemctl;

impl Systemctl {
    fn command(unit: &Unit, args: &[String]) -> Result<Command, String> {
        let Some(uid) = unit.user else {
            let mut command = Command::new("systemctl");
            command.args(args);
            return Ok(command);
        };
        // SAFETY: geteuid has no preconditions.
        let own = unsafe { libc::geteuid() };
        let runtime = format!("XDG_RUNTIME_DIR=/run/user/{uid}");
        let mut command;
        if own == uid {
            command = Command::new("systemctl");
            command
                .arg("--user")
                .args(args)
                .env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
        } else if own == 0 && crate::script::under_systemd() {
            // the user's systemd lets in its own user only, root included; the service itself
            // needs no right to change user for that (as for the question to GameMode)
            command = Command::new("systemd-run");
            command
                .args(["--quiet", "--collect", "--wait", "--pipe"])
                .arg(format!("--uid={uid}"))
                .args([
                    "--property=LogLevelMax=warning",
                    "--property=RuntimeMaxSec=5",
                    "--description=GameCore sets the CPU weight of a game's unit",
                ])
                .arg(format!("--setenv={runtime}"))
                .args(["--", "systemctl", "--user"])
                .args(args);
        } else {
            return Err(format!(
                "the systemd of user {uid} cannot be reached from here"
            ));
        }
        Ok(command)
    }

    fn run(unit: &Unit, args: &[String]) -> Result<String, String> {
        let output = Systemctl::command(unit, args)?
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("systemctl cannot be started: {error}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said: Vec<&str> = said
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        Err(if said.is_empty() {
            format!("systemctl ended with {}", output.status)
        } else {
            said.join("; ")
        })
    }
}

impl Systemd for Systemctl {
    fn get(&mut self, unit: &Unit) -> Result<String, String> {
        let args = ["show", "--property=CPUWeight", "--value", "--", &unit.name].map(String::from);
        let value = Systemctl::run(unit, &args)?;
        Ok(if value.is_empty() {
            NOT_SET.to_string()
        } else {
            value
        })
    }

    fn set(&mut self, unit: &Unit, value: &str) -> Result<(), String> {
        let value = if value == NOT_SET { "" } else { value };
        let args = [
            "set-property".to_string(),
            "--runtime".to_string(),
            "--".to_string(),
            unit.name.clone(),
            format!("CPUWeight={value}"),
        ];
        Systemctl::run(unit, &args).map(|_| ())
    }
}

/// One game as the daemon hands it over at every scan, the game that started first first.
#[derive(Debug, Clone)]
pub struct GameWeight {
    pub key: String,
    pub label: String,
    pub pids: Vec<u32>,
    /// The weight its profile asks for; None: none.
    pub wish: Option<String>,
}

/// What GameCore has changed on one unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    unit: Unit,
    changed: Changed,
}

/// What the last pass found for one game: its unit, how many processes that holds, and a wish
/// passed over.
type Seen = (Option<Unit>, Option<usize>, Option<Skipped>);

pub struct Weights {
    proc_root: PathBuf,
    /// Where the cgroup file system is mounted (`/sys/fs/cgroup`).
    cgroup_root: PathBuf,
    systemd: Box<dyn Systemd>,
    state_file: Option<PathBuf>,
    dry_run: bool,
    /// The setting does nothing or is not there on this machine.
    left_alone: bool,
    /// By unit, what GameCore set on it, and for which game.
    units: BTreeMap<Unit, (Changed, String)>,
    /// Per game: its unit, how many processes that holds, and a wish passed over.
    games: BTreeMap<String, Seen>,
    saved: String,
    said: BTreeSet<String>,
    /// A running ananicy-cpp: a process it puts into a cgroup of its own keeps that.
    ananicy: Option<crate::ananicy::Ananicy>,
    /// Units whose weight could not be put back: when to try again.
    retries: BTreeMap<Unit, Retry>,
}

/// What came of putting a weight back.
enum Back {
    Written,
    /// There was nothing to do: the unit is gone, or someone else changed the weight.
    Settled,
    /// systemd did not do it, or did not answer: to be tried again.
    Failed,
}

impl Weights {
    pub fn new(state_file: Option<PathBuf>, dry_run: bool) -> Weights {
        Weights::with_systemd(
            PathBuf::from("/proc"),
            PathBuf::from("/sys/fs/cgroup"),
            Box::new(Systemctl),
            state_file,
            dry_run,
        )
    }

    pub fn with_systemd(
        proc_root: PathBuf,
        cgroup_root: PathBuf,
        systemd: Box<dyn Systemd>,
        state_file: Option<PathBuf>,
        dry_run: bool,
    ) -> Weights {
        Weights {
            proc_root,
            cgroup_root,
            systemd,
            state_file,
            dry_run,
            left_alone: false,
            units: BTreeMap::new(),
            games: BTreeMap::new(),
            saved: String::new(),
            said: BTreeSet::new(),
            ananicy: None,
            retries: BTreeMap::new(),
        }
    }

    /// A running ananicy-cpp, or None: where one of its rules puts a game's process into a
    /// cgroup (`cgroup`), the weight of the game's unit is left alone.
    pub fn set_ananicy(&mut self, ananicy: Option<crate::ananicy::Ananicy>) {
        self.ananicy = ananicy;
    }

    /// The settings that do nothing or are not there on this machine; `cpu_weight` among them
    /// stops GameCore from changing a weight (one set at this moment goes back at the next
    /// `apply`).
    pub fn leave_alone(&mut self, settings: &BTreeSet<String>) {
        self.left_alone = settings.contains(CPU_WEIGHT);
    }

    /// Why a wish for the weight is not written here, in the words of `Tuner::not_written`.
    pub fn not_written(&self, wishes: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        if !self.left_alone || !wishes.contains_key(CPU_WEIGHT) {
            return BTreeMap::new();
        }
        BTreeMap::from([(
            CPU_WEIGHT.to_string(),
            "not available here, not written".to_string(),
        )])
    }

    /// How the weight of game `key` stands; None: it asks for none.
    pub fn status(&self, key: &str) -> Option<GameSetting> {
        let (unit, processes, skipped) = self.games.get(key)?;
        let entry = unit.as_ref().and_then(|unit| self.units.get(unit));
        Some(GameSetting {
            set: entry.map(|(changed, _)| changed.set.clone()),
            restore: entry
                .map(|(changed, _)| vec![changed.saved.clone()])
                .unwrap_or_default(),
            threads: 0,
            skipped: skipped.clone(),
            unit: unit.as_ref().map(Unit::to_string),
            processes: *processes,
            ananicy: None,
        })
    }

    /// Put back what a previous run left behind when it died without cleaning up.
    pub fn recover(&mut self) {
        let Some(path) = self.state_file.clone() else {
            return;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        let left: Vec<Entry> = serde_json::from_str(&text).unwrap_or_default();
        for Entry { unit, changed } in left {
            match self.put_back(&unit, &changed) {
                Back::Written => log::warn(format!(
                    "{CPU_WEIGHT}: {unit} back to {} (left over from a previous run)",
                    changed.saved
                )),
                Back::Settled => {}
                Back::Failed => self.later(unit, changed, "a previous run".to_string()),
            }
        }
        self.saved = text;
        self.persist();
    }

    /// Bring the units of the running games to the weights their profiles ask for; a unit no
    /// game wants a weight for any more goes back.
    pub fn apply(&mut self, games: &[GameWeight]) {
        if self.units.is_empty() && games.iter().all(|game| game.wish.is_none()) {
            self.games.clear();
            return;
        }
        let mut wanted: BTreeMap<Unit, (String, String)> = BTreeMap::new();
        let mut seen = BTreeMap::new();
        for game in games {
            let Some(wish) = game.wish.clone().filter(|_| !self.left_alone) else {
                continue;
            };
            // the cgroup of the first of its processes that is still there
            let text = game.pids.iter().find_map(|pid| {
                let text =
                    fs::read_to_string(self.proc_root.join(pid.to_string()).join("cgroup")).ok()?;
                Some((*pid, text))
            });
            // ananicy-cpp puts that process into a cgroup of its own: the unit is not its
            let theirs = text.as_ref().and_then(|(pid, _)| {
                let ananicy = self.ananicy.as_ref()?;
                let name = crate::ananicy::process_name(&self.proc_root, *pid)?;
                ananicy.held(&name).remove(CPU_WEIGHT)
            });
            let text = text.map(|(_, text)| text);
            let Some(text) = text else {
                // Its processes are gone: the game is ending (or restarting within the grace
                // time). Nothing is new to say; the unit it had keeps the weight until the game
                // is over, and goes back then - or has gone with it.
                if let Some((Some(unit), processes, None)) = self.games.get(&game.key).cloned() {
                    wanted
                        .entry(unit.clone())
                        .or_insert_with(|| (wish, game.label.clone()));
                    seen.insert(game.key.clone(), (Some(unit), processes, None));
                }
                continue;
            };
            let found = match theirs {
                Some(reason) => Err(format!("{reason}; GameCore leaves it alone")),
                None => unit_of(&text),
            };
            let (unit, skipped) = match found {
                Err(reason) => (
                    None,
                    Some(Skipped {
                        value: wish,
                        reason,
                    }),
                ),
                Ok(unit) => match wanted.get(&unit) {
                    Some((value, first)) if *value != wish => {
                        let reason = format!(
                            "{unit} is shared with {first}, which started first and has its way"
                        );
                        (
                            Some(unit),
                            Some(Skipped {
                                value: wish,
                                reason,
                            }),
                        )
                    }
                    Some(_) => (Some(unit), None),
                    None => {
                        wanted.insert(unit.clone(), (wish, game.label.clone()));
                        (Some(unit), None)
                    }
                },
            };
            if let Some(skip) = &skipped {
                if self.said.insert(format!("{}:{}", game.key, skip.reason)) {
                    log::info(format!(
                        "{CPU_WEIGHT}: {} for {} is not set: {}",
                        skip.value, game.label, skip.reason
                    ));
                }
            }
            let processes = unit.as_ref().map(|unit| self.processes(unit));
            seen.insert(game.key.clone(), (unit, processes, skipped));
        }
        self.games = seen;
        // what no game wants any more goes back
        let gone: Vec<Unit> = self
            .units
            .keys()
            .filter(|unit| !wanted.contains_key(*unit))
            .cloned()
            .collect();
        for unit in gone {
            if self.retries.get(&unit).is_none_or(Retry::is_due) {
                self.restore(unit);
            }
        }
        for (unit, (value, label)) in wanted {
            self.retries.remove(&unit);
            let known = self.units.get(&unit).cloned();
            // set once: a weight changed by hand meanwhile stays
            if known
                .as_ref()
                .is_some_and(|(changed, _)| changed.set == value)
            {
                continue;
            }
            let current = match self.systemd.get(&unit) {
                Ok(current) => current,
                Err(error) => {
                    self.say_once(format!(
                        "{CPU_WEIGHT}: cannot read the weight of {unit}: {error}"
                    ));
                    continue;
                }
            };
            let saved = match &known {
                Some((changed, _)) if current != changed.set => {
                    // someone changed it since GameCore did: theirs stays
                    let mut changed = changed.clone();
                    changed.set = value.clone();
                    self.units.insert(unit, (changed, label));
                    continue;
                }
                Some((changed, _)) => changed.saved.clone(),
                None => current.clone(),
            };
            if current != value && !self.write(&unit, &value) {
                continue;
            }
            let processes = self.processes(&unit);
            log::info(format!(
                "{}{CPU_WEIGHT}: {unit} {current} -> {value} for {label} (the unit holds \
                 {processes} process(es); all of them share the weight)",
                if self.dry_run { "[dry run] " } else { "" }
            ));
            self.units
                .insert(unit, (Changed { saved, set: value }, label));
        }
        self.persist();
    }

    /// Every unit back, as when the daemon stops.
    pub fn restore_all(&mut self) {
        self.retries.clear();
        self.step_aside();
    }

    /// Every unit back while GameMode is in use; one that cannot be put back waits until it is
    /// not.
    pub fn step_aside(&mut self) {
        let units: Vec<Unit> = self.units.keys().cloned().collect();
        for unit in units {
            if !self.retries.contains_key(&unit) {
                self.restore(unit);
            }
        }
        self.games.clear();
        self.persist();
    }

    fn restore(&mut self, unit: Unit) {
        let Some((changed, label)) = self.units.remove(&unit) else {
            return;
        };
        match self.put_back(&unit, &changed) {
            Back::Written => log::info(format!(
                "{CPU_WEIGHT}: {unit} {} -> {} (restored)",
                changed.set, changed.saved
            )),
            Back::Settled => {}
            Back::Failed => return self.later(unit, changed, label),
        }
        self.retries.remove(&unit);
    }

    /// The weight stays remembered as changed, and is tried again after a while.
    fn later(&mut self, unit: Unit, changed: Changed, label: String) {
        let retry = Retry::after(self.retries.get(&unit));
        self.retries.insert(unit.clone(), retry);
        self.units.insert(unit, (changed, label));
    }

    /// How many processes the unit's cgroup and the cgroups below it hold.
    fn processes(&self, unit: &Unit) -> usize {
        fn count(dir: &Path) -> usize {
            let own = fs::read_to_string(dir.join("cgroup.procs"))
                .map(|text| text.lines().count())
                .unwrap_or(0);
            let below: usize = fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| count(&entry.path()))
                .sum();
            own + below
        }
        count(&self.cgroup_root.join(unit.cgroup.trim_start_matches('/')))
    }

    /// Is the unit still there? A scope or a transient service goes with its last process, and
    /// with it the weight GameCore gave it: then there is nothing to put back.
    fn exists(&self, unit: &Unit) -> bool {
        self.cgroup_root
            .join(unit.cgroup.trim_start_matches('/'))
            .is_dir()
    }

    /// The value from before back, if the unit is still there and still has GameCore's.
    fn put_back(&mut self, unit: &Unit, changed: &Changed) -> Back {
        if changed.saved == changed.set || !self.exists(unit) {
            return Back::Settled;
        }
        if self.dry_run {
            return Back::Written;
        }
        let done = match self.systemd.get(unit) {
            Ok(current) if current == changed.set => self.write(unit, &changed.saved),
            Ok(_) => return Back::Settled,
            Err(error) => {
                self.say_once(format!(
                    "{CPU_WEIGHT}: cannot read the weight of {unit}: {error}"
                ));
                false
            }
        };
        if done {
            Back::Written
        } else if self.exists(unit) {
            Back::Failed
        } else {
            // it went with its game meanwhile
            Back::Settled
        }
    }

    fn write(&mut self, unit: &Unit, value: &str) -> bool {
        if self.dry_run {
            return true;
        }
        match self.systemd.set(unit, value) {
            Ok(()) => true,
            Err(error) => {
                self.say_once(format!(
                    "{CPU_WEIGHT}: cannot set {value} on {unit}: {error}"
                ));
                false
            }
        }
    }

    fn say_once(&mut self, message: String) {
        if self.said.insert(message.clone()) {
            log::warn(message);
        }
    }

    fn persist(&mut self) {
        let Some(path) = &self.state_file else {
            return;
        };
        if self.dry_run {
            return;
        }
        let entries: Vec<Entry> = self
            .units
            .iter()
            .filter(|(_, (changed, _))| changed.saved != changed.set)
            .map(|(unit, (changed, _))| Entry {
                unit: unit.clone(),
                changed: changed.clone(),
            })
            .collect();
        let text = if entries.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&entries).unwrap_or_default()
        };
        if text == self.saved {
            return;
        }
        let result = if text.is_empty() {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        } else {
            let tmp = path.with_extension("tmp");
            fs::write(&tmp, &text).and_then(|()| fs::rename(&tmp, path))
        };
        match result {
            Ok(()) => self.saved = text,
            Err(error) => log::warn(format!("cannot update {}: {error}", path.display())),
        }
    }
}

/// Units held in memory, for tests: a unit nothing was written for has no weight of its own.
#[cfg(test)]
#[derive(Clone, Default)]
pub struct Memory(pub std::rc::Rc<std::cell::RefCell<BTreeMap<String, String>>>);

#[cfg(test)]
impl Memory {
    pub fn get(&self, unit: &str) -> String {
        self.0
            .borrow()
            .get(unit)
            .cloned()
            .unwrap_or_else(|| NOT_SET.to_string())
    }
}

#[cfg(test)]
impl Systemd for Memory {
    fn get(&mut self, unit: &Unit) -> Result<String, String> {
        Ok(Memory::get(self, &unit.to_string()))
    }

    fn set(&mut self, unit: &Unit, value: &str) -> Result<(), String> {
        self.0
            .borrow_mut()
            .insert(unit.to_string(), value.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn the_unit_of_a_process_is_the_last_service_or_scope_of_its_cgroup() {
        let steam = unit_of(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam@4e2.scope\n",
        )
        .unwrap();
        assert_eq!(steam.name, "app-steam@4e2.scope");
        assert_eq!(steam.user, Some(1000));
        assert_eq!(steam.to_string(), "app-steam@4e2.scope (user 1000)");
        let system = unit_of("0::/system.slice/gc-pin.service\n").unwrap();
        assert_eq!(
            (system.user, system.name.as_str()),
            (None, "gc-pin.service")
        );
        // a cgroup a service makes below its own: the service it is
        let below = unit_of("0::/system.slice/steam.service/game/child\n").unwrap();
        assert_eq!(below.name, "steam.service");
        assert_eq!(below.cgroup, "/system.slice/steam.service");
        // cgroup v1 lines and a hybrid set-up: only the unified line counts
        assert!(unit_of("12:cpu,cpuacct:/user.slice\n").is_err());
        for refused in [
            "0::/user.slice/user-1000.slice/session-2.scope",
            "0::/user.slice/user-1000.slice/user@1000.service/init.scope",
            "0::/user.slice/user-1000.slice/user@1000.service",
            "0::/init.scope",
            "0::/system.slice/gamecore.service",
            "0::/",
            "0::/user.slice",
        ] {
            assert!(unit_of(refused).is_err(), "{refused}");
        }
        assert!(unit_of("0::/user.slice/user-1000.slice/session-2.scope")
            .unwrap_err()
            .contains("holds the whole session"));
    }

    /// `/proc/<pid>/cgroup` of a process, and the cgroup with the processes it holds.
    fn place(dir: &TempDir, pid: u32, cgroup: &str, processes: usize) {
        let proc = dir.path().join("proc").join(pid.to_string());
        fs::create_dir_all(&proc).unwrap();
        fs::write(proc.join("cgroup"), format!("0::{cgroup}\n")).unwrap();
        let group = dir
            .path()
            .join("cgroup")
            .join(cgroup.trim_start_matches('/'));
        fs::create_dir_all(&group).unwrap();
        let pids: Vec<String> = (0..processes)
            .map(|n| (pid as usize + n).to_string())
            .collect();
        fs::write(group.join("cgroup.procs"), pids.join("\n") + "\n").unwrap();
    }

    fn weights(dir: &TempDir, memory: &Memory) -> Weights {
        Weights::with_systemd(
            dir.path().join("proc"),
            dir.path().join("cgroup"),
            Box::new(memory.clone()),
            Some(dir.path().join("weights.json")),
            false,
        )
    }

    fn game(key: &str, pid: u32, wish: Option<&str>) -> GameWeight {
        GameWeight {
            key: key.to_string(),
            label: key.to_string(),
            pids: vec![pid],
            wish: wish.map(str::to_string),
        }
    }

    const STEAM: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam@1.scope";
    const STEAM_UNIT: &str = "app-steam@1.scope (user 1000)";

    /// Units in memory whose systemd can stop answering.
    struct Moody(Memory, std::rc::Rc<std::cell::Cell<bool>>);

    impl Systemd for Moody {
        fn get(&mut self, unit: &Unit) -> Result<String, String> {
            Systemd::get(&mut self.0, unit)
        }

        fn set(&mut self, unit: &Unit, value: &str) -> Result<(), String> {
            if self.1.get() {
                return Err("Failed to connect to bus".to_string());
            }
            self.0.set(unit, value)
        }
    }

    #[test]
    fn a_weight_that_cannot_be_put_back_stays_remembered_and_goes_back_later() {
        let dir = TempDir::new("weight-later");
        place(&dir, 100, STEAM, 1);
        let memory = Memory::default();
        let silent = std::rc::Rc::new(std::cell::Cell::new(false));
        let make = || {
            Weights::with_systemd(
                dir.path().join("proc"),
                dir.path().join("cgroup"),
                Box::new(Moody(memory.clone(), silent.clone())),
                Some(dir.path().join("weights.json")),
                false,
            )
        };
        let mut first = make();
        first.apply(&[game("1234", 100, Some("1000"))]);
        silent.set(true);
        first.apply(&[]);
        first.restore_all();
        assert_eq!(memory.get(STEAM_UNIT), "1000");
        assert!(dir.path().join("weights.json").exists());
        // nor does the next daemon lose it
        let mut second = make();
        second.recover();
        assert!(dir.path().join("weights.json").exists());
        silent.set(false);
        second.restore_all();
        assert_eq!(memory.get(STEAM_UNIT), NOT_SET);
        assert!(!dir.path().join("weights.json").exists());
    }

    #[test]
    fn the_unit_gets_the_weight_while_the_game_runs_and_its_own_back_after() {
        let dir = TempDir::new("weight-one");
        place(&dir, 100, STEAM, 57);
        let memory = Memory::default();
        let mut weights = weights(&dir, &memory);
        weights.apply(&[game("1234", 100, Some("1000"))]);
        assert_eq!(memory.get(STEAM_UNIT), "1000");
        let status = weights.status("1234").unwrap();
        assert_eq!(status.set.as_deref(), Some("1000"));
        assert_eq!(status.restore, [NOT_SET]);
        assert_eq!(status.unit.as_deref(), Some(STEAM_UNIT));
        assert_eq!(status.processes, Some(57));
        assert!(dir.path().join("weights.json").exists());
        // another value for the running game
        weights.apply(&[game("1234", 100, Some("500"))]);
        assert_eq!(memory.get(STEAM_UNIT), "500");
        assert_eq!(weights.status("1234").unwrap().restore, [NOT_SET]);
        // the game ends: the unit's own value is back, nothing is left to put back
        weights.apply(&[]);
        assert_eq!(memory.get(STEAM_UNIT), NOT_SET);
        assert!(!dir.path().join("weights.json").exists());
        assert!(weights.status("1234").is_none());
    }

    #[test]
    fn of_two_games_in_one_unit_the_first_decides_and_someone_elses_value_stays() {
        let dir = TempDir::new("weight-two");
        place(&dir, 100, STEAM, 3);
        place(&dir, 200, STEAM, 3);
        let other = "/system.slice/gc-other.service";
        place(&dir, 300, other, 1);
        let memory = Memory::default();
        memory
            .0
            .borrow_mut()
            .insert(STEAM_UNIT.to_string(), "200".to_string());
        let mut weights = weights(&dir, &memory);
        let both = [
            game("first", 100, Some("1000")),
            game("second", 200, Some("50")),
            game("third", 300, Some("300")),
        ];
        weights.apply(&both);
        assert_eq!(memory.get(STEAM_UNIT), "1000");
        assert_eq!(memory.get("gc-other.service"), "300");
        let second = weights.status("second").unwrap();
        assert_eq!(second.set.as_deref(), Some("1000"));
        let skipped = second.skipped.unwrap();
        assert_eq!(skipped.value, "50");
        assert!(
            skipped.reason.contains("shared with first"),
            "{}",
            skipped.reason
        );
        // the first ends: the second has its way, and the value from before stays the one to return to
        weights.apply(&both[1..]);
        assert_eq!(memory.get(STEAM_UNIT), "50");
        assert_eq!(weights.status("second").unwrap().restore, ["200"]);
        // someone sets the weight by hand: on restore it stays
        memory
            .0
            .borrow_mut()
            .insert("gc-other.service".to_string(), "777".to_string());
        weights.restore_all();
        assert_eq!(memory.get(STEAM_UNIT), "200");
        assert_eq!(memory.get("gc-other.service"), "777");
    }

    #[test]
    fn a_process_ananicy_cpp_puts_into_a_cgroup_keeps_it_and_its_unit_its_weight() {
        let dir = TempDir::new("weight-ananicy");
        place(&dir, 100, "/system.slice/gc-pin.service", 1);
        fs::write(dir.path().join("proc/100/cmdline"), b"/games/hog\0").unwrap();
        let etc = dir.path().join("etc/ananicy.d");
        fs::create_dir_all(&etc).unwrap();
        fs::write(
            etc.join("x.rules"),
            "{\"name\": \"hog\", \"cgroup\": \"cpu80\"}\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("proc/9")).unwrap();
        fs::write(dir.path().join("proc/9/comm"), "ananicy-cpp\n").unwrap();
        let ananicy = crate::ananicy::find(&dir.path().join("proc"), &dir.path().join("etc"));
        let memory = Memory::default();
        let mut weights = weights(&dir, &memory);
        weights.set_ananicy(ananicy);
        weights.apply(&[game("hog", 100, Some("1000"))]);
        assert_eq!(memory.get("gc-pin.service"), NOT_SET);
        let skipped = weights.status("hog").unwrap().skipped.unwrap();
        assert!(
            skipped
                .reason
                .starts_with("ananicy-cpp sets this for hog (rule in "),
            "{}",
            skipped.reason
        );
        weights.set_ananicy(None);
        weights.apply(&[game("hog", 100, Some("1000"))]);
        assert_eq!(memory.get("gc-pin.service"), "1000");
    }

    #[test]
    fn what_a_killed_daemon_left_goes_back_and_a_refused_unit_is_a_remark() {
        let dir = TempDir::new("weight-recover");
        place(&dir, 100, "/system.slice/gc-pin.service", 1);
        place(&dir, 200, "/user.slice/user-1000.slice/session-2.scope", 40);
        let memory = Memory::default();
        let mut first = weights(&dir, &memory);
        first.apply(&[
            game("pin", 100, Some("1000")),
            game("tty", 200, Some("1000")),
        ]);
        assert_eq!(memory.get("gc-pin.service"), "1000");
        assert_eq!(memory.get("session-2.scope"), NOT_SET);
        let refused = first.status("tty").unwrap();
        assert_eq!(refused.set, None);
        assert!(refused.skipped.unwrap().reason.contains("login session"));
        drop(first);
        let mut next = weights(&dir, &memory);
        next.recover();
        assert_eq!(memory.get("gc-pin.service"), NOT_SET);
        assert!(!dir.path().join("weights.json").exists());
        // where the detection says it is not there, nothing is written
        next.leave_alone(&BTreeSet::from([CPU_WEIGHT.to_string()]));
        next.apply(&[game("pin", 100, Some("1000"))]);
        assert_eq!(memory.get("gc-pin.service"), NOT_SET);
        let wish = BTreeMap::from([(CPU_WEIGHT.to_string(), "1000".to_string())]);
        assert_eq!(
            next.not_written(&wish)[CPU_WEIGHT],
            "not available here, not written"
        );
    }
}

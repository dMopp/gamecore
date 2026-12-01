//! Settings of a game's own threads: CPU priority (`nice`), I/O priority (`io_priority`) and
//! the cores it may run on (`pin_cores`).
//!
//! Unlike the settings of `knobs.rs` these belong to processes, not to the machine: every game
//! has its own value, and there is nothing to share between games. What a game is made of is
//! its processes as the scan finds them, everything they start, and all their threads. A new
//! thread or process inherits what its parent has, and the scan after it appears looks at it
//! as well, so a game is covered within one scan interval of starting a thread.
//!
//! The rules are those of the other settings: the value a thread had before GameCore touched
//! it is remembered and put back once the game does not want the setting any more (a new
//! configuration, GameMode, the daemon stopping); a value someone else changed meanwhile is
//! left alone, and a thread GameCore has set once is not set again, so that a game choosing a
//! priority or cores for a thread of its own keeps its choice. What was changed goes to a
//! state file as well, by thread and start time, so that a daemon that died can put it back
//! on its next start. A thread that ends takes its values with it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::knobs::{Changed, Skipped};
use crate::log;

/// The CPU priority of the game's threads, as `nice` gives it (-20 … 19).
pub const NICE: &str = "nice";
/// The I/O priority of the game's threads, as `ionice` gives it.
pub const IO_PRIORITY: &str = "io_priority";
/// The cores the game's threads may run on.
pub const PIN_CORES: &str = "pin_cores";
/// The settings of this module, in the order they are applied and shown.
pub const NAMES: [&str; 3] = [NICE, IO_PRIORITY, PIN_CORES];

/// A set of CPUs, written as the kernel writes CPU lists: `0-7,16-23`.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CpuList(BTreeSet<u32>);

impl CpuList {
    /// The highest CPU number taken: what one `cpu_set_t` holds.
    pub const MAX_CPU: u32 = libc::CPU_SETSIZE as u32 - 1;

    pub fn cpus(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, cpu: u32) -> bool {
        self.0.contains(&cpu)
    }

    /// The CPUs of `self` that `other` lacks.
    pub fn without(&self, other: &CpuList) -> CpuList {
        CpuList(self.0.difference(&other.0).copied().collect())
    }

    pub fn union(lists: impl IntoIterator<Item = CpuList>) -> CpuList {
        CpuList(lists.into_iter().flat_map(|list| list.0).collect())
    }
}

impl FromIterator<u32> for CpuList {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> CpuList {
        CpuList(iter.into_iter().collect())
    }
}

impl fmt::Display for CpuList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        let mut cpus = self.0.iter().copied().peekable();
        while let Some(first) = cpus.next() {
            let mut last = first;
            while cpus.peek() == Some(&(last + 1)) {
                last += 1;
                cpus.next();
            }
            parts.push(if first == last {
                first.to_string()
            } else {
                format!("{first}-{last}")
            });
        }
        f.write_str(&parts.join(","))
    }
}

impl std::str::FromStr for CpuList {
    type Err = String;

    /// `0-7,16-23`, as the kernel writes it; spaces around the parts are taken.
    fn from_str(text: &str) -> Result<CpuList, String> {
        let number = |part: &str| -> Result<u32, String> {
            let cpu: u32 = part
                .trim()
                .parse()
                .map_err(|_| format!("\"{}\" is not a CPU number", part.trim()))?;
            if cpu > CpuList::MAX_CPU {
                return Err(format!(
                    "CPU {cpu} is beyond the highest CPU GameCore can pin to ({})",
                    CpuList::MAX_CPU
                ));
            }
            Ok(cpu)
        };
        let mut cpus = BTreeSet::new();
        for part in text.split(',') {
            match part.split_once('-') {
                Some((first, last)) => {
                    let (first, last) = (number(first)?, number(last)?);
                    if first > last {
                        return Err(format!("{first}-{last} is no range: {first} > {last}"));
                    }
                    cpus.extend(first..=last);
                }
                None => {
                    cpus.insert(number(part)?);
                }
            }
        }
        if cpus.is_empty() {
            return Err("the list of CPUs is empty".to_string());
        }
        Ok(CpuList(cpus))
    }
}

/// An I/O priority class, as `ionice` and the kernel (`include/uapi/linux/ioprio.h`) name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoClass {
    /// No priority of its own: the kernel derives one from the CPU priority.
    None,
    Realtime,
    BestEffort,
    Idle,
}

/// An I/O priority: a class and, for realtime and best-effort, a level from 0 (highest) to 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoPrio {
    pub class: IoClass,
    pub level: u8,
}

impl IoPrio {
    /// The level `ionice` takes when it is given a class without one.
    pub const DEFAULT_LEVEL: u8 = 4;
    /// `IOPRIO_CLASS_SHIFT`
    const SHIFT: u32 = 13;

    /// The number the system calls take and give.
    pub fn raw(self) -> i32 {
        let class = match self.class {
            IoClass::None => 0,
            IoClass::Realtime => 1,
            IoClass::BestEffort => 2,
            IoClass::Idle => 3,
        };
        (class << IoPrio::SHIFT) | i32::from(self.level)
    }

    /// From the number `ioprio_get` gives; the hint bits between class and level are passed over.
    pub fn from_raw(raw: i32) -> Option<IoPrio> {
        let class = match raw >> IoPrio::SHIFT {
            0 => IoClass::None,
            1 => IoClass::Realtime,
            2 => IoClass::BestEffort,
            3 => IoClass::Idle,
            _ => return None,
        };
        let level = match class {
            IoClass::None | IoClass::Idle => 0,
            _ => (raw & 7) as u8,
        };
        Some(IoPrio { class, level })
    }
}

impl fmt::Display for IoPrio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.class {
            IoClass::None => f.write_str("none"),
            IoClass::Realtime => write!(f, "realtime/{}", self.level),
            IoClass::BestEffort => write!(f, "best-effort/{}", self.level),
            IoClass::Idle => f.write_str("idle"),
        }
    }
}

impl std::str::FromStr for IoPrio {
    type Err = String;

    /// `realtime`, `best-effort` (each with `/LEVEL`, 0 … 7, else 4), `idle`, or `none`.
    fn from_str(text: &str) -> Result<IoPrio, String> {
        let (class, level) = match text.split_once('/') {
            Some((class, level)) => (class, Some(level)),
            None => (text, None),
        };
        let class = match class {
            "none" => IoClass::None,
            "realtime" => IoClass::Realtime,
            "best-effort" => IoClass::BestEffort,
            "idle" => IoClass::Idle,
            _ => {
                return Err(format!(
                    "{text:?} is no I/O priority: use \"best-effort/LEVEL\", \"realtime/LEVEL\" \
                     (LEVEL 0 is the highest, 7 the lowest) or \"idle\""
                ))
            }
        };
        let level = match (class, level) {
            (IoClass::None | IoClass::Idle, Some(_)) => {
                return Err(format!(
                    "{text:?}: \"{}\" has no levels",
                    text.split('/').next().unwrap_or_default()
                ))
            }
            (IoClass::None | IoClass::Idle, None) => 0,
            (_, None) => IoPrio::DEFAULT_LEVEL,
            (_, Some(level)) => match level.parse::<u8>() {
                Ok(level) if level <= 7 => level,
                _ => {
                    return Err(format!(
                        "{text:?}: the level is a number from 0 (highest) to 7 (lowest)"
                    ))
                }
            },
        };
        Ok(IoPrio { class, level })
    }
}

/// The CPU sets `pin_cores` names, as the hardware detection found them. A set the machine
/// does not have carries the reason instead.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreSets {
    /// The CPUs of the largest L3 caches, where not every L3 cache has the same size.
    pub cache: Result<CpuList, String>,
    /// The performance cores of a hybrid processor.
    pub performance: Result<CpuList, String>,
    /// The CPUs that are online; None where that cannot be read.
    pub online: Option<CpuList>,
}

impl Default for CoreSets {
    fn default() -> CoreSets {
        CoreSets {
            cache: Err("the cache layout is not known yet".to_string()),
            performance: Err("the core types are not known yet".to_string()),
            online: None,
        }
    }
}

impl CoreSets {
    /// The CPUs `value` of `pin_cores` stands for here (`cache`, `p-cores` or a list), or why
    /// it cannot be set here.
    pub fn resolve(&self, value: &str) -> Result<CpuList, String> {
        let cpus = match value {
            "cache" => self.cache.clone()?,
            "p-cores" => self.performance.clone()?,
            list => list.parse::<CpuList>()?,
        };
        if let Some(online) = &self.online {
            let missing = cpus.without(online);
            if !missing.is_empty() {
                return Err(format!(
                    "CPU {missing} is not online on this machine (online: {online})"
                ));
            }
        }
        Ok(cpus)
    }
}

/// Reads and writes the three settings of one thread.
pub trait Threads {
    /// The value of `setting` for thread `tid` in the form this module uses: `-5`,
    /// `best-effort/0`, `0-7,16-23`.
    fn read(&mut self, setting: &str, tid: u32) -> io::Result<String>;
    fn write(&mut self, setting: &str, tid: u32, value: &str) -> io::Result<()>;
}

fn invalid(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

/// The system calls: `getpriority`/`setpriority`, `ioprio_get`/`ioprio_set` and
/// `sched_getaffinity`/`sched_setaffinity`, each for one thread. Under the hardened unit they
/// need `CAP_SYS_NICE` and the system calls of `@resources` (docs/service.md, "What the service is
/// allowed to do").
pub struct System;

/// `IOPRIO_WHO_PROCESS`: the `who` of the ioprio calls is a thread.
const IOPRIO_WHO_PROCESS: libc::c_long = 1;

fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

impl Threads for System {
    fn read(&mut self, setting: &str, tid: u32) -> io::Result<String> {
        match setting {
            NICE => {
                // -1 is a priority as well as the error; errno tells them apart
                // SAFETY: __errno_location points at this thread's errno; getpriority has no
                // other preconditions.
                let nice = unsafe {
                    *libc::__errno_location() = 0;
                    libc::getpriority(libc::PRIO_PROCESS as _, tid as libc::id_t)
                };
                let error = io::Error::last_os_error();
                if nice == -1 && error.raw_os_error().unwrap_or(0) != 0 {
                    return Err(error);
                }
                Ok(nice.to_string())
            }
            IO_PRIORITY => {
                // SAFETY: ioprio_get takes two integers and returns one.
                let raw = checked(unsafe {
                    libc::syscall(
                        libc::SYS_ioprio_get,
                        IOPRIO_WHO_PROCESS,
                        libc::c_long::from(tid),
                    )
                })?;
                IoPrio::from_raw(raw as i32)
                    .map(|prio| prio.to_string())
                    .ok_or_else(|| invalid(format!("unknown I/O priority {raw}")))
            }
            PIN_CORES => {
                // SAFETY: an all-zero cpu_set_t is valid; the kernel fills at most its size.
                let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
                let result = unsafe {
                    libc::sched_getaffinity(
                        tid as libc::pid_t,
                        std::mem::size_of::<libc::cpu_set_t>(),
                        &mut set,
                    )
                };
                checked(libc::c_long::from(result))?;
                let cpus = (0..=CpuList::MAX_CPU)
                    // SAFETY: cpu is below CPU_SETSIZE
                    .filter(|cpu| unsafe { libc::CPU_ISSET(*cpu as usize, &set) })
                    .collect::<CpuList>();
                Ok(cpus.to_string())
            }
            other => Err(invalid(format!("no setting {other}"))),
        }
    }

    fn write(&mut self, setting: &str, tid: u32, value: &str) -> io::Result<()> {
        match setting {
            NICE => {
                let nice: libc::c_int = value
                    .parse()
                    .map_err(|_| invalid(format!("{value:?} is no nice value")))?;
                // SAFETY: setpriority takes integers only.
                let result =
                    unsafe { libc::setpriority(libc::PRIO_PROCESS as _, tid as libc::id_t, nice) };
                checked(libc::c_long::from(result)).map(|_| ())
            }
            IO_PRIORITY => {
                let prio: IoPrio = value.parse().map_err(invalid)?;
                // SAFETY: ioprio_set takes three integers.
                checked(unsafe {
                    libc::syscall(
                        libc::SYS_ioprio_set,
                        IOPRIO_WHO_PROCESS,
                        libc::c_long::from(tid),
                        libc::c_long::from(prio.raw()),
                    )
                })
                .map(|_| ())
            }
            PIN_CORES => {
                let cpus: CpuList = value.parse().map_err(invalid)?;
                // SAFETY: an all-zero cpu_set_t is valid, and every CPU of a CpuList is below
                // CPU_SETSIZE.
                let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
                for cpu in cpus.cpus() {
                    unsafe { libc::CPU_SET(cpu as usize, &mut set) };
                }
                let result = unsafe {
                    libc::sched_setaffinity(
                        tid as libc::pid_t,
                        std::mem::size_of::<libc::cpu_set_t>(),
                        &set,
                    )
                };
                checked(libc::c_long::from(result)).map(|_| ())
            }
            other => Err(invalid(format!("no setting {other}"))),
        }
    }
}

/// Threads held in memory, for tests: what was written is read back; a thread nothing was
/// written for has nice 0, no I/O priority and CPUs 0-31.
#[cfg(test)]
#[derive(Clone, Default)]
pub struct Memory(pub std::rc::Rc<std::cell::RefCell<BTreeMap<(String, u32), String>>>);

#[cfg(test)]
impl Memory {
    pub fn get(&self, setting: &str, tid: u32) -> String {
        self.0
            .borrow()
            .get(&(setting.to_string(), tid))
            .cloned()
            .unwrap_or_else(|| Memory::default_of(setting).to_string())
    }

    pub fn set(&self, setting: &str, tid: u32, value: &str) {
        self.0
            .borrow_mut()
            .insert((setting.to_string(), tid), value.to_string());
    }

    fn default_of(setting: &str) -> &'static str {
        match setting {
            NICE => "0",
            IO_PRIORITY => "none",
            _ => "0-31",
        }
    }
}

#[cfg(test)]
impl Threads for Memory {
    fn read(&mut self, setting: &str, tid: u32) -> io::Result<String> {
        Ok(self.get(setting, tid))
    }

    fn write(&mut self, setting: &str, tid: u32, value: &str) -> io::Result<()> {
        self.set(setting, tid, value);
        Ok(())
    }
}

/// Parent and start time of a process or thread, from its `stat` file. Field 2 is the program
/// name in parentheses and may hold anything, so the fields are counted from the last `)`.
fn read_stat(path: &Path) -> Option<(u32, u64)> {
    let stat = fs::read(path).ok()?;
    let stat = String::from_utf8_lossy(&stat);
    let fields: Vec<&str> = stat[stat.rfind(')')? + 1..]
        .split_ascii_whitespace()
        .collect();
    // fields[0] is field 3 (state), fields[1] field 4 (ppid), fields[19] field 22 (starttime)
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

/// The numeric entries of a directory.
fn numbers(dir: &Path) -> Vec<u32> {
    let mut found: Vec<u32> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    found.sort_unstable();
    found
}

/// One game as the daemon hands it over at every scan.
#[derive(Debug, Clone)]
pub struct GameWish {
    pub key: String,
    pub label: String,
    /// The processes the scan found for the game; what they started belongs to it too.
    pub pids: Vec<u32>,
    /// What the game's profile asks for, by setting: `-5`, `best-effort/0`, `cache`.
    pub wishes: BTreeMap<String, String>,
}

/// What a game's setting looks like, for the status.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameSetting {
    /// The value GameCore gives the game's threads (for `pin_cores` the CPUs); None while it
    /// gives none.
    #[serde(default)]
    pub set: Option<String>,
    /// The values the threads had before, each once; they go back to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore: Vec<String>,
    /// How many threads of the game GameCore has set (none for `cpu_weight`, which is set on
    /// the game's unit).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub threads: usize,
    /// A value the game wants that this machine does not offer, and why not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    /// `cpu_weight`: the systemd unit that got the weight, as `app-steam@1.scope` or, for a
    /// unit of a user's own systemd, `app-steam@1.scope (user 1000)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// `cpu_weight`: how many processes that unit holds, the game's among them - all of them
    /// share the weight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processes: Option<usize>,
    /// ananicy-cpp sets this for some processes of the game, which GameCore leaves to it: the
    /// sentence that says so. Where it sets it for all of them, `skipped` says so instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ananicy: Option<String>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// One thread GameCore has changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Thread {
    /// The process it belongs to.
    pid: u32,
    /// Its start time; with it a thread is told from a later one with the same number.
    start: u64,
    /// Per setting what it had and what GameCore gave it.
    changed: BTreeMap<String, Changed>,
}

/// What GameCore knows about the threads of one game.
#[derive(Debug, Default)]
struct Game {
    label: String,
    threads: BTreeMap<u32, Thread>,
    /// Per process and setting the value its first thread had before GameCore set it: where
    /// a new thread already has GameCore's value, it inherited it, and this is its own.
    found: BTreeMap<u32, BTreeMap<String, String>>,
    /// The same for the game as a whole: the first value found.
    first: BTreeMap<String, String>,
    /// The values given right now, by setting, as written (`pin_cores` as CPUs).
    set: BTreeMap<String, String>,
    skipped: BTreeMap<String, Skipped>,
    /// Per setting, what ananicy-cpp sets for some of the game's processes and GameCore
    /// therefore leaves to it there.
    ananicy: BTreeMap<String, String>,
    /// Threads and settings whose value could not be written: not tried again.
    failed: BTreeSet<(u32, String)>,
}

/// Saved in the state file: a thread with what GameCore changed.
#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    tid: u32,
    #[serde(flatten)]
    thread: Thread,
}

pub struct Tasks {
    proc_root: PathBuf,
    threads: Box<dyn Threads>,
    state_file: Option<PathBuf>,
    dry_run: bool,
    /// Settings that do nothing on this machine: never written.
    left_alone: BTreeSet<String>,
    cores: CoreSets,
    games: BTreeMap<String, Game>,
    /// Text of the state file as last written; empty while there is none.
    saved: String,
    /// Errors already said, as (setting, value, error).
    said: BTreeSet<(String, String, String)>,
    /// A running ananicy-cpp: what its rules set for a process is left to it.
    ananicy: Option<crate::ananicy::Ananicy>,
}

/// Per setting, how many threads were set and to what, during one pass; for the log.
type Counts = BTreeMap<String, (usize, String)>;

impl Tasks {
    pub fn new(proc_root: PathBuf, state_file: Option<PathBuf>, dry_run: bool) -> Tasks {
        Tasks::with_threads(proc_root, Box::new(System), state_file, dry_run)
    }

    pub fn with_threads(
        proc_root: PathBuf,
        threads: Box<dyn Threads>,
        state_file: Option<PathBuf>,
        dry_run: bool,
    ) -> Tasks {
        Tasks {
            proc_root,
            threads,
            state_file,
            dry_run,
            left_alone: BTreeSet::new(),
            cores: CoreSets::default(),
            games: BTreeMap::new(),
            saved: String::new(),
            said: BTreeSet::new(),
            ananicy: None,
        }
    }

    /// A running ananicy-cpp, or None. What its rules set for a process of a game, GameCore
    /// leaves to it from the next `apply` on; a value GameCore had set there goes back.
    pub fn set_ananicy(&mut self, ananicy: Option<crate::ananicy::Ananicy>) {
        self.ananicy = ananicy;
    }

    /// The settings that do nothing on this machine (`Hardware::without_effect`); names of
    /// other settings are passed over. One that is set at this moment goes back at the next
    /// `apply`.
    pub fn leave_alone(&mut self, settings: &BTreeSet<String>) {
        self.left_alone = settings
            .iter()
            .filter(|name| NAMES.contains(&name.as_str()))
            .cloned()
            .collect();
    }

    /// The CPU sets of this machine, for `pin_cores`.
    pub fn set_cores(&mut self, cores: CoreSets) {
        self.cores = cores;
    }

    /// Which of these wishes of a game (setting and value) are not written on this machine,
    /// and why, in the words of `Tuner::not_written`. Other settings are passed over.
    pub fn not_written(&self, wishes: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        wishes
            .iter()
            .filter(|(name, _)| NAMES.contains(&name.as_str()))
            .filter_map(|(name, value)| {
                if self.left_alone.contains(name) {
                    return Some((name.clone(), "no effect here, not written".to_string()));
                }
                let reason = self.offers(name, value).err()?;
                Some((name.clone(), format!("not set here: {reason}")))
            })
            .collect()
    }

    /// The value to write for a wish, or why it cannot be set here.
    pub fn offers(&self, name: &str, value: &str) -> Result<String, String> {
        if name == PIN_CORES {
            return self.cores.resolve(value).map(|cpus| cpus.to_string());
        }
        Ok(value.to_string())
    }

    /// How the settings of game `key` stand, by setting.
    pub fn status(&self, key: &str) -> BTreeMap<String, GameSetting> {
        let Some(game) = self.games.get(key) else {
            return BTreeMap::new();
        };
        let mut status = BTreeMap::new();
        for name in NAMES {
            let mut restore = BTreeSet::new();
            let mut threads = 0;
            for thread in game.threads.values() {
                if let Some(changed) = thread.changed.get(name) {
                    threads += 1;
                    restore.insert(changed.saved.clone());
                }
            }
            let setting = GameSetting {
                set: game.set.get(name).cloned(),
                restore: restore.into_iter().collect(),
                threads,
                skipped: game.skipped.get(name).cloned(),
                unit: None,
                processes: None,
                ananicy: game.ananicy.get(name).cloned(),
            };
            if setting != GameSetting::default() {
                status.insert(name.to_string(), setting);
            }
        }
        status
    }

    /// Put back what a previous run left behind when it died without cleaning up: every thread
    /// of the state file that still runs and still has GameCore's value.
    pub fn recover(&mut self) {
        let Some(path) = self.state_file.clone() else {
            return;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        let saved: Vec<Saved> = serde_json::from_str(&text).unwrap_or_default();
        let mut counts = Counts::new();
        for Saved { tid, thread } in saved {
            if !self.alive(tid, &thread) {
                continue;
            }
            for (name, changed) in &thread.changed {
                if self.put_back(tid, name, changed) {
                    let count = counts.entry(name.clone()).or_default();
                    count.0 += 1;
                    count.1.clone_from(&changed.saved);
                }
            }
        }
        for (name, (count, value)) in counts {
            log::warn(format!(
                "{name}: {count} thread(s) back to '{value}' (left over from a previous run)"
            ));
        }
        self.saved = text;
        self.persist();
    }

    /// Bring the threads of the running games to what their profiles ask for. A game missing
    /// from `games` is put back and forgotten; so is a setting a game no longer asks for.
    pub fn apply(&mut self, games: &[GameWish]) {
        let any_wish = games.iter().any(|game| !game.wishes.is_empty());
        if !any_wish && self.games.is_empty() {
            return;
        }
        let gone: Vec<String> = self
            .games
            .keys()
            .filter(|key| !games.iter().any(|game| game.key == **key))
            .cloned()
            .collect();
        for key in gone {
            self.release(&key);
        }
        // parent and start time of every process, to find what the games started
        let procs: BTreeMap<u32, (u32, u64)> = if any_wish {
            numbers(&self.proc_root)
                .into_iter()
                .filter_map(|pid| {
                    Some((
                        pid,
                        read_stat(&self.proc_root.join(pid.to_string()).join("stat"))?,
                    ))
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (pid, (ppid, _)) in &procs {
            children.entry(*ppid).or_default().push(*pid);
        }
        // a thread belongs to the first game that finds it
        let mut claimed = BTreeSet::new();
        for wish in games {
            self.apply_game(wish, &procs, &children, &mut claimed);
        }
        self.persist();
    }

    fn apply_game(
        &mut self,
        wish: &GameWish,
        procs: &BTreeMap<u32, (u32, u64)>,
        children: &BTreeMap<u32, Vec<u32>>,
        claimed: &mut BTreeSet<u32>,
    ) {
        // what is to be written, and what this machine does not offer
        let mut wanted = BTreeMap::new();
        let mut skipped = BTreeMap::new();
        for (name, value) in &wish.wishes {
            if self.left_alone.contains(name) || !NAMES.contains(&name.as_str()) {
                continue;
            }
            match self.offers(name, value) {
                Ok(set) => {
                    wanted.insert(name.clone(), set);
                }
                Err(reason) => {
                    skipped.insert(
                        name.clone(),
                        Skipped {
                            value: value.clone(),
                            reason,
                        },
                    );
                }
            }
        }
        let game = self.games.entry(wish.key.clone()).or_default();
        game.label.clone_from(&wish.label);
        // what was passed over at the last pass: said once, not on every scan
        let before = std::mem::take(&mut game.skipped);
        for (name, skip) in &skipped {
            if before.get(name) != Some(skip) {
                log::info(format!(
                    "{name}: '{}' for {} is not set: {}",
                    skip.value, wish.label, skip.reason
                ));
            }
        }
        game.skipped = skipped;
        // the game's processes, everything they started, and the threads of all of them
        let mut tree = Vec::new();
        let mut todo: Vec<u32> = wish.pids.clone();
        let mut seen = BTreeSet::new();
        while let Some(pid) = todo.pop() {
            if !seen.insert(pid) {
                continue;
            }
            tree.push(pid);
            todo.extend(children.get(&pid).into_iter().flatten());
        }
        tree.sort_unstable();
        let mut present = BTreeSet::new();
        let mut written = Counts::new();
        let mut back = Counts::new();
        // per setting the processes ananicy-cpp has a rule for, with the first reason, and how
        // many processes there are with threads to set
        let mut held: BTreeMap<String, (BTreeSet<u32>, BTreeSet<String>, String)> = BTreeMap::new();
        let mut processes = 0;
        if !wanted.is_empty() {
            for pid in tree {
                let theirs = self
                    .ananicy
                    .as_ref()
                    .and_then(|ananicy| {
                        let name = crate::ananicy::process_name(&self.proc_root, pid)?;
                        Some((name.clone(), ananicy.held(&name)))
                    })
                    .unwrap_or_default();
                let mut own = wanted.clone();
                for (setting, reason) in &theirs.1 {
                    if own.remove(setting).is_some() {
                        let entry = held
                            .entry(setting.clone())
                            .or_insert_with(|| (BTreeSet::new(), BTreeSet::new(), reason.clone()));
                        entry.0.insert(pid);
                        entry.1.insert(theirs.0.clone());
                    }
                }
                let task = self.proc_root.join(pid.to_string()).join("task");
                let mut tids = numbers(&task);
                if tids.is_empty() && self.proc_root.join(pid.to_string()).is_dir() {
                    // no task directory (a hand-made /proc): the process is its one thread;
                    // a process that is gone has none
                    tids.push(pid);
                }
                if !tids.is_empty() {
                    processes += 1;
                }
                for tid in tids {
                    if !claimed.insert(tid) {
                        continue;
                    }
                    present.insert(tid);
                    let start = read_stat(&task.join(tid.to_string()).join("stat"))
                        .map_or(0, |(_, start)| start);
                    self.thread(
                        &wish.key,
                        pid,
                        tid,
                        start,
                        &own,
                        procs,
                        &mut written,
                        &mut back,
                    );
                }
            }
        }
        // what ananicy-cpp sets for every process of the game is no wish of GameCore's here;
        // for some of them, it is said beside the value
        let mut left = BTreeMap::new();
        for (setting, (pids, names, reason)) in held {
            let all = pids.len() >= processes;
            let text = if names.len() == 1 {
                reason
            } else {
                let mut shown: Vec<String> = names.into_iter().skip(1).collect();
                shown.truncate(4);
                format!("{} (and other processes: {})", reason, shown.join(", "))
            };
            if all {
                if let Some(value) = wish.wishes.get(&setting) {
                    let skip = Skipped {
                        value: value.clone(),
                        reason: format!("{text}; GameCore leaves it alone"),
                    };
                    let game = self.games.get_mut(&wish.key).expect("made above");
                    if before.get(&setting) != Some(&skip) {
                        log::info(format!(
                            "{setting}: '{}' for {} is not set: {}",
                            skip.value, wish.label, skip.reason
                        ));
                    }
                    game.skipped.insert(setting.clone(), skip);
                    wanted.remove(&setting);
                }
            } else {
                left.insert(
                    setting,
                    format!("{text}; GameCore leaves those processes alone"),
                );
            }
        }
        // threads of the game not found: gone, or a process that left the tree; one that
        // still runs keeps what it has until it is put back
        let missing: Vec<(u32, Thread)> = self.games[&wish.key]
            .threads
            .iter()
            .filter(|(tid, _)| !present.contains(*tid))
            .map(|(tid, thread)| (*tid, thread.clone()))
            .collect();
        for (tid, mut thread) in missing {
            let alive = self.alive(tid, &thread);
            let done: Vec<String> = thread
                .changed
                .keys()
                .filter(|name| !alive || !wanted.contains_key(*name))
                .cloned()
                .collect();
            for name in done {
                let Some(changed) = thread.changed.remove(&name) else {
                    continue;
                };
                if alive && self.put_back(tid, &name, &changed) {
                    let count = back.entry(name).or_default();
                    count.0 += 1;
                    count.1 = changed.saved;
                }
            }
            let game = self.games.get_mut(&wish.key).expect("made above");
            if thread.changed.is_empty() {
                game.threads.remove(&tid);
            } else {
                game.threads.insert(tid, thread);
            }
        }
        let game = self.games.get_mut(&wish.key).expect("made above");
        for (setting, text) in &left {
            if game.ananicy.get(setting) != Some(text) {
                log::info(format!("{setting}: for {}: {text}", wish.label));
            }
        }
        game.ananicy = left;
        game.set = wanted;
        game.failed.retain(|(tid, _)| present.contains(tid));
        let label = game.label.clone();
        self.say(&label, written, back);
    }

    /// Bring one thread to `wanted`; a setting it has from GameCore that is not wanted any
    /// more goes back.
    #[allow(clippy::too_many_arguments)]
    fn thread(
        &mut self,
        key: &str,
        pid: u32,
        tid: u32,
        start: u64,
        wanted: &BTreeMap<String, String>,
        procs: &BTreeMap<u32, (u32, u64)>,
        written: &mut Counts,
        back: &mut Counts,
    ) {
        let game = self.games.get_mut(key).expect("made by apply_game");
        let mut thread = match game.threads.remove(&tid) {
            // the same number, but another thread: the old one ended
            Some(known) if known.start == start && known.pid == pid => known,
            _ => Thread {
                pid,
                start,
                changed: BTreeMap::new(),
            },
        };
        let unwanted: Vec<String> = thread
            .changed
            .keys()
            .filter(|name| !wanted.contains_key(*name))
            .cloned()
            .collect();
        for name in unwanted {
            if let Some(changed) = thread.changed.remove(&name) {
                if self.put_back(tid, &name, &changed) {
                    let count = back.entry(name.clone()).or_default();
                    count.0 += 1;
                    count.1 = changed.saved;
                }
            }
        }
        for (name, value) in wanted {
            let known = thread.changed.get(name).cloned();
            // set once: a value the game chose itself since stays
            if known.as_ref().is_some_and(|known| known.set == *value) {
                continue;
            }
            let game = &self.games[key];
            if game.failed.contains(&(tid, name.clone())) {
                continue;
            }
            let Ok(current) = self.threads.read(name, tid) else {
                // the thread ended a moment ago, or the machine lacks the call
                continue;
            };
            if let Some(mut known) = known {
                // the game asks for another value now; one someone else set stays
                if current == known.set && current != *value {
                    if !self.write(tid, name, value) {
                        self.games
                            .get_mut(key)
                            .expect("made by apply_game")
                            .failed
                            .insert((tid, name.clone()));
                        continue;
                    }
                    let count = written.entry(name.clone()).or_default();
                    count.0 += 1;
                    count.1.clone_from(value);
                }
                known.set.clone_from(value);
                thread.changed.insert(name.clone(), known);
                continue;
            }
            // GameCore's value already: inherited from a thread or process it set
            let saved = if current == *value {
                let mut parent = Some(pid);
                let mut original = None;
                let mut steps = 0;
                while let (Some(at), None) = (parent, &original) {
                    original = game
                        .found
                        .get(&at)
                        .and_then(|found| found.get(name))
                        .cloned();
                    parent = procs
                        .get(&at)
                        .map(|(ppid, _)| *ppid)
                        .filter(|ppid| *ppid > 1);
                    steps += 1;
                    if steps > 64 {
                        break;
                    }
                }
                original
                    .or_else(|| game.first.get(name).cloned())
                    .unwrap_or_else(|| current.clone())
            } else {
                current.clone()
            };
            if current != *value && !self.write(tid, name, value) {
                self.games
                    .get_mut(key)
                    .expect("made by apply_game")
                    .failed
                    .insert((tid, name.clone()));
                continue;
            }
            let game = self.games.get_mut(key).expect("made by apply_game");
            game.found
                .entry(pid)
                .or_default()
                .entry(name.clone())
                .or_insert_with(|| saved.clone());
            game.first
                .entry(name.clone())
                .or_insert_with(|| saved.clone());
            if current != *value {
                let count = written.entry(name.clone()).or_default();
                count.0 += 1;
                count.1.clone_from(value);
            }
            thread.changed.insert(
                name.clone(),
                Changed {
                    saved,
                    set: value.clone(),
                },
            );
        }
        let game = self.games.get_mut(key).expect("made by apply_game");
        if !thread.changed.is_empty() {
            game.threads.insert(tid, thread);
        }
    }

    /// The thread `tid` is the one GameCore changed (same start time) and still runs.
    fn alive(&self, tid: u32, thread: &Thread) -> bool {
        let path = self.proc_root.join(tid.to_string()).join("stat");
        match read_stat(&path) {
            Some((_, start)) => start == thread.start,
            // a hand-made /proc without stat files: the directory has to be there
            None => self.proc_root.join(tid.to_string()).is_dir() && thread.start == 0,
        }
    }

    /// A game the daemon no longer looks after, or GameMode came: put back what is left.
    fn release(&mut self, key: &str) {
        let Some(game) = self.games.remove(key) else {
            return;
        };
        let mut back = Counts::new();
        for (tid, thread) in &game.threads {
            if !self.alive(*tid, thread) {
                continue;
            }
            for (name, changed) in &thread.changed {
                if self.put_back(*tid, name, changed) {
                    let count = back.entry(name.clone()).or_default();
                    count.0 += 1;
                    count.1.clone_from(&changed.saved);
                }
            }
        }
        self.say(&game.label, Counts::new(), back);
    }

    /// Put every thread back, as when the daemon stops or GameMode is in use.
    pub fn restore_all(&mut self) {
        let keys: Vec<String> = self.games.keys().cloned().collect();
        for key in keys {
            self.release(&key);
        }
        self.persist();
    }

    /// Write the value a thread had back, if it still has GameCore's. Says whether it wrote.
    fn put_back(&mut self, tid: u32, name: &str, changed: &Changed) -> bool {
        if changed.saved == changed.set {
            return false;
        }
        if self.dry_run {
            return true;
        }
        match self.threads.read(name, tid) {
            Ok(current) if current == changed.set => self.write(tid, name, &changed.saved),
            // changed by someone else meanwhile, or gone: their choice wins
            _ => false,
        }
    }

    fn write(&mut self, tid: u32, name: &str, value: &str) -> bool {
        if self.dry_run {
            return true;
        }
        match self.threads.write(name, tid, value) {
            Ok(()) => true,
            Err(error) => {
                // a thread that ended a moment ago is no news
                if error.raw_os_error() == Some(libc::ESRCH) {
                    return false;
                }
                let key = (name.to_string(), value.to_string(), error.to_string());
                if self.said.insert(key) {
                    log::warn(format!(
                        "{name}: cannot set '{value}' for thread {tid}: {error}"
                    ));
                }
                false
            }
        }
    }

    /// One line per setting for what this pass did to a game's threads.
    fn say(&self, label: &str, written: Counts, back: Counts) {
        let dry = if self.dry_run { "[dry run] " } else { "" };
        for (name, (count, value)) in written {
            log::info(format!(
                "{dry}{name}: '{value}' for {count} thread(s) of {label}"
            ));
        }
        for (name, (count, value)) in back {
            log::info(format!(
                "{dry}{name}: {count} thread(s) of {label} back to '{value}' (restored)"
            ));
        }
    }

    /// Keep what can be put back in the state file; nothing to put back, no file.
    fn persist(&mut self) {
        let Some(path) = &self.state_file else {
            return;
        };
        if self.dry_run {
            return;
        }
        let saved: Vec<Saved> = self
            .games
            .values()
            .flat_map(|game| game.threads.iter())
            .filter_map(|(tid, thread)| {
                let changed: BTreeMap<String, Changed> = thread
                    .changed
                    .iter()
                    .filter(|(_, changed)| changed.saved != changed.set)
                    .map(|(name, changed)| (name.clone(), changed.clone()))
                    .collect();
                if changed.is_empty() {
                    return None;
                }
                Some(Saved {
                    tid: *tid,
                    thread: Thread {
                        pid: thread.pid,
                        start: thread.start,
                        changed,
                    },
                })
            })
            .collect();
        let text = if saved.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&saved).unwrap_or_default()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn cpu_lists_are_read_and_written_as_the_kernel_writes_them() {
        let list: CpuList = "0-7,16-23".parse().unwrap();
        assert_eq!(list.len(), 16);
        assert_eq!(list.to_string(), "0-7,16-23");
        assert_eq!(
            "3, 1,2 ,5-5".parse::<CpuList>().unwrap().to_string(),
            "1-3,5"
        );
        for wrong in ["", "a", "7-3", "1-", "5000", "-1"] {
            assert!(wrong.parse::<CpuList>().is_err(), "{wrong:?}");
        }
        let all: CpuList = "0-31".parse().unwrap();
        assert_eq!(all.without(&list).to_string(), "8-15,24-31");
    }

    #[test]
    fn io_priorities_are_read_and_written_as_ionice_names_them() {
        let of = |text: &str| text.parse::<IoPrio>().map(|prio| prio.to_string());
        assert_eq!(of("best-effort/0").unwrap(), "best-effort/0");
        assert_eq!(of("best-effort").unwrap(), "best-effort/4");
        assert_eq!(of("realtime").unwrap(), "realtime/4");
        assert_eq!(of("idle").unwrap(), "idle");
        assert_eq!(of("none").unwrap(), "none");
        for wrong in ["idle/3", "realtime/8", "best-effort/x", "high", ""] {
            assert!(of(wrong).is_err(), "{wrong:?}");
        }
        // the numbers of include/uapi/linux/ioprio.h
        let prio: IoPrio = "best-effort/0".parse().unwrap();
        assert_eq!(prio.raw(), 2 << 13);
        assert_eq!(
            IoPrio::from_raw((1 << 13) | 3).unwrap().to_string(),
            "realtime/3"
        );
        assert_eq!(IoPrio::from_raw(0).unwrap().to_string(), "none");
        // hint bits between class and level are passed over
        assert_eq!(
            IoPrio::from_raw((2 << 13) | (1 << 3) | 6)
                .unwrap()
                .to_string(),
            "best-effort/6"
        );
    }

    #[test]
    fn named_cores_stand_for_what_the_machine_has() {
        let cores = CoreSets {
            cache: Ok("0-7,16-23".parse().unwrap()),
            performance: Err("this processor has no performance and efficiency cores".to_string()),
            online: Some("0-31".parse().unwrap()),
        };
        assert_eq!(cores.resolve("cache").unwrap().to_string(), "0-7,16-23");
        assert_eq!(cores.resolve("2-3").unwrap().to_string(), "2-3");
        assert!(cores
            .resolve("p-cores")
            .unwrap_err()
            .contains("no performance"));
        assert_eq!(
            cores.resolve("30-33").unwrap_err(),
            "CPU 32-33 is not online on this machine (online: 0-31)"
        );
    }

    /// `/proc/<pid>` with a stat file (parent, start time) and a task directory holding the
    /// threads; each thread also as `/proc/<tid>`, as the kernel shows it.
    fn process(root: &Path, pid: u32, ppid: u32, threads: &[(u32, u64)]) {
        let stat =
            |id: u32, start: u64| format!("{id} (game) S {ppid} {}{start} 0 0\n", "0 ".repeat(17));
        let dir = root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        let start = threads.first().map_or(1, |(_, start)| *start);
        fs::write(dir.join("stat"), stat(pid, start)).unwrap();
        for (tid, start) in threads {
            let task = dir.join("task").join(tid.to_string());
            fs::create_dir_all(&task).unwrap();
            fs::write(task.join("stat"), stat(*tid, *start)).unwrap();
            let own = root.join(tid.to_string());
            fs::create_dir_all(&own).unwrap();
            fs::write(own.join("stat"), stat(*tid, *start)).unwrap();
        }
    }

    fn end(root: &Path, ids: &[u32]) {
        for id in ids {
            let _ = fs::remove_dir_all(root.join(id.to_string()));
        }
    }

    fn wish(key: &str, pids: &[u32], wishes: &[(&str, &str)]) -> GameWish {
        GameWish {
            key: key.to_string(),
            label: key.to_string(),
            pids: pids.to_vec(),
            wishes: wishes
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
        }
    }

    fn tasks(dir: &TempDir, memory: &Memory, state: bool) -> Tasks {
        let mut tasks = Tasks::with_threads(
            dir.path().join("proc"),
            Box::new(memory.clone()),
            state.then(|| dir.path().join("threads.json")),
            false,
        );
        tasks.set_cores(CoreSets {
            cache: Ok("0-7,16-23".parse().unwrap()),
            performance: Err("this processor has no performance and efficiency cores".to_string()),
            online: Some("0-31".parse().unwrap()),
        });
        tasks
    }

    const ALL: [(&str, &str); 3] = [
        (NICE, "-5"),
        (IO_PRIORITY, "best-effort/0"),
        (PIN_CORES, "cache"),
    ];

    #[test]
    fn every_thread_of_the_game_and_what_it_started_is_set_and_put_back() {
        let dir = TempDir::new("tasks-tree");
        let proc = dir.path().join("proc");
        // the game (100, two threads), a child it started (200), and something else (300)
        process(&proc, 100, 1, &[(100, 50), (101, 51)]);
        process(&proc, 200, 100, &[(200, 60)]);
        process(&proc, 300, 1, &[(300, 70)]);
        let memory = Memory::default();
        // a thread with a priority of its own before the game asks for anything
        memory.set(NICE, 101, "2");
        let mut tasks = tasks(&dir, &memory, true);
        tasks.apply(&[wish("game", &[100], &ALL)]);
        for tid in [100, 101, 200] {
            assert_eq!(memory.get(NICE, tid), "-5");
            assert_eq!(memory.get(IO_PRIORITY, tid), "best-effort/0");
            assert_eq!(memory.get(PIN_CORES, tid), "0-7,16-23");
        }
        assert_eq!(memory.get(NICE, 300), "0");
        let status = tasks.status("game");
        assert_eq!(status[NICE].set.as_deref(), Some("-5"));
        assert_eq!(status[NICE].restore, ["0", "2"]);
        assert_eq!(status[NICE].threads, 3);
        assert_eq!(status[PIN_CORES].set.as_deref(), Some("0-7,16-23"));
        assert_eq!(status[PIN_CORES].restore, ["0-31"]);
        assert!(dir.path().join("threads.json").exists());

        // the game asks for nice alone now: the rest goes back
        tasks.apply(&[wish("game", &[100], &[(NICE, "-5")])]);
        assert_eq!(memory.get(IO_PRIORITY, 100), "none");
        assert_eq!(memory.get(PIN_CORES, 200), "0-31");
        assert_eq!(memory.get(NICE, 100), "-5");
        // and for another nice value
        tasks.apply(&[wish("game", &[100], &[(NICE, "-10")])]);
        assert_eq!(memory.get(NICE, 101), "-10");
        // the daemon stops looking after it: every thread gets its own value back
        tasks.apply(&[]);
        assert_eq!(memory.get(NICE, 100), "0");
        assert_eq!(memory.get(NICE, 101), "2");
        assert_eq!(memory.get(NICE, 200), "0");
        assert!(tasks.status("game").is_empty());
        assert!(!dir.path().join("threads.json").exists());
    }

    #[test]
    fn a_thread_that_comes_later_is_set_with_the_next_scan_and_put_back_to_what_its_process_had() {
        let dir = TempDir::new("tasks-later");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50)]);
        let memory = Memory::default();
        let mut tasks = tasks(&dir, &memory, false);
        let game = [wish("game", &[100], &[(NICE, "-5"), (PIN_CORES, "4-5")])];
        tasks.apply(&game);
        // a new thread and a new process inherit what their parent has now
        process(&proc, 100, 1, &[(100, 50), (102, 52)]);
        process(&proc, 400, 100, &[(400, 80)]);
        for tid in [102, 400] {
            memory.set(NICE, tid, "-5");
            memory.set(PIN_CORES, tid, "4-5");
        }
        // one more thread that someone started with a value of its own
        process(&proc, 100, 1, &[(100, 50), (102, 52), (103, 53)]);
        memory.set(NICE, 103, "7");
        tasks.apply(&game);
        assert_eq!(memory.get(NICE, 103), "-5");
        assert_eq!(tasks.status("game")[NICE].threads, 4);
        tasks.restore_all();
        // inherited values go back to what the process had before GameCore set it
        assert_eq!(memory.get(NICE, 102), "0");
        assert_eq!(memory.get(PIN_CORES, 102), "0-31");
        assert_eq!(memory.get(NICE, 400), "0");
        assert_eq!(memory.get(PIN_CORES, 400), "0-31");
        assert_eq!(memory.get(NICE, 103), "7");
    }

    #[test]
    fn a_value_the_game_chooses_for_a_thread_itself_is_kept_and_not_put_back() {
        let dir = TempDir::new("tasks-own");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50), (101, 51)]);
        let memory = Memory::default();
        let mut tasks = tasks(&dir, &memory, false);
        let game = [wish("game", &[100], &[(PIN_CORES, "cache")])];
        tasks.apply(&game);
        // the game pins one of its threads to a single core
        memory.set(PIN_CORES, 101, "3");
        tasks.apply(&game);
        assert_eq!(memory.get(PIN_CORES, 101), "3");
        tasks.restore_all();
        assert_eq!(memory.get(PIN_CORES, 101), "3");
        assert_eq!(memory.get(PIN_CORES, 100), "0-31");
    }

    #[test]
    fn what_a_killed_daemon_left_goes_back_but_not_on_a_thread_that_only_has_the_number() {
        let dir = TempDir::new("tasks-recover");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50), (101, 51)]);
        let memory = Memory::default();
        let mut first = tasks(&dir, &memory, true);
        first.apply(&[wish("game", &[100], &[(NICE, "-5")])]);
        // killed: no restore. Thread 101 ends, and another thread gets its number
        drop(first);
        process(&proc, 100, 1, &[(100, 50), (101, 99)]);
        let mut next = tasks(&dir, &memory, true);
        next.recover();
        assert_eq!(memory.get(NICE, 100), "0");
        assert_eq!(memory.get(NICE, 101), "-5");
        assert!(!dir.path().join("threads.json").exists());
    }

    #[test]
    fn a_game_that_ended_leaves_nothing_to_put_back() {
        let dir = TempDir::new("tasks-ended");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50)]);
        let memory = Memory::default();
        let mut tasks = tasks(&dir, &memory, true);
        tasks.apply(&[wish("game", &[100], &[(NICE, "-5")])]);
        end(&proc, &[100]);
        // a new process got the number meanwhile
        process(&proc, 100, 1, &[(100, 90)]);
        tasks.apply(&[]);
        assert_eq!(
            memory.get(NICE, 100),
            "-5",
            "not GameCore's thread any more"
        );
        assert!(!dir.path().join("threads.json").exists());
    }

    #[test]
    fn a_game_whose_processes_are_gone_while_it_still_counts_leaves_nothing_to_do() {
        let dir = TempDir::new("tasks-gone");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50), (101, 51)]);
        let memory = Memory::default();
        let mut tasks = tasks(&dir, &memory, true);
        let game = [wish("game", &[100], &[(NICE, "-5"), (PIN_CORES, "0-3")])];
        tasks.apply(&game);
        assert!(dir.path().join("threads.json").exists());
        // the process ends; the daemon still counts the game for its grace time
        end(&proc, &[100, 101]);
        let writes = memory.0.borrow().len();
        tasks.apply(&game);
        assert_eq!(
            memory.0.borrow().len(),
            writes,
            "nothing written for threads that are gone"
        );
        let status = tasks.status("game");
        assert_eq!(status[NICE].threads, 0);
        assert_eq!(status[NICE].skipped, None);
        assert!(!dir.path().join("threads.json").exists());
        // the game is over: nothing to put back
        tasks.apply(&[]);
        assert_eq!(memory.0.borrow().len(), writes);
        assert!(tasks.status("game").is_empty());
    }

    /// An ananicy-cpp below `dir` whose rules name the game (nice, I/O) and a helper
    /// (`sched` only), in the form of CachyOS's rules.
    fn ananicy(dir: &TempDir) -> crate::ananicy::Ananicy {
        let etc = dir.path().join("etc/ananicy.d");
        fs::create_dir_all(&etc).unwrap();
        fs::write(
            etc.join("games.rules"),
            "{\"name\": \"Wow.exe\", \"nice\": -3, \"ioclass\": \"best-effort\"}\n\
             {\"name\": \"wineserver\", \"sched\": \"rr\"}\n",
        )
        .unwrap();
        let proc = dir.path().join("proc/9");
        fs::create_dir_all(&proc).unwrap();
        fs::write(proc.join("comm"), "ananicy-cpp\n").unwrap();
        crate::ananicy::find(&dir.path().join("proc"), &dir.path().join("etc")).unwrap()
    }

    #[test]
    fn what_ananicy_cpp_sets_for_a_process_of_the_game_is_left_to_it() {
        let dir = TempDir::new("tasks-ananicy");
        let proc = dir.path().join("proc");
        // the game, and the wineserver it started; both have rules, the third has none
        process(&proc, 100, 1, &[(100, 50), (101, 51)]);
        fs::write(proc.join("100/cmdline"), b"/games/Wow.exe\0").unwrap();
        process(&proc, 200, 100, &[(200, 60)]);
        fs::write(proc.join("200/cmdline"), b"/usr/bin/wineserver\0").unwrap();
        let memory = Memory::default();
        memory.set(NICE, 100, "-3");
        let mut tasks = tasks(&dir, &memory, false);
        tasks.set_ananicy(Some(ananicy(&dir)));
        let wishes = [
            (NICE, "-5"),
            (IO_PRIORITY, "best-effort/0"),
            (PIN_CORES, "0-3"),
        ];
        tasks.apply(&[wish("game", &[100], &wishes)]);
        // every process has a rule with nice: not GameCore's, and said why - and the next
        // pass keeps it so
        tasks.apply(&[wish("game", &[100], &wishes)]);
        assert_eq!(memory.get(NICE, 100), "-3");
        assert_eq!(memory.get(NICE, 200), "0");
        let status = tasks.status("game");
        let skipped = status[NICE].skipped.as_ref().unwrap();
        assert!(
            skipped
                .reason
                .starts_with("ananicy-cpp sets this for Wow.exe (rule in ")
                && skipped.reason.contains("and other processes: wineserver"),
            "{}",
            skipped.reason
        );
        assert_eq!(status[NICE].set, None);
        // only the game has a rule with ioclass: the wineserver gets GameCore's, and it is said
        assert_eq!(memory.get(IO_PRIORITY, 100), "none");
        assert_eq!(memory.get(IO_PRIORITY, 200), "best-effort/0");
        assert!(status[IO_PRIORITY]
            .ananicy
            .as_ref()
            .unwrap()
            .ends_with("GameCore leaves those processes alone"));
        assert_eq!(status[IO_PRIORITY].skipped, None);
        // no rule sets the cores: GameCore pins as before
        assert_eq!(memory.get(PIN_CORES, 101), "0-3");
        // ananicy-cpp stops: GameCore sets everything again
        tasks.set_ananicy(None);
        tasks.apply(&[wish("game", &[100], &wishes)]);
        assert_eq!(memory.get(NICE, 100), "-5");
        assert_eq!(memory.get(IO_PRIORITY, 100), "best-effort/0");
        assert!(tasks.status("game")[NICE].skipped.is_none());
        // and it comes back: what GameCore had set for those processes goes back
        tasks.set_ananicy(Some(ananicy(&dir)));
        tasks.apply(&[wish("game", &[100], &wishes)]);
        assert_eq!(memory.get(NICE, 100), "-3");
        assert_eq!(memory.get(NICE, 200), "0");
    }

    #[test]
    fn of_two_games_each_has_its_own_values_and_a_shared_thread_belongs_to_the_first() {
        let dir = TempDir::new("tasks-two");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50)]);
        process(&proc, 200, 1, &[(200, 60)]);
        // started by the first game, found by the scan for the second as well
        process(&proc, 300, 100, &[(300, 70)]);
        let memory = Memory::default();
        let mut tasks = tasks(&dir, &memory, false);
        tasks.apply(&[
            wish("first", &[100], &[(NICE, "-5")]),
            wish("second", &[200, 300], &[(NICE, "-10"), (PIN_CORES, "0-3")]),
        ]);
        assert_eq!(memory.get(NICE, 100), "-5");
        assert_eq!(memory.get(NICE, 300), "-5");
        assert_eq!(memory.get(NICE, 200), "-10");
        assert_eq!(memory.get(PIN_CORES, 200), "0-3");
        assert_eq!(memory.get(PIN_CORES, 300), "0-31");
        // the first one ends its run under the daemon: the second is left as it is
        tasks.apply(&[wish("second", &[200], &[(NICE, "-10"), (PIN_CORES, "0-3")])]);
        assert_eq!(memory.get(NICE, 100), "0");
        assert_eq!(memory.get(NICE, 200), "-10");
    }

    #[test]
    fn what_the_machine_does_not_offer_or_where_it_has_no_effect_is_not_written() {
        let dir = TempDir::new("tasks-skip");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50)]);
        let memory = Memory::default();
        let mut tasks = tasks(&dir, &memory, false);
        tasks.leave_alone(&BTreeSet::from([
            IO_PRIORITY.to_string(),
            "split_lock_mitigate".to_string(),
        ]));
        let wishes: BTreeMap<String, String> = [
            (NICE, "-5"),
            (IO_PRIORITY, "best-effort/0"),
            (PIN_CORES, "p-cores"),
            ("x3d_mode", "cache"),
        ]
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
        assert_eq!(
            tasks.not_written(&wishes),
            BTreeMap::from([
                (
                    IO_PRIORITY.to_string(),
                    "no effect here, not written".to_string()
                ),
                (
                    PIN_CORES.to_string(),
                    "not set here: this processor has no performance and efficiency cores"
                        .to_string()
                ),
            ])
        );
        let game = GameWish {
            key: "game".to_string(),
            label: "game".to_string(),
            pids: vec![100],
            wishes,
        };
        tasks.apply(&[game]);
        assert_eq!(memory.get(NICE, 100), "-5");
        assert_eq!(memory.get(IO_PRIORITY, 100), "none");
        assert_eq!(memory.get(PIN_CORES, 100), "0-31");
        let status = tasks.status("game");
        assert_eq!(status[PIN_CORES].skipped.as_ref().unwrap().value, "p-cores");
        assert_eq!(status.get(IO_PRIORITY), None);
    }

    #[test]
    fn the_system_calls_read_and_write_one_thread() {
        // a thread of this test: lowering its own priorities and narrowing its own CPUs needs
        // no privileges
        let (ready, tid) = std::sync::mpsc::channel();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            // SAFETY: gettid has no preconditions
            ready.send(unsafe { libc::gettid() } as u32).unwrap();
            let _ = wait.recv();
        });
        let tid = tid.recv().unwrap();
        let mut system = System;
        let nice: i32 = system.read(NICE, tid).unwrap().parse().unwrap();
        let lower = (nice + 3).min(19);
        system.write(NICE, tid, &lower.to_string()).unwrap();
        assert_eq!(system.read(NICE, tid).unwrap(), lower.to_string());
        system.write(IO_PRIORITY, tid, "best-effort/7").unwrap();
        assert_eq!(system.read(IO_PRIORITY, tid).unwrap(), "best-effort/7");
        let cpus: CpuList = system.read(PIN_CORES, tid).unwrap().parse().unwrap();
        let first = cpus.cpus().next().unwrap();
        system.write(PIN_CORES, tid, &first.to_string()).unwrap();
        assert_eq!(system.read(PIN_CORES, tid).unwrap(), first.to_string());
        // another thread of this process is untouched
        // SAFETY: as above
        let own = unsafe { libc::gettid() } as u32;
        assert_eq!(system.read(PIN_CORES, own).unwrap(), cpus.to_string());
        assert!(system.read(NICE, u32::MAX >> 2).is_err());
        done.send(()).unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn a_dry_run_writes_nothing() {
        let dir = TempDir::new("tasks-dry");
        let proc = dir.path().join("proc");
        process(&proc, 100, 1, &[(100, 50)]);
        let memory = Memory::default();
        let mut tasks = Tasks::with_threads(
            proc,
            Box::new(memory.clone()),
            Some(dir.path().join("threads.json")),
            true,
        );
        tasks.apply(&[wish("game", &[100], &[(NICE, "-5")])]);
        tasks.restore_all();
        assert_eq!(memory.get(NICE, 100), "0");
        assert!(memory.0.borrow().is_empty());
        assert!(!dir.path().join("threads.json").exists());
    }
}

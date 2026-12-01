//! ananicy-cpp next to GameCore: whether it runs, its rules, and which of GameCore's settings
//! it sets for a process (docs/ananicy.md).
//!
//! ananicy-cpp sets the CPU priority (`nice`, `latency_nice`, `sched`), the I/O priority
//! (`ioclass`, `ionice`), a cgroup (`cgroup`) and the cores (`cpuset`) of every process its
//! rules name: once for all processes when it starts, then whenever a process starts, forks or
//! is renamed (the kernel's process events, `src/platform/linux/process.cpp`; `check_freq` only
//! times a full scan with `--manual-scanning`). Two programs that
//! set the same value undo each other; so where ananicy-cpp has a rule for a process of a game,
//! GameCore leaves that setting of that process to it: `nice` for a rule with `nice`,
//! `latency_nice` or `sched`, `io_priority` for `ioclass`, `cpu_weight` for `cgroup`,
//! `pin_cores` for `cpuset`.
//!
//! Only read: the process list, the rules below its configuration directory, its
//! configuration file. Everything here follows ananicy-cpp's own code (`src/rules.cpp`,
//! `src/worker.cpp`, `src/config.cpp`, `src/platform/linux/process.cpp` at 3554447):
//!
//! * every line from its first `{` to its last `}` is one JSON object; an empty line and one
//!   that starts with `#` is none; a line that is no valid JSON is passed over;
//! * a line with `name` is a rule for a program, one with `type` (and no `name`) defines a type,
//!   one with `cgroup` (and neither) a cgroup; a later line of the same name replaces an earlier
//!   one, and files are read from `*.rules`, `*.types` and `*.cgroups` below the directory,
//!   recursively;
//! * a rule's `type` brings the keys of that type, and the rule's own keys win;
//! * a process is known by its program name: the first argument after its last `/`, else
//!   the name of its executable, else `/proc/<pid>/comm`;
//! * `apply_nice`, `apply_latnice`, `apply_sched`, `apply_ionice`, `apply_cgroups` and
//!   `apply_cpuset` of its configuration file (`key = value`) switch a key off.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{Map, Value};

use crate::tasks::{IO_PRIORITY, NICE, PIN_CORES};
use crate::weight::CPU_WEIGHT;

/// Where ananicy-cpp looks for its rules unless `ANANICY_CPP_CONFDIR` says otherwise.
pub const DEFAULT_DIR: &str = "/etc/ananicy.d";

/// The names of the program: ananicy-cpp, and the older ananicy in Python (whose rules have
/// the same form).
const PROGRAMS: [&str; 2] = ["ananicy-cpp", "ananicy"];

/// One rule, type or cgroup, with the file it is from.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    keys: Map<String, Value>,
    file: PathBuf,
}

/// The rules of a configuration directory.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    programs: BTreeMap<String, Entry>,
    types: BTreeMap<String, Entry>,
    /// Rules with `name_regex`, in the order of the files: (rule name, pattern).
    patterns: Vec<(String, Regex)>,
    /// Files read.
    pub files: usize,
    /// Lines that are no valid rule, as `file:line`.
    pub broken: Vec<String>,
}

/// A rule for a program with the keys of its type laid under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub name: String,
    pub keys: Map<String, Value>,
    pub file: PathBuf,
    /// The type the rule names, where it has one.
    pub kind: Option<String>,
}

/// The object a rule line holds, as ananicy-cpp cuts it out; None: no rule (empty, comment);
/// Some(Err): something that is no valid rule.
fn parse_line(line: &str) -> Option<Result<Map<String, Value>, ()>> {
    let trimmed = line.trim_start_matches([' ', '\t', '\r']);
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (Some(first), Some(last)) = (line.find('{'), line.rfind('}')) else {
        return Some(Err(()));
    };
    if last < first {
        return Some(Err(()));
    }
    match serde_json::from_str::<Value>(&line[first..=last]) {
        Ok(Value::Object(keys)) => Some(Ok(keys)),
        _ => Some(Err(())),
    }
}

impl Rules {
    /// Every rule file below `dir`, in the order of their paths; a later one wins.
    pub fn load(dir: &Path) -> Rules {
        fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, files);
                } else if path
                    .extension()
                    .is_some_and(|ext| ext == "rules" || ext == "types" || ext == "cgroups")
                {
                    files.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(dir, &mut files);
        files.sort();
        let mut rules = Rules::default();
        for file in files {
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            rules.files += 1;
            for (number, line) in text.lines().enumerate() {
                rules.add(line, &file, number + 1);
            }
        }
        rules
    }

    /// One line of `file`.
    fn add(&mut self, line: &str, file: &Path, number: usize) {
        let keys = match parse_line(line) {
            None => return,
            Some(Ok(keys)) => keys,
            Some(Err(())) => {
                self.broken.push(format!("{}:{number}", file.display()));
                return;
            }
        };
        let entry = |keys| Entry {
            keys,
            file: file.to_path_buf(),
        };
        if let Some(name) = keys.get("name").and_then(Value::as_str) {
            let name = name.to_string();
            if let Some(pattern) = keys.get("name_regex").and_then(Value::as_str) {
                match Regex::new(pattern) {
                    Ok(regex) => self.patterns.push((name.clone(), regex)),
                    Err(_) => self.broken.push(format!("{}:{number}", file.display())),
                }
            }
            self.programs.insert(name, entry(keys));
        } else if let Some(kind) = keys.get("type").and_then(Value::as_str) {
            self.types.insert(kind.to_string(), entry(keys));
        } else if keys.get("cgroup").and_then(Value::as_str).is_none() {
            // a cgroup definition is of no concern here; anything else is no rule
            self.broken.push(format!("{}:{number}", file.display()));
        }
    }

    /// How many rules for programs there are.
    pub fn len(&self) -> usize {
        self.programs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.programs.is_empty()
    }

    /// The rule for program `name`, its type laid under it: by name, else the first whose
    /// pattern matches.
    pub fn rule_for(&self, name: &str) -> Option<Resolved> {
        let (rule_name, entry) = match self.programs.get_key_value(name) {
            Some(found) => found,
            None => {
                let (rule_name, _) = self
                    .patterns
                    .iter()
                    .find(|(_, regex)| regex.is_match(name))?;
                self.programs.get_key_value(rule_name)?
            }
        };
        let kind = entry
            .keys
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut keys = kind
            .as_ref()
            .and_then(|kind| self.types.get(kind))
            .map(|kind| kind.keys.clone())
            .unwrap_or_default();
        keys.remove("type");
        for (key, value) in &entry.keys {
            keys.insert(key.clone(), value.clone());
        }
        Some(Resolved {
            name: rule_name.clone(),
            keys,
            file: entry.file.clone(),
            kind,
        })
    }

    /// The keys of `KEYS` that some rule sets, unless switched `off`, each with the first rule
    /// that does: "for wineserver (rule in /etc/ananicy.d/…)".
    pub fn sets(&self, off: &BTreeSet<String>) -> BTreeMap<String, String> {
        let mut sets = BTreeMap::new();
        for name in self.programs.keys() {
            let Some(rule) = self.rule_for(name) else {
                continue;
            };
            for (key, switch, _) in KEYS {
                if rule.keys.contains_key(key) && !off.contains(switch) {
                    sets.entry(key.to_string())
                        .or_insert_with(|| format!("for {name} (rule in {})", rule.file.display()));
                }
            }
        }
        sets
    }

    /// Rules for programs whose name is one of `names`, ignoring case: (name, rule).
    pub fn named<'a>(&'a self, names: impl IntoIterator<Item = &'a str>) -> Vec<Resolved> {
        let wanted: BTreeSet<String> = names.into_iter().map(str::to_lowercase).collect();
        self.programs
            .keys()
            .filter(|name| wanted.contains(&name.to_lowercase()))
            .filter_map(|name| self.rule_for(name))
            .collect()
    }
}

/// A running ananicy-cpp: its process, where its rules are, what it applies.
#[derive(Debug, Clone)]
pub struct Ananicy {
    pub pid: u32,
    /// `ananicy-cpp`, or `ananicy` for the older one in Python.
    pub program: String,
    pub dir: PathBuf,
    pub rules: Rules,
    /// The keys of its configuration file that are switched off (`apply_nice = false` …).
    pub off: BTreeSet<String>,
    /// Its `x3d_mode`, where it sets one (`cache` or `frequency`; `auto` leaves it alone).
    pub x3d_mode: Option<String>,
    /// What its rules set on this machine, by its key (`nice`, `sched`, `cgroup` …; only keys
    /// its configuration does not switch off), each with a rule that does: "for wineserver
    /// (rule in /etc/ananicy.d/…)". What a sched_ext scheduler reads among them keeps it from
    /// being started (`schedlock::blocked_by`).
    pub sets: BTreeMap<String, String>,
}

/// The settings of GameCore a key of ananicy-cpp sets too, with the switch of its
/// configuration file that turns it off.
const KEYS: [(&str, &str, &str); 6] = [
    ("nice", "apply_nice", NICE),
    ("latency_nice", "apply_latnice", NICE),
    ("sched", "apply_sched", NICE),
    ("ioclass", "apply_ionice", IO_PRIORITY),
    ("cgroup", "apply_cgroups", CPU_WEIGHT),
    ("cpuset", "apply_cpuset", PIN_CORES),
];

/// The value of a variable in a process's environment.
fn environment(proc_root: &Path, pid: u32, name: &str) -> Option<String> {
    let raw = fs::read(proc_root.join(pid.to_string()).join("environ")).ok()?;
    raw.split(|byte| *byte == 0).find_map(|entry| {
        let entry = String::from_utf8_lossy(entry);
        entry
            .strip_prefix(name)?
            .strip_prefix('=')
            .map(str::to_string)
    })
}

/// The running ananicy-cpp, if there is one, with its rules. `etc` stands for `/etc` (tests).
pub fn find(proc_root: &Path, etc: &Path) -> Option<Ananicy> {
    let mut pids: Vec<u32> = fs::read_dir(proc_root)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    pids.sort_unstable();
    let (pid, program) = pids.into_iter().find_map(|pid| {
        let comm = fs::read_to_string(proc_root.join(pid.to_string()).join("comm")).ok()?;
        let comm = comm.trim();
        PROGRAMS.contains(&comm).then(|| (pid, comm.to_string()))
    })?;
    // a path below /etc, below `etc` (the same on a real system)
    let rebase = |path: String| match path.strip_prefix("/etc/") {
        Some(rest) => etc.join(rest),
        None => PathBuf::from(path),
    };
    let dir = rebase(
        environment(proc_root, pid, "ANANICY_CPP_CONFDIR").unwrap_or(DEFAULT_DIR.to_string()),
    );
    let conf = environment(proc_root, pid, "ANANICY_CPP_CONF")
        .map(rebase)
        .unwrap_or_else(|| dir.join("ananicy.conf"));
    let mut off = BTreeSet::new();
    let mut x3d_mode = None;
    for line in fs::read_to_string(conf).unwrap_or_default().lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if key.starts_with('#') {
            continue;
        }
        if key.starts_with("apply_") && value == "false" {
            off.insert(key.to_string());
        }
        if key == "x3d_mode" && value != "auto" {
            x3d_mode = Some(value.to_string());
        }
    }
    let rules = Rules::load(&dir);
    let sets = rules.sets(&off);
    Some(Ananicy {
        pid,
        program,
        rules,
        dir,
        off,
        x3d_mode,
        sets,
    })
}

/// "1 rule", "1234 rules".
pub fn rules_text(count: usize) -> String {
    match count {
        1 => "1 rule".to_string(),
        n => format!("{n} rules"),
    }
}

/// The name ananicy-cpp knows a process by.
pub fn process_name(proc_root: &Path, pid: u32) -> Option<String> {
    let dir = proc_root.join(pid.to_string());
    if let Ok(cmdline) = fs::read(dir.join("cmdline")) {
        if let Some(first) = cmdline
            .split(|byte| *byte == 0)
            .next()
            .filter(|a| !a.is_empty())
        {
            let first = String::from_utf8_lossy(first);
            return Some(first.rsplit('/').next().unwrap_or(&first).to_string());
        }
    }
    if let Ok(exe) = fs::read_link(dir.join("exe")) {
        if let Some(name) = exe.file_name() {
            let name = name.to_string_lossy();
            return Some(name.trim_end_matches(" (deleted)").to_string());
        }
    }
    fs::read_to_string(dir.join("comm"))
        .ok()
        .map(|comm| comm.trim_end().to_string())
}

impl Ananicy {
    /// The settings of GameCore that ananicy-cpp's rule for program `name` sets as well, each
    /// with the sentence that says so.
    pub fn held(&self, name: &str) -> BTreeMap<String, String> {
        if self.rules.is_empty() {
            return BTreeMap::new();
        }
        let Some(rule) = self.rules.rule_for(name) else {
            return BTreeMap::new();
        };
        let mut held = BTreeMap::new();
        for (key, switch, setting) in KEYS {
            if rule.keys.contains_key(key) && !self.off.contains(switch) {
                held.entry(setting.to_string())
                    .or_insert_with(|| self.reason(&rule, name));
            }
        }
        held
    }

    /// "ananicy-cpp sets this for wow.exe (rule in /etc/ananicy.d/…/x.rules)".
    pub fn reason(&self, rule: &Resolved, name: &str) -> String {
        let kind = rule
            .kind
            .as_ref()
            .map(|kind| format!(", type {kind}"))
            .unwrap_or_default();
        format!(
            "{} sets this for {name} (rule in {}{kind})",
            self.program,
            rule.file.display()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// Rule lines of our own in the form CachyOS's rules have (ananicy-cpp-rules, GPL-3.0):
    /// a type, rules that name it and one that overrides a key, a cgroup, and the things a
    /// file may hold besides.
    const TYPES: &str = r#"# types for games
{"type": "Game", "nice": -5, "ioclass": "best-effort", "latency_nice": -7}
{"type": "BG_CPUIO", "nice": 16, "ioclass": "idle", "sched": "idle", "latency_nice": 11}

{ "type": "LowLatency_RT", "sched": "rr" }
"#;
    const RULES: &str = r#"
# a game, a launcher, a helper
{"name": "Wow.exe", "type": "Game"}
{ "name": "Agent.exe", "type": "BG_CPUIO", "nice": 10 }   trailing words
  {"name": "wineserver", "type": "LowLatency_RT"}
{"name": "cpuhog", "cgroup": "cpu90"}
{"name": "pinned", "cpuset": "x3d-cache"}
{"name": "quiet", "oom_score_adj": 500}
{"name": "broken", "nice": }
no json at all
{"nice": 3}
"#;

    fn tree(files: &[(&str, &str)]) -> TempDir {
        let dir = TempDir::new("ananicy");
        for (path, text) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn rules_are_read_as_ananicy_cpp_reads_them() {
        let dir = tree(&[
            ("ananicy.d/00-types.types", TYPES),
            ("ananicy.d/10-games/games.rules", RULES),
            (
                "ananicy.d/00-cgroups.cgroups",
                "{\"cgroup\": \"cpu90\", \"CPUQuota\": 90}\n",
            ),
            (
                "ananicy.d/README.md",
                "{\"name\": \"not a rule file\", \"nice\": 1}\n",
            ),
        ]);
        let rules = Rules::load(&dir.path().join("ananicy.d"));
        assert_eq!(rules.files, 3);
        assert_eq!(rules.len(), 6);
        assert_eq!(rules.broken.len(), 3, "{:?}", rules.broken);
        assert!(
            rules.broken[0].ends_with("games.rules:9"),
            "{:?}",
            rules.broken
        );
        // the type is laid under the rule, the rule's own keys win
        let agent = rules.rule_for("Agent.exe").unwrap();
        assert_eq!(agent.keys["nice"], 10);
        assert_eq!(agent.keys["sched"], "idle");
        assert_eq!(agent.kind.as_deref(), Some("BG_CPUIO"));
        assert!(agent.file.ends_with("10-games/games.rules"));
        // by name, as it is written
        assert!(rules.rule_for("wow.exe").is_none());
        assert!(rules.rule_for("not a rule file").is_none());
        // a later line of the same name wins
        let later = tree(&[
            ("d/a.rules", "{\"name\": \"x\", \"nice\": 1}\n"),
            ("d/b.rules", "{\"name\": \"x\", \"ioclass\": \"idle\"}\n"),
        ]);
        let rules = Rules::load(&later.path().join("d"));
        let x = rules.rule_for("x").unwrap();
        assert!(!x.keys.contains_key("nice") && x.keys.contains_key("ioclass"));
    }

    #[test]
    fn a_pattern_finds_a_rule_where_the_name_does_not() {
        let dir = tree(&[(
            "d/r.rules",
            "{\"name\": \"unreal\", \"name_regex\": \"^.*-Win64-Shipping$\", \"nice\": -3}\n",
        )]);
        let rules = Rules::load(&dir.path().join("d"));
        assert_eq!(
            rules.rule_for("Game-Win64-Shipping").unwrap().name,
            "unreal"
        );
        assert!(rules.rule_for("Game.exe").is_none());
    }

    fn running(dir: &TempDir, conf: &str) -> Ananicy {
        let proc = dir.path().join("proc/812");
        fs::create_dir_all(&proc).unwrap();
        fs::write(proc.join("comm"), "ananicy-cpp\n").unwrap();
        fs::write(dir.path().join("etc/ananicy.d/ananicy.conf"), conf).unwrap();
        find(&dir.path().join("proc"), &dir.path().join("etc")).unwrap()
    }

    #[test]
    fn what_a_rule_sets_is_left_to_ananicy_cpp_unless_its_configuration_switches_it_off() {
        let dir = tree(&[
            ("etc/ananicy.d/00-types.types", TYPES),
            ("etc/ananicy.d/10-games/games.rules", RULES),
        ]);
        let ananicy = running(&dir, "check_freq = 60\nx3d_mode = cache\n");
        assert_eq!(
            (ananicy.pid, ananicy.program.as_str()),
            (812, "ananicy-cpp")
        );
        assert_eq!(ananicy.x3d_mode.as_deref(), Some("cache"));
        let wow = ananicy.held("Wow.exe");
        assert_eq!(wow.keys().collect::<Vec<_>>(), ["io_priority", "nice"]);
        assert!(
            wow["nice"].starts_with("ananicy-cpp sets this for Wow.exe (rule in ")
                && wow["nice"].ends_with("10-games/games.rules, type Game)"),
            "{}",
            wow["nice"]
        );
        // sched alone counts for nice; cgroup for the weight; cpuset for the cores
        assert_eq!(
            ananicy.held("wineserver").keys().collect::<Vec<_>>(),
            ["nice"]
        );
        assert_eq!(
            ananicy.held("cpuhog").keys().collect::<Vec<_>>(),
            ["cpu_weight"]
        );
        assert_eq!(
            ananicy.held("pinned").keys().collect::<Vec<_>>(),
            ["pin_cores"]
        );
        // a key GameCore has no setting for, and no rule at all
        assert!(ananicy.held("quiet").is_empty());
        assert!(ananicy.held("other.exe").is_empty());
        // switched off in its configuration: GameCore is alone again
        let off = running(&dir, "apply_nice = false\napply_latnice = false\n");
        assert_eq!(
            off.held("Wow.exe").keys().collect::<Vec<_>>(),
            ["io_priority"]
        );
        assert_eq!(off.x3d_mode, None);
        // what the rules set on the whole machine, with the first rule that does
        assert_eq!(
            ananicy.sets.keys().collect::<Vec<_>>(),
            [
                "cgroup",
                "cpuset",
                "ioclass",
                "latency_nice",
                "nice",
                "sched"
            ]
        );
        assert!(
            ananicy.sets["sched"].starts_with("for Agent.exe (rule in ")
                && ananicy.sets["sched"].ends_with("10-games/games.rules)"),
            "{}",
            ananicy.sets["sched"]
        );
        assert_eq!(
            off.sets.keys().collect::<Vec<_>>(),
            ["cgroup", "cpuset", "ioclass", "sched"]
        );
    }

    #[test]
    fn no_ananicy_without_its_process_and_names_as_ananicy_cpp_takes_them() {
        let dir = tree(&[("proc/10/comm", "bash\n")]);
        assert!(find(&dir.path().join("proc"), &dir.path().join("etc")).is_none());
        let proc = dir.path().join("proc");
        // the first argument after its last '/', whole where it has none (Wine's C:\…)
        fs::create_dir_all(proc.join("20")).unwrap();
        fs::write(proc.join("20/cmdline"), b"/usr/bin/wineserver\0-p\0").unwrap();
        assert_eq!(process_name(&proc, 20).as_deref(), Some("wineserver"));
        fs::create_dir_all(proc.join("21")).unwrap();
        fs::write(proc.join("21/cmdline"), b"C:\\Games\\Wow.exe\0").unwrap();
        assert_eq!(
            process_name(&proc, 21).as_deref(),
            Some("C:\\Games\\Wow.exe")
        );
        // no command line (a kernel thread): its comm
        fs::create_dir_all(proc.join("22")).unwrap();
        fs::write(proc.join("22/cmdline"), b"").unwrap();
        fs::write(proc.join("22/comm"), "kworker/0:1\n").unwrap();
        assert_eq!(process_name(&proc, 22).as_deref(), Some("kworker/0:1"));
    }
}

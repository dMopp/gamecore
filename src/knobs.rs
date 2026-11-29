//! The system settings GameCore changes, and the bookkeeping to put them back.
//!
//! A knob knows how to read and write one setting. The `Tuner` remembers the value a knob had
//! before the first game touched it and restores exactly that once no game wants the setting any
//! more. The remembered values also go to a state file, so a daemon that died can clean up after
//! itself on its next start. A new kind of setting (a scheduler, say) is one more `Knob`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::log;

pub trait Knob {
    /// Current value, or None when this machine does not have the setting.
    fn read(&mut self) -> Option<String>;
    fn write(&mut self, value: &str) -> io::Result<()>;
    /// Re-apply on every scan? Cheap for files, and it survives suspend/resume resetting a value.
    fn enforce(&self) -> bool {
        true
    }
    /// A game wants this setting from now on; `end` follows when none does any more. A knob
    /// with more than one way to its setting picks the way here and keeps it in between, so
    /// that a value goes back the way it was set.
    fn begin(&mut self) {}
    fn end(&mut self) {}
    /// Can `value` be set on this machine? The error says why not. Asked before a value is
    /// written, after `begin`; a knob that takes whatever its file takes says yes.
    fn offers(&mut self, _value: &str) -> Result<(), String> {
        Ok(())
    }
}

/// A value in sysfs or procfs: one file, or the same file below several directories
/// (`<dir>/<prefix>*/<tail>`), which are then all set alike.
pub struct FileKnob {
    dir: PathBuf,
    prefix: String,
    tail: PathBuf,
}

impl FileKnob {
    pub fn file(path: impl AsRef<Path>) -> FileKnob {
        let path = path.as_ref();
        FileKnob {
            dir: path.parent().unwrap_or(Path::new("/")).to_path_buf(),
            prefix: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            tail: PathBuf::new(),
        }
    }

    pub fn each(dir: impl AsRef<Path>, prefix: &str, tail: impl AsRef<Path>) -> FileKnob {
        FileKnob {
            dir: dir.as_ref().to_path_buf(),
            prefix: prefix.to_string(),
            tail: tail.as_ref().to_path_buf(),
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        if self.tail.as_os_str().is_empty() {
            let path = self.dir.join(&self.prefix);
            return if path.exists() {
                vec![path]
            } else {
                Vec::new()
            };
        }
        let mut paths: Vec<PathBuf> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&self.prefix)
            })
            .map(|entry| entry.path().join(&self.tail))
            .filter(|path| path.exists())
            .collect();
        paths.sort();
        paths
    }
}

impl Knob for FileKnob {
    fn read(&mut self) -> Option<String> {
        let path = self.paths().into_iter().next()?;
        fs::read_to_string(path)
            .ok()
            .map(|text| text.trim().to_string())
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        let paths = self.paths();
        if paths.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "setting not present on this machine",
            ));
        }
        for path in paths {
            fs::write(path, value)?;
        }
        Ok(())
    }
}

/// power-profiles-daemon: its current bus name first, the one older versions use second.
const PPD: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

/// The active profile of power-profiles-daemon, the same switch the desktop offers.
///
/// Set once when a game starts and not re-applied: whoever changes the profile by hand while
/// playing keeps their choice.
pub struct PowerProfileKnob {
    /// The program that talks to the system bus, and the arguments it always gets.
    command: Vec<String>,
    service: Option<(&'static str, &'static str)>,
}

impl Default for PowerProfileKnob {
    fn default() -> PowerProfileKnob {
        PowerProfileKnob::with_command(&["busctl", "--system"])
    }
}

impl PowerProfileKnob {
    fn with_command(command: &[&str]) -> PowerProfileKnob {
        PowerProfileKnob {
            command: command.iter().map(|part| part.to_string()).collect(),
            service: None,
        }
    }

    /// What the call printed; as the error what it complained about.
    fn busctl(&self, args: &[&str]) -> Result<String, String> {
        let (program, always) = self.command.split_first().ok_or("no program to call")?;
        let output = Command::new(program)
            .args(always)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{program} cannot be started: {error}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        // busctl says on stderr why a call failed ("... Access denied"); keep it on one line
        let said = String::from_utf8_lossy(&output.stderr);
        let said: Vec<&str> = said
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if said.is_empty() {
            Err(format!("{program} ended with {}", output.status))
        } else {
            Err(said.join("; "))
        }
    }
}

impl PowerProfileKnob {
    /// The profiles power-profiles-daemon offers on this machine (its property `Profiles`), in
    /// its order. None: the daemon does not answer, or not in a form this program reads.
    pub fn profiles(&mut self) -> Option<Vec<String>> {
        if self.service.is_none() {
            self.read();
        }
        let (name, path) = self.service?;
        // busctl prints: {"type":"aa{sv}","data":[{"Profile":{"type":"s","data":"balanced"},...},...]}
        let out = self
            .busctl(&["--json=short", "get-property", name, path, name, "Profiles"])
            .map_err(|reason| log::debug(|| format!("power-profiles-daemon: {reason}")))
            .ok()?;
        let answer: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
        let profiles: Vec<String> = answer
            .get("data")?
            .as_array()?
            .iter()
            .filter_map(|entry| {
                let profile = entry.get("Profile")?;
                profile.get("data").unwrap_or(profile).as_str()
            })
            .map(str::to_string)
            .collect();
        (!profiles.is_empty()).then_some(profiles)
    }
}

impl Knob for PowerProfileKnob {
    fn read(&mut self) -> Option<String> {
        let candidates: Vec<(&'static str, &'static str)> = match self.service {
            Some(service) => vec![service],
            None => PPD.to_vec(),
        };
        for (name, path) in candidates {
            // busctl prints: s "balanced"
            let value = self
                .busctl(&["get-property", name, path, name, "ActiveProfile"])
                .map_err(|reason| log::debug(|| format!("power-profiles-daemon: {reason}")))
                .ok()
                .and_then(|out| {
                    out.trim()
                        .strip_prefix("s \"")
                        .and_then(|rest| rest.strip_suffix('"'))
                        .map(str::to_string)
                });
            if value.is_some() {
                self.service = Some((name, path));
                return value;
            }
        }
        self.service = None;
        None
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        if self.service.is_none() {
            self.read();
        }
        let (name, path) = self
            .service
            .ok_or_else(|| io::Error::other("power-profiles-daemon is not reachable"))?;
        self.busctl(&[
            "set-property",
            name,
            path,
            name,
            "ActiveProfile",
            "s",
            value,
        ])
        .map(|_| ())
        .map_err(|reason| io::Error::other(format!("power-profiles-daemon: {reason}")))
    }

    fn enforce(&self) -> bool {
        false
    }

    /// Where the list of profiles cannot be had the value is tried, and a refusal shows as
    /// the error of the write.
    fn offers(&mut self, value: &str) -> Result<(), String> {
        match self.profiles() {
            Some(profiles) if !profiles.iter().any(|profile| profile == value) => Err(format!(
                "power-profiles-daemon offers only {} on this machine",
                profiles.join(", ")
            )),
            _ => Ok(()),
        }
    }
}

/// A knob of which GameCore uses a few values only; any other is not offered, with `reason`.
pub struct Only {
    knob: Box<dyn Knob>,
    values: &'static [&'static str],
    reason: &'static str,
}

impl Only {
    pub fn new(knob: Box<dyn Knob>, values: &'static [&'static str], reason: &'static str) -> Only {
        Only {
            knob,
            values,
            reason,
        }
    }
}

impl Knob for Only {
    fn read(&mut self) -> Option<String> {
        self.knob.read()
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        self.knob.write(value)
    }

    fn enforce(&self) -> bool {
        self.knob.enforce()
    }

    fn begin(&mut self) {
        self.knob.begin();
    }

    fn end(&mut self) {
        self.knob.end();
    }

    fn offers(&mut self, value: &str) -> Result<(), String> {
        if self.values.contains(&value) {
            self.knob.offers(value)
        } else {
            Err(self.reason.to_string())
        }
    }
}

/// One setting with two ways to reach it: `first` where that exists, else `second`.
///
/// Which one it is can change while the daemon runs (power-profiles-daemon is started later, or
/// stopped), so it is decided when a game starts to want the setting and holds until none does:
/// the value is put back through the way it was set. Without a game the knob is not asked at
/// all, so being ready for a change costs nothing while idle. A question from outside a game
/// (the start-up message, `gamecore status`) is answered by whichever way is there right then.
pub struct Fallback {
    first: Box<dyn Knob>,
    second: Box<dyn Knob>,
    /// What the two ways are called in a debug message.
    names: [&'static str; 2],
    /// While a game wants the setting: is `first` the way?
    held: Option<bool>,
}

impl Fallback {
    pub fn new(first: Box<dyn Knob>, second: Box<dyn Knob>, names: [&'static str; 2]) -> Fallback {
        Fallback {
            first,
            second,
            names,
            held: None,
        }
    }
}

impl Knob for Fallback {
    fn read(&mut self) -> Option<String> {
        match self.held {
            Some(true) => self.first.read(),
            Some(false) => self.second.read(),
            None => self.first.read().or_else(|| self.second.read()),
        }
    }

    fn write(&mut self, value: &str) -> io::Result<()> {
        if self.held.unwrap_or_else(|| self.first.read().is_some()) {
            self.first.write(value)
        } else {
            self.second.write(value)
        }
    }

    fn enforce(&self) -> bool {
        match self.held {
            Some(true) => self.first.enforce(),
            _ => self.second.enforce(),
        }
    }

    fn begin(&mut self) {
        let first = self.first.read().is_some();
        log::debug(|| {
            let [preferred, other] = self.names;
            if first {
                format!("a game wants this setting: switching it through {preferred}")
            } else {
                format!("a game wants this setting: {preferred} is not there, using {other}")
            }
        });
        self.held = Some(first);
    }

    fn end(&mut self) {
        self.held = None;
    }

    fn offers(&mut self, value: &str) -> Result<(), String> {
        if self.held.unwrap_or_else(|| self.first.read().is_some()) {
            self.first.offers(value)
        } else {
            self.second.offers(value)
        }
    }
}

/// Name and current value of every knob; None marks a setting this machine lacks.
pub fn read_all(knobs: &mut [(String, Box<dyn Knob>)]) -> Vec<(String, Option<String>)> {
    knobs
        .iter_mut()
        .map(|(name, knob)| (name.clone(), knob.read()))
        .collect()
}

pub const X3D_MODE: &str = "x3d_mode";
pub const SPLIT_LOCK: &str = "split_lock_mitigate";
pub const POWER_PROFILE: &str = "power_profile";

/// Why the CPU governor stands in for one power profile only.
///
/// Without power-profiles-daemon only "performance" can be had; "balanced" and "power-saver"
/// have no governor that means the same on every frequency driver, so they are not applicable
/// there.
pub const GOVERNOR_ONLY: &str = "power-profiles-daemon is not running; the CPU governor is \
                                 switched instead, and that can only do \"performance\"";

/// The knobs of this machine. The power profile is power-profiles-daemon's where that is
/// reachable, else the CPU governor stands in for "performance".
pub fn system_knobs() -> Vec<(String, Box<dyn Knob>)> {
    let power = Fallback::new(
        Box::new(PowerProfileKnob::default()),
        Box::new(Only::new(
            Box::new(FileKnob::each(
                "/sys/devices/system/cpu",
                "cpu",
                "cpufreq/scaling_governor",
            )),
            &["performance"],
            GOVERNOR_ONLY,
        )),
        ["power-profiles-daemon", "the CPU governor"],
    );
    vec![
        (
            X3D_MODE.to_string(),
            Box::new(FileKnob::each(
                "/sys/bus/platform/drivers/amd_x3d_vcache",
                "",
                "amd_x3d_mode",
            )),
        ),
        (
            SPLIT_LOCK.to_string(),
            Box::new(FileKnob::file("/proc/sys/kernel/split_lock_mitigate")),
        ),
        (POWER_PROFILE.to_string(), Box::new(power)),
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    /// Value before GameCore touched the setting.
    pub saved: String,
    /// Value GameCore wrote.
    pub set: String,
}

/// A value the games want that this machine does not offer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skipped {
    pub value: String,
    pub reason: String,
}

pub struct Tuner {
    knobs: Vec<(String, Box<dyn Knob>)>,
    state_file: Option<PathBuf>,
    dry_run: bool,
    changed: BTreeMap<String, Changed>,
    /// The settings a game wants right now: their knobs were told to `begin`.
    wanted: BTreeSet<String>,
    failed: BTreeSet<(String, String)>,
    /// What GameCore had changed when it stepped aside for another tool: per setting the value
    /// it had found and the one it had written. See `step_aside` and `reclaim`.
    handed_over: BTreeMap<String, Changed>,
    /// Settings that are there but do nothing on this machine: never written.
    left_alone: BTreeSet<String>,
    /// Wishes for a value the machine does not offer: nothing is written for them. Decided
    /// when the wish comes up and kept while it stands, like the way to a setting.
    skipped: BTreeMap<String, Skipped>,
}

impl Tuner {
    pub fn new(
        knobs: Vec<(String, Box<dyn Knob>)>,
        state_file: Option<PathBuf>,
        dry_run: bool,
    ) -> Tuner {
        Tuner {
            knobs,
            state_file,
            dry_run,
            changed: BTreeMap::new(),
            wanted: BTreeSet::new(),
            failed: BTreeSet::new(),
            handed_over: BTreeMap::new(),
            left_alone: BTreeSet::new(),
            skipped: BTreeMap::new(),
        }
    }

    /// The settings that do nothing on this machine. From now on they are treated like settings
    /// the machine lacks: never written, whatever a profile asks for. One that is set at this
    /// moment goes back to its previous value at the next `apply`.
    pub fn leave_alone(&mut self, settings: BTreeSet<String>) {
        self.left_alone = settings;
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.knobs.iter().map(|(name, _)| name.as_str())
    }

    pub fn changed(&self) -> &BTreeMap<String, Changed> {
        &self.changed
    }

    /// Per setting the value the games want right now that this machine does not offer.
    pub fn skipped(&self) -> &BTreeMap<String, Skipped> {
        &self.skipped
    }

    /// Undo what a previous run left behind when it died without cleaning up.
    pub fn recover(&mut self) {
        let Some(path) = self.state_file.clone() else {
            return;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        let leftover: BTreeMap<String, Changed> = serde_json::from_str(&text).unwrap_or_default();
        for (name, entry) in leftover {
            // Nothing was changed where the value already fitted. Writing it again could undo
            // what someone chose by hand meanwhile, or land on another way to the setting.
            if entry.saved == entry.set {
                continue;
            }
            if let Some(index) = self.knobs.iter().position(|(knob, _)| *knob == name) {
                log::warn(format!(
                    "restoring {name} to '{}' (left over from a previous run)",
                    entry.saved
                ));
                self.write(index, &entry.saved, None);
            }
        }
        self.persist();
    }

    /// Bring every knob to its wanted value; a knob missing from `wanted` is restored.
    pub fn apply(&mut self, wanted: &BTreeMap<String, String>) {
        for index in 0..self.knobs.len() {
            let name = self.knobs[index].0.clone();
            // a setting without effect is never wanted, whatever the profiles say
            let want = wanted
                .get(&name)
                .filter(|_| !self.left_alone.contains(&name));
            let Some(want) = want.cloned() else {
                self.skipped.remove(&name);
                self.restore(index);
                continue;
            };
            if self.wanted.insert(name.clone()) {
                self.knobs[index].1.begin();
            }
            match self.skipped.get(&name) {
                // the same wish as at the last scan: the answer stands
                Some(skipped) if skipped.value == want => continue,
                Some(_) => {
                    self.skipped.remove(&name);
                }
                None => {}
            }
            let entry = self.changed.get(&name).cloned();
            // A knob that is set once and not enforced needs no further look while the wish stands
            if entry.as_ref().is_some_and(|entry| entry.set == want)
                && !self.knobs[index].1.enforce()
            {
                continue;
            }
            if let Err(reason) = self.knobs[index].1.offers(&want) {
                // A remark, not a warning: one configuration is shared between machines.
                // What a weaker wish had set goes back; nothing stands in for the value.
                log::info(format!("{name}: '{want}' is not set: {reason}"));
                self.skipped.insert(
                    name,
                    Skipped {
                        value: want,
                        reason,
                    },
                );
                self.put_back(index);
                continue;
            }
            let Some(current) = self.knobs[index].1.read() else {
                continue;
            };
            match entry {
                None => {
                    if current != want
                        && !self.write(index, &want, Some(format!("{name}: {current} -> {want}")))
                    {
                        continue;
                    }
                    self.changed.insert(
                        name,
                        Changed {
                            saved: current,
                            set: want,
                        },
                    );
                    self.persist();
                }
                Some(entry) => {
                    let enforce = self.knobs[index].1.enforce();
                    let drifted = enforce && current != want && !self.dry_run;
                    // A knob that is set once is left to whoever changes it by hand. That
                    // holds when the games come to want another value, too: what is there is
                    // neither GameCore's value nor the new one, so it is someone's choice.
                    if !enforce
                        && !self.dry_run
                        && entry.set != want
                        && current != entry.set
                        && current != want
                    {
                        log::info(format!(
                            "{name}: left at '{current}' (changed by someone else while a game \
                             was running), '{want}' is not set"
                        ));
                        if let Some(entry) = self.changed.get_mut(&name) {
                            entry.set = want;
                        }
                        self.persist();
                        continue;
                    }
                    if (entry.set != want || drifted)
                        && (current == want
                            || self.write(
                                index,
                                &want,
                                Some(format!("{name}: {current} -> {want}")),
                            ))
                    {
                        if let Some(entry) = self.changed.get_mut(&name) {
                            entry.set = want;
                        }
                        self.persist();
                    }
                }
            }
        }
    }

    pub fn restore_all(&mut self) {
        for index in 0..self.knobs.len() {
            self.restore(index);
        }
    }

    /// Leave the settings to another tool that changes some of them itself and puts back what
    /// it found (Feral GameMode): everything goes back as in `restore_all`, and what GameCore
    /// had changed is remembered.
    ///
    /// By the time GameCore notices the other tool, that tool has taken the values it found -
    /// GameCore's - for the original ones, and it writes them back when it is done. `reclaim`
    /// puts that right. Calling this again while the other tool is at work changes nothing.
    pub fn step_aside(&mut self) {
        // A dry run has written nothing the other tool could have taken for an original value
        if !self.dry_run {
            for (name, entry) in &self.changed {
                if entry.saved != entry.set {
                    // an entry from an earlier, unsettled turn holds the older original
                    self.handed_over
                        .entry(name.clone())
                        .or_insert_with(|| entry.clone());
                }
            }
        }
        self.restore_all();
    }

    /// Is there anything left that `reclaim` would look at?
    pub fn has_handed_over(&self) -> bool {
        !self.handed_over.is_empty()
    }

    /// The other tool is done. A setting that now shows the value GameCore had written before
    /// it stepped aside was written back by that tool; the value to return to is the one
    /// GameCore had found. Such a setting becomes GameCore's own change again, so that the
    /// `apply` that follows keeps it for a game that wants it, or restores it.
    ///
    /// A setting GameCore has changed anew since needs no second look: `apply` read its value
    /// then. Everything else stays remembered, because the other tool may write late; call
    /// this before each `apply` until `forget_handed_over`.
    pub fn reclaim(&mut self) {
        let names: Vec<String> = self.handed_over.keys().cloned().collect();
        for name in names {
            let index = self.knobs.iter().position(|(knob, _)| *knob == name);
            let (Some(index), false) = (index, self.changed.contains_key(&name)) else {
                self.handed_over.remove(&name);
                continue;
            };
            let current = self.knobs[index].1.read();
            let written_back = self
                .handed_over
                .get(&name)
                .is_some_and(|entry| current.as_deref() == Some(entry.set.as_str()));
            if !written_back {
                continue;
            }
            if let Some(entry) = self.handed_over.remove(&name) {
                log::info(format!(
                    "{name}: is '{}' again, the value GameCore had set before it stepped aside; \
                     the value from before that is '{}'",
                    entry.set, entry.saved
                ));
                self.changed.insert(name, entry);
                self.persist();
            }
        }
    }

    /// Stop watching for late writes of the other tool: what a setting shows from now on is
    /// what someone wants it to be.
    pub fn forget_handed_over(&mut self) {
        self.handed_over.clear();
    }

    /// No game wants the setting any more: put it back and let its knob go.
    fn restore(&mut self, index: usize) {
        self.put_back(index);
        if self.wanted.remove(&self.knobs[index].0) {
            self.knobs[index].1.end();
        }
    }

    fn put_back(&mut self, index: usize) {
        let name = self.knobs[index].0.clone();
        let Some(entry) = self.changed.remove(&name) else {
            return;
        };
        let current = self.knobs[index].1.read();
        if self.dry_run {
            if entry.saved != entry.set {
                log::info(format!(
                    "[dry run] {name}: {} -> {} (restored)",
                    entry.set, entry.saved
                ));
            }
        } else if current.as_deref() == Some(entry.saved.as_str()) {
            // already back
        } else if current.as_deref() != Some(entry.set.as_str()) {
            // Someone else changed it meanwhile; their choice wins over our old snapshot
            let now = current.unwrap_or_else(|| "?".to_string());
            log::info(format!(
                "{name}: left at '{now}' (changed by someone else while a game was running)"
            ));
        } else {
            self.write(
                index,
                &entry.saved,
                Some(format!(
                    "{name}: {} -> {} (restored)",
                    entry.set, entry.saved
                )),
            );
        }
        self.persist();
    }

    fn write(&mut self, index: usize, value: &str, message: Option<String>) -> bool {
        let name = self.knobs[index].0.clone();
        if self.dry_run {
            if let Some(message) = message {
                log::info(format!("[dry run] {message}"));
            }
            return true;
        }
        let key = (name.clone(), value.to_string());
        match self.knobs[index].1.write(value) {
            Ok(()) => {
                self.failed.remove(&key);
                if let Some(message) = message {
                    log::info(message);
                }
                true
            }
            Err(error) => {
                // Say it once, not on every scan
                if self.failed.insert(key) {
                    log::warn(format!("{name}: cannot set '{value}': {error}"));
                }
                false
            }
        }
    }

    fn persist(&self) {
        let Some(path) = &self.state_file else { return };
        if self.dry_run {
            return;
        }
        let result = if self.changed.is_empty() {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        } else {
            let tmp = path.with_extension("tmp");
            fs::write(
                &tmp,
                serde_json::to_string(&self.changed).unwrap_or_default(),
            )
            .and_then(|()| fs::rename(&tmp, path))
        };
        if let Err(error) = result {
            log::warn(format!("cannot update {}: {error}", path.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn wanted(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn file_tuner(dir: &TempDir, state: bool) -> Tuner {
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![
            (
                "mode".to_string(),
                Box::new(FileKnob::file(dir.path().join("mode"))),
            ),
            (
                "absent".to_string(),
                Box::new(FileKnob::file(dir.path().join("absent"))),
            ),
        ];
        Tuner::new(knobs, state.then(|| dir.path().join("restore.json")), false)
    }

    #[test]
    fn sets_and_restores_the_previous_value() {
        let dir = TempDir::new("tuner");
        fs::write(dir.path().join("mode"), "frequency\n").unwrap();
        let mut tuner = file_tuner(&dir, true);

        tuner.apply(&wanted(&[("mode", "cache"), ("absent", "1")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
        // a setting the machine lacks is skipped, not created
        assert!(!dir.path().join("absent").exists());
        assert!(dir.path().join("restore.json").exists());

        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(!dir.path().join("restore.json").exists());
        assert!(tuner.changed().is_empty());
    }

    #[test]
    fn a_setting_without_effect_is_not_written() {
        let dir = TempDir::new("noeffect");
        fs::write(dir.path().join("mode"), "frequency\n").unwrap();
        fs::write(dir.path().join("split"), "1\n").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![
            (
                "mode".to_string(),
                Box::new(FileKnob::file(dir.path().join("mode"))),
            ),
            (
                "split".to_string(),
                Box::new(FileKnob::file(dir.path().join("split"))),
            ),
        ];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), false);
        tuner.leave_alone(BTreeSet::from(["split".to_string()]));

        tuner.apply(&wanted(&[("mode", "cache"), ("split", "0")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
        // the file exists and could be written, but writing it would change nothing
        assert_eq!(fs::read_to_string(dir.path().join("split")).unwrap(), "1\n");
        // nothing to restore, nothing remembered for it
        assert_eq!(
            tuner.changed().keys().collect::<Vec<_>>(),
            ["mode"],
            "{:?}",
            tuner.changed()
        );
        let state = fs::read_to_string(dir.path().join("restore.json")).unwrap();
        assert!(!state.contains("split"), "{state}");
        // it is still listed, so the status can show its value and say why it is left alone
        assert_eq!(tuner.names().collect::<Vec<_>>(), ["mode", "split"]);

        tuner.apply(&wanted(&[]));
        assert_eq!(fs::read_to_string(dir.path().join("split")).unwrap(), "1\n");
    }

    #[test]
    fn a_setting_follows_when_its_effect_changes() {
        let dir = TempDir::new("effect-changes");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, true);
        let wish = wanted(&[("mode", "cache")]);

        // without effect at first: left alone
        tuner.leave_alone(BTreeSet::from(["mode".to_string()]));
        tuner.apply(&wish);
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );

        // looked at again (reload) and it works now: the running game gets it
        tuner.leave_alone(BTreeSet::new());
        tuner.apply(&wish);
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );

        // and the other way round: what GameCore set goes back to the previous value
        tuner.leave_alone(BTreeSet::from(["mode".to_string()]));
        tuner.apply(&wish);
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(tuner.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn a_setting_that_appears_later_is_applied_from_then_on() {
        // e.g. the X3D driver is loaded while a game runs
        let dir = TempDir::new("appears");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        let wish = wanted(&[("mode", "cache"), ("absent", "1")]);
        tuner.apply(&wish);
        assert!(!dir.path().join("absent").exists());

        fs::write(dir.path().join("absent"), "0").unwrap();
        tuner.apply(&wish);
        assert_eq!(fs::read_to_string(dir.path().join("absent")).unwrap(), "1");
        tuner.restore_all();
        assert_eq!(fs::read_to_string(dir.path().join("absent")).unwrap(), "0");
    }

    #[test]
    fn dry_run_does_not_report_a_setting_without_effect() {
        let dir = TempDir::new("dry-noeffect");
        fs::write(dir.path().join("split"), "1").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "split".to_string(),
            Box::new(FileKnob::file(dir.path().join("split"))),
        )];
        let mut tuner = Tuner::new(knobs, None, true);
        tuner.leave_alone(BTreeSet::from(["split".to_string()]));
        tuner.apply(&wanted(&[("split", "0")]));
        // a dry run remembers what it would have changed; here that is nothing
        assert!(tuner.changed().is_empty(), "{:?}", tuner.changed());
    }

    #[test]
    fn value_that_already_fits_is_left_alone_afterwards() {
        let dir = TempDir::new("fits");
        fs::write(dir.path().join("mode"), "cache").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
    }

    #[test]
    fn drift_is_corrected_and_a_changed_wish_is_followed() {
        let dir = TempDir::new("drift");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        // e.g. resume from suspend reset the value
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        tuner.apply(&wanted(&[("mode", "cache")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "cache"
        );
        // another game wants something else; the original value is still what gets restored
        tuner.apply(&wanted(&[("mode", "other")]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "other"
        );
        tuner.restore_all();
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
    }

    #[test]
    fn a_value_changed_by_someone_else_is_not_overwritten_on_restore() {
        struct Sticky(PathBuf);
        impl Knob for Sticky {
            fn read(&mut self) -> Option<String> {
                fs::read_to_string(&self.0).ok()
            }
            fn write(&mut self, value: &str) -> io::Result<()> {
                fs::write(&self.0, value)
            }
            fn enforce(&self) -> bool {
                false
            }
        }
        let dir = TempDir::new("manual");
        let path = dir.path().join("profile");
        fs::write(&path, "balanced").unwrap();
        let mut tuner = Tuner::new(
            vec![("profile".to_string(), Box::new(Sticky(path.clone())))],
            None,
            false,
        );
        tuner.apply(&wanted(&[("profile", "performance")]));
        fs::write(&path, "power-saver").unwrap();
        // not enforced while the game runs …
        tuner.apply(&wanted(&[("profile", "performance")]));
        assert_eq!(fs::read_to_string(&path).unwrap(), "power-saver");
        // … and not replaced by the old snapshot afterwards
        tuner.apply(&wanted(&[]));
        assert_eq!(fs::read_to_string(&path).unwrap(), "power-saver");
    }

    /// Another tool, GameMode say, writes a setting.
    fn other_tool_writes(dir: &TempDir, value: &str) {
        fs::write(dir.path().join("mode"), value).unwrap();
    }

    fn mode(dir: &TempDir) -> String {
        fs::read_to_string(dir.path().join("mode")).unwrap()
    }

    #[test]
    fn a_value_written_back_by_the_tool_gamecore_stepped_aside_for_is_put_right() {
        let dir = TempDir::new("handover");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, true);
        tuner.apply(&wanted(&[("mode", "cache")]));

        // the other tool starts, takes "cache" for the original value; GameCore steps aside
        tuner.step_aside();
        assert_eq!(mode(&dir), "frequency");
        assert!(tuner.changed().is_empty());
        assert!(!dir.path().join("restore.json").exists());
        assert!(tuner.has_handed_over());
        // stepping aside again on the next scan changes nothing
        tuner.step_aside();

        // the other tool is done and writes back what it took for the original value
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        // no game wants the setting any more: it returns to the value from before GameCore
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
        assert!(tuner.changed().is_empty());
        assert!(!tuner.has_handed_over());
    }

    #[test]
    fn a_value_written_back_is_kept_for_a_game_that_wants_it_and_restored_after_it() {
        let dir = TempDir::new("handover-game");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, true);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        other_tool_writes(&dir, "cache");

        tuner.reclaim();
        tuner.apply(&wanted(&[("mode", "cache")]));
        assert_eq!(mode(&dir), "cache");
        // what will return is the value from before GameCore, not the one written back
        assert_eq!(tuner.changed()["mode"].saved, "frequency");
        assert!(dir.path().join("restore.json").exists());
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
    }

    #[test]
    fn a_late_write_back_is_put_right_until_the_handed_over_values_are_forgotten() {
        let dir = TempDir::new("handover-late");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();

        // the other tool is reported done, but has not written yet
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
        assert!(tuner.has_handed_over());
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");

        // after that the same value is somebody's choice
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        tuner.forget_handed_over();
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "cache");
    }

    #[test]
    fn handed_over_values_do_not_override_what_gamecore_or_someone_else_set_since() {
        let dir = TempDir::new("handover-other");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();

        // someone picks a third value while the other tool is at work: theirs stays
        other_tool_writes(&dir, "other");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "other");

        // a game takes the setting over from that value; "cache" is GameCore's own write now
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.reclaim();
        assert!(!tuner.has_handed_over());
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "other");
    }

    #[test]
    fn stepping_aside_twice_before_the_first_turn_is_settled_keeps_the_older_original() {
        let dir = TempDir::new("handover-twice");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        // done, not written yet; GameCore has nothing to set, and the tool starts again
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        tuner.step_aside();
        other_tool_writes(&dir, "cache");
        tuner.reclaim();
        tuner.apply(&wanted(&[]));
        assert_eq!(mode(&dir), "frequency");
    }

    #[test]
    fn a_value_that_already_fitted_or_a_dry_run_hands_nothing_over() {
        let dir = TempDir::new("handover-none");
        fs::write(dir.path().join("mode"), "cache").unwrap();
        let mut tuner = file_tuner(&dir, false);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.step_aside();
        // GameCore wrote nothing, so there is nothing another tool could write back wrongly
        assert!(!tuner.has_handed_over());

        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "mode".to_string(),
            Box::new(FileKnob::file(dir.path().join("mode"))),
        )];
        let mut dry = Tuner::new(knobs, None, true);
        dry.apply(&wanted(&[("mode", "cache")]));
        dry.step_aside();
        assert!(!dry.has_handed_over());
        assert_eq!(mode(&dir), "frequency");
    }

    #[test]
    fn leftovers_of_a_dead_run_are_restored_on_start() {
        let dir = TempDir::new("recover");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let mut first = file_tuner(&dir, true);
        first.apply(&wanted(&[("mode", "cache")]));
        drop(first); // died without restoring

        let mut second = file_tuner(&dir, true);
        second.recover();
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(!dir.path().join("restore.json").exists());
    }

    /// Two ways to one setting, as files: `ppd` stands for power-profiles-daemon, which is
    /// there or not, `governor` for the CPU governor. Reads of `ppd` are counted in `asked`.
    struct Counted(FileKnob, std::rc::Rc<std::cell::Cell<u32>>);
    impl Knob for Counted {
        fn read(&mut self) -> Option<String> {
            self.1.set(self.1.get() + 1);
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
    }

    fn two_ways(dir: &TempDir) -> (Tuner, std::rc::Rc<std::cell::Cell<u32>>) {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let knob = Fallback::new(
            Box::new(Counted(
                FileKnob::file(dir.path().join("ppd")),
                std::rc::Rc::clone(&asked),
            )),
            Box::new(FileKnob::file(dir.path().join("governor"))),
            ["ppd", "governor"],
        );
        let tuner = Tuner::new(vec![("power".to_string(), Box::new(knob))], None, false);
        (tuner, asked)
    }

    fn value(dir: &TempDir, file: &str) -> String {
        fs::read_to_string(dir.path().join(file)).unwrap()
    }

    #[test]
    fn the_way_to_a_setting_is_chosen_when_a_game_starts_not_when_the_daemon_does() {
        let dir = TempDir::new("ways");
        fs::write(dir.path().join("governor"), "powersave").unwrap();
        let (mut tuner, _) = two_ways(&dir);
        let game = wanted(&[("power", "performance")]);

        // power-profiles-daemon is not there yet: the governor it is
        assert_eq!(
            read_all(&mut tuner.knobs),
            [("power".to_string(), Some("powersave".to_string()))]
        );
        tuner.apply(&game);
        assert_eq!(value(&dir, "governor"), "performance");

        // it appears while the game runs: the game stays with the way it began with, and the
        // value goes back that way
        fs::write(dir.path().join("ppd"), "balanced").unwrap();
        fs::write(dir.path().join("governor"), "powersave").unwrap();
        tuner.apply(&game);
        assert_eq!(value(&dir, "governor"), "performance");
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "governor"), "powersave");
        assert_eq!(value(&dir, "ppd"), "balanced");

        // the next game finds it and uses it
        tuner.apply(&game);
        assert_eq!(value(&dir, "ppd"), "performance");
        assert_eq!(value(&dir, "governor"), "powersave");
        // ... and is not left stranded when it goes away meanwhile
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "ppd"), "balanced");
        fs::remove_file(dir.path().join("ppd")).unwrap();
        tuner.apply(&game);
        assert_eq!(value(&dir, "governor"), "performance");
    }

    #[test]
    fn being_ready_for_another_way_costs_nothing_while_no_game_runs() {
        let dir = TempDir::new("idle");
        fs::write(dir.path().join("governor"), "powersave").unwrap();
        let (mut tuner, asked) = two_ways(&dir);
        for _ in 0..50 {
            tuner.apply(&wanted(&[]));
        }
        assert_eq!(asked.get(), 0);

        // a game: asked once, when it starts, however long it runs
        let game = wanted(&[("power", "performance")]);
        for _ in 0..50 {
            tuner.apply(&game);
        }
        assert_eq!(asked.get(), 1);
        for _ in 0..50 {
            tuner.apply(&wanted(&[]));
        }
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_dead_run_that_changed_nothing_leaves_nothing_to_restore() {
        let dir = TempDir::new("recover-same");
        fs::write(dir.path().join("mode"), "cache").unwrap();
        let mut first = file_tuner(&dir, true);
        // the value already fitted when the game started
        first.apply(&wanted(&[("mode", "cache")]));
        assert!(dir.path().join("restore.json").exists());
        drop(first);
        // someone set another value by hand before the daemon came back
        fs::write(dir.path().join("mode"), "frequency").unwrap();

        let mut second = file_tuner(&dir, true);
        second.recover();
        assert_eq!(value(&dir, "mode"), "frequency");
        assert!(!dir.path().join("restore.json").exists());
    }

    #[test]
    fn dry_run_writes_nothing() {
        let dir = TempDir::new("dry");
        fs::write(dir.path().join("mode"), "frequency").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "mode".to_string(),
            Box::new(FileKnob::file(dir.path().join("mode"))),
        )];
        let mut tuner = Tuner::new(knobs, Some(dir.path().join("restore.json")), true);
        tuner.apply(&wanted(&[("mode", "cache")]));
        tuner.apply(&wanted(&[]));
        assert_eq!(
            fs::read_to_string(dir.path().join("mode")).unwrap(),
            "frequency"
        );
        assert!(!dir.path().join("restore.json").exists());
    }

    /// A stand-in for busctl: a shell script that gets the same arguments. `$1` is the verb.
    fn fake_bus(script: &str) -> PowerProfileKnob {
        PowerProfileKnob::with_command(&["/bin/sh", "-c", script, "busctl"])
    }

    #[test]
    fn the_reason_power_profiles_daemon_gives_for_a_refusal_is_in_the_error() {
        // what busctl prints when polkit is missing and the daemon turns even root away
        let mut knob = fake_bus(
            r#"case "$1" in
                 get-property) echo 's "balanced"' ;;
                 *) echo "Failed to set property ActiveProfile on interface $4: Access denied" >&2
                    exit 1 ;;
               esac"#,
        );
        assert_eq!(knob.read().as_deref(), Some("balanced"));
        let error = knob.write("performance").unwrap_err().to_string();
        assert_eq!(
            error,
            "power-profiles-daemon: Failed to set property ActiveProfile on interface \
             org.freedesktop.UPower.PowerProfiles: Access denied"
        );

        // a refusal without a word, and a bus program that is not there
        let mut silent = fake_bus(r#"[ "$1" = get-property ] && echo 's "balanced"'"#);
        let error = silent.write("performance").unwrap_err().to_string();
        assert!(
            error.starts_with("power-profiles-daemon: /bin/sh ended with exit status: 1"),
            "{error}"
        );
        let mut missing = PowerProfileKnob::with_command(&["/nonexistent/busctl"]);
        assert_eq!(missing.read(), None);
        let error = missing.write("performance").unwrap_err().to_string();
        assert_eq!(error, "power-profiles-daemon is not reachable");
    }

    #[test]
    fn the_older_bus_name_of_power_profiles_daemon_is_tried_second() {
        let mut knob = fake_bus(
            r#"[ "$2" = net.hadess.PowerProfiles ] || exit 1
               if [ "$1" = get-property ]; then echo 's "power-saver"'; fi"#,
        );
        assert_eq!(knob.read().as_deref(), Some("power-saver"));
        assert_eq!(knob.service, Some(PPD[1]));
        knob.write("balanced").unwrap();
    }

    #[test]
    fn one_knob_can_cover_several_files() {
        let dir = TempDir::new("each");
        for cpu in ["cpu0", "cpu1", "cpuidle"] {
            fs::create_dir_all(dir.path().join(cpu).join("cpufreq")).unwrap();
        }
        fs::write(dir.path().join("cpu0/cpufreq/gov"), "powersave").unwrap();
        fs::write(dir.path().join("cpu1/cpufreq/gov"), "powersave").unwrap();
        let mut knob = FileKnob::each(dir.path(), "cpu", "cpufreq/gov");
        assert_eq!(knob.read().as_deref(), Some("powersave"));
        knob.write("performance").unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("cpu1/cpufreq/gov")).unwrap(),
            "performance"
        );
        assert!(!dir.path().join("cpuidle/cpufreq/gov").exists());
    }

    /// Like power-profiles-daemon: set once, then left to whoever changes it by hand.
    struct SetOnce(FileKnob);

    impl Knob for SetOnce {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            false
        }
    }

    /// A knob that takes only some values, and counts how often it is asked about one.
    struct Choosy(
        FileKnob,
        &'static [&'static str],
        std::rc::Rc<std::cell::Cell<u32>>,
        bool,
    );

    impl Knob for Choosy {
        fn read(&mut self) -> Option<String> {
            self.0.read()
        }
        fn write(&mut self, value: &str) -> io::Result<()> {
            assert!(self.1.contains(&value), "'{value}' was written");
            self.0.write(value)
        }
        fn enforce(&self) -> bool {
            self.3
        }
        fn offers(&mut self, value: &str) -> Result<(), String> {
            self.2.set(self.2.get() + 1);
            if self.1.contains(&value) {
                Ok(())
            } else {
                Err(format!("only {} here", self.1.join(", ")))
            }
        }
    }

    fn choosy(dir: &TempDir, enforce: bool) -> (Tuner, std::rc::Rc<std::cell::Cell<u32>>) {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let knob = Choosy(
            FileKnob::file(dir.path().join("power")),
            &["balanced", "power-saver"],
            std::rc::Rc::clone(&asked),
            enforce,
        );
        let state = Some(dir.path().join("restore.json"));
        let tuner = Tuner::new(vec![("power".to_string(), Box::new(knob))], state, false);
        (tuner, asked)
    }

    #[test]
    fn a_value_the_machine_does_not_offer_is_skipped_with_the_reason() {
        for enforce in [false, true] {
            let dir = TempDir::new("skipped");
            fs::write(dir.path().join("power"), "balanced").unwrap();
            let (mut tuner, asked) = choosy(&dir, enforce);
            assert!(tuner.skipped().is_empty());

            // not offered: nothing is written, nothing is remembered to restore
            let fast = wanted(&[("power", "performance")]);
            for _ in 0..20 {
                tuner.apply(&fast);
            }
            assert_eq!(value(&dir, "power"), "balanced");
            assert!(tuner.changed().is_empty());
            assert!(!dir.path().join("restore.json").exists());
            let skipped = &tuner.skipped()["power"];
            assert_eq!(skipped.value, "performance");
            assert_eq!(skipped.reason, "only balanced, power-saver here");
            assert_eq!(asked.get(), 1, "decided once per wish, not on every scan");

            // another wish is looked at again, and set
            let slow = wanted(&[("power", "power-saver")]);
            tuner.apply(&slow);
            assert_eq!(value(&dir, "power"), "power-saver");
            assert!(tuner.skipped().is_empty());
            assert_eq!(tuner.changed()["power"].saved, "balanced");

            // back to the wish that cannot be had: what the weaker wish had set goes back
            tuner.apply(&fast);
            assert_eq!(value(&dir, "power"), "balanced");
            assert!(tuner.changed().is_empty());
            assert_eq!(tuner.skipped()["power"].value, "performance");

            // no wish, no remark
            tuner.apply(&wanted(&[]));
            assert!(tuner.skipped().is_empty());
            assert_eq!(value(&dir, "power"), "balanced");
        }
    }

    #[test]
    fn a_profile_chosen_by_hand_stays_when_the_games_come_to_want_another_one() {
        let dir = TempDir::new("by-hand");
        fs::write(dir.path().join("power"), "balanced").unwrap();
        let knobs: Vec<(String, Box<dyn Knob>)> = vec![(
            "power".to_string(),
            Box::new(SetOnce(FileKnob::file(dir.path().join("power")))),
        )];
        let mut tuner = Tuner::new(knobs, None, false);
        let fast = wanted(&[("power", "performance")]);
        let slow = wanted(&[("power", "power-saver")]);

        // untouched by anyone else: the new wish is written
        tuner.apply(&fast);
        tuner.apply(&slow);
        assert_eq!(value(&dir, "power"), "power-saver");
        tuner.apply(&fast);
        assert_eq!(value(&dir, "power"), "performance");

        // someone picks a profile by hand while the game runs; then the wish changes
        fs::write(dir.path().join("power"), "by-hand").unwrap();
        tuner.apply(&fast);
        tuner.apply(&slow);
        assert_eq!(value(&dir, "power"), "by-hand");
        tuner.apply(&fast);
        assert_eq!(value(&dir, "power"), "by-hand");
        // and it stays when the last game ends
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "power"), "by-hand");
        assert!(tuner.changed().is_empty());
    }

    #[test]
    fn without_power_profiles_daemon_the_governor_can_only_do_performance() {
        let dir = TempDir::new("governor-only");
        fs::write(dir.path().join("governor"), "schedutil").unwrap();
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let ways = || {
            Fallback::new(
                Box::new(Choosy(
                    FileKnob::file(dir.path().join("ppd")),
                    &["balanced", "power-saver"],
                    std::rc::Rc::clone(&asked),
                    false,
                )),
                Box::new(Only::new(
                    Box::new(FileKnob::file(dir.path().join("governor"))),
                    &["performance"],
                    "the governor can only do performance",
                )),
                ["ppd", "governor"],
            )
        };
        let mut tuner = Tuner::new(vec![("power".to_string(), Box::new(ways()))], None, false);

        for profile in ["balanced", "power-saver"] {
            tuner.apply(&wanted(&[("power", profile)]));
            assert_eq!(value(&dir, "governor"), "schedutil", "{profile}");
            let skipped = &tuner.skipped()["power"];
            assert_eq!(
                (skipped.value.as_str(), skipped.reason.as_str()),
                (profile, "the governor can only do performance")
            );
        }
        tuner.apply(&wanted(&[("power", "performance")]));
        assert_eq!(value(&dir, "governor"), "performance");
        assert!(tuner.skipped().is_empty());
        tuner.apply(&wanted(&[]));
        assert_eq!(value(&dir, "governor"), "schedutil");

        // power-profiles-daemon is there: its profiles count, the governor is not touched
        fs::write(dir.path().join("ppd"), "balanced").unwrap();
        tuner.apply(&wanted(&[("power", "power-saver")]));
        assert_eq!(value(&dir, "ppd"), "power-saver");
        tuner.apply(&wanted(&[("power", "performance")]));
        assert_eq!(value(&dir, "ppd"), "balanced");
        assert_eq!(
            tuner.skipped()["power"].reason,
            "only balanced, power-saver here"
        );
        assert_eq!(value(&dir, "governor"), "schedutil");

        // asked from outside a game: whichever way is there right then
        let mut idle = ways();
        assert!(idle.offers("balanced").is_ok());
        fs::remove_file(dir.path().join("ppd")).unwrap();
        assert!(idle.offers("balanced").is_err());
        assert!(idle.offers("performance").is_ok());
    }

    #[test]
    fn the_profiles_power_profiles_daemon_offers_are_asked_for() {
        // busctl --json=short get-property ... Profiles, as power-profiles-daemon 0.30 answers
        let script = r#"if [ "$1" = --json=short ] && [ "$6" = Profiles ]; then
                 echo '{"type":"aa{sv}","data":[{"Profile":{"type":"s","data":"power-saver"},"Driver":{"type":"s","data":"placeholder"}},{"Profile":{"type":"s","data":"balanced"},"CpuDriver":{"type":"s","data":"amd_pstate"}}]}'
               elif [ "$1" = get-property ]; then echo 's "balanced"'; fi"#;
        let mut knob = fake_bus(script);
        assert_eq!(
            knob.profiles(),
            Some(vec!["power-saver".to_string(), "balanced".to_string()])
        );
        assert!(knob.offers("balanced").is_ok());
        assert!(knob.offers("power-saver").is_ok());
        assert_eq!(
            knob.offers("performance").unwrap_err(),
            "power-profiles-daemon offers only power-saver, balanced on this machine"
        );

        // no list to be had: the value is tried, and a refusal is reported as before
        let mut mute = fake_bus(r#"[ "$1" = get-property ] && echo 's "balanced"'"#);
        assert_eq!(mute.profiles(), None);
        assert!(mute.offers("performance").is_ok());
        let mut garbled = fake_bus(r#"echo 's "balanced"'"#);
        assert_eq!(garbled.profiles(), None);
        let mut missing = PowerProfileKnob::with_command(&["/nonexistent/busctl"]);
        assert_eq!(missing.profiles(), None);
    }
}

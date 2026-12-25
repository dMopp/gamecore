//! Profiles: what a game gets, and how the three kinds of profile combine.
//!
//! ```text
//! general ([default])  <  regex ([[regex]])  <  game ([games.<key>])
//! ```
//!
//! Each kind is a [`Layer`]: it carries only the settings it sets itself. Resolving lays the
//! layers over GameCore's built-in values in that order, field by field, and remembers for
//! every field which layer had the last word ([`Why`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::knobs;
use crate::tasks::{self, CpuList, IoClass, IoPrio};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// A word of `words` read into a value by `pick`; anything else, a number too, is refused
/// with the words named, as serde names the variants of an enum for a word it does not know.
fn one_of<'de, D, T>(
    deserializer: D,
    words: &'static [&'static str],
    pick: fn(&str) -> Option<T>,
) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Words<T> {
        words: &'static [&'static str],
        pick: fn(&str) -> Option<T>,
    }
    impl<T> serde::de::Visitor<'_> for Words<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            let words: Vec<String> = self.words.iter().map(|word| format!("`{word}`")).collect();
            write!(f, "one of {}", words.join(", "))
        }
        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<T, E> {
            (self.pick)(value).ok_or_else(|| E::unknown_variant(value, self.words))
        }
    }
    deserializer.deserialize_str(Words { words, pick })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum X3dMode {
    /// Prefer the cores with the large L3 cache.
    Cache,
    /// Prefer the cores with the higher clock.
    Frequency,
    /// Leave the mode alone.
    Keep,
}

impl<'de> Deserialize<'de> for X3dMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        one_of(
            deserializer,
            &["cache", "frequency", "keep"],
            |word| match word {
                "cache" => Some(X3dMode::Cache),
                "frequency" => Some(X3dMode::Frequency),
                "keep" => Some(X3dMode::Keep),
                _ => None,
            },
        )
    }
}

impl X3dMode {
    pub fn sysfs(self) -> Option<&'static str> {
        match self {
            X3dMode::Cache => Some("cache"),
            X3dMode::Frequency => Some("frequency"),
            X3dMode::Keep => None,
        }
    }
}

/// The profile of power-profiles-daemon a game runs with (`power_profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerProfile {
    Performance,
    Balanced,
    PowerSaver,
    /// Leave the profile alone.
    Keep,
}

impl<'de> Deserialize<'de> for PowerProfile {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let words = &["performance", "balanced", "power-saver", "keep"];
        one_of(deserializer, words, |word| {
            [
                PowerProfile::Performance,
                PowerProfile::Balanced,
                PowerProfile::PowerSaver,
                PowerProfile::Keep,
            ]
            .into_iter()
            .find(|profile| profile.key() == word)
        })
    }
}

impl PowerProfile {
    /// The profiles there are to choose from, strongest first, by the name
    /// power-profiles-daemon and a configuration file know them by.
    pub const NAMES: [&'static str; 3] = ["performance", "balanced", "power-saver"];

    /// As written in a profile.
    pub fn key(self) -> &'static str {
        match self {
            PowerProfile::Performance => "performance",
            PowerProfile::Balanced => "balanced",
            PowerProfile::PowerSaver => "power-saver",
            PowerProfile::Keep => "keep",
        }
    }

    /// The name to hand to power-profiles-daemon. None: nothing is asked for.
    pub fn name(self) -> Option<&'static str> {
        match self {
            PowerProfile::Keep => None,
            other => Some(other.key()),
        }
    }

    /// The older spelling, `performance = true` or `false`: on asks for the performance
    /// profile, off for nothing.
    pub fn from_performance(on: bool) -> PowerProfile {
        if on {
            PowerProfile::Performance
        } else {
            PowerProfile::Keep
        }
    }

    fn rank(self) -> u8 {
        match self {
            PowerProfile::Keep => 0,
            PowerProfile::PowerSaver => 1,
            PowerProfile::Balanced => 2,
            PowerProfile::Performance => 3,
        }
    }

    /// What several games ask for together.
    ///
    /// The strongest wish wins, performance over balanced over power-saver; a game that keeps
    /// the profile asks for nothing.
    pub fn strongest(wishes: impl IntoIterator<Item = PowerProfile>) -> PowerProfile {
        wishes
            .into_iter()
            .max_by_key(|wish| wish.rank())
            .unwrap_or(PowerProfile::Keep)
    }
}

/// The sched_ext scheduler a game runs with (`scx_scheduler`), started through scx_loader.
///
/// There is no list of schedulers here: which ones there are is scx_loader's business and is
/// asked at run time. A name only has to look like one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum ScxScheduler {
    /// Leave the scheduler alone.
    Keep,
    /// No sched_ext scheduler: one that runs is stopped, the kernel's own scheduler takes over.
    None,
    /// The scheduler of this name, as scx_loader lists it (`scx_lavd`).
    Named(String),
}

impl ScxScheduler {
    /// Longest name taken; scx_loader's names are a dozen characters.
    const MAX_NAME: usize = 64;

    /// As written in a profile.
    pub fn key(&self) -> &str {
        match self {
            ScxScheduler::Keep => "keep",
            ScxScheduler::None => "none",
            ScxScheduler::Named(name) => name,
        }
    }
}

impl TryFrom<String> for ScxScheduler {
    type Error = String;

    fn try_from(text: String) -> Result<ScxScheduler, String> {
        match text.as_str() {
            "keep" => return Ok(ScxScheduler::Keep),
            "none" => return Ok(ScxScheduler::None),
            _ => {}
        }
        let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
        if text.is_empty() || text.len() > ScxScheduler::MAX_NAME || !text.chars().all(fits) {
            return Err(format!(
                "{text:?} is not a scheduler name: use a name scx_loader lists (such as \
                 \"scx_lavd\", see 'gamecore hardware'), \"none\" or \"keep\""
            ));
        }
        Ok(ScxScheduler::Named(text))
    }
}

impl From<ScxScheduler> for String {
    fn from(scheduler: ScxScheduler) -> String {
        scheduler.key().to_string()
    }
}

/// The mode scx_loader starts a scheduler in (`scx_mode`): the arguments it has configured for
/// that scheduler and mode. Fixed by scx_loader's bus interface, `SchedulerMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScxMode {
    Auto,
    Gaming,
    PowerSave,
    LowLatency,
    Server,
}

impl ScxMode {
    /// In the order of their numbers on the bus.
    pub const ALL: [ScxMode; 5] = [
        ScxMode::Auto,
        ScxMode::Gaming,
        ScxMode::PowerSave,
        ScxMode::LowLatency,
        ScxMode::Server,
    ];

    /// As written in a profile, the word scxctl uses.
    pub fn key(self) -> &'static str {
        match self {
            ScxMode::Auto => "auto",
            ScxMode::Gaming => "gaming",
            ScxMode::PowerSave => "powersave",
            ScxMode::LowLatency => "lowlatency",
            ScxMode::Server => "server",
        }
    }

    /// The number scx_loader takes and gives on the bus (0 = Auto … 4 = Server).
    pub fn number(self) -> u32 {
        ScxMode::ALL
            .iter()
            .position(|mode| *mode == self)
            .unwrap_or_default() as u32
    }

    pub fn from_number(number: u32) -> Option<ScxMode> {
        ScxMode::ALL.get(number as usize).copied()
    }
}

impl std::str::FromStr for ScxMode {
    type Err = String;

    fn from_str(text: &str) -> Result<ScxMode, String> {
        ScxMode::ALL
            .into_iter()
            .find(|mode| mode.key() == text)
            .ok_or_else(|| format!("{text:?} is not a scx_loader mode"))
    }
}

/// The CPU priority of a game's threads (`nice`): a nice value from -20 (highest) to 19, or
/// `"keep"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nice {
    Keep,
    Value(i32),
}

impl Nice {
    pub const MIN: i32 = -20;
    pub const MAX: i32 = 19;

    /// The value the threads get, as the setting takes it. None: nothing is asked for.
    pub fn wish(self) -> Option<String> {
        match self {
            Nice::Keep => None,
            Nice::Value(nice) => Some(nice.to_string()),
        }
    }
}

impl Serialize for Nice {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Nice::Keep => serializer.serialize_str("keep"),
            Nice::Value(nice) => serializer.serialize_i64(i64::from(*nice)),
        }
    }
}

impl<'de> Deserialize<'de> for Nice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Nice, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Nice;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a nice value from -20 (highest priority) to 19, or \"keep\"")
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Nice, E> {
                if text == "keep" {
                    return Ok(Nice::Keep);
                }
                Err(E::custom(format!(
                    "{text:?} is no nice value: use a whole number from -20 (highest priority) \
                     to 19, or \"keep\""
                )))
            }
            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<Nice, E> {
                match i32::try_from(number) {
                    Ok(nice) if (Nice::MIN..=Nice::MAX).contains(&nice) => Ok(Nice::Value(nice)),
                    _ => Err(E::custom(format!(
                        "{number} is no nice value: nice goes from -20 (highest priority) to 19"
                    ))),
                }
            }
            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Nice, E> {
                self.visit_i64(i64::try_from(number).unwrap_or(i64::MAX))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The CPU weight of the systemd unit a game runs in (`cpu_weight`): 1 to 10000 (systemd's
/// default is 100), or `"keep"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuWeight {
    Keep,
    Value(u32),
}

impl CpuWeight {
    pub const MIN: u32 = 1;
    pub const MAX: u32 = 10000;

    /// The value the unit gets. None: nothing is asked for.
    pub fn wish(self) -> Option<String> {
        match self {
            CpuWeight::Keep => None,
            CpuWeight::Value(weight) => Some(weight.to_string()),
        }
    }
}

impl Serialize for CpuWeight {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            CpuWeight::Keep => serializer.serialize_str("keep"),
            CpuWeight::Value(weight) => serializer.serialize_u32(*weight),
        }
    }
}

impl<'de> Deserialize<'de> for CpuWeight {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<CpuWeight, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = CpuWeight;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a CPU weight from 1 to 10000, or \"keep\"")
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<CpuWeight, E> {
                if text == "keep" {
                    return Ok(CpuWeight::Keep);
                }
                Err(E::custom(format!(
                    "{text:?} is no CPU weight: use a whole number from 1 to 10000 (systemd's \
                     default is 100), or \"keep\""
                )))
            }
            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<CpuWeight, E> {
                match u32::try_from(number) {
                    Ok(weight) if (CpuWeight::MIN..=CpuWeight::MAX).contains(&weight) => {
                        Ok(CpuWeight::Value(weight))
                    }
                    _ => Err(E::custom(format!(
                        "{number} is no CPU weight: it goes from 1 to 10000 (systemd's default \
                         is 100)"
                    ))),
                }
            }
            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<CpuWeight, E> {
                self.visit_i64(i64::try_from(number).unwrap_or(i64::MAX))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The I/O priority of a game's threads (`io_priority`): `"best-effort/LEVEL"`,
/// `"realtime/LEVEL"` (LEVEL 0 is the highest, 7 the lowest; without one it is 4, as with
/// `ionice`), `"idle"`, or `"keep"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum IoPriority {
    Keep,
    Set(IoPrio),
}

impl IoPriority {
    /// As written in a profile.
    pub fn key(self) -> String {
        match self {
            IoPriority::Keep => "keep".to_string(),
            IoPriority::Set(prio) => prio.to_string(),
        }
    }

    /// The value the threads get. None: nothing is asked for.
    pub fn wish(self) -> Option<String> {
        match self {
            IoPriority::Keep => None,
            IoPriority::Set(prio) => Some(prio.to_string()),
        }
    }
}

impl TryFrom<String> for IoPriority {
    type Error = String;

    fn try_from(text: String) -> Result<IoPriority, String> {
        if text == "keep" {
            return Ok(IoPriority::Keep);
        }
        let prio: IoPrio = text.parse()?;
        if prio.class == IoClass::None {
            return Err(
                "\"none\" is what a thread has before anyone sets a priority; to leave the \
                 priority alone, use \"keep\""
                    .to_string(),
            );
        }
        Ok(IoPriority::Set(prio))
    }
}

impl From<IoPriority> for String {
    fn from(priority: IoPriority) -> String {
        priority.key()
    }
}

/// The cores a game's threads may run on (`pin_cores`): `"cache"` (the cores with the larger
/// L3 cache), `"p-cores"` (the performance cores of a hybrid processor), a CPU list such as
/// `"0-7,16-23"`, or `"keep"`. Only a game's own profile may set it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum PinCores {
    Keep,
    Cache,
    PCores,
    List(CpuList),
}

impl PinCores {
    /// As written in a profile.
    pub fn key(&self) -> String {
        match self {
            PinCores::Keep => "keep".to_string(),
            PinCores::Cache => "cache".to_string(),
            PinCores::PCores => "p-cores".to_string(),
            PinCores::List(cpus) => cpus.to_string(),
        }
    }

    /// What the setting is asked for. None: nothing.
    pub fn wish(&self) -> Option<String> {
        match self {
            PinCores::Keep => None,
            other => Some(other.key()),
        }
    }
}

impl TryFrom<String> for PinCores {
    type Error = String;

    fn try_from(text: String) -> Result<PinCores, String> {
        match text.as_str() {
            "keep" => Ok(PinCores::Keep),
            "cache" => Ok(PinCores::Cache),
            "p-cores" => Ok(PinCores::PCores),
            list => list.parse().map(PinCores::List).map_err(|error| {
                format!(
                    "{text:?} is no choice of cores ({error}): use \"cache\", \"p-cores\", a CPU \
                     list such as \"0-7,16-23\", or \"keep\""
                )
            }),
        }
    }
}

impl From<PinCores> for String {
    fn from(cores: PinCores) -> String {
        cores.key()
    }
}

/// What applies while one game runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// Steam AppId or lower-case program name.
    pub key: String,
    pub name: String,
    pub x3d_mode: X3dMode,
    pub disable_split_lock: bool,
    pub power_profile: PowerProfile,
    pub scx_scheduler: ScxScheduler,
    /// Only of use together with a scheduler by name.
    pub scx_mode: ScxMode,
    /// No screen blanking or locking while the game runs (logind's idle inhibitor).
    pub inhibit_idle: bool,
    pub nice: Nice,
    pub cpu_weight: CpuWeight,
    pub io_priority: IoPriority,
    pub pin_cores: PinCores,
    pub start: String,
    pub stop: String,
    pub ignore: bool,
    /// The free settings the game gets (`sysfs`, `sysctl`, `units`), by name, with their value. A
    /// setting a layer keeps (`"keep"`) is not here.
    pub free: BTreeMap<String, String>,
}

impl Profile {
    /// The sched_ext scheduler the profile names, if it names one.
    pub fn scx_named(&self) -> Option<&str> {
        match &self.scx_scheduler {
            ScxScheduler::Named(name) => Some(name),
            _ => None,
        }
    }

    /// The settings the profile sets that a sched_ext scheduler decides itself (`nice`,
    /// `cpu_weight`, `pin_cores`, and free settings of the kernel's scheduler). The X3D mode is
    /// none: it is set before the scheduler starts (`schedlock::x3d_reason`).
    pub fn sets_lockable(&self) -> Vec<&str> {
        let mut set = Vec::new();
        if matches!(self.nice, Nice::Value(_)) {
            set.push(tasks::NICE);
        }
        if matches!(self.cpu_weight, CpuWeight::Value(_)) {
            set.push(crate::weight::CPU_WEIGHT);
        }
        if self.pin_cores != PinCores::Keep {
            set.push(tasks::PIN_CORES);
        }
        set.extend(
            self.free
                .keys()
                .map(String::as_str)
                .filter(|name| crate::schedlock::free(name)),
        );
        set
    }

    /// What `scheduler` keeps GameCore from writing of this profile, each with why.
    pub fn locked_by(&self, scheduler: &str) -> BTreeMap<String, String> {
        crate::schedlock::locks(scheduler, self.sets_lockable())
    }

    /// The same for a scheduler that runs without GameCore having started it.
    pub fn locked_by_running(&self, scheduler: &str) -> BTreeMap<String, String> {
        self.sets_lockable()
            .into_iter()
            .filter_map(|setting| {
                let why = crate::schedlock::reason_running(scheduler, setting)?;
                Some((setting.to_string(), why))
            })
            .collect()
    }

    /// What the scheduler the profile names keeps GameCore from writing of it.
    pub fn sched_locks(&self) -> BTreeMap<String, String> {
        self.scx_named()
            .map(|scheduler| self.locked_by(scheduler))
            .unwrap_or_default()
    }

    /// This profile with the settings `names` kept as they are: what GameCore writes. A name
    /// that is no such setting (`sched_ext`) changes nothing.
    pub fn without<'a>(&self, names: impl IntoIterator<Item = &'a String>) -> Profile {
        let mut profile = self.clone();
        for name in names {
            match name.as_str() {
                tasks::NICE => profile.nice = Nice::Keep,
                crate::weight::CPU_WEIGHT => profile.cpu_weight = CpuWeight::Keep,
                tasks::PIN_CORES => profile.pin_cores = PinCores::Keep,
                knobs::X3D_MODE => profile.x3d_mode = X3dMode::Keep,
                free => {
                    profile.free.remove(free);
                }
            }
        }
        profile
    }

    /// What GameCore writes of this profile: without what its own scheduler decides itself.
    pub fn applied(&self) -> Profile {
        self.without(self.sched_locks().keys())
    }

    /// The value the game asks the sched_ext setting for (`knobs::SCHED_EXT`): `none`, or the
    /// scheduler and its mode as `scx_lavd/gaming`. None: the game asks for nothing.
    pub fn scx_wish(&self) -> Option<String> {
        match &self.scx_scheduler {
            ScxScheduler::Keep => None,
            ScxScheduler::None => Some("none".to_string()),
            ScxScheduler::Named(name) => Some(format!("{name}/{}", self.scx_mode.key())),
        }
    }

    /// What it asks the settings of its own threads for (`tasks::NICE` …), in the form
    /// `Tasks` takes: `-5`, `best-effort/0`, `cache`.
    pub fn thread_wishes(&self) -> BTreeMap<String, String> {
        let mut wishes = BTreeMap::new();
        if let Some(nice) = self.nice.wish() {
            wishes.insert(tasks::NICE.to_string(), nice);
        }
        if let Some(prio) = self.io_priority.wish() {
            wishes.insert(tasks::IO_PRIORITY.to_string(), prio);
        }
        if let Some(cores) = self.pin_cores.wish() {
            wishes.insert(tasks::PIN_CORES.to_string(), cores);
        }
        wishes
    }

    /// What the profile asks for, whatever the machine.
    pub fn describe(&self) -> String {
        self.describe_here(&BTreeMap::new())
    }

    /// What it asks the settings for, by the name of the setting (`knobs::X3D_MODE` …, a free
    /// setting by its own name) and in the form the setting takes: what the daemon would write
    /// if this game ran alone.
    pub fn wishes(&self) -> BTreeMap<String, String> {
        let mut wishes = BTreeMap::new();
        if let Some(mode) = self.x3d_mode.sysfs() {
            wishes.insert(knobs::X3D_MODE.to_string(), mode.to_string());
        }
        if self.disable_split_lock {
            wishes.insert(knobs::SPLIT_LOCK.to_string(), "0".to_string());
        }
        if let Some(profile) = self.power_profile.name() {
            wishes.insert(knobs::POWER_PROFILE.to_string(), profile.to_string());
        }
        if let Some(wish) = self.scx_wish() {
            wishes.insert(knobs::SCHED_EXT.to_string(), wish);
        }
        if self.inhibit_idle {
            wishes.insert(
                knobs::IDLE_INHIBITOR.to_string(),
                crate::idle::ON.to_string(),
            );
        }
        wishes.extend(self.free.clone());
        wishes
    }

    /// This profile with what `layer` sets laid over it: the profile a game has while a
    /// temporary override (`overrides.set`) holds. A free setting the layer keeps is left out.
    pub fn with(&self, layer: &Layer) -> Profile {
        let mut profile = self.clone();
        if let Some(mode) = layer.x3d_mode {
            profile.x3d_mode = mode;
        }
        if let Some(off) = layer.disable_split_lock {
            profile.disable_split_lock = off;
        }
        if let Some(power) = layer.power_profile {
            profile.power_profile = power;
        }
        if let Some(scheduler) = &layer.scx_scheduler {
            profile.scx_scheduler = scheduler.clone();
        }
        if let Some(mode) = layer.scx_mode {
            profile.scx_mode = mode;
        }
        if let Some(nice) = layer.nice {
            profile.nice = nice;
        }
        if let Some(weight) = layer.cpu_weight {
            profile.cpu_weight = weight;
        }
        if let Some(priority) = layer.io_priority {
            profile.io_priority = priority;
        }
        if let Some(cores) = &layer.pin_cores {
            profile.pin_cores = cores.clone();
        }
        for (name, value) in &layer.free {
            match value {
                Some(value) => profile.free.insert(name.clone(), value.clone()),
                None => profile.free.remove(name),
            };
        }
        profile
    }

    /// The same on this machine: a setting that is not written here is marked with why
    /// (`Tuner::not_written`, by setting name), as the window marks it.
    pub fn describe_here(&self, not_written: &BTreeMap<String, String>) -> String {
        let mut parts = Vec::new();
        let mut add = |setting: &str, text: String| {
            parts.push(match not_written.get(setting) {
                Some(why) => format!("{text} ({why})"),
                None => text,
            });
        };
        if let Some(mode) = self.x3d_mode.sysfs() {
            add(knobs::X3D_MODE, format!("x3d_mode={mode}"));
        }
        if self.disable_split_lock {
            add(knobs::SPLIT_LOCK, "split-lock mitigation off".to_string());
        }
        if let Some(profile) = self.power_profile.name() {
            add(knobs::POWER_PROFILE, format!("{profile} profile"));
        }
        match &self.scx_scheduler {
            ScxScheduler::Keep => {}
            ScxScheduler::None => add(knobs::SCHED_EXT, "no sched_ext scheduler".to_string()),
            ScxScheduler::Named(name) if self.scx_mode == ScxMode::Auto => {
                add(knobs::SCHED_EXT, format!("{name} scheduler"))
            }
            ScxScheduler::Named(name) => add(
                knobs::SCHED_EXT,
                format!("{name} scheduler ({} mode)", self.scx_mode.key()),
            ),
        }
        if self.inhibit_idle {
            add(knobs::IDLE_INHIBITOR, "no screen blanking".to_string());
        }
        if let Nice::Value(nice) = self.nice {
            add(tasks::NICE, format!("nice {nice}"));
        }
        if let CpuWeight::Value(weight) = self.cpu_weight {
            add(crate::weight::CPU_WEIGHT, format!("CPU weight {weight}"));
        }
        if let IoPriority::Set(prio) = self.io_priority {
            add(tasks::IO_PRIORITY, format!("I/O priority {prio}"));
        }
        match &self.pin_cores {
            PinCores::Keep => {}
            PinCores::Cache => add(
                tasks::PIN_CORES,
                "pinned to the cores with the larger L3 cache".to_string(),
            ),
            PinCores::PCores => add(tasks::PIN_CORES, "pinned to the P-cores".to_string()),
            PinCores::List(cpus) => add(tasks::PIN_CORES, format!("pinned to CPUs {cpus}")),
        }
        for (name, value) in &self.free {
            add(name, format!("{name}={value}"));
        }
        if parts.is_empty() {
            "no changes".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// The settings one profile table sets. `None`: the table says nothing, the value is inherited.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layer {
    pub x3d_mode: Option<X3dMode>,
    pub disable_split_lock: Option<bool>,
    pub power_profile: Option<PowerProfile>,
    pub scx_scheduler: Option<ScxScheduler>,
    pub scx_mode: Option<ScxMode>,
    pub inhibit_idle: Option<bool>,
    pub nice: Option<Nice>,
    pub cpu_weight: Option<CpuWeight>,
    pub io_priority: Option<IoPriority>,
    /// Only in a game's own profile; the configuration refuses it elsewhere.
    pub pin_cores: Option<PinCores>,
    pub start: Option<String>,
    pub stop: Option<String>,
    /// Free settings (`sysfs`, `sysctl`, `units`; see `free.rs`), by name: the value, or None for
    /// `"keep"`, which leaves an inherited one alone. Each is a field of its own when layers
    /// are laid over each other. Only the declarative file may set them.
    pub free: BTreeMap<String, Option<String>>,
}

impl Layer {
    /// A layer that names a sched_ext scheduler and sets itself what that scheduler decides
    /// itself (`schedlock`): refused, with what to do about it. Inherited values are not this
    /// layer's doing; they are not written while the scheduler runs, and said so.
    pub fn sched_conflict(&self) -> Result<(), String> {
        let Some(ScxScheduler::Named(scheduler)) = &self.scx_scheduler else {
            return Ok(());
        };
        let mut set = Vec::new();
        if matches!(self.nice, Some(Nice::Value(_))) {
            set.push(tasks::NICE);
        }
        if matches!(self.cpu_weight, Some(CpuWeight::Value(_))) {
            set.push(crate::weight::CPU_WEIGHT);
        }
        if matches!(&self.pin_cores, Some(cores) if *cores != PinCores::Keep) {
            set.push(tasks::PIN_CORES);
        }
        set.extend(
            self.free
                .iter()
                .filter(|(name, value)| value.is_some() && crate::schedlock::free(name))
                .map(|(name, _)| name.as_str()),
        );
        if set.is_empty() {
            return Ok(());
        }
        let (them, it) = if set.len() == 1 {
            ("it", "it")
        } else {
            ("them", "these")
        };
        Err(format!(
            "scx_scheduler = \"{scheduler}\" and {} in one profile: {scheduler} decides {it} \
             itself, so GameCore would not write {them} - remove {them}, or the scheduler \
             (docs/sched-ext.md)",
            set.join(", ")
        ))
    }

    /// The settings this layer decides, by the name of the setting as [`Profile::wishes`]
    /// names them: `scx_scheduler` and `scx_mode` both decide `sched_ext`. Start and stop
    /// commands are no settings.
    pub fn settings(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        if self.x3d_mode.is_some() {
            names.insert(knobs::X3D_MODE.to_string());
        }
        if self.disable_split_lock.is_some() {
            names.insert(knobs::SPLIT_LOCK.to_string());
        }
        if self.power_profile.is_some() {
            names.insert(knobs::POWER_PROFILE.to_string());
        }
        if self.scx_scheduler.is_some() || self.scx_mode.is_some() {
            names.insert(knobs::SCHED_EXT.to_string());
        }
        if self.nice.is_some() {
            names.insert(tasks::NICE.to_string());
        }
        if self.cpu_weight.is_some() {
            names.insert(crate::weight::CPU_WEIGHT.to_string());
        }
        if self.io_priority.is_some() {
            names.insert(tasks::IO_PRIORITY.to_string());
        }
        if self.pin_cores.is_some() {
            names.insert(tasks::PIN_CORES.to_string());
        }
        names.extend(self.free.keys().cloned());
        names
    }

    #[cfg(feature = "measure")]
    /// What the layer sets, as `key=value` in the words of a profile: `x3d_mode=frequency`,
    /// `/sys/kernel/mm/transparent_hugepage/enabled=madvise`.
    pub fn words(&self) -> String {
        let mut parts = Vec::new();
        if let Some(mode) = self.x3d_mode {
            let mode = mode.sysfs().unwrap_or("keep");
            parts.push(format!("x3d_mode={mode}"));
        }
        if let Some(off) = self.disable_split_lock {
            parts.push(format!("disable_split_lock={off}"));
        }
        if let Some(power) = self.power_profile {
            parts.push(format!("power_profile={}", power.key()));
        }
        if let Some(scheduler) = &self.scx_scheduler {
            parts.push(format!("scx_scheduler={}", scheduler.key()));
        }
        if let Some(mode) = self.scx_mode {
            parts.push(format!("scx_mode={}", mode.key()));
        }
        match self.nice {
            Some(Nice::Value(nice)) => parts.push(format!("nice={nice}")),
            Some(Nice::Keep) => parts.push("nice=keep".to_string()),
            None => {}
        }
        match self.cpu_weight {
            Some(CpuWeight::Value(weight)) => parts.push(format!("cpu_weight={weight}")),
            Some(CpuWeight::Keep) => parts.push("cpu_weight=keep".to_string()),
            None => {}
        }
        if let Some(priority) = self.io_priority {
            parts.push(format!("io_priority={}", priority.key()));
        }
        if let Some(cores) = &self.pin_cores {
            parts.push(format!("pin_cores={}", cores.key()));
        }
        for (name, value) in &self.free {
            parts.push(format!("{name}={}", value.as_deref().unwrap_or("keep")));
        }
        parts.join(", ")
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Origin {
    /// GameCore's built-in value: no profile sets the field.
    #[default]
    Builtin,
    /// The general profile, `[default]`.
    General,
    /// A regex profile, by its name.
    Regex { name: String },
    /// The game's own profile, by its key.
    Game { key: String },
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Builtin => write!(f, "built-in"),
            Origin::General => write!(f, "[default]"),
            Origin::Regex { name } => write!(f, "regex \"{name}\""),
            Origin::Game { key } => write!(f, "game \"{key}\""),
        }
    }
}

/// The layer that decided each setting of a resolved profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldOrigins {
    pub x3d_mode: Origin,
    pub disable_split_lock: Origin,
    pub power_profile: Origin,
    #[serde(default)]
    pub scx_scheduler: Origin,
    #[serde(default)]
    pub scx_mode: Origin,
    #[serde(default)]
    pub inhibit_idle: Origin,
    #[serde(default)]
    pub nice: Origin,
    #[serde(default)]
    pub cpu_weight: Origin,
    #[serde(default)]
    pub io_priority: Origin,
    #[serde(default)]
    pub pin_cores: Origin,
    pub start: Origin,
    pub stop: Origin,
    /// The layer that decided each free setting the game gets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub free: BTreeMap<String, Origin>,
}

/// Why a game has the profile it has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Why {
    /// The profiles that apply to the game, weakest first.
    pub layers: Vec<Origin>,
    /// The layer that decided each setting.
    pub fields: FieldOrigins,
}

impl Why {
    /// The layers in one line: `[default] < regex "wine-games" < game "wow.exe"`.
    pub fn describe(&self) -> String {
        self.layers
            .iter()
            .map(Origin::to_string)
            .collect::<Vec<_>>()
            .join(" < ")
    }

    /// Setting by setting where the value comes from.
    pub fn describe_fields(&self) -> String {
        let fields = &self.fields;
        [
            ("x3d_mode", &fields.x3d_mode),
            ("disable_split_lock", &fields.disable_split_lock),
            ("power_profile", &fields.power_profile),
            ("scx_scheduler", &fields.scx_scheduler),
            ("scx_mode", &fields.scx_mode),
            ("inhibit_idle", &fields.inhibit_idle),
            ("nice", &fields.nice),
            ("cpu_weight", &fields.cpu_weight),
            ("io_priority", &fields.io_priority),
            ("pin_cores", &fields.pin_cores),
            ("start", &fields.start),
            ("stop", &fields.stop),
        ]
        .into_iter()
        .chain(
            fields
                .free
                .iter()
                .map(|(name, origin)| (name.as_str(), origin)),
        )
        .map(|(field, origin)| format!("{field}: {origin}"))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// A profile together with the reason for every part of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub profile: Profile,
    pub why: Why,
}

/// The strongest layer that sets a field decides it; if none does, the built-in value stays.
fn pick<T: Clone>(
    builtin: T,
    layers: &[(Origin, &Layer)],
    field: impl Fn(&Layer) -> Option<&T>,
) -> (T, Origin) {
    layers
        .iter()
        .rev()
        .find_map(|(origin, layer)| field(layer).map(|value| (value.clone(), origin.clone())))
        .unwrap_or((builtin, Origin::Builtin))
}

/// Lay `layers`, weakest first, over the built-in values.
///
/// Without any layer a recognised game gets everything GameCore can do.
pub fn resolve(key: &str, name: &str, ignore: bool, layers: &[(Origin, &Layer)]) -> Resolved {
    let (x3d_mode, x3d_mode_from) = pick(X3dMode::Cache, layers, |l| l.x3d_mode.as_ref());
    let (disable_split_lock, split_lock_from) =
        pick(true, layers, |l| l.disable_split_lock.as_ref());
    let (power_profile, power_profile_from) = pick(PowerProfile::Performance, layers, |l| {
        l.power_profile.as_ref()
    });
    // scheduler and mode are inherited apart: a game may change the mode of [default]'s choice
    let (scx_scheduler, scx_scheduler_from) =
        pick(ScxScheduler::Keep, layers, |l| l.scx_scheduler.as_ref());
    let (scx_mode, scx_mode_from) = pick(ScxMode::Auto, layers, |l| l.scx_mode.as_ref());
    // off unless asked for: keeping the screen on is for games played with a gamepad
    let (inhibit_idle, inhibit_idle_from) = pick(false, layers, |l| l.inhibit_idle.as_ref());
    let (nice, nice_from) = pick(Nice::Keep, layers, |l| l.nice.as_ref());
    let (cpu_weight, cpu_weight_from) = pick(CpuWeight::Keep, layers, |l| l.cpu_weight.as_ref());
    let (io_priority, io_priority_from) =
        pick(IoPriority::Keep, layers, |l| l.io_priority.as_ref());
    let (pin_cores, pin_cores_from) = pick(PinCores::Keep, layers, |l| l.pin_cores.as_ref());
    let (start, start_from) = pick(String::new(), layers, |l| l.start.as_ref());
    let (stop, stop_from) = pick(String::new(), layers, |l| l.stop.as_ref());
    // every free setting is a field of its own; None, "keep", leaves it out
    let names: BTreeSet<&String> = layers.iter().flat_map(|(_, l)| l.free.keys()).collect();
    let mut free = BTreeMap::new();
    let mut free_from = BTreeMap::new();
    for name in names {
        if let (Some(value), origin) = pick(None, layers, |l| l.free.get(name)) {
            free.insert(name.clone(), value);
            free_from.insert(name.clone(), origin);
        }
    }
    Resolved {
        profile: Profile {
            key: key.to_string(),
            name: name.to_string(),
            x3d_mode,
            disable_split_lock,
            power_profile,
            scx_scheduler,
            scx_mode,
            inhibit_idle,
            nice,
            cpu_weight,
            io_priority,
            pin_cores,
            start,
            stop,
            ignore,
            free,
        },
        why: Why {
            layers: layers.iter().map(|(origin, _)| origin.clone()).collect(),
            fields: FieldOrigins {
                x3d_mode: x3d_mode_from,
                disable_split_lock: split_lock_from,
                power_profile: power_profile_from,
                scx_scheduler: scx_scheduler_from,
                scx_mode: scx_mode_from,
                inhibit_idle: inhibit_idle_from,
                nice: nice_from,
                cpu_weight: cpu_weight_from,
                io_priority: io_priority_from,
                pin_cores: pin_cores_from,
                start: start_from,
                stop: stop_from,
                free: free_from,
            },
        },
    }
}

/// The file a profile is written in: the declarative one or the daemon's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The declarative file, `/etc/gamecore/config.toml`.
    #[default]
    Config,
    /// The file the daemon writes, `/var/lib/gamecore/profiles.toml`.
    State,
}

/// What a regex profile's pattern is matched against.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    /// The program name, the same lower-case name a game profile is keyed by.
    #[default]
    Name,
    /// The whole command line: the arguments joined by single spaces.
    Cmdline,
}

/// Upper bound for one compiled pattern, in bytes. Patterns for program names are tiny; this
/// only stops a pattern that would make the daemon allocate without bound.
pub const PATTERN_SIZE_LIMIT: usize = 1 << 20;

/// A profile for every program its pattern matches.
#[derive(Debug, Clone)]
pub struct RegexProfile {
    pub name: String,
    pub pattern: String,
    pub target: Target,
    pub priority: i32,
    /// Matching programs are not games.
    pub ignore: bool,
    pub layer: Layer,
    /// The file it is written in.
    pub source: Source,
    regex: Regex,
}

/// A pattern as it appears in a message: whole if short, else its beginning.
fn shown(pattern: &str) -> String {
    const MAX: usize = 120;
    if pattern.chars().count() <= MAX {
        pattern.to_string()
    } else {
        let start: String = pattern.chars().take(MAX).collect();
        format!("{start}…")
    }
}

impl RegexProfile {
    /// Compile the pattern. The `regex` crate matches in time linear in the text, whatever the
    /// pattern; upper and lower case do not differ unless the pattern says `(?-i)`.
    pub fn new(
        name: String,
        pattern: String,
        target: Target,
        priority: i32,
        ignore: bool,
        layer: Layer,
    ) -> Result<RegexProfile, String> {
        if pattern.is_empty() {
            return Err(format!(
                "regex \"{name}\": the pattern is empty, it would match every program"
            ));
        }
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(true)
            .size_limit(PATTERN_SIZE_LIMIT)
            .build()
            .map_err(|error| match error {
                regex::Error::CompiledTooBig(limit) => format!(
                    "regex \"{name}\": pattern '{}' is too large (more than {limit} bytes once compiled)",
                    shown(&pattern)
                ),
                // the parser's message shows the pattern with a mark at the mistake; only a
                // very long pattern is cut down to its beginning and the verdict
                error if pattern.chars().count() <= 4000 => {
                    format!("regex \"{name}\": invalid pattern: {error}")
                }
                error => format!(
                    "regex \"{name}\": invalid pattern '{}': {}",
                    shown(&pattern),
                    error.to_string().lines().last().unwrap_or_default()
                ),
            })?;
        Ok(RegexProfile {
            name,
            pattern,
            target,
            priority,
            ignore,
            layer,
            source: Source::Config,
            regex,
        })
    }

    /// Does the pattern match this process? `name` is the program name, `cmdline` the
    /// arguments joined by single spaces.
    pub fn matches(&self, name: &str, cmdline: &str) -> bool {
        match self.target {
            Target::Name => self.regex.is_match(name),
            Target::Cmdline => self.regex.is_match(cmdline),
        }
    }

    pub fn origin(&self) -> Origin {
        Origin::Regex {
            name: self.name.clone(),
        }
    }
}

/// The regex profiles of a configuration, in the order they are defined.
#[derive(Debug, Clone, Default)]
pub struct RegexProfiles {
    profiles: Vec<RegexProfile>,
    /// Indices into `profiles` in the order to try them: highest priority first, among equal
    /// priorities the one defined first. The first match in this order is the winner.
    order: Vec<usize>,
    any_cmdline: bool,
}

impl RegexProfiles {
    pub fn new(profiles: Vec<RegexProfile>) -> RegexProfiles {
        let mut order: Vec<usize> = (0..profiles.len()).collect();
        // stable sort: equal priorities stay in the order of definition
        order.sort_by_key(|&index| std::cmp::Reverse(profiles[index].priority));
        let any_cmdline = profiles.iter().any(|p| p.target == Target::Cmdline);
        RegexProfiles {
            profiles,
            order,
            any_cmdline,
        }
    }

    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    pub fn get(&self, index: usize) -> Option<&RegexProfile> {
        self.profiles.get(index)
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.profiles.iter().position(|rule| rule.name == name)
    }

    /// The profiles in the order they are tried.
    pub fn in_order(&self) -> impl Iterator<Item = &RegexProfile> {
        self.order.iter().map(|&index| &self.profiles[index])
    }

    /// The profile that applies to a process: of all that match, the one with the highest
    /// priority, on a tie the one defined first. `name` is the program name, `argv` the
    /// command line. Returns the index for [`RegexProfiles::get`].
    pub fn winner(&self, name: &str, argv: &[String]) -> Option<usize> {
        let cmdline = if self.any_cmdline {
            argv.join(" ")
        } else {
            String::new()
        };
        self.order
            .iter()
            .copied()
            .find(|&index| self.profiles[index].matches(name, &cmdline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_without_effect_here_is_marked_in_the_description() {
        let profile = Profile {
            key: "wow.exe".to_string(),
            name: "World of Warcraft".to_string(),
            x3d_mode: X3dMode::Cache,
            disable_split_lock: true,
            power_profile: PowerProfile::Performance,
            scx_scheduler: ScxScheduler::Keep,
            scx_mode: ScxMode::Auto,
            inhibit_idle: false,
            nice: Nice::Keep,
            cpu_weight: CpuWeight::Keep,
            io_priority: IoPriority::Keep,
            pin_cores: PinCores::Keep,
            start: String::new(),
            stop: String::new(),
            ignore: false,
            free: BTreeMap::new(),
        };
        let plain = "x3d_mode=cache, split-lock mitigation off, performance profile";
        assert_eq!(profile.describe(), plain);
        assert_eq!(profile.describe_here(&BTreeMap::new()), plain);
        let left_alone = BTreeMap::from([(
            "split_lock_mitigate".to_string(),
            "no effect here, not written".to_string(),
        )]);
        assert_eq!(
            profile.describe_here(&left_alone),
            "x3d_mode=cache, split-lock mitigation off (no effect here, not written), performance profile"
        );
        // a setting the profile leaves alone is not named, whatever the machine
        let keep = Profile {
            disable_split_lock: false,
            ..profile
        };
        assert_eq!(
            keep.describe_here(&left_alone),
            "x3d_mode=cache, performance profile"
        );

        // the scheduler and the free settings the same way, by the names the daemon writes
        let more = Profile {
            x3d_mode: X3dMode::Keep,
            disable_split_lock: false,
            power_profile: PowerProfile::Keep,
            scx_scheduler: ScxScheduler::Named("scx_lavd".to_string()),
            scx_mode: ScxMode::Gaming,
            free: BTreeMap::from([
                ("vm.compaction_proactiveness".to_string(), "0".to_string()),
                (
                    "/sys/kernel/mm/transparent_hugepage/enabled".to_string(),
                    "always".to_string(),
                ),
            ]),
            ..keep
        };
        assert_eq!(
            more.wishes(),
            BTreeMap::from([
                ("sched_ext".to_string(), "scx_lavd/gaming".to_string()),
                ("vm.compaction_proactiveness".to_string(), "0".to_string()),
                (
                    "/sys/kernel/mm/transparent_hugepage/enabled".to_string(),
                    "always".to_string()
                ),
            ])
        );
        let not_written = BTreeMap::from([
            (
                "sched_ext".to_string(),
                "not available here, not written".to_string(),
            ),
            (
                "vm.compaction_proactiveness".to_string(),
                "not available here, not written".to_string(),
            ),
        ]);
        assert_eq!(
            more.describe_here(&not_written),
            "scx_lavd scheduler (gaming mode) (not available here, not written), \
             /sys/kernel/mm/transparent_hugepage/enabled=always, \
             vm.compaction_proactiveness=0 (not available here, not written)"
        );
    }

    fn layer(
        x3d_mode: Option<X3dMode>,
        power_profile: Option<PowerProfile>,
        start: Option<&str>,
    ) -> Layer {
        Layer {
            x3d_mode,
            power_profile,
            start: start.map(str::to_string),
            ..Layer::default()
        }
    }

    fn regex(name: &str, pattern: &str, target: Target, priority: i32) -> RegexProfile {
        RegexProfile::new(
            name.to_string(),
            pattern.to_string(),
            target,
            priority,
            false,
            Layer::default(),
        )
        .unwrap()
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn without_layers_the_built_in_values_apply() {
        let resolved = resolve("1", "1", false, &[]);
        let profile = &resolved.profile;
        assert_eq!(profile.x3d_mode, X3dMode::Cache);
        assert!(profile.disable_split_lock);
        assert_eq!(profile.power_profile, PowerProfile::Performance);
        assert_eq!((profile.start.as_str(), profile.stop.as_str()), ("", ""));
        assert_eq!(resolved.why, Why::default());
        assert_eq!(resolved.why.fields.x3d_mode, Origin::Builtin);
    }

    #[test]
    fn layers_override_field_by_field_and_the_origin_is_kept() {
        let general = layer(
            Some(X3dMode::Keep),
            Some(PowerProfile::Balanced),
            Some("general"),
        );
        let rule = layer(Some(X3dMode::Frequency), None, None);
        let game = layer(None, None, Some("game"));
        let wine = Origin::Regex {
            name: "wine".to_string(),
        };
        let wow = Origin::Game {
            key: "wow.exe".to_string(),
        };
        let resolved = resolve(
            "wow.exe",
            "WoW",
            false,
            &[
                (Origin::General, &general),
                (wine.clone(), &rule),
                (wow.clone(), &game),
            ],
        );
        let profile = &resolved.profile;
        // x3d_mode: the regex profile overrides [default], the game says nothing
        assert_eq!(profile.x3d_mode, X3dMode::Frequency);
        // power_profile: only [default] sets it
        assert_eq!(profile.power_profile, PowerProfile::Balanced);
        // start: the game overrides [default]
        assert_eq!(profile.start, "game");
        // nobody sets these two
        assert!(profile.disable_split_lock);
        assert_eq!(profile.stop, "");

        let why = &resolved.why;
        assert_eq!(why.layers, [Origin::General, wine.clone(), wow.clone()]);
        assert_eq!(why.fields.x3d_mode, wine);
        assert_eq!(why.fields.power_profile, Origin::General);
        assert_eq!(why.fields.start, wow);
        assert_eq!(why.fields.disable_split_lock, Origin::Builtin);
        assert_eq!(why.fields.stop, Origin::Builtin);
        assert_eq!(
            why.describe(),
            "[default] < regex \"wine\" < game \"wow.exe\""
        );
        assert_eq!(
            why.describe_fields(),
            "x3d_mode: regex \"wine\", disable_split_lock: built-in, power_profile: [default], \
             scx_scheduler: built-in, scx_mode: built-in, inhibit_idle: built-in, nice: built-in, cpu_weight: built-in, io_priority: built-in, pin_cores: built-in, start: game \"wow.exe\", stop: built-in"
        );
    }

    #[test]
    fn a_power_profile_is_spelled_as_power_profiles_daemon_spells_it() {
        for (text, profile) in [
            ("performance", PowerProfile::Performance),
            ("balanced", PowerProfile::Balanced),
            ("power-saver", PowerProfile::PowerSaver),
            ("keep", PowerProfile::Keep),
        ] {
            let json = format!("\"{text}\"");
            assert_eq!(
                serde_json::from_str::<PowerProfile>(&json).unwrap(),
                profile
            );
            assert_eq!(serde_json::to_string(&profile).unwrap(), json);
            assert_eq!(profile.key(), text);
        }
        for wrong in [
            "\"power_saver\"",
            "\"powersave\"",
            "\"Performance\"",
            "true",
            "\"\"",
        ] {
            assert!(
                serde_json::from_str::<PowerProfile>(wrong).is_err(),
                "{wrong}"
            );
        }
        assert_eq!(
            PowerProfile::NAMES.map(Some),
            [
                PowerProfile::Performance,
                PowerProfile::Balanced,
                PowerProfile::PowerSaver
            ]
            .map(PowerProfile::name)
        );
        assert_eq!(PowerProfile::Keep.name(), None);
        assert_eq!(PowerProfile::PowerSaver.name(), Some("power-saver"));
        assert_eq!(
            PowerProfile::from_performance(true),
            PowerProfile::Performance
        );
        assert_eq!(PowerProfile::from_performance(false), PowerProfile::Keep);
    }

    #[test]
    fn of_several_wishes_for_the_power_profile_the_strongest_wins() {
        use PowerProfile::*;
        assert_eq!(PowerProfile::strongest([]), Keep);
        assert_eq!(PowerProfile::strongest([Keep, Keep]), Keep);
        assert_eq!(PowerProfile::strongest([Keep, PowerSaver]), PowerSaver);
        assert_eq!(
            PowerProfile::strongest([PowerSaver, Balanced, Keep]),
            Balanced
        );
        assert_eq!(
            PowerProfile::strongest([Balanced, Performance, PowerSaver]),
            Performance
        );
    }

    #[test]
    fn the_power_profile_is_named_in_the_description_unless_it_is_kept() {
        let with = |power_profile| {
            let layer = layer(Some(X3dMode::Keep), Some(power_profile), None);
            let mut profile = resolve("1", "1", false, &[(Origin::General, &layer)]).profile;
            profile.disable_split_lock = false;
            profile.describe()
        };
        assert_eq!(with(PowerProfile::Performance), "performance profile");
        assert_eq!(with(PowerProfile::Balanced), "balanced profile");
        assert_eq!(with(PowerProfile::PowerSaver), "power-saver profile");
        assert_eq!(with(PowerProfile::Keep), "no changes");
    }

    #[test]
    fn a_sched_ext_scheduler_is_a_name_none_or_keep_and_keep_is_built_in() {
        let profile = resolve("1", "1", false, &[]).profile;
        assert_eq!(profile.scx_scheduler, ScxScheduler::Keep);
        assert_eq!(profile.scx_mode, ScxMode::Auto);
        assert_eq!(profile.scx_wish(), None, "keep asks for nothing");

        for (text, scheduler) in [
            ("keep", ScxScheduler::Keep),
            ("none", ScxScheduler::None),
            ("scx_lavd", ScxScheduler::Named("scx_lavd".to_string())),
            // no fixed list: any name scx_loader may know is a name
            (
                "scx_new-one2",
                ScxScheduler::Named("scx_new-one2".to_string()),
            ),
        ] {
            let json = serde_json::to_string(&scheduler).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(
                serde_json::from_str::<ScxScheduler>(&json).unwrap(),
                scheduler
            );
        }
        for wrong in ["", "scx lavd", "Keep", "NONE", "scx_lavd/gaming", "a\"b"] {
            let error = serde_json::from_str::<ScxScheduler>(&format!("{wrong:?}"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("scheduler"), "{wrong:?}: {error}");
        }
        let long = "s".repeat(65);
        assert!(serde_json::from_str::<ScxScheduler>(&format!("{long:?}")).is_err());
    }

    #[test]
    fn a_sched_ext_mode_is_spelled_as_scxctl_spells_it_and_numbered_as_on_the_bus() {
        for (text, mode, number) in [
            ("auto", ScxMode::Auto, 0),
            ("gaming", ScxMode::Gaming, 1),
            ("powersave", ScxMode::PowerSave, 2),
            ("lowlatency", ScxMode::LowLatency, 3),
            ("server", ScxMode::Server, 4),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), format!("\"{text}\""));
            assert_eq!(mode.key(), text);
            assert_eq!(mode.number(), number);
            assert_eq!(ScxMode::from_number(number), Some(mode));
            assert_eq!(text.parse::<ScxMode>(), Ok(mode));
        }
        assert_eq!(ScxMode::from_number(5), None);
        assert!("power-save".parse::<ScxMode>().is_err());
        assert!(serde_json::from_str::<ScxMode>("\"Gaming\"").is_err());
        assert_eq!(ScxMode::ALL.len(), 5);
    }

    #[test]
    fn the_sched_ext_wish_joins_scheduler_and_mode_and_both_are_inherited_apart() {
        let general = Layer {
            scx_scheduler: Some(ScxScheduler::Named("scx_lavd".to_string())),
            scx_mode: Some(ScxMode::Gaming),
            ..Layer::default()
        };
        let game = Layer {
            scx_mode: Some(ScxMode::LowLatency),
            ..Layer::default()
        };
        let key = Origin::Game {
            key: "a.exe".to_string(),
        };
        let resolved = resolve(
            "a.exe",
            "a.exe",
            false,
            &[(Origin::General, &general), (key.clone(), &game)],
        );
        let profile = &resolved.profile;
        assert_eq!(profile.scx_wish().as_deref(), Some("scx_lavd/lowlatency"));
        assert_eq!(resolved.why.fields.scx_scheduler, Origin::General);
        assert_eq!(resolved.why.fields.scx_mode, key);

        // none stops a scheduler whatever the mode says; the value is the same for every mode
        let mut none = profile.clone();
        none.scx_scheduler = ScxScheduler::None;
        assert_eq!(none.scx_wish().as_deref(), Some("none"));
        none.scx_mode = ScxMode::Server;
        assert_eq!(none.scx_wish().as_deref(), Some("none"));
    }

    #[test]
    fn the_sched_ext_scheduler_is_named_in_the_description_unless_it_is_kept() {
        let with = |scheduler: ScxScheduler, mode: Option<ScxMode>| {
            let layer = Layer {
                x3d_mode: Some(X3dMode::Keep),
                disable_split_lock: Some(false),
                power_profile: Some(PowerProfile::Keep),
                scx_scheduler: Some(scheduler),
                scx_mode: mode,
                ..Layer::default()
            };
            resolve("1", "1", false, &[(Origin::General, &layer)])
                .profile
                .describe()
        };
        let lavd = || ScxScheduler::Named("scx_lavd".to_string());
        assert_eq!(with(lavd(), None), "scx_lavd scheduler");
        assert_eq!(
            with(lavd(), Some(ScxMode::Gaming)),
            "scx_lavd scheduler (gaming mode)"
        );
        assert_eq!(
            with(ScxScheduler::None, Some(ScxMode::Gaming)),
            "no sched_ext scheduler"
        );
        assert_eq!(
            with(ScxScheduler::Keep, Some(ScxMode::Gaming)),
            "no changes"
        );
    }

    #[test]
    fn a_value_equal_to_the_inherited_one_still_counts_as_set() {
        // the origin says who decided, even when the decision changes nothing
        let general = layer(Some(X3dMode::Cache), None, None);
        let resolved = resolve("1", "1", false, &[(Origin::General, &general)]);
        assert_eq!(resolved.why.fields.x3d_mode, Origin::General);
    }

    #[test]
    fn origin_has_a_stable_json_form() {
        let why = Why {
            layers: vec![
                Origin::General,
                Origin::Regex {
                    name: "wine".to_string(),
                },
            ],
            fields: FieldOrigins::default(),
        };
        let json = serde_json::to_value(&why).unwrap();
        assert_eq!(
            json["layers"],
            serde_json::json!([{"kind": "general"}, {"kind": "regex", "name": "wine"}])
        );
        assert_eq!(
            json["fields"]["x3d_mode"],
            serde_json::json!({"kind": "builtin"})
        );
        assert_eq!(serde_json::from_value::<Why>(json).unwrap(), why);
    }

    #[test]
    fn the_highest_priority_wins_and_a_tie_goes_to_the_first_defined() {
        let profiles = RegexProfiles::new(vec![
            regex("exe", r"\.exe$", Target::Name, 0),
            regex("wow-low", "^wow", Target::Name, 0),
            regex("wow-high", "^wow", Target::Name, 5),
            regex("wow-high-later", "^wow", Target::Name, 5),
            regex("negative", ".", Target::Name, -1),
        ]);
        let name = |name: &str| {
            profiles
                .winner(name, &[])
                .map(|index| profiles.get(index).unwrap().name.as_str())
        };
        // three profiles match with priority 5, 5 and 0: the first of the two highest wins
        assert_eq!(name("wow.exe"), Some("wow-high"));
        // "exe" and "negative" match: the higher priority wins although ...
        assert_eq!(name("diablo.exe"), Some("exe"));
        // ... the catch-all applies to everything else
        assert_eq!(name("factorio"), Some("negative"));
        assert_eq!(RegexProfiles::default().winner("factorio", &[]), None);
    }

    #[test]
    fn a_pattern_sees_the_name_or_the_whole_command_line() {
        let profiles = RegexProfiles::new(vec![
            regex("by-path", r"\\Blizzard\\", Target::Cmdline, 0),
            regex("by-name", "^wow", Target::Name, 0),
            regex("by-argument", " -launcherlogin$", Target::Cmdline, 0),
        ]);
        let winner = |name: &str, args: &[&str]| profiles.winner(name, &argv(args));
        assert_eq!(
            winner("wow.exe", &[r"C:\Games\Blizzard\Wow.exe", "-x"]),
            Some(0)
        );
        // the name pattern does not see the path, the path pattern does not see the name
        assert_eq!(winner("wow.exe", &[r"C:\Games\Wow.exe"]), Some(1));
        assert_eq!(winner("blizzard", &["/usr/bin/other"]), None);
        // arguments are joined by one space each
        assert_eq!(
            winner("hots.exe", &[r"C:\Hots.exe", "-launcherlogin"]),
            Some(2)
        );
    }

    #[test]
    fn case_does_not_matter_unless_the_pattern_says_so() {
        let profiles = RegexProfiles::new(vec![
            regex("strict", "(?-i)Wow", Target::Cmdline, 0),
            regex("loose", "^WoW\\.EXE$", Target::Name, 0),
            regex("umlaut", "ÄRGER", Target::Name, 0),
        ]);
        // names arrive in lower case; a pattern written with capitals still matches
        assert_eq!(profiles.winner("wow.exe", &argv(&[r"C:\wow.exe"])), Some(1));
        assert_eq!(profiles.winner("wow.exe", &argv(&[r"C:\Wow.exe"])), Some(0));
        assert_eq!(profiles.winner("kein ärger.exe", &[]), Some(2));
    }

    #[test]
    fn an_invalid_pattern_is_an_error_that_names_profile_and_pattern() {
        let error = |pattern: &str| {
            RegexProfile::new(
                "wine".to_string(),
                pattern.to_string(),
                Target::Name,
                0,
                false,
                Layer::default(),
            )
            .unwrap_err()
        };
        let unclosed = error(r"(\.exe$");
        assert!(unclosed.contains("regex \"wine\""), "{unclosed}");
        assert!(unclosed.contains(r"(\.exe$"), "{unclosed}");
        assert!(unclosed.contains("unclosed group"), "{unclosed}");
        // look-around needs backtracking, which the linear-time engine does not have
        let lookahead = error(r"^(?!steam).*\.exe$");
        assert!(lookahead.contains("look-around"), "{lookahead}");
        assert!(error("").contains("empty"));
        // a pattern over several lines is shown with the mistake marked
        let verbose = error("(?x) ^(\n  wow | [ ]helper\n)$");
        assert!(
            verbose.contains("regex \"wine\"") && verbose.contains("  wow | [ ]helper"),
            "{verbose}"
        );
    }

    #[test]
    fn a_pattern_that_compiles_too_large_is_rejected() {
        let error = RegexProfile::new(
            "huge".to_string(),
            r"\w{4000}".to_string(),
            Target::Name,
            0,
            false,
            Layer::default(),
        )
        .unwrap_err();
        assert!(error.contains("regex \"huge\""), "{error}");
        assert!(error.contains("too large"), "{error}");
        assert!(error.contains(r"\w{4000}"), "{error}");
        // a long pattern is shortened in the message
        let long = format!("({}", "a".repeat(5000));
        let error = RegexProfile::new(
            "long".to_string(),
            long,
            Target::Name,
            0,
            false,
            Layer::default(),
        )
        .unwrap_err();
        assert!(error.len() < 1000, "{}", error.len());
        assert!(
            error.contains("regex \"long\"") && error.contains("unclosed group"),
            "{error}"
        );
    }
}

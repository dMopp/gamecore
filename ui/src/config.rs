//! The configuration file, read for showing it: the profiles as they are written, and how they
//! lie over each other.
//!
//! The daemon decides what is valid (`gamecore check`). This reader is deliberately lenient: it
//! takes what it understands and leaves the verdict to the daemon.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::model::Origin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum X3dMode {
    Cache,
    Frequency,
    Keep,
}

impl fmt::Display for X3dMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            X3dMode::Cache => "cache",
            X3dMode::Frequency => "frequency",
            X3dMode::Keep => "keep",
        })
    }
}

/// The power profile a game gets, by the name power-profiles-daemon gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerProfile {
    Performance,
    Balanced,
    PowerSaver,
    /// Leave the profile as it is.
    Keep,
}

impl PowerProfile {
    /// The profiles power-profiles-daemon knows. `Keep` is not one of them.
    pub const NAMED: [PowerProfile; 3] = [
        PowerProfile::Performance,
        PowerProfile::Balanced,
        PowerProfile::PowerSaver,
    ];

    /// What `performance = true|false` means: the key from before the profile could be chosen,
    /// which could only switch to the performance profile or leave the profile alone.
    pub fn from_switch(performance: bool) -> PowerProfile {
        if performance {
            PowerProfile::Performance
        } else {
            PowerProfile::Keep
        }
    }

    /// The same choice as `performance = true|false`, if that key can say it.
    pub fn as_switch(self) -> Option<bool> {
        match self {
            PowerProfile::Performance => Some(true),
            PowerProfile::Keep => Some(false),
            PowerProfile::Balanced | PowerProfile::PowerSaver => None,
        }
    }
}

impl fmt::Display for PowerProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PowerProfile::Performance => "performance",
            PowerProfile::Balanced => "balanced",
            PowerProfile::PowerSaver => "power-saver",
            PowerProfile::Keep => "keep",
        })
    }
}

/// The mode scx_loader starts a sched_ext scheduler in, by the word scxctl uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScxMode {
    Auto,
    Gaming,
    PowerSave,
    LowLatency,
    Server,
}

impl ScxMode {
    pub const ALL: [ScxMode; 5] = [
        ScxMode::Auto,
        ScxMode::Gaming,
        ScxMode::PowerSave,
        ScxMode::LowLatency,
        ScxMode::Server,
    ];
}

impl fmt::Display for ScxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ScxMode::Auto => "auto",
            ScxMode::Gaming => "gaming",
            ScxMode::PowerSave => "powersave",
            ScxMode::LowLatency => "lowlatency",
            ScxMode::Server => "server",
        })
    }
}

/// What a profile's `scx_scheduler` asks for: a scheduler by the name scx_loader gives it,
/// `none` (no sched_ext scheduler while the game runs) or `keep`.
pub const SCX_NONE: &str = "none";
pub const SCX_KEEP: &str = "keep";

/// The CPU priority a profile asks for (`nice`): a nice value from -20 (highest) to 19, or
/// leaving the priority alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nice {
    Keep,
    Value(i32),
}

impl Nice {
    pub const MIN: i32 = -20;
    pub const MAX: i32 = 19;
}

impl Serialize for Nice {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Nice::Keep => serializer.serialize_str(KEEP),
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
                f.write_str("a nice value or \"keep\"")
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Nice, E> {
                match text {
                    KEEP => Ok(Nice::Keep),
                    other => Err(E::custom(format!("{other:?} is no nice value"))),
                }
            }
            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<Nice, E> {
                i32::try_from(number)
                    .map(Nice::Value)
                    .map_err(|_| E::custom(format!("{number} is no nice value")))
            }
            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Nice, E> {
                self.visit_i64(i64::try_from(number).unwrap_or(i64::MAX))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The CPU weight of the game's systemd unit (`cpu_weight`): 1 to 10000, or leaving it alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuWeight {
    Keep,
    Value(u32),
}

impl CpuWeight {
    pub const MIN: u32 = 1;
    pub const MAX: u32 = 10000;
}

impl Serialize for CpuWeight {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            CpuWeight::Keep => serializer.serialize_str(KEEP),
            CpuWeight::Value(nice) => serializer.serialize_u64(u64::from(*nice)),
        }
    }
}

impl<'de> Deserialize<'de> for CpuWeight {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<CpuWeight, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = CpuWeight;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a CPU weight or \"keep\"")
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<CpuWeight, E> {
                match text {
                    KEEP => Ok(CpuWeight::Keep),
                    other => Err(E::custom(format!("{other:?} is no CPU weight"))),
                }
            }
            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<CpuWeight, E> {
                u32::try_from(number)
                    .map(CpuWeight::Value)
                    .map_err(|_| E::custom(format!("{number} is no CPU weight")))
            }
            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<CpuWeight, E> {
                self.visit_i64(i64::try_from(number).unwrap_or(i64::MAX))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// What `io_priority` and `pin_cores` take besides their values: leaving them alone.
pub const THREADS_KEEP: &str = "keep";

/// The settings one profile table sets. `None`: the table says nothing, the value is inherited.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(from = "WrittenLayer")]
pub struct Layer {
    pub x3d_mode: Option<X3dMode>,
    pub disable_split_lock: Option<bool>,
    pub power_profile: Option<PowerProfile>,
    pub scx_scheduler: Option<String>,
    pub scx_mode: Option<ScxMode>,
    pub inhibit_idle: Option<bool>,
    /// The CPU priority of the game's threads.
    pub nice: Option<Nice>,
    /// The CPU weight of the systemd unit the game runs in.
    pub cpu_weight: Option<CpuWeight>,
    /// Their I/O priority as the daemon writes it: `best-effort/0`, `realtime/4`, `idle`,
    /// `keep`.
    pub io_priority: Option<String>,
    /// The cores they may run on: `cache`, `p-cores`, a CPU list, `keep`. Only in a game's
    /// own profile.
    pub pin_cores: Option<String>,
    pub start: Option<String>,
    pub stop: Option<String>,
    /// Free settings (`sysfs`, `sysctl`, `units`), by name, with the value as written; `"keep"` leaves
    /// an inherited one alone. Outside the declarative file a choice among what it offers.
    pub free: BTreeMap<String, String>,
}

/// The value of a free setting: text, or a whole number as the file may write it.
#[derive(Debug, Clone, PartialEq)]
pub struct FreeValue(pub String);

impl<'de> Deserialize<'de> for FreeValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<FreeValue, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = FreeValue;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a text or a whole number")
            }
            fn visit_str<E>(self, text: &str) -> Result<FreeValue, E> {
                Ok(FreeValue(text.to_string()))
            }
            fn visit_i64<E>(self, number: i64) -> Result<FreeValue, E> {
                Ok(FreeValue(number.to_string()))
            }
            fn visit_u64<E>(self, number: u64) -> Result<FreeValue, E> {
                Ok(FreeValue(number.to_string()))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The value that leaves an inherited free setting alone.
pub const KEEP: &str = "keep";

/// The table a free setting is written in: `sysfs` for a path, `units` for a systemd unit
/// (a name that ends in `.service`, `.scope` or `.slice`), `sysctl` for a dotted name.
pub fn free_kind(name: &str) -> &'static str {
    if name.starts_with('/') {
        "sysfs"
    } else if is_unit(name) {
        "units"
    } else {
        "sysctl"
    }
}

/// Is this the name of a systemd unit, as the table `units` names them?
pub fn is_unit(name: &str) -> bool {
    !name.starts_with('/')
        && [".service", ".scope", ".slice"]
            .iter()
            .any(|kind| name.len() > kind.len() && name.ends_with(kind))
}

/// Is this the name of a free setting, as the daemon reports settings?
pub fn is_free(name: &str) -> bool {
    name.starts_with('/') || name.contains('.')
}

/// A profile table as it may be written: with `power_profile`, or with `performance` as
/// before that key existed. Where a table has both, `power_profile` is the one shown.
#[derive(Deserialize)]
struct WrittenLayer {
    x3d_mode: Option<X3dMode>,
    disable_split_lock: Option<bool>,
    power_profile: Option<PowerProfile>,
    performance: Option<bool>,
    scx_scheduler: Option<String>,
    scx_mode: Option<ScxMode>,
    inhibit_idle: Option<bool>,
    nice: Option<Nice>,
    cpu_weight: Option<CpuWeight>,
    io_priority: Option<String>,
    pin_cores: Option<String>,
    start: Option<String>,
    stop: Option<String>,
    sysfs: Option<BTreeMap<String, FreeValue>>,
    sysctl: Option<BTreeMap<String, FreeValue>>,
    units: Option<BTreeMap<String, FreeValue>>,
}

impl From<WrittenLayer> for Layer {
    fn from(written: WrittenLayer) -> Layer {
        Layer {
            x3d_mode: written.x3d_mode,
            disable_split_lock: written.disable_split_lock,
            power_profile: written
                .power_profile
                .or(written.performance.map(PowerProfile::from_switch)),
            scx_scheduler: written.scx_scheduler,
            scx_mode: written.scx_mode,
            inhibit_idle: written.inhibit_idle,
            nice: written.nice,
            cpu_weight: written.cpu_weight,
            io_priority: written.io_priority,
            pin_cores: written.pin_cores,
            start: written.start,
            stop: written.stop,
            free: [written.sysfs, written.sysctl, written.units]
                .into_iter()
                .flatten()
                .flatten()
                .map(|(name, value)| (name, value.0))
                .collect(),
        }
    }
}

impl Layer {
    pub fn is_empty(&self) -> bool {
        *self == Layer::default()
    }
}

/// What a regex profile's pattern is matched against.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    #[default]
    Name,
    Cmdline,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RegexProfile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub target: Target,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub ignore: bool,
    #[serde(flatten)]
    pub layer: Layer,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct GameProfile {
    /// The display name, if the profile gives one.
    pub name: Option<String>,
    #[serde(default)]
    pub ignore: bool,
    #[serde(flatten)]
    pub layer: Layer,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    #[serde(default = "one")]
    pub version: i64,
    #[serde(default = "default_poll_interval")]
    pub poll_interval: f64,
    #[serde(default = "default_grace")]
    pub grace: f64,
    #[serde(default = "default_min_uid")]
    pub min_uid: u32,
    #[serde(default = "yes")]
    pub detect_steam: bool,
    #[serde(default = "yes")]
    pub steam_non_games: bool,
    #[serde(default)]
    pub force_settings: Vec<String>,
    /// What the configuration says free settings are for, by name.
    #[serde(default)]
    pub descriptions: BTreeMap<String, String>,
    /// The general profile, `[default]`.
    #[serde(default, rename = "default")]
    pub general: Layer,
    /// The regex profiles, `[[regex]]`, in the order of the file.
    #[serde(default)]
    pub regex: Vec<RegexProfile>,
    /// The game profiles, `[games.<key>]`, by key as written.
    #[serde(default)]
    pub games: BTreeMap<String, GameProfile>,
}

fn one() -> i64 {
    1
}
fn default_poll_interval() -> f64 {
    3.0
}
fn default_grace() -> f64 {
    5.0
}
fn default_min_uid() -> u32 {
    1000
}
fn yes() -> bool {
    true
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|error| error.to_string())
    }

    /// The regex profiles in the order they are tried: highest priority first, among equal
    /// priorities the one defined first. The first that matches wins.
    pub fn regex_in_order(&self) -> Vec<&RegexProfile> {
        let mut order: Vec<&RegexProfile> = self.regex.iter().collect();
        // stable: equal priorities stay in the order of the file
        order.sort_by_key(|profile| std::cmp::Reverse(profile.priority));
        order
    }

    /// The layer an origin names, if this configuration has it.
    pub fn layer(&self, origin: &Origin) -> Option<&Layer> {
        match origin {
            Origin::Builtin => None,
            Origin::General => Some(&self.general),
            Origin::Regex { name } => self
                .regex
                .iter()
                .find(|profile| &profile.name == name)
                .map(|profile| &profile.layer),
            Origin::Game { key } => self.game(key).map(|game| &game.layer),
        }
    }

    /// The game profile for a key; keys do not differ by case.
    pub fn game(&self, key: &str) -> Option<&GameProfile> {
        self.games
            .iter()
            .find(|(written, _)| written.to_lowercase() == key.to_lowercase())
            .map(|(_, game)| game)
    }
}

/// Is the key a Steam AppId (digits only)?
pub fn is_appid(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit())
}

/// A value together with the layer that decided it.
#[derive(Debug, Clone, PartialEq)]
pub struct Decided<T> {
    pub value: T,
    pub origin: Origin,
}

/// A profile after laying its layers over each other.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub x3d_mode: Decided<X3dMode>,
    pub disable_split_lock: Decided<bool>,
    pub power_profile: Decided<PowerProfile>,
    pub scx_scheduler: Decided<String>,
    pub scx_mode: Decided<ScxMode>,
    pub inhibit_idle: Decided<bool>,
    pub nice: Decided<Nice>,
    pub cpu_weight: Decided<CpuWeight>,
    pub io_priority: Decided<String>,
    pub pin_cores: Decided<String>,
    pub start: Decided<String>,
    pub stop: Decided<String>,
    /// The free settings the profile gets, by name; one a layer keeps is not here.
    pub free: BTreeMap<String, Decided<String>>,
}

fn pick<T: Clone>(
    builtin: T,
    layers: &[(Origin, &Layer)],
    field: impl Fn(&Layer) -> Option<&T>,
) -> Decided<T> {
    layers
        .iter()
        .rev()
        .find_map(|(origin, layer)| {
            field(layer).map(|value| Decided {
                value: value.clone(),
                origin: origin.clone(),
            })
        })
        .unwrap_or(Decided {
            value: builtin,
            origin: Origin::Builtin,
        })
}

/// Lay `layers`, weakest first, over GameCore's built-in values, field by field: the strongest
/// layer that sets a field decides it. Without any layer a game gets everything GameCore can do.
pub fn resolve(layers: &[(Origin, &Layer)]) -> Effective {
    Effective {
        x3d_mode: pick(X3dMode::Cache, layers, |l| l.x3d_mode.as_ref()),
        disable_split_lock: pick(true, layers, |l| l.disable_split_lock.as_ref()),
        power_profile: pick(PowerProfile::Performance, layers, |l| {
            l.power_profile.as_ref()
        }),
        scx_scheduler: pick(SCX_KEEP.to_string(), layers, |l| l.scx_scheduler.as_ref()),
        scx_mode: pick(ScxMode::Auto, layers, |l| l.scx_mode.as_ref()),
        // off unless a profile asks for it
        inhibit_idle: pick(false, layers, |l| l.inhibit_idle.as_ref()),
        nice: pick(Nice::Keep, layers, |l| l.nice.as_ref()),
        cpu_weight: pick(CpuWeight::Keep, layers, |l| l.cpu_weight.as_ref()),
        io_priority: pick(THREADS_KEEP.to_string(), layers, |l| l.io_priority.as_ref()),
        pin_cores: pick(THREADS_KEEP.to_string(), layers, |l| l.pin_cores.as_ref()),
        start: pick(String::new(), layers, |l| l.start.as_ref()),
        stop: pick(String::new(), layers, |l| l.stop.as_ref()),
        free: layers
            .iter()
            .flat_map(|(_, layer)| layer.free.keys())
            .filter_map(|name| {
                let decided = pick(String::new(), layers, |l| l.free.get(name));
                (decided.value != KEEP).then(|| (name.clone(), decided))
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../config.example.toml");

    fn regex(name: &str) -> Origin {
        Origin::Regex {
            name: name.to_string(),
        }
    }

    fn game(key: &str) -> Origin {
        Origin::Game {
            key: key.to_string(),
        }
    }

    #[test]
    fn the_example_configuration_is_read() {
        let config = Config::parse(EXAMPLE).unwrap();
        assert_eq!(config.version, 1);
        assert_eq!(config.general.x3d_mode, Some(X3dMode::Cache));
        assert_eq!(config.regex.len(), 2);
        assert_eq!(config.regex[1].name, "launchers");
        assert!(config.regex[1].ignore);
        assert!(config.regex[1].layer.is_empty());
        assert_eq!(config.games["427520"].name.as_deref(), Some("Factorio"));
        assert!(config.games["431960"].ignore);
    }

    #[test]
    fn an_empty_file_is_the_default_configuration() {
        let config = Config::parse("").unwrap();
        assert!(config.general.is_empty());
        assert!(config.detect_steam);
        assert_eq!(config.poll_interval, 3.0);
    }

    #[test]
    fn regex_profiles_are_tried_by_priority_then_by_position() {
        let config = Config::parse(
            r#"
            [[regex]]
            name = "first"
            pattern = "a"
            [[regex]]
            name = "high"
            pattern = "b"
            priority = 100
            [[regex]]
            name = "second"
            pattern = "c"
            "#,
        )
        .unwrap();
        let names: Vec<&str> = config
            .regex_in_order()
            .iter()
            .map(|profile| profile.name.as_str())
            .collect();
        assert_eq!(names, ["high", "first", "second"]);
    }

    #[test]
    fn layers_are_laid_over_each_other_field_by_field() {
        let config = Config::parse(
            r#"
            [default]
            x3d_mode = "cache"
            performance = false
            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            x3d_mode = "frequency"
            stop = "echo bye"
            [games."WoW.exe"]
            x3d_mode = "keep"
            "#,
        )
        .unwrap();
        let layers = [Origin::General, regex("wine"), game("wow.exe")];
        let layers: Vec<(Origin, &Layer)> = layers
            .iter()
            .map(|origin| (origin.clone(), config.layer(origin).unwrap()))
            .collect();
        let effective = resolve(&layers);
        assert_eq!(effective.x3d_mode.value, X3dMode::Keep);
        assert_eq!(effective.x3d_mode.origin, game("wow.exe"));
        // `performance = false` is the old way of saying "leave the power profile alone"
        assert_eq!(effective.power_profile.value, PowerProfile::Keep);
        assert_eq!(effective.power_profile.origin, Origin::General);
        assert!(effective.disable_split_lock.value);
        assert_eq!(effective.disable_split_lock.origin, Origin::Builtin);
        assert_eq!(effective.stop.value, "echo bye");
        assert_eq!(effective.stop.origin, regex("wine"));
        assert_eq!(effective.start.origin, Origin::Builtin);
    }

    #[test]
    fn without_any_layer_a_game_gets_everything() {
        let effective = resolve(&[]);
        assert_eq!(effective.x3d_mode.value, X3dMode::Cache);
        assert!(effective.disable_split_lock.value);
        assert_eq!(effective.power_profile.value, PowerProfile::Performance);
    }

    #[test]
    fn the_power_profile_is_read_by_name_and_in_the_old_form() {
        let config = Config::parse(
            r#"
            [default]
            power_profile = "balanced"
            [[regex]]
            name = "old"
            pattern = "a"
            performance = true
            [games.1]
            power_profile = "power-saver"
            [games.2]
            power_profile = "keep"
            [games.3]
            performance = false
            [games.4]
            power_profile = "performance"
            performance = false
            [games.5]
            "#,
        )
        .unwrap();
        let of = |key: &str| config.games[key].layer.power_profile;
        assert_eq!(config.general.power_profile, Some(PowerProfile::Balanced));
        assert_eq!(
            config.regex[0].layer.power_profile,
            Some(PowerProfile::Performance)
        );
        assert_eq!(of("1"), Some(PowerProfile::PowerSaver));
        assert_eq!(of("2"), Some(PowerProfile::Keep));
        assert_eq!(of("3"), Some(PowerProfile::Keep));
        assert_eq!(of("4"), Some(PowerProfile::Performance));
        assert_eq!(of("5"), None);
        assert_eq!(PowerProfile::PowerSaver.to_string(), "power-saver");
        assert_eq!(PowerProfile::Balanced.as_switch(), None);
    }

    #[test]
    fn a_broken_file_is_an_error_with_its_line() {
        let error = Config::parse("[default\nx3d_mode = 1").unwrap_err();
        assert!(error.contains("line 1"), "{error}");
    }

    #[test]
    fn appids_are_digits_only() {
        assert!(is_appid("427520"));
        assert!(!is_appid("wow.exe"));
        assert!(!is_appid(""));
    }
}

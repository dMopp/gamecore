//! Configuration: TOML files turned into a validated `Config`.
//!
//! There are two layers (docs/configuration.md, "Profiles made while the daemon runs"): the declarative
//! file and the file the daemon writes. Each is a [`Document`] with a [`ProfileSet`]; [`Config`] is what the two
//! amount to together.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::free;
use crate::profile::{self, Layer, Origin, RegexProfile, RegexProfiles, Resolved, Source, Target};
pub use crate::profile::{
    CpuWeight, IoPriority, Nice, PinCores, PowerProfile, Profile, ScxMode, ScxScheduler, X3dMode,
};

/// Version of the configuration format this program understands. A file without `version` is
/// version 1.
pub const VERSION: i64 = MIGRATIONS.len() as i64 + 1;

/// Lifts a document from one version of the format to the next.
type Migration = fn(&mut toml::Table) -> Result<(), String>;

/// `MIGRATIONS[n - 1]` turns a version n document into version n + 1. Version 1 is the only
/// format so far, so there is nothing to migrate yet; a format change appends its step here.
const MIGRATIONS: &[Migration] = &[];

/// The game profile of one key, as written: the settings it sets itself.
#[derive(Debug, Clone, PartialEq)]
pub struct GameProfile {
    /// The configured name, else the key as it is spelled in the file.
    pub name: String,
    /// The file gives a name.
    pub named: bool,
    pub ignore: bool,
    pub layer: Layer,
    /// The file it is written in.
    pub source: Source,
}

/// The profiles one file holds: validated, as written.
#[derive(Debug, Clone, Default)]
pub struct ProfileSet {
    /// The general profile, `[default]`. None: the file has no such table.
    pub general: Option<Layer>,
    /// The regex profiles, `[[regex]]`, in the order of the file.
    pub regex: Vec<RegexProfile>,
    /// The game profiles, `[games.<key>]`, by lower-case key.
    pub games: BTreeMap<String, GameProfile>,
}

/// Why a free setting (`sysfs`, `sysctl`, `units`) outside the declarative file is limited to a
/// choice.
pub const CHOICES_ONLY: &str = "the socket, the window and the daemon's own file can only \
     choose among the free settings of the declarative configuration (/etc/gamecore/config.toml, \
     on NixOS services.gamecore.settings): \"keep\", or a value the declarative configuration \
     gives this very setting in one of its profiles. Free settings have the daemon write files \
     as root, and these ways are open to more users than root";

/// The group whose members may change profiles unless the configuration names another one:
/// the administrators' group of most distributions. Debian and
/// its relatives call theirs `sudo`; their package sets `write_group`.
pub const DEFAULT_WRITE_GROUP: &str = "wheel";

/// One configuration file, parsed and validated.
#[derive(Debug, Clone)]
pub struct Document {
    poll_interval: Duration,
    grace: Duration,
    min_uid: u32,
    detect_steam: bool,
    steam_non_games: bool,
    force_settings: BTreeSet<String>,
    write_group: String,
    descriptions: BTreeMap<String, String>,
    pub profiles: ProfileSet,
    /// The top-level keys the file sets that are not profiles (`poll_interval` …).
    pub other_keys: Vec<&'static str>,
}

/// Regex profiles in one import through the socket.
const MAX_IMPORT_REGEX: usize = 500;
/// How long their patterns may take to compile.
const IMPORT_TIME: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct Config {
    pub poll_interval: Duration,
    /// How long a game may be gone before it counts as ended (bridges restarts and launcher hand-offs).
    pub grace: Duration,
    /// Only processes of users with at least this uid are looked at.
    pub min_uid: u32,
    /// Treat every game Steam starts as a game, listed or not.
    pub detect_steam: bool,
    /// An app that Steam itself calls an application or a tool is no game, unless a game
    /// profile names it (`steamapps`).
    pub steam_non_games: bool,
    /// What a game gets that no regex profile matches and that has no profile of its own.
    pub default: Profile,
    /// The general profile in effect.
    pub general: Layer,
    /// The regex profiles in effect, of both layers.
    pub regex: RegexProfiles,
    /// The game profiles in effect, by lower-case key.
    pub games: BTreeMap<String, GameProfile>,
    /// Settings that are written even where the hardware detection says they have no effect,
    /// by the name profiles use for them (`force_settings`).
    pub force_settings: BTreeSet<String>,
    /// The group whose members may change profiles through the socket, besides root
    /// (`write_group`).
    pub write_group: String,
    /// The profiles of the declarative file, as written.
    pub declared: ProfileSet,
    /// What the configuration says a free setting is for (`[descriptions]`), by name.
    pub descriptions: BTreeMap<String, String>,
    /// Free settings of the second layer that are not in use, because the declarative file
    /// does not offer them (any more): one line each, saying where and why.
    pub refused: Vec<String>,
    /// Those settings, by the place of their profile: they stay in the file the daemon writes
    /// (`with_set_aside`) and are in use again once the declarative file offers them again.
    set_aside: BTreeMap<String, Layer>,
    /// The profiles of the file the daemon writes, as written.
    pub state: ProfileSet,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfile {
    name: Option<String>,
    ignore: Option<bool>,
    x3d_mode: Option<X3dMode>,
    disable_split_lock: Option<bool>,
    power_profile: Option<PowerProfile>,
    /// The older spelling of `power_profile`, see [`power_profile`].
    performance: Option<bool>,
    scx_scheduler: Option<ScxScheduler>,
    scx_mode: Option<ScxMode>,
    inhibit_idle: Option<bool>,
    nice: Option<Nice>,
    cpu_weight: Option<CpuWeight>,
    io_priority: Option<IoPriority>,
    pin_cores: Option<PinCores>,
    start: Option<String>,
    stop: Option<String>,
    /// Free settings, see [`free_settings`].
    sysfs: Option<BTreeMap<String, RawValue>>,
    sysctl: Option<BTreeMap<String, RawValue>>,
    units: Option<BTreeMap<String, RawValue>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegex {
    name: String,
    pattern: String,
    target: Option<Target>,
    priority: Option<i32>,
    ignore: Option<bool>,
    x3d_mode: Option<X3dMode>,
    disable_split_lock: Option<bool>,
    power_profile: Option<PowerProfile>,
    /// The older spelling of `power_profile`, see [`power_profile`].
    performance: Option<bool>,
    scx_scheduler: Option<ScxScheduler>,
    scx_mode: Option<ScxMode>,
    inhibit_idle: Option<bool>,
    nice: Option<Nice>,
    cpu_weight: Option<CpuWeight>,
    io_priority: Option<IoPriority>,
    pin_cores: Option<PinCores>,
    start: Option<String>,
    stop: Option<String>,
    /// Free settings, see [`free_settings`].
    sysfs: Option<BTreeMap<String, RawValue>>,
    sysctl: Option<BTreeMap<String, RawValue>>,
    units: Option<BTreeMap<String, RawValue>>,
}

/// The value of a free setting as a file takes it: text, or a whole number for convenience.
#[derive(Debug)]
struct RawValue(String);

impl<'de> Deserialize<'de> for RawValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<RawValue, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = RawValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a text or a whole number (the value written to the file)")
            }
            fn visit_str<E>(self, text: &str) -> Result<RawValue, E> {
                Ok(RawValue(text.to_string()))
            }
            fn visit_i64<E>(self, number: i64) -> Result<RawValue, E> {
                Ok(RawValue(number.to_string()))
            }
            fn visit_u64<E>(self, number: u64) -> Result<RawValue, E> {
                Ok(RawValue(number.to_string()))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The free settings of one profile table, checked: per name the value, None for `"keep"`.
fn free_settings(
    sysfs: Option<BTreeMap<String, RawValue>>,
    sysctl: Option<BTreeMap<String, RawValue>>,
    units: Option<BTreeMap<String, RawValue>>,
) -> Result<BTreeMap<String, Option<String>>, String> {
    let mut settings = BTreeMap::new();
    let tables = [
        (free::Kind::Sysfs, sysfs),
        (free::Kind::Sysctl, sysctl),
        (free::Kind::Unit, units),
    ];
    for (kind, table) in tables {
        for (key, raw) in table.into_iter().flatten() {
            let name = free::name(kind, &key)?;
            let value = free::value_of(kind, &raw.0)
                .map_err(|error| format!("{} \"{key}\": {error}", kind.table()))?;
            settings.insert(name, value);
        }
    }
    Ok(settings)
}

/// A setting of the machine, by the name profiles use for it. What `force_settings` lists; a
/// name that is none of these is an error like any other unknown key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SettingName {
    X3dMode,
    DisableSplitLock,
    PowerProfile,
    /// The older name of `power_profile`.
    Performance,
    ScxScheduler,
    InhibitIdle,
    Nice,
    IoPriority,
}

impl SettingName {
    fn key(self) -> &'static str {
        match self {
            SettingName::X3dMode => "x3d_mode",
            SettingName::DisableSplitLock => "disable_split_lock",
            SettingName::PowerProfile | SettingName::Performance => "power_profile",
            SettingName::ScxScheduler => "scx_scheduler",
            SettingName::InhibitIdle => "inhibit_idle",
            SettingName::Nice => "nice",
            SettingName::IoPriority => "io_priority",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    /// Checked by `migrate` before this struct is filled.
    #[allow(dead_code)]
    version: Option<i64>,
    poll_interval: Option<f64>,
    grace: Option<f64>,
    min_uid: Option<u32>,
    detect_steam: Option<bool>,
    steam_non_games: Option<bool>,
    force_settings: Option<Vec<SettingName>>,
    write_group: Option<String>,
    descriptions: Option<BTreeMap<String, String>>,
    default: Option<RawProfile>,
    #[serde(default)]
    regex: Vec<RawRegex>,
    #[serde(default)]
    games: BTreeMap<String, RawProfile>,
}

/// The power profile a table asks for. `performance = true` and `false` are the older
/// spelling of `power_profile = "performance"` and `"keep"`: still read, never written. Both
/// in one table is a mistake, whatever they say - one of them would be ignored silently.
fn power_profile(
    power_profile: Option<PowerProfile>,
    performance: Option<bool>,
) -> Result<Option<PowerProfile>, String> {
    match (power_profile, performance) {
        (Some(_), Some(_)) => Err(
            "'performance' and 'power_profile' are the same setting, keep 'power_profile' \
             (performance = true is \"performance\", false is \"keep\")"
                .to_string(),
        ),
        (None, Some(on)) => Ok(Some(PowerProfile::from_performance(on))),
        (wanted, None) => Ok(wanted),
    }
}

/// Why `pin_cores` is only taken in a game's own profile.
pub const PIN_GAMES_ONLY: &str = "pin_cores: only a game's own profile ([games.<key>]) may pin \
     it to cores; in [default] or a regex profile it would pin every game the profile covers, \
     and a game that keeps more threads busy than the pinned cores offer loses the rest \
     (docs/priorities.md)";

/// `pin_cores` of a general or regex profile: nothing but "keep" is taken.
fn only_for_games(cores: Option<PinCores>) -> Result<Option<PinCores>, String> {
    match cores {
        Some(PinCores::Keep) | None => Ok(cores),
        Some(_) => Err(PIN_GAMES_ONLY.to_string()),
    }
}

impl RawProfile {
    /// The settings of a general profile: what only a game's own profile may set is refused.
    fn general(&mut self) -> Result<Layer, String> {
        self.pin_cores = only_for_games(self.pin_cores.take())?;
        self.layer()
    }

    fn layer(&mut self) -> Result<Layer, String> {
        let layer = Layer {
            x3d_mode: self.x3d_mode,
            disable_split_lock: self.disable_split_lock,
            power_profile: power_profile(self.power_profile, self.performance)?,
            scx_scheduler: self.scx_scheduler.take(),
            scx_mode: self.scx_mode,
            inhibit_idle: self.inhibit_idle,
            nice: self.nice,
            cpu_weight: self.cpu_weight,
            io_priority: self.io_priority,
            pin_cores: self.pin_cores.take(),
            start: self.start.take(),
            stop: self.stop.take(),
            free: free_settings(self.sysfs.take(), self.sysctl.take(), self.units.take())?,
        };
        layer.sched_conflict()?;
        Ok(layer)
    }

    /// A game profile; `key` is the key as it is spelled.
    fn game(mut self, key: &str) -> Result<GameProfile, String> {
        Ok(GameProfile {
            layer: self.layer()?,
            ignore: self.ignore.unwrap_or(false),
            named: self.name.is_some(),
            name: self.name.unwrap_or_else(|| key.to_string()),
            source: Source::Config,
        })
    }
}

impl RawRegex {
    /// The settings of the table. A mistake here is one in the profile, not in its pattern.
    fn layer(&mut self) -> Result<Layer, String> {
        let layer = Layer {
            x3d_mode: self.x3d_mode,
            disable_split_lock: self.disable_split_lock,
            power_profile: power_profile(self.power_profile, self.performance)
                .map_err(|error| format!("regex \"{}\": {error}", self.name))?,
            scx_scheduler: self.scx_scheduler.take(),
            scx_mode: self.scx_mode,
            inhibit_idle: self.inhibit_idle,
            nice: self.nice,
            cpu_weight: self.cpu_weight,
            io_priority: self.io_priority,
            pin_cores: only_for_games(self.pin_cores.take())
                .map_err(|error| format!("regex \"{}\": {error}", self.name))?,
            start: self.start.take(),
            stop: self.stop.take(),
            free: free_settings(self.sysfs.take(), self.sysctl.take(), self.units.take())
                .map_err(|error| format!("regex \"{}\": {error}", self.name))?,
        };
        layer
            .sched_conflict()
            .map_err(|error| format!("regex \"{}\": {error}", self.name))?;
        Ok(layer)
    }

    fn profile(self, layer: Layer) -> Result<RegexProfile, String> {
        RegexProfile::new(
            self.name,
            self.pattern,
            self.target.unwrap_or_default(),
            self.priority.unwrap_or(0),
            self.ignore.unwrap_or(false),
            layer,
        )
    }
}

/// Bring a parsed document to the version `migrations` leads to. Returns whether it had to be
/// changed for that.
fn migrate(doc: &mut toml::Table, migrations: &[Migration]) -> Result<bool, String> {
    let newest = migrations.len() as i64 + 1;
    let version = match doc.get("version") {
        None => 1,
        Some(toml::Value::Integer(version)) => *version,
        Some(other) => {
            return Err(format!(
                "version: must be a whole number, not {}",
                other.type_str()
            ))
        }
    };
    if version < 1 {
        return Err(format!("version = {version}: versions start at 1"));
    }
    if version > newest {
        return Err(format!(
            "version = {version}: this gamecore understands the configuration format up to \
             version {newest}; update gamecore, or write the file in the older format"
        ));
    }
    if version == newest {
        return Ok(false);
    }
    // 1 <= version < newest <= migrations.len() + 1, so the cast and the range are in bounds
    for (index, step) in migrations.iter().enumerate().skip(version as usize - 1) {
        step(doc).map_err(|error| {
            format!(
                "cannot migrate from version {} to {}: {error}",
                index + 1,
                index + 2
            )
        })?;
    }
    doc.insert("version".to_string(), toml::Value::Integer(newest));
    Ok(true)
}

/// A free setting in `force_settings` gets a message of its own: forcing is about the hardware
/// detection, which does not judge free settings - they are written wherever their file is
/// there and writable.
fn force_settings_free(doc: &toml::Table) -> Result<(), String> {
    let names = doc
        .get("force_settings")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str);
    for name in names {
        if free::Kind::of(name).is_some() {
            return Err(format!(
                "force_settings: \"{name}\" is a free setting; those are written wherever \
                 their file exists and is writable, so there is nothing to force"
            ));
        }
    }
    Ok(())
}

impl Document {
    pub fn parse(text: &str) -> Result<Document, String> {
        Document::parse_with(text, MIGRATIONS)
    }

    /// The same for a text any local user may send: no more patterns than [`MAX_IMPORT_REGEX`]
    /// and no longer than [`IMPORT_TIME`] to compile them, during which the daemon does
    /// nothing else.
    pub fn parse_import(text: &str) -> Result<Document, String> {
        let raw = Document::raw(text, MIGRATIONS)?;
        if raw.regex.len() > MAX_IMPORT_REGEX {
            return Err(format!(
                "{} regex profiles; at most {MAX_IMPORT_REGEX} are taken in one import",
                raw.regex.len()
            ));
        }
        Document::validate(raw, Some(Instant::now() + IMPORT_TIME))
    }

    fn parse_with(text: &str, migrations: &[Migration]) -> Result<Document, String> {
        Document::validate(Document::raw(text, migrations)?, None)
    }

    fn raw(text: &str, migrations: &[Migration]) -> Result<RawConfig, String> {
        let mut doc: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        force_settings_free(&doc)?;
        let raw: RawConfig = if migrate(&mut doc, migrations)? {
            doc.try_into().map_err(|e| e.to_string())?
        } else {
            // straight from the text, so that a mistake is reported with its line
            toml::from_str(text).map_err(|e| e.to_string())?
        };
        Ok(raw)
    }

    /// `deadline`: when compiling the patterns must be done.
    fn validate(raw: RawConfig, deadline: Option<Instant>) -> Result<Document, String> {
        let other_keys = [
            ("poll_interval", raw.poll_interval.is_some()),
            ("grace", raw.grace.is_some()),
            ("min_uid", raw.min_uid.is_some()),
            ("detect_steam", raw.detect_steam.is_some()),
            ("steam_non_games", raw.steam_non_games.is_some()),
            ("force_settings", raw.force_settings.is_some()),
            ("write_group", raw.write_group.is_some()),
            ("descriptions", raw.descriptions.is_some()),
        ]
        .into_iter()
        .filter_map(|(key, set)| set.then_some(key))
        .collect();
        let poll_interval = raw.poll_interval.unwrap_or(3.0);
        if !(poll_interval > 0.0 && poll_interval <= 3600.0) {
            return Err("poll_interval: must be more than 0 and at most 3600 seconds".to_string());
        }
        let grace = raw.grace.unwrap_or(5.0);
        if !(0.0..=3600.0).contains(&grace) {
            return Err("grace: must be from 0 to 3600 seconds".to_string());
        }
        let write_group = raw
            .write_group
            .unwrap_or_else(|| DEFAULT_WRITE_GROUP.to_string());
        if write_group.is_empty() || write_group.contains(|c: char| c.is_whitespace() || c == ':') {
            return Err(
                "write_group: must be the name of one group, e.g. \"wheel\" or \"sudo\""
                    .to_string(),
            );
        }
        let mut descriptions = BTreeMap::new();
        for (key, text) in raw.descriptions.unwrap_or_default() {
            let kind = free::Kind::of(&key).ok_or_else(|| {
                format!(
                    "descriptions: \"{key}\" is no free setting; name a sysfs file by its path, \
                     a sysctl by its dotted name or a unit by its name"
                )
            })?;
            let name = free::name(kind, &key).map_err(|error| format!("descriptions: {error}"))?;
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.is_empty() {
                return Err(format!("descriptions: \"{key}\": the description is empty"));
            }
            descriptions.insert(name, text);
        }
        let general = match raw.default {
            Some(table) if table.name.is_some() || table.ignore.is_some() => {
                return Err(
                    "default: 'name' and 'ignore' only make sense for a single game".to_string(),
                )
            }
            Some(mut table) => Some(
                table
                    .general()
                    .map_err(|error| format!("default: {error}"))?,
            ),
            None => None,
        };

        let mut regex = Vec::with_capacity(raw.regex.len());
        let mut regex_names = BTreeSet::new();
        for (index, mut table) in raw.regex.into_iter().enumerate() {
            if table.name.is_empty() {
                return Err(format!(
                    "regex #{} (pattern '{}'): 'name' is empty",
                    index + 1,
                    table.pattern
                ));
            }
            if !regex_names.insert(table.name.clone()) {
                return Err(format!(
                    "regex \"{}\": defined twice, every regex profile needs its own name",
                    table.name
                ));
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(format!(
                    "the patterns of the regex profiles take too long to compile (more than \
                     {} ms)",
                    IMPORT_TIME.as_millis()
                ));
            }
            let layer = table.layer()?;
            regex.push(table.profile(layer)?);
        }

        let mut games = BTreeMap::new();
        for (raw_key, table) in raw.games {
            let key = raw_key.to_lowercase();
            if key.is_empty() {
                return Err("games: empty key".to_string());
            }
            let game = table
                .game(&raw_key)
                .map_err(|error| format!("games.{raw_key}: {error}"))?;
            if games.insert(key, game).is_some() {
                return Err(format!(
                    "games.{raw_key}: listed twice (keys are case-insensitive)"
                ));
            }
        }

        Ok(Document {
            poll_interval: Duration::from_secs_f64(poll_interval),
            grace: Duration::from_secs_f64(grace),
            min_uid: raw.min_uid.unwrap_or(1000),
            detect_steam: raw.detect_steam.unwrap_or(true),
            steam_non_games: raw.steam_non_games.unwrap_or(true),
            force_settings: raw
                .force_settings
                .unwrap_or_default()
                .iter()
                .map(|setting| setting.key().to_string())
                .collect(),
            write_group,
            descriptions,
            profiles: ProfileSet {
                general,
                regex,
                games,
            },
            other_keys,
        })
    }
}

impl ProfileSet {
    /// The text of a file that holds profiles and nothing else: the file the daemon writes.
    ///
    /// `force_settings` and the other top-level values exist in the declarative file only, so
    /// they are an error here.
    pub fn parse(text: &str) -> Result<ProfileSet, String> {
        let document = Document::parse(text)?;
        if let Some(key) = document.other_keys.first() {
            return Err(format!(
                "{key}: this file holds profiles only ([default], [[regex]], [games.<key>]); \
                 '{key}' belongs into the declarative configuration"
            ));
        }
        Ok(document.profiles)
    }

    /// Every profile table with the place a message names it by.
    pub fn tables(&self) -> impl Iterator<Item = (String, &Layer)> {
        let general = self
            .general
            .iter()
            .map(|layer| ("default".to_string(), layer));
        let regex = self
            .regex
            .iter()
            .map(|rule| (format!("regex \"{}\"", rule.name), &rule.layer));
        let games = self
            .games
            .iter()
            .map(|(key, game)| (format!("games.{key}"), &game.layer));
        general.chain(regex).chain(games)
    }

    fn tables_mut(&mut self) -> impl Iterator<Item = (String, &mut Layer)> {
        let general = self
            .general
            .iter_mut()
            .map(|layer| ("default".to_string(), layer));
        let regex = self
            .regex
            .iter_mut()
            .map(|rule| (format!("regex \"{}\"", rule.name), &mut rule.layer));
        let games = self
            .games
            .iter_mut()
            .map(|(key, game)| (format!("games.{key}"), &mut game.layer));
        general.chain(regex).chain(games)
    }

    /// What a profile outside this file may choose for each free setting: per name the values
    /// the profiles of this file give it ("keep" is always a choice and not listed).
    pub fn free_choices(&self) -> Choices {
        let mut choices = Choices::new();
        for (_, layer) in self.tables() {
            for (name, value) in &layer.free {
                let values = choices.entry(name.clone()).or_default();
                values.extend(value.clone());
            }
        }
        choices
    }

    /// An error naming the first free setting of these profiles that is no choice of
    /// `choices` (see [`CHOICES_ONLY`]).
    pub fn only_choices(&self, choices: &Choices) -> Result<(), String> {
        for (place, layer) in self.tables() {
            if let Some(why) = unchosen(layer, choices).into_iter().next() {
                return Err(format!("{place}: {why}"));
            }
        }
        Ok(())
    }

    /// Every free setting a profile of this file names, "keep" included.
    pub fn free_names(&self) -> BTreeSet<String> {
        let layers = self
            .general
            .iter()
            .chain(self.regex.iter().map(|rule| &rule.layer))
            .chain(self.games.values().map(|game| &game.layer));
        layers
            .flat_map(|layer| layer.free.keys().cloned())
            .collect()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.general.is_none() && self.regex.is_empty() && self.games.is_empty()
    }

    fn mark(&mut self, source: Source) {
        for rule in &mut self.regex {
            rule.source = source;
        }
        for game in self.games.values_mut() {
            game.source = source;
        }
    }

    /// The profiles as a configuration file of the current version. `ProfileSet::parse` reads
    /// it back to the same profiles.
    pub fn to_toml(&self) -> String {
        fn settings(layer: &Layer, table: &mut toml::Table) {
            let mode = layer.x3d_mode.map(|mode| match mode {
                X3dMode::Cache => "cache",
                X3dMode::Frequency => "frequency",
                X3dMode::Keep => "keep",
            });
            if let Some(mode) = mode {
                table.insert("x3d_mode".to_string(), mode.into());
            }
            if let Some(on) = layer.disable_split_lock {
                table.insert("disable_split_lock".to_string(), on.into());
            }
            if let Some(profile) = layer.power_profile {
                table.insert("power_profile".to_string(), profile.key().into());
            }
            if let Some(scheduler) = &layer.scx_scheduler {
                table.insert("scx_scheduler".to_string(), scheduler.key().into());
            }
            if let Some(mode) = layer.scx_mode {
                table.insert("scx_mode".to_string(), mode.key().into());
            }
            if let Some(on) = layer.inhibit_idle {
                table.insert("inhibit_idle".to_string(), on.into());
            }
            match layer.nice {
                Some(Nice::Value(nice)) => {
                    table.insert("nice".to_string(), i64::from(nice).into());
                }
                Some(Nice::Keep) => {
                    table.insert("nice".to_string(), "keep".into());
                }
                None => {}
            }
            match layer.cpu_weight {
                Some(CpuWeight::Value(weight)) => {
                    table.insert("cpu_weight".to_string(), i64::from(weight).into());
                }
                Some(CpuWeight::Keep) => {
                    table.insert("cpu_weight".to_string(), "keep".into());
                }
                None => {}
            }
            if let Some(priority) = layer.io_priority {
                table.insert("io_priority".to_string(), priority.key().into());
            }
            if let Some(cores) = &layer.pin_cores {
                table.insert("pin_cores".to_string(), cores.key().into());
            }
            if let Some(start) = &layer.start {
                table.insert("start".to_string(), start.as_str().into());
            }
            if let Some(stop) = &layer.stop {
                table.insert("stop".to_string(), stop.as_str().into());
            }
            for kind in free::Kind::ALL {
                let entries: toml::Table = layer
                    .free
                    .iter()
                    .filter(|(name, _)| free::Kind::of(name) == Some(kind))
                    .map(|(name, value)| {
                        let value = value.as_deref().unwrap_or(free::KEEP);
                        (name.clone(), toml::Value::from(value))
                    })
                    .collect();
                if !entries.is_empty() {
                    table.insert(kind.table().to_string(), entries.into());
                }
            }
        }

        let mut doc = toml::Table::new();
        doc.insert("version".to_string(), VERSION.into());
        if let Some(general) = &self.general {
            let mut table = toml::Table::new();
            settings(general, &mut table);
            doc.insert("default".to_string(), table.into());
        }
        if !self.regex.is_empty() {
            let rules = self.regex.iter().map(|rule| {
                let mut table = toml::Table::new();
                table.insert("name".to_string(), rule.name.as_str().into());
                table.insert("pattern".to_string(), rule.pattern.as_str().into());
                let target = match rule.target {
                    Target::Name => "name",
                    Target::Cmdline => "cmdline",
                };
                table.insert("target".to_string(), target.into());
                table.insert("priority".to_string(), i64::from(rule.priority).into());
                table.insert("ignore".to_string(), rule.ignore.into());
                settings(&rule.layer, &mut table);
                toml::Value::Table(table)
            });
            doc.insert("regex".to_string(), toml::Value::Array(rules.collect()));
        }
        if !self.games.is_empty() {
            let mut games = toml::Table::new();
            for (key, game) in &self.games {
                let mut table = toml::Table::new();
                if game.named {
                    table.insert("name".to_string(), game.name.as_str().into());
                }
                table.insert("ignore".to_string(), game.ignore.into());
                settings(&game.layer, &mut table);
                games.insert(key.clone(), table.into());
            }
            doc.insert("games".to_string(), games.into());
        }
        toml::to_string(&doc).unwrap_or_default()
    }
}

/// Per free setting the values a profile outside the declarative file may choose.
pub type Choices = BTreeMap<String, BTreeSet<String>>;

/// The free settings of a layer whose names lead to the same file as an earlier name of the
/// layer, each said in words. `file` gives the name of the file a name leads to on this
/// machine ([`free::file_name`]); a name it knows nothing of stands for itself.
pub fn same_files(layer: &Layer, file: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut first: BTreeMap<String, &String> = BTreeMap::new();
    let mut twice = Vec::new();
    for name in layer.free.keys() {
        let real = file(name).unwrap_or_else(|| name.clone());
        match first.get(&real) {
            Some(earlier) => {
                let kind = free::Kind::of(name).map_or("", free::Kind::table);
                twice.push((
                    name.clone(),
                    format!(
                        "{kind} \"{earlier}\" and \"{name}\" lead to the same file here ({real}); \
                         a profile names a file once"
                    ),
                ));
            }
            None => {
                first.insert(real, name);
            }
        }
    }
    twice
}

/// The free settings of a layer that are no choice of `choices`, each said in words.
pub fn unchosen(layer: &Layer, choices: &Choices) -> Vec<String> {
    let mut wrong = Vec::new();
    for (name, value) in &layer.free {
        let kind = free::Kind::of(name).map_or("", free::Kind::table);
        let Some(values) = choices.get(name) else {
            wrong.push(format!(
                "{kind} \"{name}\": the declarative configuration does not name this setting; \
                 {CHOICES_ONLY}"
            ));
            continue;
        };
        if let Some(value) = value.as_ref().filter(|value| !values.contains(*value)) {
            let offered = values
                .iter()
                .map(|v| format!("\"{v}\""))
                .collect::<Vec<_>>();
            let offered = if offered.is_empty() {
                "none, only \"keep\"".to_string()
            } else {
                offered.join(", ")
            };
            wrong.push(format!(
                "{kind} \"{name}\" = \"{value}\": the declarative configuration offers {offered} \
                 for this setting; {CHOICES_ONLY}"
            ));
        }
    }
    wrong
}

/// One profile as the socket protocol hands it over (docs/protocol.md, "A profile as JSON").
#[derive(Debug, Clone)]
pub enum Entry {
    General(Layer),
    Regex(RegexProfile),
    /// The lower-case key and the profile.
    Game(String, GameProfile),
}

/// Why JSON is no profile.
#[derive(Debug, PartialEq)]
pub enum EntryError {
    /// A key or a value is wrong.
    Profile(String),
    /// The pattern of a regex profile is not valid.
    Pattern(String),
}

impl Entry {
    /// Read a profile from its JSON form. It goes through the same checks as a table of the
    /// configuration file: the keys are the same, and an unknown one is an error. A key that
    /// is null counts as absent; what only a listing adds is passed over.
    pub fn from_json(
        mut object: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Entry, EntryError> {
        use serde_json::Value;
        let invalid = |message: String| EntryError::Profile(message);
        for listed in ["source", "shadowed", "order"] {
            object.remove(listed);
        }
        object.retain(|_, value| !value.is_null());
        let kind = object.remove("kind");
        match kind.as_ref().and_then(Value::as_str) {
            Some("general") => {
                let mut raw: RawProfile = serde_json::from_value(Value::Object(object))
                    .map_err(|error| invalid(format!("general profile: {error}")))?;
                if raw.name.is_some() || raw.ignore.is_some() {
                    return Err(invalid(
                        "general profile: 'name' and 'ignore' only make sense for a single game"
                            .to_string(),
                    ));
                }
                raw.general()
                    .map(Entry::General)
                    .map_err(|error| invalid(format!("general profile: {error}")))
            }
            Some("regex") => {
                let mut raw: RawRegex = serde_json::from_value(Value::Object(object))
                    .map_err(|error| invalid(format!("regex profile: {error}")))?;
                if raw.name.is_empty() {
                    return Err(invalid("regex profile: 'name' is empty".to_string()));
                }
                let layer = raw.layer().map_err(invalid)?;
                raw.profile(layer)
                    .map(Entry::Regex)
                    .map_err(EntryError::Pattern)
            }
            Some("game") => {
                let key = match object.remove("key") {
                    Some(Value::String(key)) if !key.is_empty() => key,
                    _ => {
                        return Err(invalid(
                            "game profile: 'key' is missing or empty".to_string(),
                        ))
                    }
                };
                let raw: RawProfile = serde_json::from_value(Value::Object(object))
                    .map_err(|error| invalid(format!("game profile \"{key}\": {error}")))?;
                raw.game(&key)
                    .map(|game| Entry::Game(key.to_lowercase(), game))
                    .map_err(|error| invalid(format!("game profile \"{key}\": {error}")))
            }
            _ => Err(invalid(
                "'kind' must be \"general\", \"regex\" or \"game\"".to_string(),
            )),
        }
    }
}

impl Config {
    /// The configuration of the declarative file alone.
    pub fn parse(text: &str) -> Result<Config, String> {
        Ok(Config::new(Document::parse(text)?, ProfileSet::default()))
    }

    #[cfg(test)]
    fn parse_with(text: &str, migrations: &[Migration]) -> Result<Config, String> {
        Document::parse_with(text, migrations)
            .map(|document| Config::new(document, ProfileSet::default()))
    }

    /// The declarative file `document` with the profiles the daemon wrote, `state`, on top.
    pub fn new(document: Document, state: ProfileSet) -> Config {
        let mut config = Config {
            poll_interval: document.poll_interval,
            grace: document.grace,
            min_uid: document.min_uid,
            detect_steam: document.detect_steam,
            steam_non_games: document.steam_non_games,
            default: profile::resolve("default", "default", false, &[]).profile,
            general: Layer::default(),
            regex: RegexProfiles::default(),
            games: BTreeMap::new(),
            force_settings: document.force_settings,
            write_group: document.write_group,
            declared: document.profiles,
            descriptions: document.descriptions,
            refused: Vec::new(),
            set_aside: BTreeMap::new(),
            state: ProfileSet::default(),
        };
        config.overlay(state);
        config
    }

    /// The same configuration with other profiles in the second layer.
    pub fn with_state(&self, state: ProfileSet) -> Config {
        let mut config = self.clone();
        config.overlay(state);
        config
    }

    /// Work out what is in effect: an entry of `state` takes the place of the declarative
    /// entry of the same name as a whole.
    ///
    /// The regex profiles of both layers are tried by `priority`; on a tie those of `state`
    /// come before the declarative ones, within a layer the order of the file decides. That
    /// is the order they are handed to `RegexProfiles::new` in, which keeps it among equals.
    ///
    /// Free settings of `state` are only what the declarative file offers
    /// ([`ProfileSet::free_choices`]); any other is set aside and named in `refused`, so that
    /// nothing but a declared value is ever written, whatever the daemon's file holds.
    fn overlay(&mut self, mut state: ProfileSet) {
        state.mark(Source::State);
        let choices = self.declared.free_choices();
        self.refused.clear();
        self.set_aside.clear();
        let mut refuse = |place: String, layer: &mut Layer| {
            let wrong = unchosen(layer, &choices);
            if !wrong.is_empty() {
                let (offered, aside) =
                    std::mem::take(&mut layer.free)
                        .into_iter()
                        .partition(|(name, value)| {
                            choices.get(name).is_some_and(|values| {
                                value.as_ref().is_none_or(|v| values.contains(v))
                            })
                        });
                layer.free = offered;
                let aside = Layer {
                    free: aside,
                    ..Layer::default()
                };
                self.set_aside.insert(place.clone(), aside);
                self.refused
                    .extend(wrong.into_iter().map(|why| format!("{place}: {why}")));
            }
        };
        if let Some(layer) = &mut state.general {
            refuse("default".to_string(), layer);
        }
        for rule in &mut state.regex {
            refuse(format!("regex \"{}\"", rule.name), &mut rule.layer);
        }
        for (key, game) in &mut state.games {
            refuse(format!("games.{key}"), &mut game.layer);
        }
        self.general = state
            .general
            .clone()
            .or_else(|| self.declared.general.clone())
            .unwrap_or_default();
        self.default = profile::resolve(
            "default",
            "default",
            false,
            &[(Origin::General, &self.general)],
        )
        .profile;
        let overridden = |name: &str| state.regex.iter().any(|rule| rule.name == name);
        let declared = self.declared.regex.iter();
        let regex = state
            .regex
            .iter()
            .chain(declared.filter(|rule| !overridden(&rule.name)))
            .cloned()
            .collect();
        self.regex = RegexProfiles::new(regex);
        self.games = self.declared.games.clone();
        self.games.extend(state.games.clone());
        self.state = state;
    }

    /// `state`, made from `self.state`, as it is to be written: with the free settings that were
    /// set aside, in the profiles that are still there and do not name them anew.
    pub fn with_set_aside(&self, mut state: ProfileSet) -> ProfileSet {
        for (place, layer) in state.tables_mut() {
            for (name, value) in self.set_aside.get(&place).iter().flat_map(|l| &l.free) {
                layer
                    .free
                    .entry(name.clone())
                    .or_insert_with(|| value.clone());
            }
        }
        state
    }

    /// One name per file in every profile, on the machine `file` looks at (see
    /// [`same_files`]): a declarative profile that names a file twice is an error; in a
    /// profile of the daemon's own file the later names are taken out and named in `refused`,
    /// as a value the declarative file does not offer is.
    pub fn one_name_per_file(
        &mut self,
        file: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(), String> {
        for (place, layer) in self.declared.tables() {
            if let Some((_, why)) = same_files(layer, file).into_iter().next() {
                return Err(format!("{place}: {why}"));
            }
        }
        let mut state = self.state.clone();
        let mut dropped = Vec::new();
        let mut drop = |place: String, layer: &mut Layer| {
            for (name, why) in same_files(layer, file) {
                layer.free.remove(&name);
                dropped.push(format!("{place}: {why}"));
            }
        };
        if let Some(layer) = &mut state.general {
            drop("default".to_string(), layer);
        }
        for rule in &mut state.regex {
            drop(format!("regex \"{}\"", rule.name), &mut rule.layer);
        }
        for (key, game) in &mut state.games {
            drop(format!("games.{key}"), &mut game.layer);
        }
        if !dropped.is_empty() {
            let refused = std::mem::take(&mut self.refused);
            let set_aside = std::mem::take(&mut self.set_aside);
            self.overlay(state);
            self.refused = refused;
            self.set_aside = set_aside;
            self.refused.extend(dropped);
        }
        Ok(())
    }

    pub fn load(path: &str) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        Config::parse(&text).map_err(|e| format!("{path}: {e}"))
    }

    /// Every free setting the configuration names. The second layer only names what the
    /// declarative file does.
    pub fn free_names(&self) -> BTreeSet<String> {
        self.declared.free_names()
    }

    /// The file the general profile in effect is written in. None: no file has one.
    pub fn general_source(&self) -> Option<Source> {
        if self.state.general.is_some() {
            Some(Source::State)
        } else {
            self.declared.general.as_ref().map(|_| Source::Config)
        }
    }

    /// Whether the configuration says that the game `key` is none.
    ///
    /// A regex profile with `ignore = true` takes out the programs it wins for. A game profile
    /// for the same key has the last word: it makes the program a game again unless it sets
    /// `ignore = true` itself.
    pub fn ignored(&self, key: &str, regex: Option<usize>) -> bool {
        match self.games.get(key) {
            Some(game) => game.ignore,
            None => regex
                .and_then(|index| self.regex.get(index))
                .is_some_and(|rule| rule.ignore),
        }
    }

    /// Profile of a detected game and where each part of it comes from: `[default]`, overlaid
    /// by the regex profile that won for the game's process (`regex`, an index into
    /// `self.regex`), overlaid by the game's own profile.
    pub fn resolve(&self, key: &str, regex: Option<usize>) -> Resolved {
        let rule = regex.and_then(|index| self.regex.get(index));
        let game = self.games.get(key);
        let mut layers = vec![(Origin::General, &self.general)];
        if let Some(rule) = rule {
            layers.push((rule.origin(), &rule.layer));
        }
        if let Some(game) = game {
            let origin = Origin::Game {
                key: key.to_string(),
            };
            layers.push((origin, &game.layer));
        }
        profile::resolve(
            key,
            game.map_or(key, |game| game.name.as_str()),
            self.ignored(key, regex),
            &layers,
        )
    }

    /// Configured keys that are program names (everything that is not a Steam AppId).
    pub fn process_names(&self) -> BTreeSet<String> {
        self.games
            .keys()
            .filter(|k| !is_appid(k))
            .cloned()
            .collect()
    }

    pub fn steam_ids(&self) -> BTreeSet<String> {
        self.games.keys().filter(|k| is_appid(k)).cloned().collect()
    }
}

pub fn is_appid(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regex_origin(name: &str) -> Origin {
        Origin::Regex {
            name: name.to_string(),
        }
    }

    fn game_origin(key: &str) -> Origin {
        Origin::Game {
            key: key.to_string(),
        }
    }

    /// The regex profile that wins for a program of this name, by profile name.
    fn rule(config: &Config, name: &str) -> Option<usize> {
        config.regex.winner(name, &[name.to_string()])
    }

    #[test]
    fn empty_config_enables_everything() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.poll_interval, Duration::from_secs(3));
        assert_eq!(config.default.x3d_mode, X3dMode::Cache);
        assert!(config.default.disable_split_lock);
        assert_eq!(config.default.power_profile, PowerProfile::Performance);
        assert!(config.detect_steam);
        assert_eq!(config.regex.len(), 0);
    }

    #[test]
    fn game_inherits_from_default_and_overrides() {
        let config = Config::parse(
            r#"
            poll_interval = 2
            [default]
            x3d_mode = "cache"
            performance = false
            [games.427520]
            name = "Factorio"
            x3d_mode = "frequency"
            [games."Wow.exe"]
            start = "echo hi"
            "#,
        )
        .unwrap();
        let factorio = config.resolve("427520", None).profile;
        assert_eq!(factorio.name, "Factorio");
        assert_eq!(factorio.x3d_mode, X3dMode::Frequency);
        assert!(factorio.disable_split_lock);
        assert_eq!(factorio.power_profile, PowerProfile::Keep);
        let wow = config.resolve("wow.exe", None).profile;
        assert_eq!(
            (wow.name.as_str(), wow.start.as_str()),
            ("Wow.exe", "echo hi")
        );
        assert_eq!(wow.x3d_mode, X3dMode::Cache);
        assert_eq!(
            config.process_names().into_iter().collect::<Vec<_>>(),
            ["wow.exe"]
        );
        assert_eq!(
            config.steam_ids().into_iter().collect::<Vec<_>>(),
            ["427520"]
        );
    }

    #[test]
    fn unlisted_game_gets_the_default_under_its_own_key() {
        let config = Config::parse("[default]\nx3d_mode = \"keep\"").unwrap();
        let resolved = config.resolve("3493540", None);
        let profile = &resolved.profile;
        assert_eq!(
            (
                profile.key.as_str(),
                profile.name.as_str(),
                profile.x3d_mode
            ),
            ("3493540", "3493540", X3dMode::Keep)
        );
        assert_eq!(
            profile.describe(),
            "split-lock mitigation off, performance profile"
        );
        assert_eq!(resolved.why.layers, [Origin::General]);
        assert_eq!(resolved.why.fields.x3d_mode, Origin::General);
        assert_eq!(resolved.why.fields.power_profile, Origin::Builtin);
    }

    #[test]
    fn the_power_profile_is_one_of_the_profiles_or_keep_in_every_kind_of_profile() {
        let config = Config::parse(
            r#"
            [default]
            power_profile = "balanced"

            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            power_profile = "power-saver"

            [games.1]
            power_profile = "performance"

            [games.2]
            power_profile = "keep"

            [games.3]
            "#,
        )
        .unwrap();
        assert_eq!(config.default.power_profile, PowerProfile::Balanced);
        let of = |key: &str| config.resolve(key, config.regex.winner(key, &[]));
        assert_eq!(of("1").profile.power_profile, PowerProfile::Performance);
        assert_eq!(of("2").profile.power_profile, PowerProfile::Keep);
        // inherited from [default], and from the regex profile
        assert_eq!(of("3").profile.power_profile, PowerProfile::Balanced);
        assert_eq!(of("3").why.fields.power_profile, Origin::General);
        assert_eq!(
            of("game.exe").profile.power_profile,
            PowerProfile::PowerSaver
        );
        assert_eq!(of("game.exe").profile.describe().as_str(), {
            "x3d_mode=cache, split-lock mitigation off, power-saver profile"
        });

        for wrong in [
            "power_profile = \"turbo\"",
            "power_profile = \"power_saver\"",
            "power_profile = \"Balanced\"",
            "power_profile = true",
            "power_profile = \"\"",
        ] {
            let error = Config::parse(&format!("[default]\n{wrong}")).unwrap_err();
            assert!(error.contains("power_profile"), "{wrong}: {error}");
        }
        // it is a setting of a profile, not of the file
        assert!(Config::parse("power_profile = \"balanced\"").is_err());
    }

    #[test]
    fn a_sched_ext_scheduler_and_its_mode_are_set_in_every_kind_of_profile() {
        let config = Config::parse(
            r#"
            [default]
            scx_scheduler = "scx_lavd"
            scx_mode = "gaming"

            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            scx_scheduler = "scx_bpfland"

            [games.1]
            scx_mode = "lowlatency"

            [games.2]
            scx_scheduler = "none"

            [games.3]
            scx_scheduler = "keep"
            "#,
        )
        .unwrap();
        // the built-in value leaves the scheduler alone
        assert_eq!(Config::parse("").unwrap().default.scx_wish(), None);
        assert_eq!(
            config.default.scx_scheduler,
            ScxScheduler::Named("scx_lavd".to_string())
        );
        let of = |key: &str| config.resolve(key, config.regex.winner(key, &[]));
        assert_eq!(
            of("1").profile.scx_wish().as_deref(),
            Some("scx_lavd/lowlatency")
        );
        assert_eq!(of("1").why.fields.scx_scheduler, Origin::General);
        assert_eq!(of("2").profile.scx_wish().as_deref(), Some("none"));
        assert_eq!(of("3").profile.scx_wish(), None);
        // the mode comes from [default], the scheduler from the regex profile
        assert_eq!(
            of("game.exe").profile.scx_wish().as_deref(),
            Some("scx_bpfland/gaming")
        );

        for (wrong, key) in [
            ("scx_scheduler = \"scx lavd\"", "scx_scheduler"),
            ("scx_scheduler = \"\"", "scx_scheduler"),
            ("scx_scheduler = true", "scx_scheduler"),
            ("scx_mode = \"turbo\"", "scx_mode"),
            ("scx_mode = \"Gaming\"", "scx_mode"),
            ("scx_mode = 1", "scx_mode"),
        ] {
            let error = Config::parse(&format!("[default]\n{wrong}")).unwrap_err();
            assert!(error.contains(key), "{wrong}: {error}");
        }
        // settings of a profile, not of the file
        assert!(Config::parse("scx_scheduler = \"scx_lavd\"").is_err());

        // written back as read
        let text = config.declared.to_toml();
        let again = ProfileSet::parse(&text).unwrap();
        assert_eq!(again.general, config.declared.general);
        assert_eq!(again.games, config.declared.games);
        assert_eq!(again.regex[0].layer, config.declared.regex[0].layer);
        assert!(text.contains("scx_scheduler = \"none\""), "{text}");

        let forced = Config::parse("force_settings = [\"scx_scheduler\"]").unwrap();
        assert_eq!(
            forced.force_settings.iter().collect::<Vec<_>>(),
            ["scx_scheduler"]
        );
    }

    #[test]
    fn performance_is_still_read_as_the_older_spelling_of_power_profile() {
        let old = Config::parse(
            "[default]\nperformance = false\n\
             [[regex]]\nname = \"wine\"\npattern = 'exe'\nperformance = true\n\
             [games.1]\nperformance = true\n[games.2]\nperformance = false",
        )
        .unwrap();
        let new = Config::parse(
            "[default]\npower_profile = \"keep\"\n\
             [[regex]]\nname = \"wine\"\npattern = 'exe'\npower_profile = \"performance\"\n\
             [games.1]\npower_profile = \"performance\"\n[games.2]\npower_profile = \"keep\"",
        )
        .unwrap();
        assert_eq!(old.general, new.general);
        assert_eq!(old.general.power_profile, Some(PowerProfile::Keep));
        assert_eq!(old.games, new.games);
        assert_eq!(
            old.games["1"].layer.power_profile,
            Some(PowerProfile::Performance)
        );
        let rule = |config: &Config| config.regex.in_order().next().unwrap().layer.clone();
        assert_eq!(rule(&old), rule(&new));
        assert_eq!(rule(&old).power_profile, Some(PowerProfile::Performance));

        // both in one table: an error that names the table, whatever the two say
        for (text, place) in [
            (
                "[default]\nperformance = true\npower_profile = \"performance\"",
                "default: ",
            ),
            (
                "[games.\"WoW.exe\"]\nperformance = false\npower_profile = \"balanced\"",
                "games.WoW.exe: ",
            ),
            (
                "[[regex]]\nname = \"wine\"\npattern = 'exe'\nperformance = true\npower_profile = \"keep\"",
                "regex \"wine\": ",
            ),
        ] {
            let error = Config::parse(text).unwrap_err();
            assert!(error.starts_with(place), "{error}");
            assert!(
                error.contains("'performance' and 'power_profile' are the same setting"),
                "{error}"
            );
        }
        // one in [default] and the other in a game is no conflict
        assert!(Config::parse(
            "[default]\nperformance = false\n[games.1]\npower_profile = \"balanced\""
        )
        .is_ok());
        assert!(Config::parse("[default]\nperformance = \"performance\"").is_err());
    }

    #[test]
    fn only_power_profile_is_written_whichever_spelling_was_read() {
        let read = ProfileSet::parse(
            "[default]\nperformance = false\n\
             [[regex]]\nname = \"wine\"\npattern = 'exe'\nperformance = true\n\
             [games.1]\npower_profile = \"power-saver\"\n[games.2]\nx3d_mode = \"keep\"",
        )
        .unwrap();
        let text = read.to_toml();
        assert!(!text.contains("performance ="), "{text}");
        assert!(text.contains("\nversion = 1\n") || text.starts_with("version = 1\n"));
        for line in [
            "[default]\npower_profile = \"keep\"",
            "power_profile = \"performance\"",
            "[games.1]\nignore = false\npower_profile = \"power-saver\"",
        ] {
            assert!(text.contains(line), "{line} missing in:\n{text}");
        }
        assert_eq!(text.matches("power_profile").count(), 3, "{text}");
        let again = ProfileSet::parse(&text).unwrap();
        assert_eq!(again.general, read.general);
        assert_eq!(again.games, read.games);
        assert_eq!(again.regex[0].layer, read.regex[0].layer);
    }

    const FREE: &str = r#"
        [default.sysfs]
        "/sys/kernel/mm/transparent_hugepage/enabled" = "madvise"
        [default.sysctl]
        "vm.compaction_proactiveness" = 0
        "kernel.printk" = "4	4  1 7"

        [[regex]]
        name = "wine"
        pattern = '\.exe$'
        sysctl = { "vm.compaction_proactiveness" = 10, "vm.max_map_count" = 2147483642 }

        [games."wow.exe".sysfs]
        "/sys/kernel/mm/transparent_hugepage/enabled" = "always"
        [games."wow.exe".sysctl]
        "vm.compaction_proactiveness" = "keep"
    "#;

    fn free(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn free_settings_are_laid_over_each_other_key_by_key() {
        let config = Config::parse(FREE).unwrap();
        let thp = "/sys/kernel/mm/transparent_hugepage/enabled";
        // [default] alone; numbers are taken as text, white space as one space
        let steam = config.resolve("427520", None);
        assert_eq!(
            steam.profile.free,
            free(&[
                ("kernel.printk", "4 4 1 7"),
                (thp, "madvise"),
                ("vm.compaction_proactiveness", "0"),
            ])
        );
        assert_eq!(steam.why.fields.free[thp], Origin::General);
        // the regex profile changes one sysctl and adds one
        let hots = config.resolve("hots.exe", rule(&config, "hots.exe"));
        assert_eq!(hots.profile.free["vm.compaction_proactiveness"], "10");
        assert_eq!(hots.profile.free["vm.max_map_count"], "2147483642");
        assert_eq!(hots.profile.free[thp], "madvise");
        assert_eq!(
            hots.why.fields.free["vm.compaction_proactiveness"],
            regex_origin("wine")
        );
        // the game profile overrides the file and keeps compaction as it is
        let wow = config.resolve("wow.exe", rule(&config, "wow.exe"));
        assert_eq!(wow.profile.free[thp], "always");
        assert!(!wow.profile.free.contains_key("vm.compaction_proactiveness"));
        assert_eq!(wow.profile.free["vm.max_map_count"], "2147483642");
        assert_eq!(wow.why.fields.free[thp], game_origin("wow.exe"));
        assert!(wow.profile.describe().contains(&format!("{thp}=always")));
        assert_eq!(
            config.free_names().into_iter().collect::<Vec<_>>(),
            [
                thp,
                "kernel.printk",
                "vm.compaction_proactiveness",
                "vm.max_map_count"
            ]
        );
    }

    #[test]
    fn a_free_setting_must_name_a_file_below_sys_or_a_sysctl() {
        for (text, wanted) in [
            (
                "[default.sysfs]\n\"/etc/shadow\" = \"x\"",
                "default: sysfs \"/etc/shadow\": must be an absolute path below /sys",
            ),
            (
                "[games.1.sysfs]\n\"/sys/kernel/../../etc/shadow\" = \"x\"",
                "games.1: sysfs \"/sys/kernel/../../etc/shadow\": must be written plainly",
            ),
            (
                "[[regex]]\nname = \"w\"\npattern = 'a'\nsysctl = { \"swappiness\" = 1 }",
                "regex \"w\": sysctl \"swappiness\": must have at least two parts",
            ),
            (
                "[default.sysctl]\n\"/proc/sys/vm/swappiness\" = 1",
                "default: sysctl \"/proc/sys/vm/swappiness\": write the name as sysctl does",
            ),
            (
                "[default.sysctl]\n\"kernel.split_lock_mitigate\" = 0",
                "use that instead",
            ),
            (
                "[default.sysctl]\n\"vm.swappiness\" = \"\"",
                "the value is empty",
            ),
            (
                "[default.sysctl]\n\"vm.swappiness\" = true",
                "a text or a whole number",
            ),
            (
                "[default.sysctl]\n\"vm.swappiness\" = 1.5",
                "a text or a whole number",
            ),
            ("[default.sysfs]\n\"vm.swappiness\" = 1", "below /sys"),
            ("sysctl = { \"vm.swappiness\" = 1 }", "sysctl"),
        ] {
            let error = Config::parse(text).unwrap_err();
            assert!(error.contains(wanted), "{text}: {error}");
        }
    }

    /// The choices `FREE` offers outside the declarative file.
    fn free_choices() -> Choices {
        Document::parse(FREE).unwrap().profiles.free_choices()
    }

    #[test]
    fn the_declarative_file_offers_each_free_setting_with_the_values_it_gives_it() {
        let choices = free_choices();
        let values = |name: &str| choices[name].iter().cloned().collect::<Vec<_>>();
        assert_eq!(values("vm.compaction_proactiveness"), ["0", "10"]);
        assert_eq!(
            values("/sys/kernel/mm/transparent_hugepage/enabled"),
            ["always", "madvise"]
        );
        assert_eq!(values("vm.max_map_count"), ["2147483642"]);
        // a setting a profile only keeps is a choice with "keep" alone
        let kept = Document::parse("[games.1.sysctl]\n\"vm.swappiness\" = \"keep\"").unwrap();
        assert!(kept.profiles.free_choices()["vm.swappiness"].is_empty());
    }

    #[test]
    fn outside_the_declarative_file_free_settings_are_a_choice_among_its_values() {
        let choices = free_choices();
        // allowed: a value the declarative file gives the setting somewhere, "keep", nothing
        for text in [
            "[default.sysctl]\n\"vm.compaction_proactiveness\" = 10",
            "[games.\"x.exe\".sysfs]\n\"/sys/kernel/mm/transparent_hugepage/enabled\" = \"madvise\"",
            "[[regex]]\nname = \"w\"\npattern = 'a'\nsysctl = { \"vm.max_map_count\" = \"keep\" }",
            "[games.1.sysctl]\n\"kernel.printk\" = \"4 4 1 7\"",
            "[games.1]",
        ] {
            let set = ProfileSet::parse(text).unwrap();
            assert_eq!(set.only_choices(&choices), Ok(()), "{text}");
        }
        // refused: a setting it does not name, and a value it does not give that setting
        for (text, wanted) in [
            (
                "[default.sysctl]\n\"vm.swappiness\" = 10",
                "default: sysctl \"vm.swappiness\": the declarative configuration does not name",
            ),
            (
                "[games.1.sysctl]\n\"vm.swappiness\" = \"keep\"",
                "games.1: sysctl \"vm.swappiness\": the declarative configuration does not name",
            ),
            (
                "[games.1.sysctl]\n\"vm.compaction_proactiveness\" = 5",
                "games.1: sysctl \"vm.compaction_proactiveness\" = \"5\": the declarative \
                 configuration offers \"0\", \"10\" for this setting",
            ),
            (
                "[[regex]]\nname = \"w\"\npattern = 'a'\nsysfs = { \"/sys/kernel/mm/transparent_hugepage/enabled\" = \"never\" }",
                "regex \"w\": sysfs \"/sys/kernel/mm/transparent_hugepage/enabled\" = \"never\"",
            ),
            // a value of another setting is no value of this one
            (
                "[default.sysctl]\n\"vm.max_map_count\" = 0",
                "offers \"2147483642\" for this setting",
            ),
        ] {
            let error = ProfileSet::parse(text)
                .unwrap()
                .only_choices(&choices)
                .unwrap_err();
            assert!(error.contains(wanted), "{text}: {error}");
            assert!(error.contains(CHOICES_ONLY), "{error}");
        }
    }

    #[test]
    fn units_are_free_settings_that_are_frozen_or_stopped() {
        let config = Config::parse(
            r#"
            [default.units]
            "nix-daemon.service" = "stopped"
            [games."wow.exe"]
            inhibit_idle = true
            units = { "btrfs-scrub@-.service" = "frozen", "nix-daemon.service" = "keep" }
            "#,
        )
        .unwrap();
        let wow = config.resolve("wow.exe", None).profile;
        assert!(wow.inhibit_idle);
        assert!(!config.resolve("other", None).profile.inhibit_idle);
        assert_eq!(
            wow.free,
            BTreeMap::from([("btrfs-scrub@-.service".to_string(), "frozen".to_string())])
        );
        assert_eq!(
            config.free_names(),
            BTreeSet::from([
                "btrfs-scrub@-.service".to_string(),
                "nix-daemon.service".to_string()
            ])
        );
        // written and read back the same
        let again = ProfileSet::parse(&config.declared.to_toml()).unwrap();
        assert_eq!(
            again.games["wow.exe"].layer,
            config.declared.games["wow.exe"].layer
        );
        for (text, wanted) in [
            (
                "[default.units]\n\"nix-daemon.service\" = \"running\"",
                "default: units \"nix-daemon.service\": \"running\" is no state",
            ),
            (
                "[default.units]\n\"nix-daemon.service\" = 1",
                "default: units \"nix-daemon.service\": \"1\" is no state",
            ),
            (
                "[default.units]\n\"fstrim.timer\" = \"stopped\"",
                "default: units \"fstrim.timer\": a .timer cannot be paused",
            ),
            (
                "[games.1.units]\n\"gamecore.service\" = \"frozen\"",
                "games.1: units \"gamecore.service\": refused",
            ),
            (
                "[default.sysctl]\n\"nix-daemon.service\" = 1",
                "units go into the table `units`",
            ),
            ("[default]\ninhibit_idle = \"yes\"", "inhibit_idle"),
        ] {
            let error = Config::parse(text).unwrap_err();
            assert!(error.contains(wanted), "{text}: {error}");
        }
        // forcing: the inhibitor can be, a unit is a free setting
        let forced = Config::parse("force_settings = [\"inhibit_idle\"]").unwrap();
        assert!(forced.force_settings.contains("inhibit_idle"));
        let error = Config::parse("force_settings = [\"nix-daemon.service\"]").unwrap_err();
        assert!(error.contains("is a free setting"), "{error}");
    }

    #[test]
    fn outside_the_declarative_file_a_unit_is_a_choice_among_its_states() {
        let declared =
            Document::parse("[games.\"wow.exe\".units]\n\"nix-daemon.service\" = \"stopped\"")
                .unwrap();
        let choices = declared.profiles.free_choices();
        for ok in [
            "[default.units]\n\"nix-daemon.service\" = \"stopped\"",
            "[games.1.units]\n\"nix-daemon.service\" = \"keep\"",
        ] {
            assert_eq!(
                ProfileSet::parse(ok).unwrap().only_choices(&choices),
                Ok(()),
                "{ok}"
            );
        }
        for (text, wanted) in [
            (
                "[default.units]\n\"nix-daemon.service\" = \"frozen\"",
                "offers \"stopped\" for this setting",
            ),
            (
                "[default.units]\n\"sshd.service\" = \"stopped\"",
                "units \"sshd.service\": the declarative configuration does not name",
            ),
        ] {
            let error = ProfileSet::parse(text)
                .unwrap()
                .only_choices(&choices)
                .unwrap_err();
            assert!(error.contains(wanted), "{text}: {error}");
        }
    }

    #[test]
    fn a_profile_from_the_socket_carries_free_settings_as_a_profile_of_the_file_does() {
        let object = |json: serde_json::Value| match json {
            serde_json::Value::Object(object) => object,
            _ => unreachable!(),
        };
        let entry = Entry::from_json(object(serde_json::json!({"kind": "game", "key": "a",
            "sysctl": {"vm.compaction_proactiveness": "10"},
            "sysfs": {"/sys/kernel/mm/transparent_hugepage/enabled": "keep"}})))
        .unwrap();
        let Entry::Game(_, game) = entry else {
            panic!()
        };
        assert_eq!(
            game.layer.free["vm.compaction_proactiveness"].as_deref(),
            Some("10")
        );
        assert_eq!(
            game.layer.free["/sys/kernel/mm/transparent_hugepage/enabled"],
            None
        );
        // the names are checked as in the file
        for wrong in [
            serde_json::json!({"kind": "general", "sysfs": {"/etc/shadow": "x"}}),
            serde_json::json!({"kind": "general", "sysctl": {"vm..x": "1"}}),
            serde_json::json!({"kind": "general", "sysctl": {"vm.swappiness": true}}),
        ] {
            assert!(
                matches!(
                    Entry::from_json(object(wrong.clone())),
                    Err(EntryError::Profile(_))
                ),
                "{wrong}"
            );
        }
    }

    #[test]
    fn an_entry_of_the_second_layer_replaces_the_free_settings_as_a_whole() {
        let declared = Document::parse(FREE).unwrap();
        let state = ProfileSet::parse(
            "[default]\nx3d_mode = \"keep\"\n\
             [[regex]]\nname = \"wine\"\npattern = 'hots'\n\
             [games.\"wow.exe\"]\npower_profile = \"balanced\"\n\
             [games.\"wow.exe\".sysctl]\n\"vm.compaction_proactiveness\" = 10\n\
             [games.\"new.exe\".sysfs]\n\"/sys/kernel/mm/transparent_hugepage/enabled\" = \"always\"",
        )
        .unwrap();
        let config = Config::new(declared, state);
        let thp = "/sys/kernel/mm/transparent_hugepage/enabled";
        assert!(config.refused.is_empty(), "{:?}", config.refused);
        // [default] of the second layer sets none: none from [default] any more
        assert!(config.default.free.is_empty());
        let hots = config.resolve("hots.exe", rule(&config, "hots.exe"));
        assert!(hots.profile.free.is_empty(), "{:?}", hots.profile.free);
        // wow.exe: its own choice; the declarative "always" is gone with the entry
        let wow = config.resolve("wow.exe", None);
        assert_eq!(wow.profile.free["vm.compaction_proactiveness"], "10");
        assert!(!wow.profile.free.contains_key(thp));
        let new = config.resolve("new.exe", None);
        assert_eq!(new.profile.free[thp], "always");
        // written and read back
        let text = config.state.to_toml();
        assert!(
            text.contains("[games.\"wow.exe\".sysctl]\nvm.compaction_proactiveness = \"10\"")
                || text.contains("\"vm.compaction_proactiveness\" = \"10\""),
            "{text}"
        );
        let back = ProfileSet::parse(&text).unwrap();
        let layers = |set: &ProfileSet| -> Vec<Layer> {
            set.games.values().map(|game| game.layer.clone()).collect()
        };
        assert_eq!(layers(&back), layers(&config.state));
    }

    #[test]
    fn a_free_setting_of_the_second_layer_the_declarative_file_does_not_offer_is_not_used() {
        let state = ProfileSet::parse(
            "[games.\"wow.exe\"]\nname = \"WoW\"\n\
             [games.\"wow.exe\".sysctl]\n\"vm.compaction_proactiveness\" = 5\n\
             \"vm.max_map_count\" = \"2147483642\"\n\"vm.swappiness\" = 1",
        )
        .unwrap();
        let config = Config::new(Document::parse(FREE).unwrap(), state);
        let wow = &config.state.games["wow.exe"];
        assert_eq!(wow.name, "WoW", "the rest of the entry stays");
        assert_eq!(
            wow.layer.free.keys().collect::<Vec<_>>(),
            ["vm.max_map_count"],
            "only what the declarative file offers"
        );
        assert_eq!(config.refused.len(), 2, "{:?}", config.refused);
        assert!(config.refused[0]
            .starts_with("games.wow.exe: sysctl \"vm.compaction_proactiveness\" = \"5\""));
        assert!(config.refused[1].starts_with("games.wow.exe: sysctl \"vm.swappiness\""));
        // the declarative file alone offers nothing: all of it is refused
        let bare = Config::new(Document::parse("").unwrap(), config.state.clone());
        assert!(bare.state.games["wow.exe"].layer.free.is_empty());
        assert_eq!(bare.refused.len(), 1);
    }

    #[test]
    fn a_profile_names_a_file_once_whatever_way_leads_to_it() {
        // on this machine both ways lead to the same file of the device
        let file = |name: &str| {
            name.ends_with("sda/queue/scheduler")
                .then(|| "/sys/devices/pci0/block/sda/queue/scheduler".to_string())
        };
        let twice = r#"
            [games."wow.exe".sysfs]
            "/sys/block/sda/queue/scheduler" = "none"
            "/sys/class/block/sda/queue/scheduler" = "kyber"
        "#;
        let mut config = Config::parse(twice).unwrap();
        assert_eq!(
            config.one_name_per_file(&file).unwrap_err(),
            "games.wow.exe: sysfs \"/sys/block/sda/queue/scheduler\" and \
             \"/sys/class/block/sda/queue/scheduler\" lead to the same file here \
             (/sys/devices/pci0/block/sda/queue/scheduler); a profile names a file once"
        );
        // where they are two files, nothing is wrong
        let mut elsewhere = Config::parse(twice).unwrap();
        elsewhere.one_name_per_file(&|_| None).unwrap();

        // in two profiles each is fine: the first game keeps the file
        let apart = r#"
            [games."wow.exe".sysfs]
            "/sys/block/sda/queue/scheduler" = "none"
            [games."hots.exe".sysfs]
            "/sys/class/block/sda/queue/scheduler" = "kyber"
        "#;
        let mut config = Config::parse(apart).unwrap();
        config.one_name_per_file(&file).unwrap();
        assert!(config.refused.is_empty());

        // the daemon's own file may choose both: the later name is taken out, with a warning
        let state = ProfileSet::parse(
            "[games.\"new.exe\".sysfs]\n\"/sys/block/sda/queue/scheduler\" = \"none\"\n\
             \"/sys/class/block/sda/queue/scheduler\" = \"kyber\"",
        )
        .unwrap();
        let mut config = Config::new(Document::parse(apart).unwrap(), state);
        assert!(config.refused.is_empty(), "{:?}", config.refused);
        config.one_name_per_file(&file).unwrap();
        assert_eq!(config.refused.len(), 1, "{:?}", config.refused);
        assert!(config.refused[0].starts_with(
            "games.new.exe: sysfs \"/sys/block/sda/queue/scheduler\" and \
             \"/sys/class/block/sda/queue/scheduler\" lead to the same file here"
        ));
        let new = config.resolve("new.exe", None);
        assert_eq!(
            new.profile.free.keys().collect::<Vec<_>>(),
            ["/sys/block/sda/queue/scheduler"]
        );
        assert!(config.state.games["new.exe"].layer.free.len() == 1);
    }

    #[test]
    fn descriptions_say_what_a_free_setting_is_for_in_the_declarative_file_only() {
        let config = Config::parse(
            "[descriptions]\n\"vm.compaction_proactiveness\" = \"  Off while  playing \"\n\
             \"/sys/kernel/mm/transparent_hugepage/enabled\" = \"THP\"\n\
             [default.sysctl]\n\"vm.compaction_proactiveness\" = 0",
        )
        .unwrap();
        assert_eq!(
            config.descriptions["vm.compaction_proactiveness"],
            "Off while playing"
        );
        assert_eq!(config.descriptions.len(), 2);
        for (text, wanted) in [
            ("[descriptions]\n\"x3d_mode\" = \"a\"", "is no free setting"),
            (
                "[descriptions]\n\"/etc/x\" = \"a\"",
                "descriptions: sysfs \"/etc/x\"",
            ),
            (
                "[descriptions]\n\"vm.swappiness\" = \" \"",
                "the description is empty",
            ),
            ("[descriptions]\n\"vm.swappiness\" = 1", "expected a string"),
            (
                "[default.descriptions]\n\"vm.swappiness\" = \"a\"",
                "descriptions",
            ),
        ] {
            let error = Config::parse(text).unwrap_err();
            assert!(error.contains(wanted), "{text}: {error}");
        }
        let state = ProfileSet::parse("[descriptions]\n\"vm.swappiness\" = \"a\"").unwrap_err();
        assert!(
            state.starts_with("descriptions: this file holds profiles only"),
            "{state}"
        );
    }

    #[test]
    fn free_settings_cannot_be_forced() {
        for name in ["vm.swappiness", "/sys/kernel/mm/ksm/run"] {
            let error = Config::parse(&format!("force_settings = [\"{name}\"]")).unwrap_err();
            assert!(
                error.starts_with("force_settings: ") && error.contains("nothing to force"),
                "{error}"
            );
        }
    }

    #[test]
    fn write_group_names_who_may_change_profiles_besides_root() {
        assert_eq!(Config::parse("").unwrap().write_group, "wheel");
        let debian = Config::parse("write_group = \"sudo\"").unwrap();
        assert_eq!(debian.write_group, "sudo");
        // one group name: not empty, no white space, not a list or a number
        let empty = Config::parse("write_group = \"\"").unwrap_err();
        assert!(empty.contains("write_group"), "{empty}");
        assert!(Config::parse("write_group = \"a b\"").is_err());
        assert!(Config::parse("write_group = [\"sudo\", \"wheel\"]").is_err());
        assert!(Config::parse("write_group = 27").is_err());
        // declarative only: whoever may write the daemon's file must not be able to widen
        // through it who may write
        let state = ProfileSet::parse("write_group = \"users\"").unwrap_err();
        assert!(
            state.contains("'write_group' belongs into the declarative configuration"),
            "{state}"
        );
    }

    #[test]
    fn force_settings_names_settings_as_profiles_do() {
        assert!(Config::parse("").unwrap().force_settings.is_empty());
        let config = Config::parse(
            "force_settings = [\"disable_split_lock\", \"x3d_mode\", \"disable_split_lock\"]",
        )
        .unwrap();
        // a set: naming a setting twice changes nothing
        assert_eq!(
            config.force_settings.iter().collect::<Vec<_>>(),
            ["disable_split_lock", "x3d_mode"]
        );
        let all = Config::parse(
            "force_settings = [\"performance\", \"x3d_mode\", \"disable_split_lock\"]",
        )
        .unwrap();
        assert_eq!(all.force_settings.len(), 3);
        // the power profile under its name and under the older one: the same setting
        for names in [
            "\"power_profile\"",
            "\"performance\"",
            "\"performance\", \"power_profile\"",
        ] {
            let config = Config::parse(&format!("force_settings = [{names}]")).unwrap();
            assert_eq!(
                config.force_settings.iter().collect::<Vec<_>>(),
                ["power_profile"],
                "{names}"
            );
        }
        assert!(Config::parse("force_settings = []")
            .unwrap()
            .force_settings
            .is_empty());

        // the name of the kernel switch is not the name profiles use
        let knob = Config::parse("force_settings = [\"split_lock_mitigate\"]").unwrap_err();
        assert!(knob.contains("split_lock_mitigate"), "{knob}");
        assert!(knob.contains("disable_split_lock"), "{knob}");
        let typo = Config::parse("force_settings = [\"x3d\"]").unwrap_err();
        assert!(typo.contains("x3d"), "{typo}");
        // start and stop are no settings of the machine
        assert!(Config::parse("force_settings = [\"start\"]").is_err());
        assert!(Config::parse("force_settings = \"x3d_mode\"").is_err());
        assert!(Config::parse("force_settings = [1]").is_err());
        // it belongs to the machine, not to a profile
        let nested = Config::parse("[default]\nforce_settings = [\"x3d_mode\"]").unwrap_err();
        assert!(nested.contains("force_settings"), "{nested}");
    }

    #[test]
    fn mistakes_are_rejected_with_the_key_named() {
        let typo = Config::parse("[default]\nx3d_mod = \"cache\"").unwrap_err();
        assert!(typo.contains("x3d_mod"), "{typo}");
        let mode = Config::parse("[games.1]\nx3d_mode = \"turbo\"").unwrap_err();
        assert!(
            mode.contains("turbo") || mode.contains("x3d_mode"),
            "{mode}"
        );
        // a value of the wrong type names the values there are, as a wrong word does
        for (setting, words) in [
            (
                "power_profile",
                "`performance`, `balanced`, `power-saver`, `keep`",
            ),
            ("x3d_mode", "`cache`, `frequency`, `keep`"),
        ] {
            for value in ["3", "\"turbo\""] {
                let error = Config::parse(&format!("[default]\n{setting} = {value}")).unwrap_err();
                assert!(
                    error.contains(&format!("expected one of {words}")),
                    "{error}"
                );
            }
        }
        // 0 is no interval, and the message does not say it would be one
        assert_eq!(
            Config::parse("poll_interval = 0").unwrap_err(),
            "poll_interval: must be more than 0 and at most 3600 seconds"
        );
        assert!(Config::parse("poll_interval = 3600").is_ok());
        assert!(Config::parse("grace = -1").unwrap_err().contains("grace"));
        assert!(Config::parse("grace = 0").is_ok());
        assert!(Config::parse("[default]\nignore = true").is_err());
        assert!(Config::parse("[games.\"A.exe\"]\n[games.\"a.exe\"]").is_err());
        let empty = Config::parse("[games.\"\"]").unwrap_err();
        assert!(empty.contains("empty key"), "{empty}");
    }

    #[test]
    fn a_file_is_loaded_and_every_message_names_it() {
        let dir = crate::testutil::TempDir::new("config");
        let file = dir.path().join("config.toml");
        let path = file.to_str().unwrap();

        let missing = Config::load(path).unwrap_err();
        assert!(missing.starts_with(path), "{missing}");

        std::fs::write(&file, "[[regex]]\nname = \"wine\"\npattern = '('").unwrap();
        let invalid = Config::load(path).unwrap_err();
        assert!(
            invalid.starts_with(path) && invalid.contains("regex \"wine\""),
            "{invalid}"
        );

        let nothing =
            "[default]\nx3d_mode = \"keep\"\ndisable_split_lock = false\nperformance = false";
        std::fs::write(&file, nothing).unwrap();
        assert_eq!(Config::load(path).unwrap().default.describe(), "no changes");
    }

    const LAYERED: &str = r#"
        [default]
        x3d_mode = "cache"
        performance = false
        start = "from default"

        [[regex]]
        name = "wine"
        pattern = '\.exe$'
        x3d_mode = "frequency"
        stop = "from wine"

        [[regex]]
        name = "launchers"
        pattern = '^(battle\.net|agent)\.exe$'
        priority = 10
        ignore = true

        [games."Wow.exe"]
        name = "World of Warcraft"
        x3d_mode = "keep"

        [games."agent.exe"]
        performance = true

        [games."battle.net.exe"]
        ignore = true
    "#;

    #[test]
    fn precedence_is_game_over_regex_over_default() {
        let config = Config::parse(LAYERED).unwrap();

        // only the regex profile applies: it overrides [default] where it says something
        let hots = config.resolve("hots.exe", rule(&config, "hots.exe"));
        assert_eq!(hots.profile.key, "hots.exe");
        assert_eq!(hots.profile.name, "hots.exe");
        assert_eq!(hots.profile.x3d_mode, X3dMode::Frequency);
        assert_eq!(hots.profile.power_profile, PowerProfile::Keep);
        assert_eq!(hots.profile.start, "from default");
        assert_eq!(hots.profile.stop, "from wine");
        assert_eq!(hots.why.layers, [Origin::General, regex_origin("wine")]);
        assert_eq!(hots.why.fields.x3d_mode, regex_origin("wine"));
        assert_eq!(hots.why.fields.power_profile, Origin::General);
        assert_eq!(hots.why.fields.disable_split_lock, Origin::Builtin);

        // the game profile lies on top of both and only changes what it sets
        let wow = config.resolve("wow.exe", rule(&config, "wow.exe"));
        assert_eq!(wow.profile.name, "World of Warcraft");
        assert_eq!(wow.profile.x3d_mode, X3dMode::Keep);
        assert_eq!(wow.profile.stop, "from wine");
        assert_eq!(wow.profile.start, "from default");
        assert_eq!(
            wow.why.layers,
            [
                Origin::General,
                regex_origin("wine"),
                game_origin("wow.exe")
            ]
        );
        assert_eq!(wow.why.fields.x3d_mode, game_origin("wow.exe"));
        assert_eq!(wow.why.fields.stop, regex_origin("wine"));

        // a Steam game no regex profile matches: [default] and nothing else
        let steam = config.resolve("427520", None);
        assert_eq!(steam.profile.x3d_mode, X3dMode::Cache);
        assert_eq!(steam.why.layers, [Origin::General]);
    }

    #[test]
    fn a_regex_profile_can_say_that_a_program_is_no_game() {
        let config = Config::parse(LAYERED).unwrap();
        let launchers = rule(&config, "agent.exe");
        assert_eq!(
            config.regex.get(launchers.unwrap()).unwrap().name,
            "launchers"
        );
        // priority 10 beats the catch-all defined before it
        assert!(config.ignored("updater.exe", rule(&config, "battle.net.exe")));
        assert!(!config.ignored("hots.exe", rule(&config, "hots.exe")));

        // a game profile for the same name makes the program a game again ...
        assert!(!config.ignored("agent.exe", launchers));
        let agent = config.resolve("agent.exe", launchers);
        assert!(!agent.profile.ignore);
        assert_eq!(agent.profile.power_profile, PowerProfile::Performance);
        assert_eq!(
            agent.why.layers,
            [
                Origin::General,
                regex_origin("launchers"),
                game_origin("agent.exe")
            ]
        );
        // ... unless it says ignore itself
        assert!(config.ignored("battle.net.exe", launchers));
        assert!(config.resolve("battle.net.exe", launchers).profile.ignore);
        // and a game profile can take out what a regex profile would make a game
        assert!(config.ignored("battle.net.exe", rule(&config, "hots.exe")));
    }

    #[test]
    fn regex_tables_keep_the_order_of_the_file() {
        let config = Config::parse(
            r#"
            [[regex]]
            name = "zulu"
            pattern = "a"
            [[regex]]
            name = "alpha"
            pattern = "a"
            [[regex]]
            name = "mike"
            pattern = "a"
            priority = 0
            "#,
        )
        .unwrap();
        let names: Vec<&str> = (0..config.regex.len())
            .map(|index| config.regex.get(index).unwrap().name.as_str())
            .collect();
        assert_eq!(names, ["zulu", "alpha", "mike"]);
        // all three match with the same priority: the first in the file wins
        assert_eq!(rule(&config, "a"), Some(0));
    }

    #[test]
    fn regex_tables_can_match_the_command_line() {
        let config = Config::parse(
            r#"
            [[regex]]
            name = "blizzard"
            target = "cmdline"
            pattern = '\\World of Warcraft\\'
            "#,
        )
        .unwrap();
        let argv = [r"C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe".to_string()];
        assert_eq!(config.regex.winner("wow.exe", &argv), Some(0));
        assert_eq!(
            config.regex.winner("wow.exe", &["wow.exe".to_string()]),
            None
        );
    }

    #[test]
    fn regex_mistakes_are_errors_that_name_profile_and_pattern() {
        let invalid = Config::parse("[[regex]]\nname = \"wine\"\npattern = '(\\.exe'").unwrap_err();
        assert!(invalid.contains("regex \"wine\""), "{invalid}");
        assert!(invalid.contains("(\\.exe"), "{invalid}");
        assert!(invalid.contains("unclosed group"), "{invalid}");

        let huge = Config::parse("[[regex]]\nname = \"huge\"\npattern = '\\w{4000}'").unwrap_err();
        assert!(
            huge.contains("regex \"huge\"") && huge.contains("too large"),
            "{huge}"
        );

        let unnamed = Config::parse("[[regex]]\npattern = 'a'").unwrap_err();
        assert!(unnamed.contains("name"), "{unnamed}");
        let empty_name = Config::parse("[[regex]]\nname = \"\"\npattern = 'a'").unwrap_err();
        assert!(
            empty_name.contains("regex #1") && empty_name.contains("'a'"),
            "{empty_name}"
        );
        let no_pattern = Config::parse("[[regex]]\nname = \"wine\"").unwrap_err();
        assert!(no_pattern.contains("pattern"), "{no_pattern}");
        let empty = Config::parse("[[regex]]\nname = \"wine\"\npattern = ''").unwrap_err();
        assert!(
            empty.contains("regex \"wine\"") && empty.contains("empty"),
            "{empty}"
        );

        let twice = Config::parse(
            "[[regex]]\nname = \"wine\"\npattern = 'a'\n[[regex]]\nname = \"wine\"\npattern = 'b'",
        )
        .unwrap_err();
        assert!(
            twice.contains("regex \"wine\"") && twice.contains("twice"),
            "{twice}"
        );

        let typo = Config::parse("[[regex]]\nname = \"wine\"\npattern = 'a'\ntarget = \"path\"")
            .unwrap_err();
        assert!(typo.contains("path") || typo.contains("target"), "{typo}");
        let unknown =
            Config::parse("[[regex]]\nname = \"wine\"\npattern = 'a'\nprio = 1").unwrap_err();
        assert!(unknown.contains("prio"), "{unknown}");
        // a keyed table has no order, so it is not accepted in place of the array
        assert!(Config::parse("[regex.wine]\npattern = 'a'").is_err());
    }

    #[test]
    fn files_without_content_and_odd_names_are_fine() {
        // nothing but white space, comments or empty tables is the same as an empty file
        for text in [
            "",
            "\n\n",
            "   \t\n",
            "# only a comment",
            "[default]\n[games]\n",
            "regex = []\n",
        ] {
            let config = Config::parse(text).unwrap_or_else(|error| panic!("{text:?}: {error}"));
            assert_eq!(config.games.len() + config.regex.len(), 0, "{text:?}");
            assert_eq!(config.default.x3d_mode, X3dMode::Cache, "{text:?}");
        }
        // keys and names with spaces, capitals and letters outside ASCII
        let config = Config::parse(
            r#"
            [[regex]]
            name = "Größe & Ärger (alle)"
            pattern = '^ärger im büro'
            [games."ÄRGER im Büro.EXE"]
            name = "Ärger im Büro – Die Rückkehr"
            [games."  two  spaces .exe"]
            "#,
        )
        .unwrap();
        let key = "ärger im büro.exe";
        let resolved = config.resolve(key, rule(&config, key));
        assert_eq!(resolved.profile.name, "Ärger im Büro – Die Rückkehr");
        assert_eq!(
            resolved.why.describe(),
            "[default] < regex \"Größe & Ärger (alle)\" < game \"ärger im büro.exe\""
        );
        assert!(config.games.contains_key("  two  spaces .exe"));
        // keys differ only in case: the same game twice
        assert!(Config::parse("[games.\"ÄRGER.exe\"]\n[games.\"ärger.EXE\"]").is_err());
    }

    #[test]
    fn version_one_is_the_default_and_a_newer_one_is_an_error() {
        assert_eq!(VERSION, 1);
        assert!(Config::parse("version = 1").is_ok());
        assert!(Config::parse("version = 1\n[games.1]\nname = \"x\"").is_ok());

        let newer = Config::parse("version = 2\n[games.1]").unwrap_err();
        assert!(newer.contains("version = 2"), "{newer}");
        assert!(newer.contains("up to version 1"), "{newer}");
        assert!(newer.contains("update gamecore"), "{newer}");
        // a newer file is refused before its unknown keys are looked at
        let future = Config::parse("version = 7\nnew_key = true").unwrap_err();
        assert!(future.contains("version = 7"), "{future}");

        assert!(Config::parse("version = 0")
            .unwrap_err()
            .contains("start at 1"));
        assert!(Config::parse("version = -3").is_err());
        let text = Config::parse("version = \"1\"").unwrap_err();
        assert!(text.contains("whole number"), "{text}");
        assert!(Config::parse("version = 1.0").is_err());
    }

    /// An invented history: version 1 called the tables `[profile.*]` and the mode `x3d`,
    /// version 2 renamed the tables to `[games.*]`, version 3 (today's format) the key.
    fn tables_renamed(doc: &mut toml::Table) -> Result<(), String> {
        if let Some(profiles) = doc.remove("profile") {
            if doc.insert("games".to_string(), profiles).is_some() {
                return Err("both [profile] and [games] are present".to_string());
            }
        }
        Ok(())
    }

    fn key_renamed(doc: &mut toml::Table) -> Result<(), String> {
        let games = doc.get_mut("games").and_then(toml::Value::as_table_mut);
        for (_, game) in games.into_iter().flatten() {
            let Some(game) = game.as_table_mut() else {
                continue;
            };
            if let Some(mode) = game.remove("x3d") {
                game.insert("x3d_mode".to_string(), mode);
            }
        }
        Ok(())
    }

    const HISTORY: &[Migration] = &[tables_renamed, key_renamed];

    #[test]
    fn an_older_format_is_migrated_step_by_step_when_loaded() {
        // no version: version 1, both steps run
        let oldest = Config::parse_with("[profile.427520]\nx3d = \"frequency\"", HISTORY).unwrap();
        assert_eq!(
            oldest.resolve("427520", None).profile.x3d_mode,
            X3dMode::Frequency
        );
        // version 2: only the second step runs
        let older =
            Config::parse_with("version = 2\n[games.427520]\nx3d = \"keep\"", HISTORY).unwrap();
        assert_eq!(
            older.resolve("427520", None).profile.x3d_mode,
            X3dMode::Keep
        );
        // the first step did not run for it: [profile] is unknown in version 2
        assert!(Config::parse_with("version = 2\n[profile.1]", HISTORY).is_err());

        // today's version: nothing runs, old spellings are mistakes
        let current =
            Config::parse_with("version = 3\n[games.427520]\nx3d_mode = \"keep\"", HISTORY)
                .unwrap();
        assert_eq!(
            current.resolve("427520", None).profile.x3d_mode,
            X3dMode::Keep
        );
        let stale =
            Config::parse_with("version = 3\n[games.1]\nx3d = \"keep\"", HISTORY).unwrap_err();
        assert!(stale.contains("x3d"), "{stale}");
        assert!(Config::parse_with("version = 4", HISTORY)
            .unwrap_err()
            .contains("up to version 3"));
    }

    #[test]
    fn a_failing_migration_names_the_step_and_a_migrated_file_is_still_validated() {
        let both = Config::parse_with("[profile.1]\n[games.2]", HISTORY).unwrap_err();
        assert!(
            both.contains("from version 1 to 2") && both.contains("[profile] and [games]"),
            "{both}"
        );
        // what the migration produces goes through the same checks as a current file
        let invalid = Config::parse_with("[profile.1]\nx3d = \"turbo\"", HISTORY).unwrap_err();
        assert!(
            invalid.contains("turbo") || invalid.contains("x3d_mode"),
            "{invalid}"
        );
        let unknown = Config::parse_with("[profile.1]\nbogus = 1", HISTORY).unwrap_err();
        assert!(unknown.contains("bogus"), "{unknown}");
    }

    #[test]
    fn migration_rewrites_the_version_of_the_document() {
        let mut doc: toml::Table = toml::from_str("[profile.1]").unwrap();
        assert!(migrate(&mut doc, HISTORY).unwrap());
        assert_eq!(doc["version"].as_integer(), Some(3));
        assert!(doc.contains_key("games") && !doc.contains_key("profile"));
        // a current document is left alone
        let mut doc: toml::Table = toml::from_str("version = 3").unwrap();
        assert!(!migrate(&mut doc, HISTORY).unwrap());
    }
    const DECLARED: &str = r#"
        grace = 2
        [default]
        x3d_mode = "frequency"
        start = "declared start"

        [[regex]]
        name = "wine"
        pattern = '\.exe$'
        stop = "declared stop"

        [[regex]]
        name = "launchers"
        pattern = '^agent\.exe$'
        ignore = true

        [games."Wow.exe"]
        name = "World of Warcraft"
        performance = false

        [games.427520]
        x3d_mode = "keep"
    "#;

    fn layered(state: &str) -> Config {
        Config::new(
            Document::parse(DECLARED).unwrap(),
            ProfileSet::parse(state).unwrap(),
        )
    }

    fn order(config: &Config) -> Vec<(&str, Source)> {
        config
            .regex
            .in_order()
            .map(|rule| (rule.name.as_str(), rule.source))
            .collect()
    }

    #[test]
    fn without_a_second_layer_the_declarative_file_applies_as_before() {
        let both = layered("");
        let alone = Config::parse(DECLARED).unwrap();
        assert!(both.state.is_empty());
        assert_eq!(both.grace, Duration::from_secs(2));
        assert_eq!(both.general, alone.general);
        assert_eq!(both.games, alone.games);
        assert_eq!(order(&both), order(&alone));
        assert_eq!(both.general_source(), Some(Source::Config));
        assert_eq!(Config::parse("").unwrap().general_source(), None);
    }

    #[test]
    fn an_entry_of_the_second_layer_replaces_the_declarative_one_as_a_whole() {
        let config = layered(
            r#"
            [default]
            performance = false

            [[regex]]
            name = "wine"
            pattern = '^wow\.exe$'
            x3d_mode = "cache"

            [games."WOW.EXE"]
            x3d_mode = "keep"

            [games."new.exe"]
            "#,
        );
        // [default]: the declarative x3d_mode and start are gone, not inherited
        assert_eq!(config.general_source(), Some(Source::State));
        assert_eq!(config.general.x3d_mode, None);
        assert_eq!(config.general.start, None);
        assert_eq!(config.default.x3d_mode, X3dMode::Cache);
        assert_eq!(config.default.power_profile, PowerProfile::Keep);

        // regex "wine": pattern and settings of the second layer; the declarative stop is gone
        let wow = config.resolve("wow.exe", rule(&config, "wow.exe"));
        assert_eq!(wow.profile.stop, "");
        assert_eq!(rule(&config, "hots.exe"), None);
        // the game profile: no name and no performance = false of its own any more
        assert_eq!(wow.profile.name, "WOW.EXE");
        assert_eq!(
            wow.profile.power_profile,
            PowerProfile::Keep,
            "from [default] of the second layer"
        );
        assert_eq!(wow.why.fields.power_profile, Origin::General);
        assert_eq!(wow.profile.x3d_mode, X3dMode::Keep);
        assert_eq!(config.games["wow.exe"].source, Source::State);
        assert_eq!(config.games["427520"].source, Source::Config);
        assert_eq!(config.games["new.exe"].source, Source::State);
        // both layers stay known as written
        assert!(config.declared.games["wow.exe"].named);
        assert_eq!(config.declared.regex.len(), 2);
        assert_eq!(config.state.regex.len(), 1);
    }

    #[test]
    fn removing_the_entry_of_the_second_layer_brings_the_declarative_one_back() {
        let config = layered("[games.\"wow.exe\"]\nignore = true\n[default]");
        assert!(config.ignored("wow.exe", None));
        assert_eq!(config.general.x3d_mode, None);
        let back = config.with_state(ProfileSet::default());
        assert!(!back.ignored("wow.exe", None));
        assert_eq!(
            back.resolve("wow.exe", None).profile.name,
            "World of Warcraft"
        );
        assert_eq!(back.general.x3d_mode, Some(X3dMode::Frequency));
        assert_eq!(back.grace, Duration::from_secs(2));
    }

    #[test]
    fn regex_profiles_of_both_layers_are_tried_in_one_order() {
        let config = layered(
            r#"
            [[regex]]
            name = "ui-low"
            pattern = 'a'
            priority = -5
            [[regex]]
            name = "launchers"
            pattern = '^agent'
            [[regex]]
            name = "ui-tie"
            pattern = 'a'
            [[regex]]
            name = "ui-high"
            pattern = 'a'
            priority = 7
            "#,
        );
        // highest priority first; on a tie the second layer before the declarative file,
        // within a layer the order of the file; the overridden "launchers" appears once
        assert_eq!(
            order(&config),
            [
                ("ui-high", Source::State),
                ("launchers", Source::State),
                ("ui-tie", Source::State),
                ("wine", Source::Config),
                ("ui-low", Source::State),
            ]
        );
        // the override is no ignore rule any more
        assert!(!config.ignored("agent.exe", rule(&config, "agent.exe")));
    }

    #[test]
    fn the_second_layer_holds_profiles_only() {
        for (text, key) in [
            ("poll_interval = 1", "poll_interval"),
            ("grace = 1", "grace"),
            ("min_uid = 0", "min_uid"),
            ("detect_steam = false", "detect_steam"),
            ("steam_non_games = false", "steam_non_games"),
            ("force_settings = []", "force_settings"),
        ] {
            let error = ProfileSet::parse(text).unwrap_err();
            assert!(
                error.starts_with(key) && error.contains("profiles only"),
                "{error}"
            );
        }
        assert!(ProfileSet::parse("version = 1").unwrap().is_empty());
        assert!(ProfileSet::parse("version = 2").is_err());
        assert!(ProfileSet::parse("[games.1]\nbogus = 1").is_err());
        assert!(ProfileSet::parse("[[regex]]\nname = \"a\"\npattern = '('").is_err());
        // the declarative file tells which of these keys it sets
        let document = Document::parse("grace = 1\nforce_settings = []\n[default]").unwrap();
        assert_eq!(document.other_keys, ["grace", "force_settings"]);
    }

    #[test]
    fn profiles_are_written_as_a_file_that_reads_back_the_same() {
        let text = r#"
            [default]
            x3d_mode = "keep"
            stop = "echo 'bye' \"now\"\n# not a comment"

            [[regex]]
            name = "Größe & Ärger"
            pattern = '''(?x) ^(
              wow | \ helper   # two lines
            )\.exe$'''
            target = "cmdline"
            priority = -3
            ignore = true

            [[regex]]
            name = "second"
            pattern = '\\Blizzard\\'
            performance = false

            [games."ärger im büro.exe"]
            name = "Ärger – Die Rückkehr"
            disable_split_lock = false
            start = 'notify-send "GameCore" "$GAMECORE_NAME"'

            [games.427520]
            ignore = true
        "#;
        let set = ProfileSet::parse(text).unwrap();
        let written = set.to_toml();
        assert!(written.starts_with("version = 1\n"), "{written}");
        let back = ProfileSet::parse(&written).unwrap_or_else(|e| panic!("{e}\n{written}"));
        assert_eq!(back.general, set.general);
        assert_eq!(back.games, set.games);
        let rules = |set: &ProfileSet| -> Vec<_> {
            set.regex
                .iter()
                .map(|r| {
                    (
                        r.name.clone(),
                        r.pattern.clone(),
                        r.target,
                        r.priority,
                        r.ignore,
                        r.layer.clone(),
                    )
                })
                .collect()
        };
        assert_eq!(rules(&back), rules(&set));
        assert!(!back.games["427520"].named && back.games["ärger im büro.exe"].named);
        // writing it again changes nothing
        assert_eq!(back.to_toml(), written);

        // an empty [default] is a profile that sets nothing, not a missing one
        let empty = ProfileSet::parse("[default]").unwrap();
        assert_eq!(empty.general, Some(Layer::default()));
        let back = ProfileSet::parse(&empty.to_toml()).unwrap();
        assert_eq!(back.general, Some(Layer::default()));
        assert_eq!(ProfileSet::default().to_toml(), "version = 1\n");
    }

    #[test]
    fn priorities_and_cores_are_read_inherited_and_written_back() {
        let text = r#"
            [default]
            nice = -5
            io_priority = "best-effort/0"
            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            io_priority = "realtime"
            [games."wow.exe"]
            pin_cores = "cache"
            [games."other.exe"]
            nice = "keep"
            pin_cores = "0-7, 16-23"
            [games."hybrid.exe"]
            pin_cores = "p-cores"
        "#;
        let config = Config::parse(text).unwrap();
        let wine = config.regex.winner("wow.exe", &["wow.exe".to_string()]);
        let wow = config.resolve("wow.exe", wine);
        assert_eq!(wow.profile.nice, Nice::Value(-5));
        assert_eq!(wow.profile.io_priority.key(), "realtime/4");
        assert_eq!(wow.profile.pin_cores, PinCores::Cache);
        assert_eq!(wow.why.fields.nice, Origin::General);
        assert_eq!(wow.why.fields.io_priority, regex_origin("wine"));
        assert_eq!(wow.why.fields.pin_cores, game_origin("wow.exe"));
        assert_eq!(
            wow.profile.thread_wishes(),
            BTreeMap::from([
                ("io_priority".to_string(), "realtime/4".to_string()),
                ("nice".to_string(), "-5".to_string()),
                ("pin_cores".to_string(), "cache".to_string()),
            ])
        );
        assert_eq!(
            wow.profile.describe(),
            "x3d_mode=cache, split-lock mitigation off, performance profile, nice -5, I/O \
             priority realtime/4, pinned to the cores with the larger L3 cache"
        );
        let other = config.resolve("other.exe", None).profile;
        assert_eq!(other.nice, Nice::Keep);
        assert_eq!(other.pin_cores.key(), "0-7,16-23");
        assert_eq!(other.thread_wishes().get("nice"), None);
        // the built-in values change nothing
        let plain = Config::parse("").unwrap().default;
        assert!(plain.thread_wishes().is_empty());

        // written back as it was read
        let written = config.declared.to_toml();
        assert!(written.contains("nice = -5"), "{written}");
        assert!(written.contains("nice = \"keep\""), "{written}");
        assert!(written.contains("pin_cores = \"0-7,16-23\""), "{written}");
        assert!(
            written.contains("io_priority = \"realtime/4\""),
            "{written}"
        );
        let back = ProfileSet::parse(&written).unwrap();
        assert_eq!(back.to_toml(), written);

        let weighted =
            Config::parse("[default]\ncpu_weight = 1000\n[games.\"a.exe\"]\ncpu_weight = \"keep\"")
                .unwrap();
        assert_eq!(weighted.default.cpu_weight, CpuWeight::Value(1000));
        assert_eq!(
            weighted.resolve("a.exe", None).profile.cpu_weight,
            CpuWeight::Keep
        );
        assert!(weighted.default.describe().contains("CPU weight 1000"));
        let text = weighted.declared.to_toml();
        assert!(
            text.contains("cpu_weight = 1000") && text.contains("cpu_weight = \"keep\""),
            "{text}"
        );
        for wrong in [
            "cpu_weight = 0",
            "cpu_weight = 10001",
            "cpu_weight = \"idle\"",
            "cpu_weight = -1",
        ] {
            let error = Config::parse(&format!("[default]\n{wrong}")).unwrap_err();
            assert!(error.contains("cpu_weight"), "{wrong}: {error}");
        }
        let forced = Config::parse("force_settings = [\"nice\", \"io_priority\"]").unwrap();
        assert_eq!(
            forced.force_settings.iter().collect::<Vec<_>>(),
            ["io_priority", "nice"]
        );
    }

    #[test]
    fn wrong_priorities_and_cores_are_errors_with_the_key_named() {
        for (line, key) in [
            ("nice = -21", "nice"),
            ("nice = 20", "nice"),
            ("nice = \"high\"", "nice"),
            ("nice = 1.5", "nice"),
            ("io_priority = \"best-effort/8\"", "io_priority"),
            ("io_priority = \"none\"", "io_priority"),
            ("io_priority = \"idle/2\"", "io_priority"),
            ("io_priority = 2", "io_priority"),
            ("pin_cores = \"7-3\"", "pin_cores"),
            ("pin_cores = \"\"", "pin_cores"),
            ("pin_cores = \"e-cores\"", "pin_cores"),
        ] {
            let error = Config::parse(&format!("[games.\"a.exe\"]\n{line}")).unwrap_err();
            assert!(error.contains(key), "{line}: {error}");
        }
    }

    #[test]
    fn only_a_games_own_profile_may_pin_it_to_cores() {
        let error = Config::parse("[default]\npin_cores = \"cache\"").unwrap_err();
        assert!(
            error.starts_with("default: pin_cores: only a game's own profile"),
            "{error}"
        );
        let error =
            Config::parse("[[regex]]\nname = \"wine\"\npattern = 'exe$'\npin_cores = \"0-3\"")
                .unwrap_err();
        assert!(
            error.starts_with("regex \"wine\": pin_cores: only a game's own profile"),
            "{error}"
        );
        // "keep" pins nothing and is taken everywhere
        assert!(Config::parse("[default]\npin_cores = \"keep\"").is_ok());
        assert!(Config::parse("[games.\"a.exe\"]\npin_cores = \"cache\"").is_ok());
        // the same for the daemon's own file and the socket
        assert!(ProfileSet::parse("[default]\npin_cores = \"p-cores\"").is_err());
        // a profile that names a scheduler does not set what the scheduler decides itself
        for (table, prefix) in [
            ("[default]", "default: "),
            ("[games.\"a.exe\"]", "games.a.exe: "),
            ("[[regex]]\nname = \"w\"\npattern = 'x'", "regex \"w\": "),
        ] {
            for (setting, named) in [
                ("nice = -5", "nice"),
                ("cpu_weight = 300", "cpu_weight"),
                (
                    "sysctl.\"kernel.sched_autogroup_enabled\" = 0",
                    "kernel.sched_autogroup_enabled",
                ),
            ] {
                let text = format!("{table}\nscx_scheduler = \"scx_lavd\"\n{setting}\n");
                let error = Config::parse(&text).unwrap_err();
                assert!(
                    error.contains(&format!(
                        "scx_scheduler = \"scx_lavd\" and {named} in one profile: scx_lavd decides \
                         it itself"
                    )) && error.contains(prefix.trim_end_matches(' ')),
                    "{text}: {error}"
                );
            }
        }
        let error = Config::parse(
            "[games.\"a.exe\"]\nscx_scheduler = \"scx_x\"\nnice = 1\npin_cores = \"0-1\"\n",
        )
        .unwrap_err();
        assert!(
            error.contains("and nice, pin_cores in one profile: scx_x decides these itself"),
            "{error}"
        );
        assert!(ProfileSet::parse("[default]\nscx_scheduler = \"scx_lavd\"\nnice = -1").is_err());
        // keep, none and the I/O priority are no conflict; from another profile it is a note
        for text in [
            "[default]\nscx_scheduler = \"scx_lavd\"\nnice = \"keep\"\nio_priority = \"idle\"",
            "[default]\nscx_scheduler = \"none\"\nnice = -5",
            // the X3D mode is set before the scheduler starts
            "[default]\nscx_scheduler = \"scx_lavd\"\nx3d_mode = \"cache\"",
            "[default]\nscx_scheduler = \"scx_lavd\"\n[games.\"a.exe\"]\nnice = -5",
        ] {
            assert!(Config::parse(text).is_ok(), "{text}");
        }
        let json = |value: serde_json::Value| Entry::from_json(value.as_object().unwrap().clone());
        for refused in [
            serde_json::json!({"kind": "general", "pin_cores": "cache"}),
            serde_json::json!({"kind": "regex", "name": "w", "pattern": "x", "pin_cores": "0-1"}),
        ] {
            match json(refused) {
                Err(EntryError::Profile(message)) => {
                    assert!(message.contains(PIN_GAMES_ONLY), "{message}")
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(json(
            serde_json::json!({"kind": "game", "key": "a.exe", "pin_cores": "cache", "nice": -3})
        )
        .is_ok());
    }
}

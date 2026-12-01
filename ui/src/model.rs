//! What the daemon reports, as `gamecore status --json`, `gamecore hardware --json` and
//! `gamecore advice --json` print it.
//!
//! These types mirror the daemon's JSON. Every field has a default, so that a daemon that is a
//! little older or newer than this program is still shown instead of refused.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Deserialize;

/// `gamecore status --json`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Status {
    pub games: Vec<Game>,
    /// By the name of the setting: `x3d_mode`, `split_lock_mitigate`, `power_profile`.
    pub settings: BTreeMap<String, SettingStatus>,
    /// Settings the configuration forces (`force_settings`), by the key profiles use.
    pub forced: BTreeSet<String>,
    /// Set while Feral GameMode is in use; GameCore changes no setting then.
    pub gamemode: Option<GameMode>,
}

/// A game the daemon looks after.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Game {
    /// Steam AppId or lower-case program name.
    pub key: String,
    pub name: String,
    pub pids: Vec<u32>,
    /// Unix time the game was first seen.
    pub since: u64,
    /// The effective profile in words, as the daemon describes it.
    pub profile: String,
    pub why: Why,
    /// What the game's own threads got (`nice`, `io_priority`, `pin_cores`), by setting.
    pub settings: BTreeMap<String, GameSetting>,
    /// Settings laid over the profile for a while through the socket (`overrides.set`, what
    /// `gamecore measure` switches with). Daemons from before it never send it. Read only with
    /// the build feature `measure`; without it the key is passed over.
    #[cfg(feature = "measure")]
    #[serde(rename = "override")]
    pub temporary: Option<Override>,
}

/// A setting of a game's threads as the daemon reports it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct GameSetting {
    /// The value the threads have from GameCore (for `pin_cores` the CPUs).
    pub set: Option<String>,
    /// The values they had before, each once.
    pub restore: Vec<String>,
    /// How many threads GameCore has set.
    pub threads: usize,
    /// The value the game wants and this machine does not offer.
    pub skipped: Option<Skipped>,
    /// `cpu_weight`: the systemd unit that got it, and how many processes that holds.
    pub unit: Option<String>,
    pub processes: Option<usize>,
    /// ananicy-cpp sets it for some processes of the game, which GameCore leaves to it.
    pub ananicy: Option<String>,
}

/// A temporary override of a running game's settings.
#[cfg(feature = "measure")]
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Override {
    /// What it sets, in words: `x3d_mode=frequency`.
    pub describe: String,
    /// Who set it.
    pub uid: u32,
    /// Unix time it runs out at the latest.
    pub until: u64,
}

/// Why a game has the profile it has.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Why {
    /// The profiles that apply to the game, weakest first.
    pub layers: Vec<Origin>,
    /// The layer that decided each setting.
    pub fields: FieldOrigins,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct FieldOrigins {
    pub x3d_mode: Origin,
    pub disable_split_lock: Origin,
    /// Daemons from before the power profile could be chosen call it `performance`.
    #[serde(alias = "performance")]
    pub power_profile: Origin,
    pub scx_scheduler: Origin,
    pub scx_mode: Origin,
    pub inhibit_idle: Origin,
    pub nice: Origin,
    pub cpu_weight: Origin,
    pub io_priority: Origin,
    pub pin_cores: Origin,
    pub start: Origin,
    pub stop: Origin,
    /// The layer that decided each free setting the game gets. Daemons from before free
    /// settings do not send it.
    pub free: BTreeMap<String, Origin>,
}

/// Where a value comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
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
            Origin::Builtin => write!(f, "built-in default"),
            Origin::General => write!(f, "general profile"),
            Origin::Regex { name } => write!(f, "regex profile \u{201c}{name}\u{201d}"),
            Origin::Game { .. } => write!(f, "game profile"),
        }
    }
}

/// What the daemon did to one setting, and what the setting is right now.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SettingStatus {
    /// Value at the moment the status was asked for; None: the machine lacks the setting.
    pub current: Option<String>,
    /// Value GameCore wrote; None while no game wants the setting.
    pub set: Option<String>,
    /// Value that returns once no game needs the setting any more.
    pub restore: Option<String>,
    /// Whether the setting fits this machine.
    pub support: Option<Support>,
    /// Set while the running games want a value this machine does not offer; nothing is
    /// written then.
    pub skipped: Option<Skipped>,
    /// Games whose wish waits for a game that started before them (the sched_ext scheduler
    /// is not switched under a running game).
    pub waiting: Vec<Waiting>,
}

/// A game's wish that waits for an earlier game to end.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Waiting {
    pub key: String,
    pub name: String,
    pub value: String,
}

/// A value a game wants and the machine cannot set.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Skipped {
    pub value: String,
    pub reason: String,
}

/// Whether a setting fits this machine, and why.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Support {
    pub state: State,
    /// Why, in one sentence.
    pub reason: String,
    /// What the user can do about it, where there is something to do.
    pub hint: Option<String>,
    /// The key in a profile that drives this setting.
    pub profile_key: String,
    /// The configuration lists the setting in `force_settings`.
    pub forced: bool,
    /// The values of the setting this machine can set (the power profiles, the sched_ext
    /// schedulers); None: the daemon does not say.
    pub values: Option<Vec<String>>,
    /// The sched_ext scheduler: per scheduler the modes scx_loader has arguments of its own
    /// for. In the others the scheduler runs with its defaults, as in auto.
    pub modes: Option<BTreeMap<String, Vec<String>>>,
    /// `pin_cores`: the CPUs each named choice stands for here (`cache`: `0-7,16-23`).
    pub sets: Option<BTreeMap<String, String>>,
    /// The sched_ext scheduler: the schedulers scx_loader lists whose program it would not
    /// find. Not offered, unless the setting is forced.
    pub not_installed: Option<Vec<String>>,
}

impl Support {
    /// Is the setting written on this machine when a profile asks for it?
    pub fn written(&self) -> bool {
        match self.state {
            State::Applicable => true,
            State::NoEffect => self.forced,
            State::NotApplicable => false,
        }
    }

    /// Reason and, if there is one, what to do.
    pub fn explain(&self) -> String {
        match &self.hint {
            Some(hint) => format!("{}; {hint}", self.reason),
            None => self.reason.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Can be set and does something.
    #[default]
    Applicable,
    /// Can be set, but changes nothing on this machine.
    NoEffect,
    /// Cannot be set here.
    NotApplicable,
}

/// Feral GameMode is in use.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct GameMode {
    pub users: Vec<String>,
    pub pids: Vec<u32>,
    /// Games registered with GameMode. None: GameCore could not ask.
    pub clients: Option<u32>,
    pub since: u64,
    /// What this means for GameCore, in one sentence.
    pub message: String,
    /// What the user can do, one step per entry.
    pub advice: Vec<String>,
}

/// `gamecore hardware --json`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Hardware {
    pub cpu: Cpu,
    /// By the name of the setting, as in the status.
    pub settings: BTreeMap<String, Support>,
    /// Mains or battery; only on a machine with a battery.
    pub power: Option<Power>,
    /// A running ananicy-cpp; daemons from before do not say.
    pub ananicy: Option<Ananicy>,
}

/// ananicy-cpp as the daemon sees it: it sets some of GameCore's settings itself.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Ananicy {
    /// `ananicy-cpp`, or `ananicy` for the older one.
    pub program: String,
    pub pid: u32,
    pub dir: String,
    pub rules: usize,
    /// Per game profile (program name) its rules name, the settings GameCore leaves to it,
    /// each with why.
    pub games: BTreeMap<String, BTreeMap<String, String>>,
    /// What its rules set on this machine (`nice`, `sched` …), each with a rule that does.
    pub sets: BTreeMap<String, String>,
    /// The sched_ext schedulers GameCore does not start while it runs, each with why.
    pub schedulers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Power {
    pub on_battery: bool,
    pub batteries: Vec<Battery>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Battery {
    /// As the kernel names it, e.g. "BAT0".
    pub name: String,
    /// Charge in percent, where the battery says.
    pub capacity: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Cpu {
    pub vendor: String,
    pub model_name: String,
    pub family: Option<u32>,
    pub model: Option<u32>,
    pub logical_cpus: usize,
    pub kernel: String,
    pub l3_caches: Vec<L3Cache>,
    pub x3d: X3d,
    pub hybrid: Option<Hybrid>,
    pub split_lock_detect: bool,
    pub bus_lock_detect: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct L3Cache {
    /// CPU list as the kernel writes it, e.g. "0-7,16-23".
    pub cpus: String,
    pub size_kb: u64,
}

/// AMD 3D V-Cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum X3d {
    #[default]
    None,
    AllCores,
    SomeCores,
    Unknown,
}

/// The CPUs of each core type on a processor with performance and efficiency cores.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Hybrid {
    pub performance_cpus: String,
    pub efficiency_cpus: String,
    pub low_power_cpus: Option<String>,
}

/// `gamecore advice --json`: what else could be set up for games on this machine. The window
/// runs the command itself, as the user who plays, because some tips are about that user.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Advice {
    pub distribution: Distribution,
    /// In the order of the daemon's catalogue.
    pub tips: Vec<Tip>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Distribution {
    pub id: String,
    pub name: String,
    /// `nixos`, `arch`, `fedora`, `debian` or `other`: whose remedies are given.
    pub family: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Tip {
    pub id: String,
    pub title: String,
    pub why: String,
    pub outcome: Outcome,
    /// What the check looked at and the value it found.
    pub found: String,
    pub remedy: Option<Remedy>,
    pub sources: Vec<Source>,
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Hint,
    Fine,
    #[default]
    #[serde(other)]
    NotApplicable,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Remedy {
    pub text: String,
    /// A command, or on NixOS a configuration line, to copy.
    pub copy: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Source {
    pub title: String,
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `gamecore status --json` printed on a Ryzen 9 9950X3D while one Steam game ran.
    pub const STATUS_WITH_GAME: &str = include_str!("../tests/fixtures/status-game.json");
    pub const STATUS_IDLE: &str = include_str!("../tests/fixtures/status-idle.json");
    pub const HARDWARE: &str = include_str!("../tests/fixtures/hardware-9950x3d.json");

    #[test]
    fn the_status_of_an_idle_daemon_is_read() {
        let status: Status = serde_json::from_str(STATUS_IDLE).unwrap();
        assert!(status.games.is_empty());
        assert!(status.gamemode.is_none());
        let split = &status.settings["split_lock_mitigate"];
        assert_eq!(split.current.as_deref(), Some("1"));
        let support = split.support.as_ref().unwrap();
        assert_eq!(support.state, State::NoEffect);
        assert_eq!(support.profile_key, "disable_split_lock");
        assert!(!support.written());
    }

    #[test]
    fn a_running_game_says_which_layer_decided_each_setting() {
        let status: Status = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        let game = &status.games[0];
        assert_eq!(game.key, "3493540");
        assert_eq!(game.why.layers, [Origin::General]);
        assert_eq!(game.why.fields.x3d_mode, Origin::General);
        assert_eq!(game.why.fields.disable_split_lock, Origin::Builtin);
        let x3d = &status.settings["x3d_mode"];
        assert_eq!(x3d.set.as_deref(), Some("cache"));
        assert_eq!(x3d.restore.as_deref(), Some("frequency"));
    }

    #[test]
    fn the_hardware_report_is_read() {
        let hardware: Hardware = serde_json::from_str(HARDWARE).unwrap();
        assert_eq!(hardware.cpu.x3d, X3d::SomeCores);
        assert_eq!(hardware.cpu.l3_caches.len(), 2);
        assert_eq!(hardware.settings["x3d_mode"].state, State::Applicable);
    }

    #[test]
    fn fields_this_program_does_not_know_are_ignored_and_missing_ones_defaulted() {
        let status: Status =
            serde_json::from_str(r#"{"games":[{"key":"1","later":true}],"new":1}"#).unwrap();
        assert_eq!(status.games[0].key, "1");
        assert_eq!(status.games[0].why, Why::default());
    }
}

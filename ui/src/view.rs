//! From what the daemon reports to what the window says: plain text and structure, no widgets.
//!
//! Everything a page shows is decided here, so that it can be tested without a window.

use std::collections::BTreeMap;

use crate::backend::{ConfigFile, Daemon, Snapshot};
use crate::config::{self, is_appid, Config, Layer, PowerProfile, Target};
use crate::edit::FromGame;
use crate::model::{Game, GameMode, Hardware, Origin, SettingStatus, State, Status, Support, X3d};
use crate::protocol::{self, Effective, Kind, Process, ProfileList};

/// A small coloured label at the end of a row.
#[derive(Debug, Clone, PartialEq)]
pub struct Pill {
    pub text: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something GameCore is doing right now.
    Active,
    Good,
    Neutral,
    Warning,
}

fn pill(text: &str, tone: Tone) -> Option<Pill> {
    Some(Pill {
        text: text.to_string(),
        tone,
    })
}

/// One line of a list: what it is, what it is set to, and a remark below.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub title: String,
    pub subtitle: String,
    pub value: String,
    pub pill: Option<Pill>,
    /// Shown subdued: the line has no effect here.
    pub dimmed: bool,
    /// The value is a command or a pattern and is shown in a fixed-width font.
    pub code: bool,
    /// Text shown below the row as it is written, in a fixed-width font and a box of limited
    /// height that scrolls: a pattern that may span many lines.
    pub block: Option<String>,
    /// The section of the troubleshooting page about what the row says.
    pub help: Option<&'static str>,
}

impl Row {
    fn new(title: &str, value: impl Into<String>, subtitle: impl Into<String>) -> Row {
        Row {
            title: title.to_string(),
            value: value.into(),
            subtitle: subtitle.into(),
            ..Row::default()
        }
    }
}

/// A row that opens to show more rows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    /// Stable across refreshes, so that an opened card stays open.
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub pill: Option<Pill>,
    pub rows: Vec<Row>,
    /// The profile the card shows, if it shows one.
    pub profile: Option<ProfileRef>,
    /// A running game's card: keeping what the game has now in a game profile of its own.
    pub keep: Option<Keep>,
}

/// The button of a running game's card that makes a game profile from its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Keep {
    /// The game, as the daemon keys it.
    pub key: String,
    pub action: FromGame,
    /// Whether profiles can be changed from here.
    pub editing: Editing,
}

/// Which profile a card or a group shows, and what can be done with it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileRef {
    pub reference: Origin,
    /// The file it is in: a declarative one is read-only and can only be overridden.
    pub source: protocol::Source,
    /// It is the user's own and replaces a declarative profile of the same name.
    pub overrides: bool,
}

/// Whether profiles can be changed from here.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Editing {
    Allowed,
    /// No, and why not - in words for the user.
    Denied(String),
    /// There is nothing to change (the profiles could not be read).
    #[default]
    Unavailable,
}

/// A command the user can copy.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandLine {
    pub label: String,
    pub line: String,
}

/// The daemon cannot be shown: what is wrong and what to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub icon: &'static str,
    pub title: String,
    pub description: String,
    pub commands: Vec<CommandLine>,
    /// The section of the troubleshooting page about it.
    pub help: &'static str,
}

/// Something about the profiles the user should know, what to do, and where to read more.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub icon: &'static str,
    pub text: String,
    pub commands: Vec<CommandLine>,
    pub help: &'static str,
}

/// GameMode is in use.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub steps: Vec<String>,
    pub help: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overview {
    pub problem: Option<Problem>,
    pub gamemode: Option<Notice>,
    pub games: Vec<Card>,
    pub settings: Vec<Row>,
    /// What the wine template's list does to the programs running now; only while it is
    /// in use.
    pub template: Option<TemplateNote>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HardwarePage {
    /// What went wrong; the troubleshooting page has a section about it (`help::HARDWARE`).
    pub error: Option<String>,
    pub processor: Vec<Row>,
    pub settings: Vec<Row>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profiles {
    /// Where the profiles come from, in one sentence.
    pub source: String,
    /// The file could not be read.
    pub error: Option<String>,
    /// Something about the profiles the user should know (the daemon's own file is broken).
    pub notice: Option<String>,
    /// What keeps profiles from being used or changed, each with what to do: shown first.
    pub notes: Vec<Note>,
    pub editing: Editing,
    /// The general profile in effect; None: no file has one.
    pub general_profile: Option<ProfileRef>,
    pub general: Vec<Row>,
    pub regex: Vec<Card>,
    pub games: Vec<Card>,
    pub options: Vec<Row>,
    /// Whether the wine template's list of non-games is in use. None: the profiles are read
    /// from the file, or the daemon has no such template.
    pub template: Option<TemplateNote>,
}

/// Everything the window shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pages {
    /// One line across all pages while the daemon cannot be shown.
    pub banner: Option<String>,
    pub overview: Overview,
    pub hardware: HardwarePage,
    pub profiles: Profiles,
}

/// The settings a profile can set, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    X3dMode,
    DisableSplitLock,
    PowerProfile,
    Start,
    Stop,
}

pub const FIELDS: [Field; 5] = [
    Field::X3dMode,
    Field::DisableSplitLock,
    Field::PowerProfile,
    Field::Start,
    Field::Stop,
];

impl Field {
    /// The key in a profile.
    pub fn key(self) -> &'static str {
        match self {
            Field::X3dMode => "x3d_mode",
            Field::DisableSplitLock => "disable_split_lock",
            Field::PowerProfile => "power_profile",
            Field::Start => "start",
            Field::Stop => "stop",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Field::X3dMode => "X3D mode",
            Field::DisableSplitLock => "Split-lock mitigation",
            Field::PowerProfile => "Power profile",
            Field::Start => "Start command",
            Field::Stop => "Stop command",
        }
    }

    fn is_command(self) -> bool {
        matches!(self, Field::Start | Field::Stop)
    }

    /// What the layer sets for this field, in words; None: it says nothing.
    fn written_in(self, layer: &Layer) -> Option<String> {
        match self {
            Field::X3dMode => layer.x3d_mode.map(x3d_text),
            Field::DisableSplitLock => layer.disable_split_lock.map(split_lock_text),
            Field::PowerProfile => layer.power_profile.map(power_text),
            Field::Start => layer.start.as_deref().map(command_text),
            Field::Stop => layer.stop.as_deref().map(command_text),
        }
    }

    /// The power profile the layer names, on the row that shows it.
    fn power_in(self, layer: &Layer) -> Option<PowerProfile> {
        (self == Field::PowerProfile)
            .then_some(layer.power_profile)
            .flatten()
    }

    /// GameCore's values where no profile sets a field.
    fn builtin_layer() -> Layer {
        Layer {
            x3d_mode: Some(config::X3dMode::Cache),
            disable_split_lock: Some(true),
            power_profile: Some(PowerProfile::Performance),
            start: Some(String::new()),
            stop: Some(String::new()),
        }
    }

    /// GameCore's value where no profile sets the field.
    fn builtin(self) -> String {
        self.written_in(&Field::builtin_layer()).unwrap_or_default()
    }

    fn origin(self, fields: &crate::model::FieldOrigins) -> &Origin {
        match self {
            Field::X3dMode => &fields.x3d_mode,
            Field::DisableSplitLock => &fields.disable_split_lock,
            Field::PowerProfile => &fields.power_profile,
            Field::Start => &fields.start,
            Field::Stop => &fields.stop,
        }
    }
}

fn x3d_text(mode: config::X3dMode) -> String {
    match mode {
        config::X3dMode::Cache => "Cache",
        config::X3dMode::Frequency => "Frequency",
        config::X3dMode::Keep => "Leave alone",
    }
    .to_string()
}

fn split_lock_text(disable: bool) -> String {
    if disable { "Off" } else { "Leave alone" }.to_string()
}

/// A power profile as power-profiles-daemon names it, for people.
pub fn power_name(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::Performance => "Performance",
        PowerProfile::Balanced => "Balanced",
        PowerProfile::PowerSaver => "Power saver",
        PowerProfile::Keep => "Leave alone",
    }
}

fn power_text(profile: PowerProfile) -> String {
    power_name(profile).to_string()
}

fn command_text(command: &str) -> String {
    if command.is_empty() {
        "None".to_string()
    } else {
        command.to_string()
    }
}

/// The name of a setting as the daemon reports it, for people.
pub fn setting_title(name: &str) -> String {
    match name {
        "x3d_mode" => "X3D mode".to_string(),
        "split_lock_mitigate" => "Split-lock mitigation".to_string(),
        "power_profile" => "Power profile".to_string(),
        other => other.replace('_', " "),
    }
}

/// A value of a setting as the daemon reports it, in the words the profiles use.
fn state_text(name: &str, value: &str) -> String {
    match (name, value) {
        ("split_lock_mitigate", "0") => "Off".to_string(),
        ("split_lock_mitigate", "1") => "On".to_string(),
        ("power_profile", "power-saver") => "Power saver".to_string(),
        ("x3d_mode" | "power_profile", word) => capitalized(word),
        (_, other) => other.to_string(),
    }
}

/// How long something has been going on, coarse enough to stay the same for a minute.
pub fn duration_text(seconds: u64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "less than a minute".to_string(),
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The sections of `docs/troubleshooting.md` the window links to, by their anchors on GitHub.
/// A test makes sure each one is a heading of the file.
pub mod help {
    pub const NOT_RUNNING: &str = "gamecore-is-not-running";
    pub const NOT_INSTALLED: &str = "gamecore-is-not-installed";
    pub const NO_ANSWER: &str = "gamecore-does-not-answer";
    pub const NO_SOCKET: &str = "gamecore-runs-but-its-socket-does-not-answer";
    pub const CANNOT_BE_SHOWN: &str = "gamecore-gave-an-answer-that-cannot-be-shown";
    pub const NO_WRITE: &str = "profiles-cannot-be-changed";
    pub const CONFIG: &str = "the-configuration-file-is-not-valid";
    pub const STATE_FILE: &str = "gamecore-cannot-use-its-own-profile-file";
    pub const TEMPLATE: &str = "whether-the-wine-template-is-in-use-cannot-be-told";
    pub const TAKEN_FOR_A_GAME: &str = "a-program-is-taken-for-a-game";
    pub const NONE_RECOGNISED: &str = "no-game-is-recognised-at-all";
    pub const NOT_RECOGNISED: &str = "a-game-is-not-recognised";
    pub const SETTING: &str = "a-setting-has-no-effect-or-is-not-available";
    pub const GAMEMODE: &str = "gamemode-is-in-use";
    pub const HARDWARE: &str = "the-hardware-page-shows-an-error";

    pub const ALL: [&str; 15] = [
        NOT_RUNNING,
        NOT_INSTALLED,
        NO_ANSWER,
        NO_SOCKET,
        CANNOT_BE_SHOWN,
        NO_WRITE,
        CONFIG,
        STATE_FILE,
        TEMPLATE,
        TAKEN_FOR_A_GAME,
        NONE_RECOGNISED,
        NOT_RECOGNISED,
        SETTING,
        GAMEMODE,
        HARDWARE,
    ];
}

/// The troubleshooting page of this program's version, at one of its sections.
pub fn troubleshooting(section: &str) -> String {
    format!(
        "https://github.com/dMopp/gamecore/blob/v{}/docs/troubleshooting.md#{section}",
        env!("CARGO_PKG_VERSION")
    )
}

/// What this machine can do with the settings of a profile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Machine {
    /// Whether each profile key fits this machine, from the hardware report or else the status.
    pub support: BTreeMap<String, Support>,
    /// The power profiles power-profiles-daemon offers here. None: the daemon does not say,
    /// so every profile is taken to be there.
    pub power_profiles: Option<Vec<PowerProfile>>,
}

impl Machine {
    /// What the hardware detection says about a setting of a profile.
    pub fn support(&self, field: Field) -> Option<&Support> {
        self.support.get(field.key()).or_else(|| {
            // daemons from before the power profile could be chosen call the key `performance`
            (field == Field::PowerProfile)
                .then(|| self.support.get("performance"))
                .flatten()
        })
    }

    /// Can this machine switch to the profile? Leaving the profile alone always works.
    pub fn offers(&self, profile: PowerProfile) -> bool {
        profile == PowerProfile::Keep
            || self
                .power_profiles
                .as_ref()
                .is_none_or(|offered| offered.contains(&profile))
    }
}

pub fn machine(snapshot: &Snapshot) -> Machine {
    let from_hardware = snapshot
        .hardware
        .iter()
        .flat_map(|hardware| hardware.settings.values().cloned());
    let from_status = match &snapshot.daemon {
        Daemon::Running(status) => Some(status),
        _ => None,
    }
    .into_iter()
    .flat_map(|status| status.settings.values().filter_map(|s| s.support.clone()));
    // the status knows what the running daemon forces, so it has the last word
    let mut machine = Machine {
        support: from_hardware
            .chain(from_status)
            .map(|support| (support.profile_key.clone(), support))
            .collect(),
        power_profiles: None,
    };
    machine.power_profiles = machine
        .support(Field::PowerProfile)
        .and_then(|support| support.values.as_ref())
        .map(|values| {
            PowerProfile::NAMED
                .into_iter()
                .filter(|profile| values.contains(&profile.to_string()))
                .collect()
        });
    machine
}

/// Mark a profile row whose setting does nothing on this machine, or whose power profile
/// (`power`, where the row shows one) the machine does not have.
fn mark_support(row: &mut Row, field: Field, power: Option<PowerProfile>, machine: &Machine) {
    // a setting that works here, or about which nothing is known: only the value can be amiss
    let missing_profile = |row: &mut Row| {
        if let Some(profile) = power.filter(|profile| !machine.offers(*profile)) {
            row.pill = pill("Not available here", Tone::Warning);
            row.help = Some(help::SETTING);
            append(
                &mut row.subtitle,
                &format!(
                    "Skipped on this machine: it does not offer the power profile \u{201c}{}\u{201d}.",
                    power_name(profile)
                ),
            );
        }
    };
    let Some(support) = machine.support(field) else {
        missing_profile(row);
        return;
    };
    match (support.state, support.forced) {
        (State::Applicable, _) => missing_profile(row),
        (State::NoEffect, true) => {
            row.pill = pill("Forced", Tone::Warning);
            row.help = Some(help::SETTING);
            append(
                &mut row.subtitle,
                &format!(
                    "No effect on this machine, written anyway (force_settings): {}",
                    support.explain()
                ),
            );
        }
        (State::NoEffect, false) => {
            row.pill = pill("No effect here", Tone::Neutral);
            row.help = Some(help::SETTING);
            row.dimmed = true;
            append(
                &mut row.subtitle,
                &format!("Not written: {}", support.explain()),
            );
        }
        (State::NotApplicable, _) => {
            row.pill = pill("Not available here", Tone::Neutral);
            row.help = Some(help::SETTING);
            row.dimmed = true;
            append(
                &mut row.subtitle,
                &format!("Not written: {}", support.explain()),
            );
        }
    }
}

fn append(text: &mut String, more: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(more);
}

pub fn pages(snapshot: &Snapshot, now: u64) -> Pages {
    let support = machine(snapshot);
    let list = snapshot.profiles.as_ref().ok();
    let problem = problem(&snapshot.daemon);
    Pages {
        banner: problem.as_ref().map(|problem| problem.title.clone()),
        overview: match &snapshot.daemon {
            Daemon::Running(status) => overview(
                status,
                list,
                &support,
                &editing(snapshot),
                snapshot.processes.as_deref(),
                now,
            ),
            _ => Overview {
                problem,
                ..Overview::default()
            },
        },
        hardware: hardware_page(&snapshot.hardware),
        profiles: profiles(snapshot, &support),
    }
}

fn command(label: &str, line: &str) -> CommandLine {
    CommandLine {
        label: label.to_string(),
        line: line.to_string(),
    }
}

fn problem(daemon: &Daemon) -> Option<Problem> {
    let why = || command("See why it is not running", "systemctl status gamecore");
    Some(match daemon {
        Daemon::Running(_) => return None,
        Daemon::NotRunning => Problem {
            icon: "media-playback-stop-symbolic",
            title: "GameCore is not running".to_string(),
            description: "The service that watches for games is stopped, so no game gets its \
                          profile. This window updates as soon as it runs."
                .to_string(),
            commands: vec![command("Start it", "sudo systemctl start gamecore"), why()],
            help: help::NOT_RUNNING,
        },
        Daemon::NotInstalled => Problem {
            icon: "dialog-question-symbolic",
            title: "GameCore is not installed".to_string(),
            description: "The program \u{201c}gamecore\u{201d} was not found. Install GameCore and enable its \
                          service; this window updates as soon as it runs."
                .to_string(),
            commands: vec![],
            help: help::NOT_INSTALLED,
        },
        Daemon::NoAnswer { seconds } => Problem {
            icon: "content-loading-symbolic",
            title: "GameCore does not answer".to_string(),
            description: format!(
                "There was no answer within {seconds:.0} seconds. This window keeps asking."
            ),
            commands: vec![
                command("Look at the service", "systemctl status gamecore"),
                command("Ask it by hand", "gamecore call hello"),
            ],
            help: help::NO_ANSWER,
        },
        Daemon::Broken(message) => Problem {
            icon: "dialog-warning-symbolic",
            title: "GameCore gave an answer that cannot be shown".to_string(),
            description: format!(
                "{message}. Most often the window and the service are of different versions."
            ),
            commands: vec![
                command("The service's version", "gamecore --version"),
                command("The window's version", "gamecore-ui --version"),
            ],
            help: help::CANNOT_BE_SHOWN,
        },
    })
}

fn overview(
    status: &Status,
    list: Option<&ProfileList>,
    support: &Machine,
    editing: &Editing,
    processes: Option<&[Process]>,
    now: u64,
) -> Overview {
    Overview {
        problem: None,
        template: list
            .and_then(|list| template_note(list, processes))
            .filter(|note| note.state.in_use()),
        gamemode: status
            .gamemode
            .as_ref()
            .map(|gamemode| notice(gamemode, now)),
        games: status
            .games
            .iter()
            .map(|game| game_card(game, list, support, editing, now))
            .collect(),
        settings: status
            .settings
            .iter()
            .map(|(name, setting)| setting_row(name, setting))
            .collect(),
    }
}

fn notice(gamemode: &GameMode, now: u64) -> Notice {
    let users = gamemode.users.join(", ");
    let title = match gamemode.clients {
        Some(1) => format!("GameMode is in use: 1 game is registered with gamemoded of {users}"),
        Some(count) => {
            format!("GameMode is in use: {count} games are registered with gamemoded of {users}")
        }
        None => {
            format!("GameMode may be in use: gamemoded is running for {users} and cannot be asked")
        }
    };
    Notice {
        title,
        body: format!(
            "{} (For {}.)",
            gamemode.message,
            duration_text(now.saturating_sub(gamemode.since))
        ),
        steps: gamemode.advice.clone(),
        help: help::GAMEMODE,
    }
}

/// The profiles that apply, weakest first: "general profile → game profile".
fn layers_text(layers: &[Origin]) -> String {
    if layers.is_empty() {
        return "built-in defaults".to_string();
    }
    layers
        .iter()
        .map(Origin::to_string)
        .collect::<Vec<_>>()
        .join(" \u{2192} ")
}

/// What the layer that decided a field says. The daemon names the layer; what it says is read
/// from the profiles. None: the profiles as they are now do not have it.
fn deciding_layer(origin: &Origin, list: Option<&ProfileList>) -> Option<Layer> {
    match origin {
        Origin::Builtin => Some(Field::builtin_layer()),
        origin => list
            .and_then(|list| list.in_effect(origin))
            .map(|profile| profile.layer()),
    }
}

/// The settings a running game has right now, each as the layer that decided it says. A field
/// whose layer is not in the profiles any more is left unset.
pub fn running_layer(game: &Game, list: &ProfileList) -> Layer {
    let decided = |field: Field| deciding_layer(field.origin(&game.why.fields), Some(list));
    Layer {
        x3d_mode: decided(Field::X3dMode).and_then(|layer| layer.x3d_mode),
        disable_split_lock: decided(Field::DisableSplitLock)
            .and_then(|layer| layer.disable_split_lock),
        power_profile: decided(Field::PowerProfile).and_then(|layer| layer.power_profile),
        start: decided(Field::Start).and_then(|layer| layer.start),
        stop: decided(Field::Stop).and_then(|layer| layer.stop),
    }
}

/// The name of a running game for a profile of its own, from how the daemon calls it:
/// "Title (Steam 1234)", "Name (key)", or just the key when it knows no other name.
pub fn game_title(game: &Game) -> Option<String> {
    let key = &game.key;
    let suffix = if is_appid(key) {
        format!(" (Steam {key})")
    } else {
        format!(" ({key})")
    };
    let title = match game.name.strip_suffix(&suffix) {
        Some(title) => title,
        None if game.name == format!("Steam app {key}") => return None,
        None => &game.name,
    };
    let title = title.trim();
    (!title.is_empty() && !title.eq_ignore_ascii_case(key)).then(|| title.to_string())
}

fn game_card(
    game: &Game,
    list: Option<&ProfileList>,
    support: &Machine,
    editing: &Editing,
    now: u64,
) -> Card {
    let kind = if is_appid(&game.key) {
        format!("Steam AppId {}", game.key)
    } else {
        format!("Program {}", game.key)
    };
    let mut rows = vec![Row::new(
        "Why this profile",
        "",
        format!(
            "{}. A later profile only overrides what it sets itself.",
            capitalized(&layers_text(&game.why.layers))
        ),
    )];
    for field in FIELDS {
        let origin = field.origin(&game.why.fields);
        let layer = deciding_layer(origin, list);
        let value = layer.as_ref().and_then(|layer| field.written_in(layer));
        let mut row = Row::new(
            field.title(),
            value.clone().unwrap_or_else(|| "?".to_string()),
            format!("From the {origin}"),
        );
        if value.is_none() {
            append(
                &mut row.subtitle,
                "The profiles as they are now do not say so; the daemon may have loaded another version.",
            );
        }
        row.code = field.is_command() && value.as_deref().is_some_and(|value| value != "None");
        mark_support(
            &mut row,
            field,
            layer.as_ref().and_then(|layer| field.power_in(layer)),
            support,
        );
        rows.push(row);
    }
    rows.push(Row::new(
        "Processes",
        "",
        format!(
            "{} {}",
            if game.pids.len() == 1 { "pid" } else { "pids" },
            game.pids
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ));
    Card {
        id: game.key.clone(),
        title: game.name.clone(),
        subtitle: format!(
            "{kind} \u{00b7} running for {} \u{00b7} {}",
            duration_text(now.saturating_sub(game.since)),
            layers_text(&game.why.layers)
        ),
        pill: pill("Running", Tone::Active),
        rows,
        profile: None,
        // without the profiles there is nothing to fill a game profile from
        keep: list.map(|list| Keep {
            key: game.key.clone(),
            action: FromGame::of(&game.key, list),
            editing: editing.clone(),
        }),
    }
}

fn setting_row(name: &str, setting: &SettingStatus) -> Row {
    let mut row = Row {
        title: setting_title(name),
        ..Row::default()
    };
    let support = setting.support.as_ref();
    let Some(current) = &setting.current else {
        row.value = "Not available".to_string();
        row.dimmed = true;
        row.help = Some(help::SETTING);
        row.subtitle = match support {
            Some(support) if support.state != State::Applicable => capitalized(&support.explain()),
            _ => "This machine does not have the setting.".to_string(),
        };
        return row;
    };
    row.value = state_text(name, current);
    match (&setting.set, &setting.restore) {
        (Some(set), _) if set != current => {
            row.pill = pill("Changed by something else", Tone::Warning);
            row.subtitle = format!(
                "GameCore set {}; something else changed it since.",
                state_text(name, set)
            );
        }
        (Some(_), Some(restore)) if restore != current => {
            row.pill = pill("Set by GameCore", Tone::Active);
            row.subtitle = format!(
                "Returns to {} when the last game that wants it ends.",
                state_text(name, restore)
            );
        }
        (Some(_), _) => {
            row.pill = pill("Held by GameCore", Tone::Active);
            row.subtitle = "A game wants this value; it was already set.".to_string();
        }
        (None, _) => row.subtitle = "Not changed by GameCore.".to_string(),
    }
    if let Some(skipped) = &setting.skipped {
        // a game wants a value the machine cannot set; the daemon wrote nothing
        row.pill = pill("Wanted value skipped", Tone::Warning);
        row.help = Some(help::SETTING);
        row.subtitle = format!(
            "A running game wants \u{201c}{}\u{201d}, which is not set here: {}.",
            state_text(name, &skipped.value),
            skipped.reason.trim_end_matches('.')
        );
    }
    if let Some(support) = support.filter(|support| support.state == State::NoEffect) {
        if support.forced {
            append(
                &mut row.subtitle,
                &format!(
                    "No effect on this machine, written anyway (force_settings): {}",
                    support.explain()
                ),
            );
        } else {
            row.dimmed = setting.set.is_none();
            row.pill = row.pill.or(pill("No effect here", Tone::Neutral));
            row.help = Some(help::SETTING);
            append(
                &mut row.subtitle,
                &format!("GameCore leaves it alone: {}.", support.explain()),
            );
        }
    }
    row
}

fn size_text(kb: u64) -> String {
    if kb >= 1024 {
        format!("{} MiB", kb / 1024)
    } else {
        format!("{kb} KiB")
    }
}

fn yes_no(value: bool) -> String {
    if value { "Yes" } else { "No" }.to_string()
}

fn hardware_page(hardware: &Result<Hardware, String>) -> HardwarePage {
    let hardware = match hardware {
        Ok(hardware) => hardware,
        Err(error) => {
            return HardwarePage {
                error: Some(capitalized(error)),
                ..HardwarePage::default()
            }
        }
    };
    let cpu = &hardware.cpu;
    let mut processor = vec![Row::new("Model", cpu.model_name.clone(), "")];
    let ids = match (cpu.family, cpu.model) {
        (Some(family), Some(model)) => format!("Family {family}, model {model}"),
        _ => String::new(),
    };
    processor.push(Row::new("Vendor", cpu.vendor.clone(), ids));
    processor.push(Row::new("Logical CPUs", cpu.logical_cpus.to_string(), ""));
    processor.push(Row::new(
        "3D V-Cache",
        match cpu.x3d {
            X3d::None => "No",
            X3d::AllCores => "On all cores",
            X3d::SomeCores => "On part of the cores",
            X3d::Unknown => "Yes, layout unknown",
        },
        match cpu.x3d {
            X3d::None => "",
            X3d::AllCores => "Every L3 cache has the same size; there is nothing to switch.",
            X3d::SomeCores => {
                "Only part of the cores have the large cache; the X3D mode says which cores the \
                 system prefers."
            }
            X3d::Unknown => "An X3D processor by name whose cache layout cannot be read.",
        },
    ));
    for (index, cache) in cpu.l3_caches.iter().enumerate() {
        processor.push(Row::new(
            &format!("L3 cache {}", index + 1),
            size_text(cache.size_kb),
            format!("CPUs {}", cache.cpus),
        ));
    }
    if let Some(hybrid) = &cpu.hybrid {
        processor.push(Row::new(
            "Performance cores",
            format!("CPUs {}", hybrid.performance_cpus),
            "",
        ));
        processor.push(Row::new(
            "Efficiency cores",
            format!("CPUs {}", hybrid.efficiency_cpus),
            "",
        ));
        if let Some(low_power) = &hybrid.low_power_cpus {
            processor.push(Row::new("Low-power cores", format!("CPUs {low_power}"), ""));
        }
    }
    processor.push(Row::new(
        "Split-lock detection",
        yes_no(cpu.split_lock_detect),
        "CPU flag split_lock_detect: the kernel slows down a program that takes split locks.",
    ));
    processor.push(Row::new(
        "Bus-lock detection",
        yes_no(cpu.bus_lock_detect),
        "CPU flag bus_lock_detect: the kernel only warns.",
    ));
    processor.push(Row::new("Kernel", cpu.kernel.clone(), ""));

    let settings = hardware
        .settings
        .iter()
        .map(|(name, support)| {
            let mut row = Row::new(&setting_title(name), "", capitalized(&support.reason));
            if let Some(hint) = &support.hint {
                append(&mut row.subtitle, &capitalized(hint));
            }
            append(
                &mut row.subtitle,
                &format!("Profile key: {}", support.profile_key),
            );
            row.pill = match (support.state, support.forced) {
                (State::Applicable, _) => pill("Works here", Tone::Good),
                (State::NoEffect, false) => pill("No effect here", Tone::Neutral),
                (State::NoEffect, true) => pill("No effect, forced", Tone::Warning),
                (State::NotApplicable, _) => pill("Not available here", Tone::Neutral),
            };
            if support.state == State::NotApplicable && support.forced {
                append(
                    &mut row.subtitle,
                    "Listed in force_settings, but a setting the machine lacks cannot be forced.",
                );
            }
            row.dimmed = !support.written();
            row
        })
        .collect();
    HardwarePage {
        error: None,
        processor,
        settings,
    }
}

/// The rows of one profile table: what it sets, and for what it leaves open where the value
/// comes from instead (`below`: the layers under it, weakest first).
fn layer_rows(layer: &Layer, below: &[(Origin, &Layer)], support: &Machine) -> Vec<Row> {
    let inherited = config::resolve(below);
    FIELDS
        .iter()
        .map(|&field| {
            let mut row = match field.written_in(layer) {
                Some(value) => Row::new(field.title(), value, "Set here"),
                None => {
                    let (value, origin) = match field {
                        Field::X3dMode => (
                            x3d_text(inherited.x3d_mode.value),
                            &inherited.x3d_mode.origin,
                        ),
                        Field::DisableSplitLock => (
                            split_lock_text(inherited.disable_split_lock.value),
                            &inherited.disable_split_lock.origin,
                        ),
                        Field::PowerProfile => (
                            power_text(inherited.power_profile.value),
                            &inherited.power_profile.origin,
                        ),
                        Field::Start => (
                            command_text(&inherited.start.value),
                            &inherited.start.origin,
                        ),
                        Field::Stop => {
                            (command_text(&inherited.stop.value), &inherited.stop.origin)
                        }
                    };
                    let mut row = Row::new(
                        field.title(),
                        value,
                        format!("Not set here \u{00b7} from the {origin}"),
                    );
                    row.dimmed = true;
                    row
                }
            };
            row.code = field.is_command() && row.value != "None";
            let power = (field == Field::PowerProfile)
                .then(|| layer.power_profile.unwrap_or(inherited.power_profile.value));
            mark_support(&mut row, field, power, support);
            row
        })
        .collect()
}

/// What a pill says about the file a profile is in.
fn source_pill(source: protocol::Source, overrides: bool) -> Option<Pill> {
    match (source, overrides) {
        (protocol::Source::Config, _) => pill("Declarative", Tone::Neutral),
        (protocol::Source::State, false) => pill("Custom", Tone::Active),
        (protocol::Source::State, true) => pill("Custom, replaces declarative", Tone::Active),
    }
}

fn profile_ref(profile: &protocol::Profile, list: &ProfileList) -> ProfileRef {
    let reference = profile.reference();
    ProfileRef {
        overrides: profile.source == protocol::Source::State && list.declared(&reference).is_some(),
        source: profile.source,
        reference,
    }
}

/// The rows of a game profile as the daemon merged it: every value with the layer behind it.
fn effective_rows(effective: &Effective, own: &Origin, support: &Machine) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(regex) = &effective.regex {
        rows.push(Row::new(
            "Regex profile",
            regex.clone(),
            "Matches this game; it lies between the general profile and this one",
        ));
    }
    for field in FIELDS {
        let origin = field.origin(&effective.why.fields);
        let value = field
            .written_in(&effective.profile)
            .unwrap_or_else(|| field.builtin());
        let mut row = if origin == own {
            Row::new(field.title(), value, "Set here")
        } else {
            let mut row = Row::new(
                field.title(),
                value,
                format!("Not set here \u{00b7} from the {origin}"),
            );
            row.dimmed = true;
            row
        };
        row.code = field.is_command() && row.value != "None";
        let power = field
            .power_in(&effective.profile)
            .or_else(|| field.power_in(&Field::builtin_layer()));
        mark_support(&mut row, field, power, support);
        rows.push(row);
    }
    rows
}

fn editing(snapshot: &Snapshot) -> Editing {
    if snapshot.profiles.is_err() {
        return Editing::Unavailable;
    }
    match (&snapshot.hello, &snapshot.daemon) {
        (Some(hello), _) if hello.write => Editing::Allowed,
        (Some(hello), _) => Editing::Denied(format!(
            "You can look at the profiles, but not change them: only root and members of the \
             group \u{201c}{}\u{201d} may. After being added to the group, log in again.",
            if hello.write_group.is_empty() {
                "wheel"
            } else {
                &hello.write_group
            }
        )),
        (None, Daemon::Running(_)) => Editing::Denied(
            "GameCore runs, but nothing answers on its socket, so profiles can only be looked \
             at here."
                .to_string(),
        ),
        (None, _) => {
            Editing::Denied("Profiles can be changed while GameCore is running.".to_string())
        }
    }
}

/// Why profiles cannot be changed, as a note with what to do.
fn editing_note(snapshot: &Snapshot, editing: &Editing) -> Option<Note> {
    let Editing::Denied(reason) = editing else {
        return None;
    };
    let (commands, help) = match (&snapshot.hello, &snapshot.daemon) {
        (Some(_), _) => (
            vec![
                command("Your groups", "id -nG"),
                command("May this connection write?", "gamecore call hello"),
            ],
            help::NO_WRITE,
        ),
        (None, Daemon::Running(_)) => (
            vec![
                command("Is the socket there?", "ls -l /run/gamecore/gamecore.sock"),
                command("Does the daemon answer on it?", "gamecore call hello"),
            ],
            help::NO_SOCKET,
        ),
        (None, _) => (
            vec![command("Start it", "sudo systemctl start gamecore")],
            help::NOT_RUNNING,
        ),
    };
    Some(Note {
        icon: "changes-prevent-symbolic",
        text: reason.clone(),
        commands,
        help,
    })
}

fn profiles(snapshot: &Snapshot, support: &Machine) -> Profiles {
    let list = match &snapshot.profiles {
        Ok(list) => list,
        Err(error) => {
            return Profiles {
                source: format!("{} cannot be read.", snapshot.config_path.display()),
                error: Some(error.clone()),
                notes: vec![Note {
                    icon: "dialog-error-symbolic",
                    text: "GameCore does not start with a configuration that is not valid, and \
                           a running one keeps the configuration it had."
                        .to_string(),
                    commands: vec![command(
                        "Find the mistake",
                        &format!("gamecore check {}", snapshot.config_path.display()),
                    )],
                    help: help::CONFIG,
                }],
                ..Profiles::default()
            }
        }
    };
    let config_path = &list.sources.config.path;
    let source = match (list.sources.config.present, snapshot.hello.is_some()) {
        (false, _) => format!(
            "There is no {config_path}: without profiles of your own, every game Steam starts \
             gets GameCore's built-in values."
        ),
        (true, false) => format!("From {config_path} (declarative, read-only)."),
        (true, true) => format!(
            "Declarative profiles come from {config_path} and are read-only; your own are kept \
             by GameCore in {} and replace a declarative one of the same name.",
            list.sources.state.path
        ),
    };
    let notice = list.sources.state.error.as_ref().map(|error| {
        format!(
            "GameCore cannot use its own profile file, so only the declarative profiles apply: \
             {error}. Importing with \u{201c}Replace\u{201d} writes the file anew."
        )
    });

    let general_profile = list.in_effect(&Origin::General);
    let general_layer = general_profile
        .map(|profile| profile.layer())
        .unwrap_or_default();
    let general = [(Origin::General, &general_layer)];

    let regex_total = list.regex_order.len();
    let regex = list
        .regex_order
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let profile = list.in_effect(&Origin::Regex { name: name.clone() })?;
            let pattern = profile.pattern.clone().unwrap_or_default();
            let target = profile.target.unwrap_or_default();
            let priority = profile.priority.unwrap_or(0);
            let reference = profile_ref(profile, list);
            let mut rows = vec![
                {
                    let mut row = Row::new(
                        "Pattern",
                        "",
                        match target {
                            Target::Name => "Matched against the program name, ignoring case",
                            Target::Cmdline => {
                                "Matched against the whole command line, ignoring case"
                            }
                        },
                    );
                    // in full, as written: a list of names may fill a screen
                    row.block = Some(pattern.clone());
                    row
                },
                Row::new(
                    "Priority",
                    priority.to_string(),
                    format!(
                        "Tried as number {} of {regex_total}; the first profile that matches wins",
                        index + 1
                    ),
                ),
            ];
            if profile.ignored() {
                rows.push(Row::new("Matching programs", "Not games", "ignore = true"));
            } else {
                rows.extend(layer_rows(&profile.layer(), &general, support));
            }
            Some(Card {
                id: format!("regex:{name}"),
                title: name.clone(),
                subtitle: format!(
                    "{} \u{00b7} {} \u{00b7} priority {priority}{}",
                    pattern_preview(&pattern, PREVIEW_STYLE),
                    match target {
                        Target::Name => "program name",
                        Target::Cmdline => "command line",
                    },
                    if profile.ignored() {
                        " \u{00b7} ignores what it matches"
                    } else {
                        ""
                    }
                ),
                pill: source_pill(reference.source, reference.overrides),
                rows,
                profile: Some(reference),
                keep: None,
            })
        })
        .collect();

    let games = list
        .profiles
        .iter()
        .filter(|profile| profile.kind == Kind::Game && !profile.shadowed)
        .map(|profile| {
            let key = profile.key.clone().unwrap_or_default();
            let kind = if is_appid(&key) {
                format!("Steam AppId {key}")
            } else {
                format!("Program {key}")
            };
            let reference = profile_ref(profile, list);
            let layer = profile.layer();
            let rows = if profile.ignored() {
                vec![Row::new(
                    "This program",
                    "Not a game",
                    "ignore = true: no profile is applied",
                )]
            } else if let Some(effective) = snapshot.effective.get(&key) {
                effective_rows(effective, &reference.reference, support)
            } else {
                layer_rows(&layer, &general, support)
            };
            Card {
                id: format!("game:{key}"),
                title: profile.name.clone().unwrap_or_else(|| key.clone()),
                subtitle: format!(
                    "{kind} \u{00b7} {}",
                    game_purpose(&key, &layer, profile.ignored())
                ),
                pill: source_pill(reference.source, reference.overrides),
                rows,
                profile: Some(reference),
                keep: None,
            }
        })
        .collect();

    let mut options = Vec::new();
    if let ConfigFile::Read(config) = &snapshot.config {
        options = detection_rows(config);
    }
    let editing = editing(snapshot);
    let notes = editing_note(snapshot, &editing)
        .into_iter()
        .chain(notice.as_ref().map(|notice| Note {
            icon: "dialog-warning-symbolic",
            text: notice.clone(),
            commands: vec![command("Why it was not taken", "journalctl -u gamecore -b")],
            help: help::STATE_FILE,
        }))
        .collect();
    Profiles {
        source,
        error: None,
        notice,
        notes,
        editing,
        general_profile: general_profile.map(|profile| profile_ref(profile, list)),
        general: layer_rows(&general_layer, &[], support),
        regex,
        games,
        options,
        template: template_note(list, None),
    }
}

/// A regex pattern made short enough for one line.
#[derive(Debug, Clone, PartialEq)]
pub struct PatternSummary {
    /// The pattern without the comments and the layout of `(?x)`, in one line.
    pub compact: String,
    /// The alternatives of its list, if it is one (`^(a|b|c)\.exe$`): plain names written
    /// out (`battle\.net` as `battle.net`), anything else as it is (`.*setup`).
    pub entries: Vec<String>,
    /// How many of the entries are plain names.
    pub names: usize,
}

/// How the list of a long pattern is said in the line of its profile.
pub const PREVIEW_STYLE: PreviewStyle = PreviewStyle::Count;

/// Up to this many characters a pattern is shown as it is.
const SHORT_PATTERN: usize = 48;

/// Is the pattern written in verbose mode (`(?x)` at its start), where whitespace is layout
/// and `#` starts a comment?
fn verbose(pattern: &str) -> bool {
    let start = pattern.trim_start();
    start.strip_prefix("(?").is_some_and(|rest| {
        rest.chars()
            .take_while(|c| c.is_ascii_alphabetic() || *c == '-')
            .take_while(|c| *c != '-')
            .any(|c| c == 'x')
    })
}

/// The pattern without comments and layout whitespace, as the regex engine reads it in verbose
/// mode; a pattern in normal mode stays as it is, but on one line. The flag group that turns
/// verbose mode on is dropped.
fn compact_pattern(pattern: &str) -> String {
    if !verbose(pattern) {
        return pattern.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let mut out = String::new();
    let mut text = pattern.trim_start();
    // a group of flags alone: "(?x)" goes, "(?xi)" keeps its other flags; "(?x:...)" stays
    if let Some(rest) = text.strip_prefix("(?") {
        let flags: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphabetic() || *c == '-')
            .collect();
        if let Some(after) = rest[flags.len()..].strip_prefix(')') {
            let kept: String = flags.chars().filter(|c| *c != 'x').collect();
            if !kept.is_empty() && kept != "-" {
                out.push_str(&format!("(?{kept})"));
            }
            text = after;
        }
    }
    let mut chars = text.chars();
    let mut class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '[' if !class => {
                class = true;
                out.push(c);
            }
            ']' if class => {
                class = false;
                out.push(c);
            }
            '#' if !class => {
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() && !class => {}
            c => out.push(c),
        }
    }
    out
}

/// The text a plain alternative stands for (`battle\.net\ helper` is `battle.net helper`);
/// None when it is more than a name.
fn plain_name(alternative: &str) -> Option<String> {
    let mut name = String::new();
    let mut chars = alternative.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                escaped @ ('.' | ' ' | '-' | '+' | '(' | ')' | '[' | ']' | '#' | '&' | '\'') => {
                    name.push(escaped)
                }
                _ => return None,
            },
            '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' => {
                return None
            }
            c => name.push(c),
        }
    }
    (!name.is_empty()).then_some(name)
}

/// Split at the `|` of the outermost level of `text`.
fn top_level_alternatives(text: &str) -> Vec<&str> {
    let (mut depth, mut class, mut escaped, mut start) = (0usize, false, false, 0);
    let mut parts = Vec::new();
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' if !class => class = true,
            ']' if class => class = false,
            '(' if !class => depth += 1,
            ')' if !class => depth = depth.saturating_sub(1),
            '|' if !class && depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The content of the first group of `compact` that holds a list of alternatives.
fn list_group(compact: &str) -> Option<&str> {
    let (mut class, mut escaped) = (false, false);
    let mut opened: Vec<usize> = Vec::new();
    for (at, c) in compact.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' if !class => class = true,
            ']' if class => class = false,
            '(' if !class => opened.push(at),
            ')' if !class => {
                let start = opened.pop()?;
                // the first group to close at the outermost level is the list
                if opened.is_empty() {
                    let inner = &compact[start + 1..at];
                    let inner = inner
                        .strip_prefix("?:")
                        .or_else(|| {
                            // a named group: (?P<name>...) or (?<name>...)
                            inner
                                .strip_prefix("?P<")
                                .or_else(|| inner.strip_prefix("?<"))
                                .and_then(|rest| rest.split_once('>').map(|(_, rest)| rest))
                        })
                        .unwrap_or(inner);
                    return (!inner.starts_with('?') && top_level_alternatives(inner).len() > 1)
                        .then_some(inner);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn pattern_summary(pattern: &str) -> PatternSummary {
    let compact = compact_pattern(pattern);
    let whole = top_level_alternatives(&compact);
    let alternatives = if whole.len() > 1 {
        whole
    } else {
        list_group(&compact)
            .map(top_level_alternatives)
            .unwrap_or_default()
    };
    let entries: Vec<String> = alternatives
        .iter()
        .map(|alternative| plain_name(alternative).unwrap_or_else(|| alternative.to_string()))
        .collect();
    let names = alternatives
        .iter()
        .filter(|alternative| plain_name(alternative).is_some())
        .count();
    PatternSummary {
        compact,
        entries,
        names,
    }
}

/// How a long list of names is said in one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewStyle {
    /// The first names and how many more: "arp, aspnet_regiis, attrib, … (+95)".
    Names,
    /// How many: "98 names, 4 patterns".
    Count,
}

/// The pattern in one short line: as it is while it is short, else what its list holds.
pub fn pattern_preview(pattern: &str, style: PreviewStyle) -> String {
    let summary = pattern_summary(pattern);
    if summary.compact.chars().count() <= SHORT_PATTERN || summary.entries.len() < 2 {
        return summary.compact;
    }
    if style == PreviewStyle::Count {
        let others = summary.entries.len() - summary.names;
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        return match (summary.names, others) {
            (0, others) => count(others, "pattern"),
            (names, 0) => count(names, "name"),
            (names, others) => format!("{}, {}", count(names, "name"), count(others, "pattern")),
        };
    }
    const SHOWN: usize = 3;
    let mut text = summary.entries[..SHOWN.min(summary.entries.len())].join(", ");
    if summary.entries.len() > SHOWN {
        text.push_str(&format!(", \u{2026} (+{})", summary.entries.len() - SHOWN));
    }
    text
}

/// The template whose list of non-games the window speaks about.
pub const WINE_TEMPLATE: &str = "wine";

/// Where the README says where the lists come from and what to do when a launcher is
/// missing, in the version of this program.
pub fn template_readme() -> String {
    format!(
        "https://github.com/dMopp/gamecore/blob/v{}/README.md\
         #where-the-lists-come-from-and-what-to-do-when-a-launcher-is-missing",
        env!("CARGO_PKG_VERSION")
    )
}

/// How far the regex profiles of a template are in use.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplateUse {
    /// Which profiles come from a template is not known: the list was not compared
    /// (`ProfileList::with_templates`).
    Unknown,
    /// None of its profiles is in effect as the template has it.
    Unused,
    /// Some are. `missing`: the template's profiles that are not there; `changed`: there
    /// under the template's name, but matching something else.
    Partly {
        missing: Vec<String>,
        changed: Vec<String>,
    },
    Full,
}

impl TemplateUse {
    pub fn in_use(&self) -> bool {
        matches!(self, TemplateUse::Full | TemplateUse::Partly { .. })
    }
}

/// A program running now that a template's profile decides.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TemplateMatch {
    /// Taken out as no game (else made a game).
    pub ignored: bool,
    pub program: String,
    /// The profile that decided.
    pub profile: String,
    /// How many processes of that program.
    pub count: usize,
}

/// What the window says about a template's list of non-games.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateNote {
    pub state: TemplateUse,
    pub title: String,
    pub pill: Option<Pill>,
    pub text: String,
    /// The programs running now that the list decides. None: not asked.
    pub matches: Option<Vec<Row>>,
    pub link: String,
    /// The section of the troubleshooting page about it.
    pub help: Option<&'static str>,
}

/// How far the template's regex profiles are in use, by what the daemon marks.
pub fn template_use(list: &ProfileList, template: &str) -> Option<TemplateUse> {
    let Some(templates) = &list.templates else {
        return Some(TemplateUse::Unknown);
    };
    let names = templates.get(template)?;
    let in_effect = |name: &str| {
        list.profiles
            .iter()
            .find(|profile| {
                profile.kind == Kind::Regex
                    && !profile.shadowed
                    && profile.name.as_deref() == Some(name)
            })
            .map(|profile| profile.template.as_deref() == Some(template))
    };
    let (mut missing, mut changed) = (Vec::new(), Vec::new());
    for name in names {
        match in_effect(name) {
            Some(true) => {}
            Some(false) => changed.push(name.clone()),
            None => missing.push(name.clone()),
        }
    }
    Some(if missing.is_empty() && changed.is_empty() {
        TemplateUse::Full
    } else if missing.len() + changed.len() == names.len() {
        TemplateUse::Unused
    } else {
        TemplateUse::Partly { missing, changed }
    })
}

/// The programs running now that a regex profile of the template decides, one entry per
/// program: what is taken out first, then what is made a game, each by name.
pub fn template_matches(
    list: &ProfileList,
    processes: &[Process],
    template: &str,
) -> Vec<TemplateMatch> {
    let marked = |name: &str| {
        list.profiles.iter().any(|profile| {
            profile.kind == Kind::Regex
                && !profile.shadowed
                && profile.name.as_deref() == Some(name)
                && profile.template.as_deref() == Some(template)
        })
    };
    let mut found: BTreeMap<(bool, String, String), usize> = BTreeMap::new();
    for process in processes {
        let Some(game) = &process.game else { continue };
        // a game profile or Steam decides over every regex profile
        let Some(regex) = game.regex.as_deref().filter(|_| game.by == "regex") else {
            continue;
        };
        if marked(regex) {
            *found
                .entry((!game.ignored, process.name.clone(), regex.to_string()))
                .or_default() += 1;
        }
    }
    found
        .into_iter()
        .map(|((game, program, profile), count)| TemplateMatch {
            ignored: !game,
            program,
            profile,
            count,
        })
        .collect()
}

fn names_text(names: &[String]) -> String {
    names.join(", ")
}

/// The note about the wine template's list. `processes`: what runs now, where it was asked.
pub fn template_note(list: &ProfileList, processes: Option<&[Process]>) -> Option<TemplateNote> {
    let state = template_use(list, WINE_TEMPLATE)?;
    let what = "a list of Windows programs that are no games \u{2013} launchers and their \
                helpers, Wine\u{2019}s own programs, the programs of Steam games \u{2013} and a \
                rule that makes every other .exe a game";
    let (pill, text) = match &state {
        TemplateUse::Full => (
            pill("Active", Tone::Good),
            format!("The template \u{201c}wine\u{201d} is in use: {what}."),
        ),
        TemplateUse::Partly { missing, changed } => {
            let mut text = format!("Part of the template \u{201c}wine\u{201d} is in use ({what}).");
            if !missing.is_empty() {
                text.push_str(&format!(" Not there: {}.", names_text(missing)));
            }
            if !changed.is_empty() {
                text.push_str(&format!(
                    " Changed, so they match something else than the template: {}.",
                    names_text(changed)
                ));
            }
            (pill("Partly active", Tone::Warning), text)
        }
        TemplateUse::Unused => (
            pill("Not in use", Tone::Neutral),
            format!(
                "GameCore comes with {what}, as the template \u{201c}wine\u{201d}. It is not in \
                 use here; \u{201c}gamecore template wine\u{201d} prints it for the configuration."
            ),
        ),
        TemplateUse::Unknown => (
            pill("Cannot tell", Tone::Neutral),
            format!(
                "GameCore comes with {what}, as the template \u{201c}wine\u{201d}. Whether it is in \
                 use cannot be read from the profiles right now."
            ),
        ),
    };
    let matches = processes.filter(|_| state.in_use()).map(|processes| {
        template_matches(list, processes, WINE_TEMPLATE)
            .into_iter()
            .map(|found| {
                let processes = if found.count == 1 {
                    String::new()
                } else {
                    format!(" \u{00b7} {} processes", found.count)
                };
                Row::new(
                    &found.program,
                    if found.ignored { "Not a game" } else { "Game" },
                    format!(
                        "{} by \u{201c}{}\u{201d}{processes}",
                        if found.ignored {
                            "Taken out"
                        } else {
                            "Made a game"
                        },
                        found.profile
                    ),
                )
            })
            .collect()
    });
    Some(TemplateNote {
        title: "Known non-games (wine template)".to_string(),
        pill,
        text,
        help: match state {
            TemplateUse::Unknown => Some(help::TEMPLATE),
            TemplateUse::Unused => None,
            _ => Some(help::TAKEN_FOR_A_GAME),
        },
        state,
        matches,
        link: template_readme(),
    })
}

/// What a game profile is there for, in a few words: the reason is not always a setting.
fn game_purpose(key: &str, layer: &Layer, ignored: bool) -> String {
    if ignored {
        return "not a game: no profile is applied".to_string();
    }
    if layer.is_empty() {
        return if is_appid(key) {
            "only names the game; every setting is inherited"
        } else {
            // a program Steam does not start is a game only because a profile says so
            "makes this program a game; every setting is inherited"
        }
        .to_string();
    }
    let hands_off = Layer {
        x3d_mode: Some(config::X3dMode::Keep),
        disable_split_lock: Some(false),
        power_profile: Some(PowerProfile::Keep),
        ..Layer::default()
    };
    let no_command = |command: &Option<String>| command.as_deref().unwrap_or_default().is_empty();
    if (
        layer.x3d_mode,
        layer.disable_split_lock,
        layer.power_profile,
    ) == (
        hands_off.x3d_mode,
        hands_off.disable_split_lock,
        hands_off.power_profile,
    ) && no_command(&layer.start)
        && no_command(&layer.stop)
    {
        return "leaves every setting alone while it runs".to_string();
    }
    let set: Vec<&str> = FIELDS
        .iter()
        .filter(|field| field.written_in(layer).is_some())
        .map(|field| match field {
            Field::X3dMode => "the X3D mode",
            Field::DisableSplitLock => "split-lock mitigation",
            Field::PowerProfile => "the power profile",
            Field::Start => "a start command",
            Field::Stop => "a stop command",
        })
        .collect();
    format!("sets {}", set.join(", "))
}

/// The settings of the declarative file that are not profiles.
fn detection_rows(config: &Config) -> Vec<Row> {
    let mut options = vec![
        Row::new(
            "Games Steam starts",
            if config.detect_steam {
                "All of them"
            } else {
                "Only listed ones"
            },
            "detect_steam",
        ),
        Row::new(
            "Look at the processes every",
            format!("{} s", config.poll_interval),
            "poll_interval",
        ),
        Row::new(
            "A game may be gone for",
            format!("{} s", config.grace),
            "grace: bridges restarts and launcher hand-offs",
        ),
        Row::new(
            "Lowest user id looked at",
            config.min_uid.to_string(),
            "min_uid",
        ),
    ];
    if !config.force_settings.is_empty() {
        options.push(Row::new(
            "Forced settings",
            config.force_settings.join(", "),
            "force_settings: written although the hardware detection says they have no effect",
        ));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const STATUS_WITH_GAME: &str = include_str!("../tests/fixtures/status-game.json");
    const STATUS_IDLE: &str = include_str!("../tests/fixtures/status-idle.json");
    const HARDWARE: &str = include_str!("../tests/fixtures/hardware-9950x3d.json");
    const CONFIG: &str = "[default]\nx3d_mode = \"cache\"\nperformance = true\n\
                          [games.1942280]\nname = \"Brotato\"\nx3d_mode = \"keep\"\nperformance = false\n\
                          [games.\"wow.exe\"]\nname = \"World of Warcraft\"\n";

    /// A daemon without socket, as the one before the socket existed.
    fn file_snapshot(status: &str, config: ConfigFile) -> Snapshot {
        Snapshot::without_socket(
            Daemon::Running(serde_json::from_str(status).unwrap()),
            Ok(serde_json::from_str(HARDWARE).unwrap()),
            config,
            &PathBuf::from("/etc/gamecore/config.toml"),
        )
    }

    fn snapshot(status: &str, config: &str) -> Snapshot {
        file_snapshot(status, ConfigFile::Read(Config::parse(config).unwrap()))
    }

    /// A daemon with socket: the profile list of docs/protocol.md, both layers in use.
    fn socket_snapshot(write: bool) -> Snapshot {
        let list: ProfileList =
            serde_json::from_str(include_str!("../tests/fixtures/profiles-list.json")).unwrap();
        let effective: Effective = serde_json::from_value(serde_json::json!({
            "key": "wow.exe", "name": "World of Warcraft", "recognised": true, "ignore": false,
            "running": false, "regex": "wine-games",
            "profile": {"x3d_mode": "frequency", "disable_split_lock": true, "performance": true,
                        "start": "notify-send hi", "stop": ""},
            "why": {"layers": [{"kind": "general"}, {"kind": "regex", "name": "wine-games"},
                               {"kind": "game", "key": "wow.exe"}],
                    "fields": {"x3d_mode": {"kind": "regex", "name": "wine-games"},
                               "disable_split_lock": {"kind": "builtin"},
                               "performance": {"kind": "general"},
                               "start": {"kind": "game", "key": "wow.exe"},
                               "stop": {"kind": "builtin"}}}
        }))
        .unwrap();
        Snapshot {
            hello: Some(crate::protocol::Hello {
                protocol: 1,
                write,
                write_group: "wheel".into(),
                revision: 3,
                ..Default::default()
            }),
            profiles: Ok(list),
            effective: [("wow.exe".to_string(), effective)].into(),
            ..snapshot(STATUS_IDLE, CONFIG)
        }
    }

    fn row<'a>(rows: &'a [Row], title: &str) -> &'a Row {
        rows.iter()
            .find(|row| row.title == title)
            .unwrap_or_else(|| panic!("no row {title}"))
    }

    #[test]
    fn an_idle_daemon_shows_no_game_and_the_settings_untouched() {
        let pages = pages(&snapshot(STATUS_IDLE, CONFIG), 0);
        assert_eq!(pages.banner, None);
        assert!(pages.overview.problem.is_none());
        assert!(pages.overview.games.is_empty());
        let x3d = row(&pages.overview.settings, "X3D mode");
        assert_eq!(x3d.value, "Frequency");
        assert_eq!(x3d.subtitle, "Not changed by GameCore.");
        assert_eq!(x3d.pill, None);
    }

    #[test]
    fn a_running_game_shows_its_profile_and_which_layer_decided_each_value() {
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 1795951026 + 185);
        let game = &pages.overview.games[0];
        assert_eq!(game.title, "Transport Fever 3 (Steam 3493540)");
        assert_eq!(
            game.subtitle,
            "Steam AppId 3493540 \u{00b7} running for 3 min \u{00b7} general profile"
        );
        let x3d = row(&game.rows, "X3D mode");
        assert_eq!(
            (x3d.value.as_str(), x3d.subtitle.as_str()),
            ("Cache", "From the general profile")
        );
        let power = row(&game.rows, "Power profile");
        // the status and the file are from before the profile could be chosen by name
        assert_eq!(
            (power.value.as_str(), power.subtitle.as_str()),
            ("Performance", "From the general profile")
        );
        let start = row(&game.rows, "Start command");
        assert_eq!(
            (start.value.as_str(), start.subtitle.as_str()),
            ("None", "From the built-in default")
        );
        assert!(!start.code);
    }

    #[test]
    fn a_power_profile_chosen_by_name_is_shown_by_its_name() {
        // a daemon that writes `power_profile`, in the status as in the profiles
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        let fields = status["games"][0]["why"]["fields"].as_object_mut().unwrap();
        let origin = fields.remove("performance").unwrap();
        fields.insert("power_profile".to_string(), origin);
        let config = "[default]\nx3d_mode = \"cache\"\npower_profile = \"balanced\"\n\
                      [games.1]\npower_profile = \"power-saver\"\n\
                      [games.2]\npower_profile = \"keep\"\n[games.3]\n";
        let pages = pages(&snapshot(&status.to_string(), config), 0);
        let power = row(&pages.overview.games[0].rows, "Power profile");
        assert_eq!(
            (power.value.as_str(), power.subtitle.as_str()),
            ("Balanced", "From the general profile")
        );
        assert_eq!(power.pill, None);
        let general = row(&pages.profiles.general, "Power profile");
        assert_eq!(
            (general.value.as_str(), general.subtitle.as_str()),
            ("Balanced", "Set here")
        );
        let of = |index: usize| row(&pages.profiles.games[index].rows, "Power profile").clone();
        assert_eq!(of(0).value, "Power saver");
        assert_eq!(of(1).value, "Leave alone");
        assert_eq!(
            (of(2).value.as_str(), of(2).subtitle.as_str()),
            ("Balanced", "Not set here \u{00b7} from the general profile")
        );
        assert!(pages.profiles.games[0]
            .subtitle
            .ends_with("sets the power profile"));
    }

    #[test]
    fn a_power_profile_the_machine_does_not_offer_is_marked_where_it_would_apply() {
        let machine = Machine {
            power_profiles: Some(vec![PowerProfile::Balanced, PowerProfile::PowerSaver]),
            ..Machine::default()
        };
        let layer = |text: &str| Config::parse(text).unwrap().general;
        let general = layer("[default]\npower_profile = \"performance\"");
        let set = layer_rows(&general, &[], &machine);
        let power = row(&set, "Power profile");
        assert_eq!(power.value, "Performance");
        assert_eq!(
            power.pill,
            pill("Not available here", Tone::Warning),
            "{power:?}"
        );
        assert_eq!(
            power.subtitle,
            "Set here\nSkipped on this machine: it does not offer the power profile \u{201c}Performance\u{201d}."
        );
        // also where the value is only inherited: it is what the game would get
        let inherited = layer_rows(&Layer::default(), &[(Origin::General, &general)], &machine);
        assert!(row(&inherited, "Power profile").pill.is_some());
        // a profile the machine has, and leaving the profile alone, are not marked
        for fine in ["balanced", "keep"] {
            let rows = layer_rows(
                &layer(&format!("[default]\npower_profile = \"{fine}\"")),
                &[],
                &machine,
            );
            assert_eq!(row(&rows, "Power profile").pill, None, "{fine}");
        }
        // a daemon that does not say what the machine has: nothing is marked
        let unknown = layer_rows(&general, &[], &Machine::default());
        assert_eq!(row(&unknown, "Power profile").pill, None);
        // the old key of the hardware detection is still found
        let old: Support = serde_json::from_value(serde_json::json!({
            "state": "not_applicable", "reason": "power-profiles-daemon is not running",
            "profile_key": "performance"
        }))
        .unwrap();
        let without = Machine {
            support: [("performance".to_string(), old)].into(),
            // and a list of profiles does not get a second remark beside it
            power_profiles: Some(vec![]),
        };
        let rows = layer_rows(&general, &[], &without);
        let power = row(&rows, "Power profile");
        assert!(power.dimmed);
        assert_eq!(power.pill, pill("Not available here", Tone::Neutral));
    }

    /// The reports of a daemon that speaks version 2: the hardware names the power profiles
    /// the machine offers.
    fn with_values(report: &str, values: &[&str]) -> serde_json::Value {
        let mut report: serde_json::Value = serde_json::from_str(report).unwrap();
        let power = &mut report["settings"]["power_profile"];
        // the status wraps the verdict in `support`, the hardware report is the verdict
        let support = if power.get("support").is_some() {
            &mut power["support"]
        } else {
            power
        };
        support["profile_key"] = "power_profile".into();
        support["values"] = serde_json::json!(values);
        report
    }

    #[test]
    fn the_profiles_the_machine_offers_come_from_the_hardware_report_or_else_the_status() {
        let config =
            ConfigFile::Read(Config::parse("[default]\npower_profile = \"performance\"").unwrap());
        let path = PathBuf::from("/etc/gamecore/config.toml");
        // a desktop whose power-profiles-daemon has no performance profile
        let hardware = with_values(HARDWARE, &["balanced", "power-saver", "later-profile"]);
        let snapshot = Snapshot::without_socket(
            Daemon::Running(serde_json::from_str(STATUS_IDLE).unwrap()),
            Ok(serde_json::from_value(hardware).unwrap()),
            config.clone(),
            &path,
        );
        assert_eq!(
            machine(&snapshot).power_profiles,
            Some(vec![PowerProfile::Balanced, PowerProfile::PowerSaver])
        );
        let pages = pages(&snapshot, 0);
        let power = row(&pages.profiles.general, "Power profile");
        assert_eq!(power.pill, pill("Not available here", Tone::Warning));

        // without a hardware report the status says the same
        let status = with_values(STATUS_IDLE, &["performance"]);
        let snapshot = Snapshot::without_socket(
            Daemon::Running(serde_json::from_value(status).unwrap()),
            Err("no answer".to_string()),
            config.clone(),
            &path,
        );
        assert_eq!(
            machine(&snapshot).power_profiles,
            Some(vec![PowerProfile::Performance])
        );

        // a daemon of version 1 does not say: every profile is taken to be there
        let old = file_snapshot(STATUS_IDLE, config);
        assert_eq!(machine(&old).power_profiles, None);
        assert!(machine(&old).offers(PowerProfile::PowerSaver));
    }

    #[test]
    fn a_wanted_value_the_machine_cannot_set_is_said_in_the_settings() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        let power = &mut status["settings"]["power_profile"];
        power["set"] = serde_json::Value::Null;
        power["current"] = "balanced".into();
        power["skipped"] = serde_json::json!({
            "value": "power-saver",
            "reason": "power-profiles-daemon does not offer this profile here"
        });
        let pages = pages(&snapshot(&status.to_string(), CONFIG), 0);
        let power = row(&pages.overview.settings, "Power profile");
        assert_eq!(power.value, "Balanced");
        assert_eq!(power.pill, pill("Wanted value skipped", Tone::Warning));
        assert_eq!(
            power.subtitle,
            "A running game wants \u{201c}Power saver\u{201d}, which is not set here: \
             power-profiles-daemon does not offer this profile here."
        );
    }

    #[test]
    fn a_setting_without_effect_on_this_machine_is_marked_in_the_game_and_not_offered_as_active() {
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 0);
        let split = row(&pages.overview.games[0].rows, "Split-lock mitigation");
        assert_eq!(split.value, "Off");
        assert!(split.dimmed);
        assert_eq!(split.pill.as_ref().unwrap().text, "No effect here");
        assert!(split
            .subtitle
            .contains("Not written: this processor reports bus-lock detection only"));
        // and the system-wide row says GameCore leaves it alone
        let setting = row(&pages.overview.settings, "Split-lock mitigation");
        assert_eq!(setting.pill.as_ref().unwrap().text, "No effect here");
        assert!(setting
            .subtitle
            .starts_with("Not changed by GameCore.\nGameCore leaves it alone"));
    }

    #[test]
    fn a_setting_gamecore_changed_says_what_it_returns_to() {
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 0);
        let x3d = row(&pages.overview.settings, "X3D mode");
        assert_eq!(x3d.value, "Cache");
        assert_eq!(x3d.pill.as_ref().unwrap().text, "Set by GameCore");
        assert_eq!(
            x3d.subtitle,
            "Returns to Frequency when the last game that wants it ends."
        );
    }

    #[test]
    fn the_settings_right_now_use_the_words_of_the_profiles() {
        assert_eq!(state_text("split_lock_mitigate", "1"), "On");
        assert_eq!(state_text("split_lock_mitigate", "0"), "Off");
        assert_eq!(state_text("x3d_mode", "frequency"), "Frequency");
        assert_eq!(state_text("power_profile", "power-saver"), "Power saver");
        assert_eq!(state_text("power_profile", "balanced"), "Balanced");
        // what this program does not know is shown as the daemon reports it
        assert_eq!(state_text("split_lock_mitigate", "2"), "2");
        assert_eq!(state_text("later_setting", "x"), "x");
        let pages = pages(&snapshot(STATUS_IDLE, CONFIG), 0);
        assert_eq!(
            row(&pages.overview.settings, "Split-lock mitigation").value,
            "On"
        );
    }

    #[test]
    fn a_value_someone_else_changed_is_pointed_out() {
        let setting = SettingStatus {
            current: Some("frequency".into()),
            set: Some("cache".into()),
            restore: Some("frequency".into()),
            ..SettingStatus::default()
        };
        let row = setting_row("x3d_mode", &setting);
        assert_eq!(row.pill.unwrap().text, "Changed by something else");
        assert_eq!(
            row.subtitle,
            "GameCore set Cache; something else changed it since."
        );
    }

    #[test]
    fn a_setting_the_machine_lacks_says_why() {
        let setting = SettingStatus {
            support: Some(Support {
                state: State::NotApplicable,
                reason: "this processor has no 3D V-Cache".into(),
                profile_key: "x3d_mode".into(),
                ..Support::default()
            }),
            ..SettingStatus::default()
        };
        let row = setting_row("x3d_mode", &setting);
        assert_eq!(row.value, "Not available");
        assert_eq!(row.subtitle, "This processor has no 3D V-Cache");
        assert!(row.dimmed);
    }

    #[test]
    fn a_forced_setting_is_marked_as_forced_not_as_without_effect() {
        let mut snapshot = snapshot(STATUS_WITH_GAME, CONFIG);
        if let Daemon::Running(status) = &mut snapshot.daemon {
            let support = status
                .settings
                .get_mut("split_lock_mitigate")
                .unwrap()
                .support
                .as_mut()
                .unwrap();
            support.forced = true;
        }
        let pages = pages(&snapshot, 0);
        let split = row(&pages.overview.games[0].rows, "Split-lock mitigation");
        assert_eq!(split.pill.as_ref().unwrap().text, "Forced");
        assert!(!split.dimmed);
    }

    #[test]
    fn layers_named_by_the_daemon_are_looked_up_in_the_file() {
        let mut snapshot = snapshot(STATUS_WITH_GAME, CONFIG);
        if let Daemon::Running(status) = &mut snapshot.daemon {
            let game = &mut status.games[0];
            game.key = "1942280".into();
            let own = Origin::Game {
                key: "1942280".into(),
            };
            game.why.layers.push(own.clone());
            game.why.fields.x3d_mode = own.clone();
            game.why.fields.start = Origin::Regex {
                name: "gone".into(),
            };
        }
        let pages = pages(&snapshot, 0);
        let game = &pages.overview.games[0];
        assert!(game
            .subtitle
            .ends_with("general profile \u{2192} game profile"));
        let x3d = row(&game.rows, "X3D mode");
        assert_eq!(
            (x3d.value.as_str(), x3d.subtitle.as_str()),
            ("Leave alone", "From the game profile")
        );
        // a layer the file does not have: say so instead of guessing a value
        let start = row(&game.rows, "Start command");
        assert_eq!(start.value, "?");
        assert!(start
            .subtitle
            .starts_with("From the regex profile \u{201c}gone\u{201d}\n"));
    }

    #[test]
    fn gamemode_in_use_is_announced_with_what_to_do() {
        let mut snapshot = snapshot(STATUS_IDLE, CONFIG);
        if let Daemon::Running(status) = &mut snapshot.daemon {
            status.gamemode = Some(GameMode {
                users: vec!["dq".into()],
                pids: vec![7],
                clients: Some(1),
                since: 100,
                message: "GameCore changes no setting.".into(),
                advice: vec!["Remove gamemoderun.".into()],
            });
        }
        let notice = pages(&snapshot, 400).overview.gamemode.unwrap();
        assert_eq!(
            notice.title,
            "GameMode is in use: 1 game is registered with gamemoded of dq"
        );
        assert_eq!(notice.body, "GameCore changes no setting. (For 5 min.)");
        assert_eq!(notice.steps, ["Remove gamemoderun."]);
    }

    #[test]
    fn every_way_the_daemon_can_be_missing_gets_a_title_and_the_other_pages_stay() {
        for (daemon, title, first_command, section) in [
            (
                Daemon::NotRunning,
                "GameCore is not running",
                Some("sudo systemctl start gamecore"),
                help::NOT_RUNNING,
            ),
            (
                Daemon::NotInstalled,
                "GameCore is not installed",
                None,
                help::NOT_INSTALLED,
            ),
            (
                Daemon::NoAnswer { seconds: 3.0 },
                "GameCore does not answer",
                Some("systemctl status gamecore"),
                help::NO_ANSWER,
            ),
            (
                Daemon::Broken("bad".into()),
                "GameCore gave an answer that cannot be shown",
                Some("gamecore --version"),
                help::CANNOT_BE_SHOWN,
            ),
        ] {
            let snapshot = Snapshot {
                daemon,
                ..snapshot(STATUS_IDLE, CONFIG)
            };
            let pages = pages(&snapshot, 0);
            assert_eq!(pages.banner.as_deref(), Some(title));
            let problem = pages.overview.problem.unwrap();
            assert_eq!(problem.title, title);
            assert_eq!(
                problem.commands.first().map(|c| c.line.as_str()),
                first_command
            );
            assert_eq!(problem.help, section);
            assert!(pages.overview.settings.is_empty());
            assert!(!pages.hardware.processor.is_empty());
            assert!(!pages.profiles.games.is_empty());
        }
    }

    #[test]
    fn the_hardware_page_names_the_processor_and_judges_each_setting() {
        let page = pages(&snapshot(STATUS_IDLE, CONFIG), 0).hardware;
        assert_eq!(
            row(&page.processor, "Model").value,
            "AMD Ryzen 9 9950X3D 16-Core Processor"
        );
        assert_eq!(
            row(&page.processor, "3D V-Cache").value,
            "On part of the cores"
        );
        let cache = row(&page.processor, "L3 cache 1");
        assert_eq!(
            (cache.value.as_str(), cache.subtitle.as_str()),
            ("96 MiB", "CPUs 0-7,16-23")
        );
        assert_eq!(
            row(&page.settings, "X3D mode").pill.as_ref().unwrap().text,
            "Works here"
        );
        let split = row(&page.settings, "Split-lock mitigation");
        assert_eq!(split.pill.as_ref().unwrap().text, "No effect here");
        assert!(split.dimmed);
        assert!(split.subtitle.ends_with("Profile key: disable_split_lock"));
    }

    #[test]
    fn a_hardware_report_that_failed_is_an_error_not_an_empty_page() {
        let snapshot = Snapshot {
            hardware: Err("no answer from 'gamecore hardware --json'".into()),
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        let page = pages(&snapshot, 0).hardware;
        assert_eq!(
            page.error.as_deref(),
            Some("No answer from 'gamecore hardware --json'")
        );
        assert!(page.processor.is_empty());
    }

    #[test]
    fn profiles_show_what_each_sets_and_where_the_rest_comes_from() {
        let profiles = pages(&snapshot(STATUS_IDLE, CONFIG), 0).profiles;
        assert_eq!(
            profiles.source,
            "From /etc/gamecore/config.toml (declarative, read-only)."
        );
        let x3d = row(&profiles.general, "X3D mode");
        assert_eq!(
            (x3d.value.as_str(), x3d.subtitle.as_str()),
            ("Cache", "Set here")
        );
        let split = row(&profiles.general, "Split-lock mitigation");
        assert!(split
            .subtitle
            .starts_with("Not set here \u{00b7} from the built-in default\nNot written:"));
        assert_eq!(split.pill.as_ref().unwrap().text, "No effect here");

        let brotato = &profiles.games[0];
        assert_eq!(
            (brotato.title.as_str(), brotato.subtitle.as_str()),
            (
                "Brotato",
                "Steam AppId 1942280 \u{00b7} sets the X3D mode, the power profile"
            )
        );
        assert_eq!(row(&brotato.rows, "X3D mode").value, "Leave alone");
        let wow = &profiles.games[1];
        assert_eq!(
            wow.subtitle,
            "Program wow.exe \u{00b7} makes this program a game; every setting is inherited"
        );
        let inherited = row(&wow.rows, "X3D mode");
        assert_eq!(
            (inherited.value.as_str(), inherited.subtitle.as_str()),
            ("Cache", "Not set here \u{00b7} from the general profile")
        );
    }

    #[test]
    fn regex_profiles_are_listed_in_the_order_they_are_tried() {
        let config = include_str!("../../config.example.toml");
        let profiles = pages(&snapshot(STATUS_IDLE, config), 0).profiles;
        let names: Vec<&str> = profiles
            .regex
            .iter()
            .map(|card| card.title.as_str())
            .collect();
        assert_eq!(names, ["launchers", "blizzard"]);
        assert_eq!(profiles.regex[0].pill.as_ref().unwrap().text, "Declarative");
        assert!(profiles.regex[0]
            .subtitle
            .ends_with("ignores what it matches"));
        assert_eq!(
            row(&profiles.regex[0].rows, "Matching programs").value,
            "Not games"
        );
        let blizzard = &profiles.regex[1];
        assert_eq!(
            blizzard.subtitle,
            r"^(wow|heroesofthestorm_x64)\.exe$ · program name · priority 0"
        );
        assert_eq!(row(&blizzard.rows, "X3D mode").value, "Frequency");
        assert_eq!(
            row(&blizzard.rows, "Priority").subtitle,
            "Tried as number 2 of 2; the first profile that matches wins"
        );
        let ignored = profiles
            .games
            .iter()
            .find(|card| card.title == "Wallpaper Engine")
            .unwrap();
        assert_eq!(
            ignored.subtitle,
            "Steam AppId 431960 \u{00b7} not a game: no profile is applied"
        );
    }

    #[test]
    fn with_a_socket_both_layers_are_shown_and_the_custom_one_wins() {
        let profiles = pages(&socket_snapshot(true), 0).profiles;
        assert_eq!(profiles.editing, Editing::Allowed);
        assert!(profiles.source.contains("/var/lib/gamecore/profiles.toml"));
        // the regex profiles in effect, in the order they are tried; the overridden one is gone
        let regex: Vec<(&str, &str)> = profiles
            .regex
            .iter()
            .map(|card| {
                (
                    card.title.as_str(),
                    card.pill.as_ref().unwrap().text.as_str(),
                )
            })
            .collect();
        assert_eq!(
            regex,
            [
                ("launchers", "Declarative"),
                ("wine-games", "Custom, replaces declarative")
            ]
        );
        let wine = profiles.regex[1].profile.as_ref().unwrap();
        assert_eq!(
            (wine.source, wine.overrides),
            (protocol::Source::State, true)
        );
        assert_eq!(row(&profiles.regex[1].rows, "X3D mode").value, "Frequency");

        let games: Vec<(&str, &str)> = profiles
            .games
            .iter()
            .map(|card| {
                (
                    card.title.as_str(),
                    card.pill.as_ref().unwrap().text.as_str(),
                )
            })
            .collect();
        assert_eq!(
            games,
            [("Factorio", "Declarative"), ("World of Warcraft", "Custom")]
        );
        assert_eq!(
            profiles.general_profile.as_ref().unwrap().source,
            protocol::Source::Config
        );
    }

    #[test]
    fn a_game_profile_shows_the_values_after_merging_with_the_layer_behind_each() {
        let profiles = pages(&socket_snapshot(true), 0).profiles;
        let wow = &profiles.games[1];
        let regex = row(&wow.rows, "Regex profile");
        assert_eq!(regex.value, "wine-games");
        let x3d = row(&wow.rows, "X3D mode");
        assert_eq!(
            (x3d.value.as_str(), x3d.subtitle.as_str()),
            (
                "Frequency",
                "Not set here \u{00b7} from the regex profile \u{201c}wine-games\u{201d}"
            )
        );
        let start = row(&wow.rows, "Start command");
        assert_eq!(
            (start.value.as_str(), start.subtitle.as_str()),
            ("notify-send hi", "Set here")
        );
        assert!(start.code);
        let power = row(&wow.rows, "Power profile");
        assert_eq!(
            power.subtitle,
            "Not set here \u{00b7} from the general profile"
        );
    }

    #[test]
    fn who_may_not_change_profiles_is_told_why() {
        let Editing::Denied(reason) = pages(&socket_snapshot(false), 0).profiles.editing else {
            panic!("editing should be denied");
        };
        assert!(
            reason.contains("members of the group \u{201c}wheel\u{201d}"),
            "{reason}"
        );
        assert!(reason.contains("log in again"));

        // a daemon from before the socket
        let Editing::Denied(reason) = pages(&snapshot(STATUS_IDLE, CONFIG), 0).profiles.editing
        else {
            panic!("editing should be denied");
        };
        assert!(reason.contains("nothing answers on its socket"), "{reason}");
        assert!(!reason.contains("newer"), "{reason}");

        let stopped = Snapshot {
            daemon: Daemon::NotRunning,
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        let Editing::Denied(reason) = pages(&stopped, 0).profiles.editing else {
            panic!("editing should be denied");
        };
        assert_eq!(reason, "Profiles can be changed while GameCore is running.");
    }

    #[test]
    fn a_broken_file_of_the_daemon_is_pointed_out_with_the_way_out() {
        let mut snapshot = socket_snapshot(true);
        if let Ok(list) = &mut snapshot.profiles {
            list.sources.state.error = Some("line 3: expected a value".into());
        }
        let notice = pages(&snapshot, 0).profiles.notice.unwrap();
        assert!(notice.contains("line 3: expected a value"));
        assert!(notice.contains("\u{201c}Replace\u{201d}"));
    }

    #[test]
    fn a_missing_or_broken_configuration_file_is_said_in_words() {
        let missing = file_snapshot(STATUS_IDLE, ConfigFile::Missing);
        let profiles = pages(&missing, 0).profiles;
        assert!(profiles
            .source
            .starts_with("There is no /etc/gamecore/config.toml"));
        assert_eq!(row(&profiles.general, "X3D mode").value, "Cache");
        assert!(profiles.error.is_none());

        let broken = file_snapshot(STATUS_IDLE, ConfigFile::Broken("line 1: oops".into()));
        let profiles = pages(&broken, 0).profiles;
        assert_eq!(profiles.error.as_deref(), Some("line 1: oops"));
        assert!(profiles.general.is_empty());
    }

    #[test]
    fn a_game_profile_says_what_it_is_there_for() {
        let layer = |text: &str| -> Layer { toml::from_str(text).unwrap() };
        assert_eq!(
            game_purpose("427520", &layer(""), false),
            "only names the game; every setting is inherited"
        );
        assert_eq!(
            game_purpose(
                "1942280",
                &layer("x3d_mode = \"keep\"\ndisable_split_lock = false\nperformance = false"),
                false
            ),
            "leaves every setting alone while it runs"
        );
        assert_eq!(
            game_purpose(
                "wow.exe",
                &layer("start = \"echo hi\"\nx3d_mode = \"frequency\""),
                false
            ),
            "sets the X3D mode, a start command"
        );
    }

    #[test]
    fn durations_are_coarse() {
        assert_eq!(duration_text(59), "less than a minute");
        assert_eq!(duration_text(60), "1 min");
        assert_eq!(duration_text(3600), "1 h");
        assert_eq!(duration_text(3600 + 5 * 60 + 3), "1 h 5 min");
    }

    fn running_game(key: &str, name: &str) -> Game {
        Game {
            key: key.to_string(),
            name: name.to_string(),
            ..Game::default()
        }
    }

    #[test]
    fn the_name_of_a_running_game_is_taken_from_how_the_daemon_calls_it() {
        let title = |key, name| game_title(&running_game(key, name));
        assert_eq!(
            title("3493540", "Transport Fever 3 (Steam 3493540)").as_deref(),
            Some("Transport Fever 3")
        );
        assert_eq!(title("3493540", "Steam app 3493540"), None);
        assert_eq!(
            title("wow.exe", "World of Warcraft (wow.exe)").as_deref(),
            Some("World of Warcraft")
        );
        assert_eq!(title("doom.exe", "doom.exe"), None);
        assert_eq!(title("doom.exe", "DOOM.exe"), None);
        // a daemon that calls it otherwise: its words as they are
        assert_eq!(title("doom.exe", "Doom").as_deref(), Some("Doom"));
    }

    #[test]
    fn a_running_game_can_be_kept_in_a_game_profile_where_profiles_can_be_changed() {
        let mut snapshot = socket_snapshot(true);
        snapshot.daemon = Daemon::Running(serde_json::from_str(STATUS_WITH_GAME).unwrap());
        let keep = pages(&snapshot, 0).overview.games[0].keep.clone().unwrap();
        assert_eq!(keep.key, "3493540");
        assert_eq!(keep.action, FromGame::New);
        assert_eq!(keep.editing, Editing::Allowed);

        // without the right to write, the button says why not
        let mut read_only = socket_snapshot(false);
        read_only.daemon = snapshot.daemon.clone();
        let keep = pages(&read_only, 0).overview.games[0].keep.clone().unwrap();
        assert!(matches!(keep.editing, Editing::Denied(reason) if reason.contains("wheel")));

        // a game with a profile of its own gets that one to edit
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        status["games"][0]["key"] = serde_json::json!("wow.exe");
        snapshot.daemon = Daemon::Running(serde_json::from_value(status).unwrap());
        let keep = pages(&snapshot, 0).overview.games[0].keep.clone().unwrap();
        assert_eq!(keep.action, FromGame::Edit);

        // without the profiles there is nothing to fill it from
        snapshot.profiles = Err("cannot be read".to_string());
        assert_eq!(pages(&snapshot, 0).overview.games[0].keep, None);
    }

    /// A daemon that knows the wine template, with those of its profiles that `kept` names
    /// in effect as the template has them and `changed` under its name with another pattern.
    fn wine_list(kept: &[&str], changed: &[&str]) -> ProfileList {
        let names = [
            "wine-steam",
            "wine-system",
            "wine-launchers",
            "wine-launcher-dirs",
            "wine-games",
        ];
        let mut list = ProfileList {
            templates: Some(
                [(
                    "wine".to_string(),
                    names.iter().map(|name| name.to_string()).collect(),
                )]
                .into(),
            ),
            ..ProfileList::default()
        };
        for name in kept.iter().chain(changed) {
            list.profiles.push(protocol::Profile {
                kind: Kind::Regex,
                name: Some(name.to_string()),
                template: kept.contains(name).then(|| "wine".to_string()),
                ..protocol::Profile::default()
            });
        }
        list
    }

    const ALL_WINE: [&str; 5] = [
        "wine-steam",
        "wine-system",
        "wine-launchers",
        "wine-launcher-dirs",
        "wine-games",
    ];

    #[test]
    fn whether_the_wine_list_is_in_use_is_what_the_daemon_marks() {
        assert_eq!(
            template_use(&wine_list(&ALL_WINE, &[]), "wine"),
            Some(TemplateUse::Full)
        );
        assert_eq!(
            template_use(&wine_list(&[], &[]), "wine"),
            Some(TemplateUse::Unused)
        );
        // a profile of one's own under the template's name is not the template
        assert_eq!(
            template_use(&wine_list(&[], &["wine-launchers"]), "wine"),
            Some(TemplateUse::Unused)
        );
        assert_eq!(
            template_use(&wine_list(&ALL_WINE[..3], &["wine-launcher-dirs"]), "wine"),
            Some(TemplateUse::Partly {
                missing: vec!["wine-games".into()],
                changed: vec!["wine-launcher-dirs".into()],
            })
        );
        // an overridden entry does not count, only what is in effect
        let mut shadowed = wine_list(&ALL_WINE, &[]);
        shadowed.profiles[4].shadowed = true;
        assert!(matches!(
            template_use(&shadowed, "wine"),
            Some(TemplateUse::Partly { missing, .. }) if missing == ["wine-games"]
        ));
        // a daemon from before the mark cannot tell, which is not "not in use"
        let older = ProfileList {
            templates: None,
            ..wine_list(&ALL_WINE, &[])
        };
        assert_eq!(template_use(&older, "wine"), Some(TemplateUse::Unknown));
        // a template this daemon does not have: nothing to say
        assert_eq!(template_use(&wine_list(&ALL_WINE, &[]), "other"), None);
    }

    fn process(name: &str, game: serde_json::Value) -> Process {
        serde_json::from_value(serde_json::json!({
            "pid": 1, "uid": 1000, "user": "alice", "name": name, "cmdline": name, "game": game
        }))
        .unwrap()
    }

    #[test]
    fn the_running_programs_the_list_decides_are_named_with_the_profile() {
        let list = wine_list(&ALL_WINE, &[]);
        let regex = |name: &str, ignored: bool| {
            serde_json::json!({"key": "k", "by": "regex", "regex": name, "ignored": ignored,
                               "running": !ignored, "layers": []})
        };
        let processes = [
            process("battle.net.exe", regex("wine-launchers", true)),
            process("agent.exe", regex("wine-launchers", true)),
            process("agent.exe", regex("wine-launchers", true)),
            process("wow.exe", regex("wine-games", false)),
            // a game profile decides over the regex profile
            process(
                "diablo iv.exe",
                serde_json::json!({"key": "diablo iv.exe", "by": "profile",
                                   "regex": "wine-games", "ignored": false, "running": true,
                                   "layers": []}),
            ),
            // a regex profile of one's own
            process("foo.exe", regex("mine", true)),
            process("firefox", serde_json::Value::Null),
        ];
        let found = template_matches(&list, &processes, "wine");
        let short: Vec<(&str, &str, bool, usize)> = found
            .iter()
            .map(|m| (m.program.as_str(), m.profile.as_str(), m.ignored, m.count))
            .collect();
        assert_eq!(
            short,
            [
                ("agent.exe", "wine-launchers", true, 2),
                ("battle.net.exe", "wine-launchers", true, 1),
                ("wow.exe", "wine-games", false, 1),
            ]
        );

        let note = template_note(&list, Some(&processes)).unwrap();
        assert_eq!(note.pill.as_ref().unwrap().text, "Active");
        let rows = note.matches.unwrap();
        assert_eq!(rows[0].title, "agent.exe");
        assert_eq!(rows[0].value, "Not a game");
        assert_eq!(
            rows[0].subtitle,
            "Taken out by \u{201c}wine-launchers\u{201d} \u{00b7} 2 processes"
        );
        assert_eq!(rows[2].value, "Game");
        assert_eq!(
            rows[2].subtitle,
            "Made a game by \u{201c}wine-games\u{201d}"
        );
        assert!(note.link.starts_with(&format!(
            "https://github.com/dMopp/gamecore/blob/v{}/README.md#where-the-lists-come-from",
            env!("CARGO_PKG_VERSION")
        )));
    }

    #[test]
    fn the_note_says_how_far_the_list_is_in_use() {
        let partly = template_note(&wine_list(&ALL_WINE[..4], &[]), None).unwrap();
        assert_eq!(partly.pill.unwrap().text, "Partly active");
        assert!(
            partly.text.ends_with("Not there: wine-games."),
            "{}",
            partly.text
        );
        assert_eq!(partly.matches, None);
        let unused = template_note(&wine_list(&[], &[]), Some(&[])).unwrap();
        assert_eq!(unused.pill.unwrap().text, "Not in use");
        assert!(unused.text.contains("gamecore template wine"));
        assert_eq!(
            unused.matches, None,
            "nothing is decided by a list not in use"
        );
        let older = ProfileList {
            templates: None,
            ..ProfileList::default()
        };
        let unknown = template_note(&older, None).unwrap();
        assert_eq!(unknown.pill.unwrap().text, "Cannot tell");
    }

    #[test]
    fn the_overview_speaks_of_the_list_only_while_it_is_in_use() {
        let mut socket = socket_snapshot(true);
        socket.profiles = Ok(wine_list(&ALL_WINE, &[]));
        socket.processes = Some(vec![process(
            "battle.net.exe",
            serde_json::json!({"key": "battle.net.exe", "by": "regex",
                               "regex": "wine-launchers", "ignored": true, "running": false,
                               "layers": []}),
        )]);
        let pages = pages(&socket, 0);
        let note = pages.overview.template.unwrap();
        assert_eq!(note.matches.unwrap()[0].title, "battle.net.exe");
        assert_eq!(pages.profiles.template.unwrap().state, TemplateUse::Full);

        socket.profiles = Ok(wine_list(&[], &[]));
        let pages = super::pages(&socket, 0);
        assert_eq!(pages.overview.template, None);
        assert_eq!(pages.profiles.template.unwrap().state, TemplateUse::Unused);

        // without the socket the file is compared with the template this program has
        let pages = super::pages(&snapshot(STATUS_IDLE, CONFIG), 0);
        assert_eq!(pages.profiles.template.unwrap().state, TemplateUse::Unused);
        assert_eq!(pages.overview.template, None);
        let wine = include_str!("../../src/templates/wine.toml");
        let pages = super::pages(&snapshot(STATUS_IDLE, wine), 0);
        assert_eq!(pages.profiles.template.unwrap().state, TemplateUse::Full);
    }

    #[test]
    fn a_daemon_that_does_not_mark_templates_is_compared_with_this_programs_own() {
        let wine = Config::parse(include_str!("../../src/templates/wine.toml")).unwrap();
        let unmarked = |config: &Config| ProfileList {
            profiles: crate::protocol::profiles_of(config, protocol::Source::Config),
            ..ProfileList::default()
        };
        // the whole template, as a daemon without the mark lists it
        let list = unmarked(&wine).with_templates();
        assert_eq!(template_use(&list, "wine"), Some(TemplateUse::Full));
        assert_eq!(
            list.templates.as_ref().unwrap()["wine"],
            [
                "wine-steam",
                "wine-system",
                "wine-launchers",
                "wine-launcher-dirs",
                "wine-games"
            ]
        );
        // compared as the daemon compares: another priority is still the template, another
        // pattern or target or ignore is not
        let mut changed = wine.clone();
        changed.regex[4].priority = 7;
        changed.regex[2].pattern = "^agent\\.exe$".into();
        changed.regex[0].target = Target::Name;
        changed.regex[1].ignore = false;
        let list = unmarked(&changed).with_templates();
        assert_eq!(
            template_use(&list, "wine"),
            Some(TemplateUse::Partly {
                missing: vec![],
                changed: vec![
                    "wine-steam".into(),
                    "wine-system".into(),
                    "wine-launchers".into()
                ],
            })
        );
    }

    #[test]
    fn a_daemon_that_marks_templates_is_believed_over_this_programs_comparison() {
        // the daemon's template is of another version: what it marks counts, what this
        // program would mark does not
        let wine = Config::parse(include_str!("../../src/templates/wine.toml")).unwrap();
        let mut list = ProfileList {
            profiles: crate::protocol::profiles_of(&wine, protocol::Source::Config),
            templates: Some(
                [(
                    "wine".to_string(),
                    vec!["wine-launchers".to_string(), "wine-new".to_string()],
                )]
                .into(),
            ),
            ..ProfileList::default()
        };
        list.profiles.push(protocol::Profile {
            kind: Kind::Regex,
            name: Some("wine-new".into()),
            pattern: Some("^something-this-program-does-not-know$".into()),
            template: Some("wine".into()),
            ..protocol::Profile::default()
        });
        let list = list.with_templates();
        assert_eq!(
            template_use(&list, "wine"),
            Some(TemplateUse::Partly {
                missing: vec![],
                changed: vec!["wine-launchers".into()],
            })
        );
    }

    /// The regex profiles of the template as the daemon has them built in.
    fn wine_pattern(name: &str) -> String {
        let config = Config::parse(include_str!("../../src/templates/wine.toml")).unwrap();
        config
            .regex
            .into_iter()
            .find(|rule| rule.name == name)
            .map(|rule| rule.pattern)
            .unwrap()
    }

    #[test]
    fn a_verbose_pattern_loses_its_comments_and_layout_but_nothing_it_matches() {
        let pattern = "(?x) ^(\n  # Battle.net\n    agent | battle\\.net | battle\\.net\\ helper\n  | rsi\\ launcher   # a comment after a name\n  | [ #]x\n)\\.exe$";
        assert_eq!(
            compact_pattern(pattern),
            "^(agent|battle\\.net|battle\\.net\\ helper|rsi\\ launcher|[ #]x)\\.exe$"
        );
        // other flags stay, a scoped group too
        assert_eq!(compact_pattern("(?xi) a b"), "(?i)ab");
        assert_eq!(compact_pattern("(?x:a b) c"), "(?x:ab)c");
        // a pattern in normal mode keeps its spaces and its # - they are part of it
        assert_eq!(compact_pattern("^rsi launcher #1$"), "^rsi launcher #1$");
        assert_eq!(compact_pattern("a\n  b"), "a b");
    }

    #[test]
    fn the_entries_of_a_list_are_its_names_written_out() {
        let summary = pattern_summary(
            "(?x) ^( agent | battle\\.net\\ helper | .*setup(_x64|_x86)? | unins\\d* )\\.exe$",
        );
        assert_eq!(
            summary.entries,
            [
                "agent",
                "battle.net helper",
                ".*setup(_x64|_x86)?",
                "unins\\d*"
            ]
        );
        assert_eq!(summary.names, 2);
        // a list at the outermost level, and in a non-capturing or named group
        assert_eq!(pattern_summary("^a$|^b$").entries, ["^a$", "^b$"]);
        assert_eq!(pattern_summary("^(?:a|b)$").entries, ["a", "b"]);
        assert_eq!(pattern_summary("^(?P<n>a|b)$").entries, ["a", "b"]);
        // a | inside a class or escaped is no alternative
        assert!(pattern_summary("^[a|b]\\|c$").entries.is_empty());
        // no list at all
        assert!(pattern_summary("\\.exe$").entries.is_empty());
    }

    #[test]
    fn a_long_pattern_is_said_in_one_short_line() {
        let short = "^(battle\\.net|agent)\\.exe$";
        assert_eq!(pattern_preview(short, PreviewStyle::Names), short);
        assert_eq!(pattern_preview(short, PreviewStyle::Count), short);

        let system = wine_pattern("wine-system");
        assert!(
            system.lines().count() > 20,
            "the template's list spans many lines"
        );
        let names = pattern_preview(&system, PreviewStyle::Names);
        assert!(
            names.starts_with("arp, aspnet_regiis, attrib, \u{2026} (+"),
            "{names}"
        );
        assert!(!names.contains('\n') && !names.contains('#'), "{names}");
        let count = pattern_preview(&system, PreviewStyle::Count);
        assert!(count.ends_with(" patterns"), "{count}");
        let summary = pattern_summary(&system);
        assert_eq!(
            count,
            format!(
                "{} names, {} patterns",
                summary.names,
                summary.entries.len() - summary.names
            )
        );

        let launchers = pattern_summary(&wine_pattern("wine-launchers"));
        assert!(launchers.entries.contains(&"battle.net helper".to_string()));
        assert!(launchers.entries.contains(&"amazon games ui".to_string()));
        assert_eq!(
            pattern_preview(&wine_pattern("wine-launchers"), PreviewStyle::Names)
                .split(", ")
                .next(),
            Some("amazon games")
        );
        // the folder rule has no list of names: it is shown as it is, on one line
        let dirs = pattern_preview(&wine_pattern("wine-launcher-dirs"), PreviewStyle::Names);
        assert_eq!(
            dirs,
            "[\\\\/](rockstar\\ games[\\\\/]launcher[\\\\/]launcher)\\.exe([\"\\ ]|$)"
        );
    }

    #[test]
    fn a_profile_line_shows_the_preview_and_its_card_the_whole_pattern() {
        let system = wine_pattern("wine-system");
        let mut list: ProfileList =
            serde_json::from_str(include_str!("../tests/fixtures/profiles-list.json")).unwrap();
        let launchers = list
            .profiles
            .iter_mut()
            .find(|profile| profile.name.as_deref() == Some("launchers"))
            .unwrap();
        launchers.pattern = Some(system.clone());
        let snapshot = Snapshot {
            profiles: Ok(list),
            ..socket_snapshot(true)
        };
        let card = pages(&snapshot, 0)
            .profiles
            .regex
            .into_iter()
            .find(|card| card.title == "launchers")
            .unwrap();
        assert_eq!(
            card.subtitle.split(" \u{00b7} ").next(),
            Some(pattern_preview(&system, PREVIEW_STYLE).as_str())
        );
        assert!(card.subtitle.contains(" names, "), "{}", card.subtitle);
        assert!(card.subtitle.ends_with(
            " \u{00b7} program name \u{00b7} priority 100 \u{00b7} ignores what it matches"
        ));
        let pattern = row(&card.rows, "Pattern");
        assert_eq!(pattern.value, "");
        assert_eq!(pattern.block.as_deref(), Some(system.as_str()));
    }

    /// The anchors GitHub gives the headings of a Markdown file: lower case, spaces as
    /// hyphens, punctuation other than hyphens and underscores left out.
    fn anchors(markdown: &str) -> Vec<String> {
        markdown
            .lines()
            .filter_map(|line| line.trim_start().strip_prefix('#'))
            .map(|heading| heading.trim_start_matches('#').trim())
            .map(|heading| {
                heading
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                    .map(|c| if c == ' ' { '-' } else { c })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_section_the_window_links_to_is_on_the_troubleshooting_page() {
        let page = include_str!("../../docs/troubleshooting.md");
        let headings = anchors(page);
        for section in help::ALL {
            assert!(
                headings.iter().any(|heading| heading == section),
                "docs/troubleshooting.md has no heading for #{section}"
            );
            // and its table of contents links to it
            assert!(page.contains(&format!("(#{section})")), "#{section}");
        }
        assert_eq!(
            troubleshooting(help::NO_WRITE),
            format!(
                "https://github.com/dMopp/gamecore/blob/v{}/docs/troubleshooting.md#profiles-cannot-be-changed",
                env!("CARGO_PKG_VERSION")
            )
        );
        // the anchor rule itself, on headings with punctuation
        assert_eq!(
            anchors("## GameCore runs, but its socket does not answer\n### A: b_c (d)"),
            ["gamecore-runs-but-its-socket-does-not-answer", "a-b_c-d"]
        );
    }

    #[test]
    fn every_trouble_the_window_shows_links_to_its_section() {
        // profiles that cannot be changed, for each reason
        let denied = pages(&socket_snapshot(false), 0).profiles.notes;
        assert_eq!(denied[0].help, help::NO_WRITE);
        assert_eq!(denied[0].commands[0].line, "id -nG");
        let no_socket = pages(&snapshot(STATUS_IDLE, CONFIG), 0).profiles.notes;
        assert_eq!(no_socket[0].help, help::NO_SOCKET);
        let stopped = Snapshot {
            daemon: Daemon::NotRunning,
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        assert_eq!(pages(&stopped, 0).profiles.notes[0].help, help::NOT_RUNNING);
        // a configuration that cannot be read
        let broken = file_snapshot(STATUS_IDLE, ConfigFile::Broken("line 2".into()));
        let notes = pages(&broken, 0).profiles.notes;
        assert_eq!(notes[0].help, help::CONFIG);
        assert_eq!(
            notes[0].commands[0].line,
            "gamecore check /etc/gamecore/config.toml"
        );
        // the daemon's own profile file
        let mut list = match socket_snapshot(true).profiles {
            Ok(list) => list,
            Err(_) => unreachable!(),
        };
        list.sources.state.error = Some("the file is broken".into());
        let state = Snapshot {
            profiles: Ok(list),
            ..socket_snapshot(true)
        };
        let notes = pages(&state, 0).profiles.notes;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].help, help::STATE_FILE);
        // settings without effect, and the hardware page
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 0);
        let split_lock = row(&pages.overview.settings, "Split-lock mitigation");
        assert_eq!(split_lock.help, Some(help::SETTING));
        let x3d = row(&pages.overview.settings, "X3D mode");
        assert_eq!(x3d.help, None, "a setting that works needs no help");
        let missing = Snapshot {
            hardware: Err("no answer".into()),
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        assert!(super::pages(&missing, 0).hardware.error.is_some());
    }
}

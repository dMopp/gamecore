//! From what the daemon reports to what the window says: plain text and structure, no widgets.
//!
//! Everything a page shows is decided here, so that it can be tested without a window.

use std::collections::BTreeMap;

use crate::backend::{ConfigFile, Daemon, Snapshot};
use crate::config::{
    self, is_appid, Config, CpuWeight, Layer, Nice, PowerProfile, ScxMode, Target, SCX_KEEP,
    SCX_NONE, THREADS_KEEP,
};
use crate::edit::FromGame;
use crate::model::{
    Advice, Game, GameMode, GameSetting, Hardware, Origin, Outcome, SettingStatus, State, Status,
    Support, Tip, X3d,
};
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
    /// A page to read more on (the kernel documentation of a free setting).
    pub link: Option<String>,
    /// More than the row says: the reason behind a remark, in full.
    pub tooltip: Option<String>,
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
    /// The last measurements, newest first, as (title, what came out): at most three.
    pub measurements: Vec<(String, String)>,
    pub gamemode: Option<Notice>,
    pub games: Vec<Card>,
    pub settings: Vec<Row>,
    /// What the wine template's list does to the programs running now; only while it is
    /// in use.
    pub template: Option<TemplateNote>,
    /// The apps running now that are no games because Steam calls them an application or a
    /// tool; only while there are such.
    pub steam: Option<SteamNote>,
    /// How many hints the Advice page has; None while the advice could not be read. Only
    /// the number: the tips themselves are on their page.
    pub advice: Option<usize>,
    /// The settings right now as the lines of a table: one line each, the rest in its details.
    pub table: Vec<SettingLine>,
    /// How many logical CPUs the machine has, and its groups of them, as on the Hardware page.
    pub cpus: usize,
    pub cores: Vec<CoreGroup>,
    pub favoured: Option<Favoured>,
    /// Every game known, as (key, name): the stage shows some of them while none runs.
    pub library: Vec<(String, String)>,
}

/// One setting as a line of the table "Settings right now".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingLine {
    /// The group it belongs to, for the tiles of the overview.
    pub group: Option<Group>,
    pub title: String,
    /// What it is now.
    pub now: String,
    /// Its normal value: what it returns to once no game wants it, or what it is where no
    /// game wants it.
    pub normal: String,
    /// Where the value it has comes from: the profile that set it (with the game, when more
    /// than one runs), "Something else", or "System" for the system's own value.
    pub by: String,
    /// Set by a profile of a running game: the value is GameCore's.
    pub by_gamecore: bool,
    /// GameCore holds a value other than the normal one: it changed something.
    pub changed: bool,
    /// No game runs, and the general profile has a value for the next one.
    pub upcoming: bool,
    /// The value the next game gets from the general profile, where it differs from now.
    pub next: Option<String>,
    /// The setting does nothing here: its line is shown dimmed.
    pub dimmed: bool,
    /// How each running game came to its value, one line each:
    /// "Oaken Tower → inherits from General profile: Cache".
    pub chain: Vec<String>,
    /// Only where it says something the columns do not: no effect, not available, changed.
    pub pill: Option<Pill>,
    /// Everything else about it, for the details beside the table.
    pub details: Vec<String>,
    pub help: Option<&'static str>,
    pub link: Option<String>,
}

impl SettingLine {
    /// `planned`: what the general profile gives every game for the setting, as people read
    /// it; None where it sets nothing.
    fn from_row(
        name: &str,
        setting: &SettingStatus,
        row: &Row,
        games: &[Game],
        planned: Option<&str>,
    ) -> SettingLine {
        let unit = config::is_unit(name);
        // a unit GameCore wants frozen that does not run has nothing to pause
        let unit_rests = unit
            && setting.current.as_deref() == Some("stopped")
            && setting.set.as_deref() == Some("frozen");
        let held = match (&setting.set, &setting.current) {
            (Some(set), Some(current)) => holds(name, set, current),
            _ => false,
        };
        // GameCore stopped it only if it ran before
        let stopped_here = held && !unit_rests && setting.restore.as_deref() != Some("stopped");
        // now is the state as it is; what the profiles will do is the note's
        let now = match setting.current.as_deref() {
            Some(state) if unit => match &setting.set {
                Some(set) if held && !unit_rests && (stopped_here || set == "frozen") => {
                    format!("{} by GameCore", unit_state_text(set, true))
                }
                _ => unit_untouched_text(state),
            },
            _ => row.value.clone(),
        };
        // a unit's pause set up for the next game, or one that had nothing to pause
        let unit_note = if !unit {
            None
        } else if unit_rests {
            pill("Nothing to pause", Tone::Neutral)
        } else if games.is_empty() && setting.set.is_none() {
            planned.and_then(|planned| pill(&format!("{planned} during games"), Tone::Neutral))
        } else {
            None
        };
        let normal = match (&setting.set, &setting.restore, &setting.current) {
            // the state without GameCore, in the words now uses for it
            (Some(_), Some(restore), _) if unit => unit_untouched_text(restore),
            (Some(_), Some(restore), _) => state_text(name, restore),
            (Some(_), None, _) => "?".to_string(),
            // nothing done to it: normal is what it is now
            (None, _, Some(current)) if unit => unit_untouched_text(current),
            (None, _, _) => now.clone(),
        };
        // the profiles of the running games that ask for the setting
        let wanted: Vec<(&Game, &Origin)> = games
            .iter()
            .filter_map(|game| {
                field_origin(&game.why.fields, name)
                    .filter(|origin| **origin != Origin::Builtin)
                    .map(|origin| (game, origin))
            })
            .collect();
        // what GameCore changed, by the states themselves: a text that says more about the
        // same state ("Not running (nothing to pause)") is no change
        let changed = held
            && !unit_rests
            && setting
                .restore
                .as_ref()
                .is_some_and(|restore| Some(restore) != setting.current.as_ref());
        let by = if setting.set.is_some() && !held {
            "Something else".to_string()
        } else if setting.set.is_some() {
            match wanted.as_slice() {
                // a daemon that does not say where a value comes from
                [] => "GameCore".to_string(),
                [(_, origin)] if games.len() == 1 => origin_name(origin, games),
                several => several
                    .iter()
                    .map(|(game, origin)| {
                        format!("{} ({})", origin_name(origin, games), game_name(game))
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            }
        } else if setting.current.is_none() {
            "\u{2014}".to_string()
        } else if games.is_empty() && planned.is_some() {
            // nothing runs: the value is the system's, but the next game gets the profile's
            "General profile (when a game runs)".to_string()
        } else {
            "System".to_string()
        };
        let wish = setting
            .set
            .as_deref()
            .map(|value| {
                if unit {
                    unit_state_text(value, true)
                } else {
                    state_text(name, value)
                }
            })
            .unwrap_or_else(|| now.clone());
        let chain: Vec<String> = if games.is_empty() {
            let mut chain = vec!["No game runs: this is the system's normal value".to_string()];
            if let Some(planned) = planned {
                chain.push(format!(
                    "A game that starts gets {planned} from the general profile, unless a \
                     profile of its own says otherwise"
                ));
            }
            chain
        } else {
            games
                .iter()
                .map(|game| {
                    let title = game_name(game);
                    // set in a profile but not applied: the chain says so, and who decides
                    if let Some(skipped) = game.settings.get(name).and_then(|s| s.skipped.as_ref())
                    {
                        let from = match field_origin(&game.why.fields, name) {
                            Some(Origin::Game { key }) if *key == game.key => {
                                "its own profile".to_string()
                            }
                            None | Some(Origin::Builtin) => "its profile".to_string(),
                            Some(origin) => {
                                format!("inherits from {}", origin_name(origin, games))
                            }
                        };
                        let why = held_label(name, &skipped.reason).map_or(
                            "not applied".to_string(),
                            |label| {
                                let mut label = label;
                                label[..1].make_ascii_lowercase();
                                format!("not applied ({label})")
                            },
                        );
                        return format!(
                            "{title} \u{2192} {from}: {} \u{2013} {why}",
                            skipped.value
                        );
                    }
                    match field_origin(&game.why.fields, name) {
                        None | Some(Origin::Builtin) => {
                            format!("{title} \u{2192} no profile sets it: left as it is")
                        }
                        Some(Origin::Game { key }) if *key == game.key => {
                            format!("{title} \u{2192} its own profile: {wish}")
                        }
                        Some(origin) => format!(
                            "{title} \u{2192} inherits from {}: {wish}",
                            origin_name(origin, games)
                        ),
                    }
                })
                .collect()
        };
        // what the columns say already is no pill
        let pill = unit_note.or_else(|| {
            row.pill.clone().filter(|pill| {
                !matches!(
                    pill.text.as_str(),
                    "Set by GameCore" | "Held by GameCore" | "sysfs" | "sysctl" | "units"
                )
            })
        });
        let dimmed = pill
            .as_ref()
            .is_some_and(|pill| matches!(pill.text.as_str(), "No effect here" | "Not available"));
        let mut details: Vec<String> = row.subtitle.lines().map(str::to_string).collect();
        details.extend(row.tooltip.clone());
        // a profile asked for the value the setting had anyway
        let idle = held && !changed && by != "GameCore";
        // what the profile does only once a game runs
        let upcoming = !held && by.ends_with("(when a game runs)");
        let by = if idle {
            format!("{by} (nothing to do)")
        } else {
            by
        };
        let next = planned
            .filter(|planned| upcoming && !dimmed && *planned != now && *planned != "Leave alone")
            .filter(|_| !unit || setting.current.as_deref() != Some("stopped"))
            .map(str::to_string);
        SettingLine {
            group: Some(setting_group(name)),
            title: row.title.clone(),
            next,
            now,
            normal,
            by,
            by_gamecore: held,
            changed,
            upcoming,
            dimmed,
            chain,
            pill,
            details,
            help: row.help,
            link: row.link.clone(),
        }
    }
}

/// One running game's own setting as a line of the table "Settings right now": what its
/// threads or its unit got, or that its profile sets it but it is not applied, and why.
fn game_line(game: &Game, name: &str, setting: &GameSetting) -> SettingLine {
    let row = thread_row(name, setting);
    let normal = if setting.restore.is_empty() {
        "\u{2014}".to_string()
    } else {
        setting.restore.join(", ")
    };
    SettingLine {
        group: Some(setting_group(name)),
        title: setting_title(name),
        now: row.value.clone(),
        normal,
        by: game.name.clone(),
        by_gamecore: setting.set.is_some(),
        changed: setting.set.is_some(),
        upcoming: false,
        next: None,
        dimmed: row.dimmed,
        chain: Vec::new(),
        pill: row.pill.clone(),
        details: vec![tidy(&row.subtitle)],
        help: row.help,
        link: None,
    }
}

/// Whether a setting has the value GameCore set. A unit to be frozen that does not run has
/// nothing to pause, as the daemon sees it too: it holds.
fn holds(name: &str, set: &str, current: &str) -> bool {
    set == current || (config::is_unit(name) && set == "frozen" && current == "stopped")
}

/// The state of a unit GameCore watches and has not touched, as the user put it: active, and
/// whether it runs. Now and normal say it in the same words, so that without a game they are
/// the same.
fn unit_untouched_text(state: &str) -> String {
    match state {
        "stopped" => "Active (not running)".to_string(),
        "running" => "Active (running)".to_string(),
        other => unit_state_text(other, false),
    }
}

/// The state of a unit for people: one GameCore stopped is "Stopped", one that just does not
/// run is "Not running".
fn unit_state_text(state: &str, by_gamecore: bool) -> String {
    match (state, by_gamecore) {
        ("stopped", true) => "Stopped".to_string(),
        ("stopped", false) => "Not running".to_string(),
        (other, _) => capitalized(other),
    }
}

/// The layer that decided a setting the daemon reports, for one game.
fn field_origin<'a>(fields: &'a crate::model::FieldOrigins, name: &str) -> Option<&'a Origin> {
    match name {
        "x3d_mode" => Some(&fields.x3d_mode),
        "split_lock_mitigate" => Some(&fields.disable_split_lock),
        "power_profile" => Some(&fields.power_profile),
        "sched_ext" => Some(&fields.scx_scheduler),
        "nice" => Some(&fields.nice),
        "io_priority" => Some(&fields.io_priority),
        "cpu_weight" => Some(&fields.cpu_weight),
        "pin_cores" => Some(&fields.pin_cores),
        "idle_inhibitor" => Some(&fields.inhibit_idle),
        other => fields.free.get(other),
    }
}

/// A profile by the name people know it by; a game's own by the game's name.
fn origin_name(origin: &Origin, games: &[Game]) -> String {
    match origin {
        Origin::Builtin => "Built-in default".to_string(),
        Origin::General => "General profile".to_string(),
        Origin::Regex { name } => format!("Regex \u{201c}{name}\u{201d}"),
        Origin::Game { key } => games
            .iter()
            .find(|game| game.key == *key)
            .map(game_name)
            .unwrap_or_else(|| key.clone()),
    }
}

/// A running game by the name people know it by.
fn game_name(game: &Game) -> String {
    game_title(game).unwrap_or_else(|| game.name.clone())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HardwarePage {
    /// What went wrong; the troubleshooting page has a section about it (`help::HARDWARE`).
    pub error: Option<String>,
    pub processor: Vec<Row>,
    pub settings: Vec<Row>,
    /// How many logical CPUs the machine has.
    pub cpus: usize,
    /// The CPUs by what sets them apart: the L3 cache they share, or the kind of core of a
    /// hybrid processor. Empty where there is nothing to tell apart.
    pub cores: Vec<CoreGroup>,
    /// The CPUs games are steered to right now.
    pub favoured: Option<Favoured>,
}

/// The CPUs games are steered to right now, and by what.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Favoured {
    pub cpus: Vec<u32>,
    /// One word for a group of them: "preferred", "pinned".
    pub word: &'static str,
    /// The end of "In the accent colour: the CPUs …".
    pub why: String,
}

/// Which CPUs games are steered to: those a running game is pinned to or else, on a processor
/// with a larger cache on part of its cores, those the X3D mode prefers. None where nothing
/// is known to steer them.
fn favoured(status: &Status, support: &Machine, cpus: usize) -> Option<Favoured> {
    let mut pinned: Vec<u32> = Vec::new();
    let mut names = Vec::new();
    for game in &status.games {
        if let Some(set) = game.settings.get("pin_cores").and_then(|s| s.set.as_ref()) {
            pinned.extend(cpu_list(set));
            names.push(game_name(game));
        }
    }
    if !pinned.is_empty() {
        pinned.sort_unstable();
        pinned.dedup();
        return Some(Favoured {
            cpus: pinned,
            word: "pinned",
            why: format!("{} is pinned to", names.join(", ")),
        });
    }
    let cache = cpu_list(support.cores.as_ref()?.get("cache")?);
    let mode = status.settings.get("x3d_mode")?.current.as_deref()?;
    let (cpus, why) = match mode {
        "cache" => (cache, "the X3D mode prefers, those with the large cache"),
        "frequency" => (
            (0..cpus as u32)
                .filter(|cpu| !cache.contains(cpu))
                .collect(),
            "the X3D mode prefers, those with the higher clock",
        ),
        _ => return None,
    };
    (!cpus.is_empty()).then(|| Favoured {
        cpus,
        word: "preferred",
        why: why.to_string(),
    })
}

/// A processor's name without what every name has: "AMD Ryzen 9 9950X3D".
pub fn short_cpu_name(name: &str) -> String {
    let name = name.replace("(R)", "").replace("(TM)", "");
    let name = name.split(" @ ").next().unwrap_or_default();
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|word| {
            !matches!(*word, "Processor" | "CPU")
                && !word.ends_with("-Core")
                && !word.ends_with("-Cores")
        })
        .collect();
    // "13th Gen Intel Core i7-13700K": the number says it already
    let words = match words.as_slice() {
        [_, "Gen", rest @ ..] => rest,
        all => all,
    };
    words.join(" ")
}

/// CPUs that belong together: those of one L3 cache, or of one kind of core.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoreGroup {
    /// "L3 cache 1", "Performance cores".
    pub title: String,
    /// "96 MiB"; empty where there is nothing more to say.
    pub detail: String,
    pub cpus: Vec<u32>,
}

/// The CPUs of a list as the kernel writes it (`0-7,16-23`); what is no CPU is left out.
pub fn cpu_list(text: &str) -> Vec<u32> {
    let mut cpus = Vec::new();
    for part in text.split(',').map(str::trim) {
        match part.split_once('-') {
            Some((from, to)) => {
                if let (Ok(from), Ok(to)) = (from.trim().parse::<u32>(), to.trim().parse::<u32>()) {
                    // a list of a machine, not of a billion CPUs
                    cpus.extend(from..=to.min(from.saturating_add(4096)));
                }
            }
            None => cpus.extend(part.parse::<u32>().ok()),
        }
    }
    cpus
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
    /// Every profile in effect as a line of a table: general first, the regex profiles in the
    /// order they are tried, then the games.
    pub table: Vec<ProfileLine>,
    /// Games GameCore recognised once by a real start that have no profile of their own,
    /// the last played first.
    pub detected: Vec<DetectedLine>,
    /// Games whose game profile in effect ignores them, by name. They are not among the cards
    /// of the games: GameCore leaves them alone.
    pub ignored: Vec<IgnoredLine>,
}

/// A game GameCore leaves alone because its game profile says `ignore = true`.
#[derive(Debug, Clone, PartialEq)]
pub struct IgnoredLine {
    pub profile: ProfileRef,
    pub name: String,
    /// What it is and whose profile ignores it: "Steam AppId 431960 \u{00b7} Custom".
    pub subtitle: String,
    /// What "Stop ignoring" does with the profile, for its tooltip.
    pub stop: String,
}

/// A game seen once that has no profile of its own yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectedLine {
    pub key: String,
    pub name: String,
    /// How it was recognised: "By Steam", "By the regex profile “wine-games”".
    pub how: String,
    /// When it was played last: "2 h ago", "3 days ago".
    pub last: String,
    /// The same, short, for a small card: "2 h", "3 d", "now".
    pub last_short: String,
    /// "14 starts".
    pub starts: String,
    /// When it was played last (Unix time), to sort by.
    pub last_seen: u64,
}

/// `text` with each number kept to the word after it, and a "·" to the word before it: a
/// line that wraps breaks between "14 h ago" and "5 starts", never inside them.
pub fn keep_numbers(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut before = ' ';
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let glued = c == ' ' && (before.is_ascii_digit() || chars.peek() == Some(&'\u{00b7}'));
        kept.push(if glued { '\u{00a0}' } else { c });
        before = c;
    }
    kept
}

/// How long ago, roughly, in a few words.
pub fn ago_text(seconds: u64) -> String {
    let hours = seconds / 3600;
    match (hours, hours / 24) {
        (0, _) => "in the last hour".to_string(),
        (hours, 0) => format!("{hours} h ago"),
        (_, 1) => "yesterday".to_string(),
        (_, days) => format!("{days} days ago"),
    }
}

/// How long ago, as short as a small card needs it: "now" within the hour, "14 h", "31 d".
pub fn ago_short(seconds: u64) -> String {
    let hours = seconds / 3600;
    match (hours, hours / 24) {
        (0, _) => "now".to_string(),
        (hours, 0) => format!("{hours} h"),
        (_, days) => format!("{days} d"),
    }
}

/// The games seen once that have no profile of their own, the last played first.
fn detected(seen: &[protocol::SeenGame], list: &ProfileList, now: u64) -> Vec<DetectedLine> {
    let mut games: Vec<&protocol::SeenGame> = seen
        .iter()
        .filter(|game| !game.has_profile)
        .filter(|game| {
            list.in_effect(&Origin::Game {
                key: game.key.clone(),
            })
            .is_none()
        })
        .collect();
    games.sort_by_key(|game| std::cmp::Reverse(game.last_seen));
    games
        .into_iter()
        .map(|game| DetectedLine {
            key: game.key.clone(),
            name: if game.name.is_empty() {
                game.key.clone()
            } else {
                game.name.clone()
            },
            how: match (game.by.as_str(), &game.regex) {
                ("steam", _) => "By Steam".to_string(),
                ("regex", Some(name)) => format!("By the regex profile \u{201c}{name}\u{201d}"),
                ("regex", None) => "By a regex profile".to_string(),
                ("profile", _) => "By a game profile, gone since".to_string(),
                _ => "By its program".to_string(),
            },
            last: if game.running {
                "Running now".to_string()
            } else {
                ago_text(now.saturating_sub(game.last_seen))
            },
            last_short: if game.running {
                "now".to_string()
            } else {
                ago_short(now.saturating_sub(game.last_seen))
            },
            last_seen: game.last_seen,
            starts: match game.starts {
                1 => "1 start".to_string(),
                starts => format!("{starts} starts"),
            },
        })
        .collect()
}

/// One profile as a line of the table of profiles.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileLine {
    pub profile: ProfileRef,
    pub name: String,
    pub kind: String,
    /// The key of a game, the pattern of a regex profile in one short line.
    pub matches: String,
    /// `matches` sums a long pattern up ("126 names, 13 patterns") instead of showing it.
    pub summed_up: bool,
    /// The key or the pattern as it is written, whole.
    pub written: String,
    pub source: String,
    /// What it makes of the programs it matches: "Game", "Not a game", for the general
    /// profile "Every game".
    pub makes: String,
    /// How many values the profile sets itself: "3", or "none" when it inherits everything.
    pub own: String,
    /// When its game was started last, as GameCore saw it (Unix time); 0: never seen.
    pub last_played: u64,
    /// The profile says `ignore = true`: what it matches is no game.
    pub ignored: bool,
}

fn profile_table(list: &ProfileList) -> Vec<ProfileLine> {
    let line = |profile: &protocol::Profile| {
        let reference = profile_ref(profile, list);
        let pattern = profile.pattern.clone().unwrap_or_default();
        let (name, kind, matches) = match profile.kind {
            Kind::General => (
                "General profile".to_string(),
                "General",
                "every game".to_string(),
            ),
            Kind::Regex => (
                profile.name.clone().unwrap_or_default(),
                "Regex",
                pattern_preview(&profile.pattern.clone().unwrap_or_default(), PREVIEW_STYLE),
            ),
            Kind::Game => {
                let key = profile.key.clone().unwrap_or_default();
                (
                    profile.name.clone().unwrap_or_else(|| key.clone()),
                    "Game",
                    key,
                )
            }
        };
        let summed_up = profile.kind == Kind::Regex
            && !pattern.starts_with(matches.trim_end_matches('\u{2026}'));
        let makes = match profile.kind {
            Kind::General => "Every game",
            _ if profile.ignored() => "Not a game",
            _ => "Game",
        };
        // a profile that takes its programs out sets nothing that is used
        let own = match set_here(&profile.layer()).len() {
            _ if profile.ignored() => "\u{2014}".to_string(),
            0 => "none".to_string(),
            count => count.to_string(),
        };
        ProfileLine {
            source: source_pill(reference.source, reference.overrides)
                .map(|pill| pill.text)
                .unwrap_or_default(),
            profile: reference,
            name,
            kind: kind.to_string(),
            written: match profile.kind {
                Kind::Regex => pattern.clone(),
                _ => matches.clone(),
            },
            matches,
            summed_up,
            makes: makes.to_string(),
            own,
            last_played: 0,
            ignored: profile.ignored(),
        }
    };
    let mut lines: Vec<ProfileLine> = list
        .in_effect(&Origin::General)
        .map(line)
        .into_iter()
        .collect();
    lines.extend(
        list.regex_order
            .iter()
            .filter_map(|name| list.in_effect(&Origin::Regex { name: name.clone() }))
            .map(line),
    );
    let mut games: Vec<&protocol::Profile> = list
        .profiles
        .iter()
        .filter(|profile| profile.kind == Kind::Game && !profile.shadowed)
        .collect();
    games.sort_by_key(|profile| profile.key.clone());
    lines.extend(games.into_iter().map(line));
    lines
}

/// Everything the window shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pages {
    /// One line across all pages while the daemon cannot be shown.
    pub banner: Option<String>,
    pub overview: Overview,
    pub hardware: HardwarePage,
    pub advice: AdvicePage,
    pub profiles: Profiles,
    /// The Benchmark page; shown only with the build feature `measure`.
    pub bench: crate::bench::BenchPage,
}

/// The settings a profile can set, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    X3dMode,
    DisableSplitLock,
    PowerProfile,
    ScxScheduler,
    ScxMode,
    InhibitIdle,
    Nice,
    CpuWeight,
    IoPriority,
    PinCores,
    Start,
    Stop,
}

/// In the order every page and the editor show them, group by group.
pub const FIELDS: [Field; 12] = [
    Field::X3dMode,
    Field::DisableSplitLock,
    Field::PowerProfile,
    Field::ScxScheduler,
    Field::ScxMode,
    Field::Nice,
    Field::IoPriority,
    Field::CpuWeight,
    Field::PinCores,
    Field::InhibitIdle,
    Field::Start,
    Field::Stop,
];

/// The groups the settings of a profile are shown in, in this order. The free settings come
/// last, in a group of their own; the units to pause belong to "Quiet while playing".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Processor,
    Power,
    Scheduler,
    Priorities,
    Quiet,
    Commands,
    Free,
}

impl Group {
    pub const ALL: [Group; 7] = [
        Group::Processor,
        Group::Power,
        Group::Scheduler,
        Group::Priorities,
        Group::Quiet,
        Group::Commands,
        Group::Free,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Group::Processor => "Processor",
            Group::Power => "Power",
            Group::Scheduler => "Scheduler",
            Group::Priorities => "Priorities and cores",
            Group::Quiet => "Quiet while playing",
            Group::Commands => "Commands",
            Group::Free => "Free settings",
        }
    }
}

impl Field {
    /// The key in a profile.
    pub fn key(self) -> &'static str {
        match self {
            Field::X3dMode => "x3d_mode",
            Field::DisableSplitLock => "disable_split_lock",
            Field::PowerProfile => "power_profile",
            Field::ScxScheduler => "scx_scheduler",
            Field::ScxMode => "scx_mode",
            Field::InhibitIdle => "inhibit_idle",
            Field::Nice => "nice",
            Field::CpuWeight => "cpu_weight",
            Field::IoPriority => "io_priority",
            Field::PinCores => "pin_cores",
            Field::Start => "start",
            Field::Stop => "stop",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Field::X3dMode => "X3D mode",
            Field::DisableSplitLock => "Split-lock mitigation",
            Field::PowerProfile => "Power profile",
            Field::ScxScheduler => "sched_ext scheduler",
            Field::ScxMode => "Scheduler mode",
            Field::InhibitIdle => "Screen blanking",
            Field::Nice => "CPU priority (nice)",
            Field::CpuWeight => "CPU weight of its unit",
            Field::IoPriority => "I/O priority",
            Field::PinCores => "Pin to cores",
            Field::Start => "Start command",
            Field::Stop => "Stop command",
        }
    }

    fn is_command(self) -> bool {
        matches!(self, Field::Start | Field::Stop)
    }

    pub fn group(self) -> Group {
        match self {
            Field::X3dMode | Field::DisableSplitLock => Group::Processor,
            Field::PowerProfile => Group::Power,
            Field::ScxScheduler | Field::ScxMode => Group::Scheduler,
            Field::Nice | Field::IoPriority | Field::CpuWeight | Field::PinCores => {
                Group::Priorities
            }
            Field::InhibitIdle => Group::Quiet,
            Field::Start | Field::Stop => Group::Commands,
        }
    }

    /// What the setting does, in a few words for the row that edits it.
    pub fn summary(self) -> &'static str {
        match self {
            Field::X3dMode => "Which cores the system prefers",
            Field::DisableSplitLock => "The kernel\u{2019}s brake on split locks",
            Field::PowerProfile => "The profile of power-profiles-daemon",
            Field::ScxScheduler => "A scheduler that scx_loader starts",
            Field::ScxMode => "The mode scx_loader starts it in",
            Field::Nice => "Of the game\u{2019}s threads; lower is higher",
            Field::IoPriority => "Of the game\u{2019}s disk access",
            Field::CpuWeight => "Of the systemd unit the game runs in",
            Field::PinCores => "The cores the game\u{2019}s threads may use",
            Field::InhibitIdle => "No blanking or locking while playing",
            Field::Start => "Shell command as the playing user",
            Field::Stop => "Shell command as the playing user",
        }
    }

    /// What there is more to say about the setting, for the tooltip of its row.
    pub fn details(self) -> Option<&'static str> {
        Some(match self {
            Field::X3dMode => {
                "Cache: the cores with the large L3 cache; frequency: the fast ones. Only on \
                 X3D processors with two CCDs"
            }
            Field::DisableSplitLock => {
                "Off: the kernel no longer slows down a program that takes split locks, as some \
                 games do"
            }
            Field::Nice => {
                "The nice value of every thread of the game and of what it starts, from -20 \
                 (highest) to 19; each thread gets its own value back afterwards"
            }
            Field::IoPriority => {
                "Level 0 is the highest; realtime can hold up every other program\u{2019}s disk \
                 access. Only bfq and mq-deadline honour it"
            }
            Field::CpuWeight => {
                "CPUWeight= of the unit the game runs in \u{2013} for a Steam game Steam\u{2019}s, \
                 with all its games"
            }
            Field::PinCores => PIN_NOTE,
            Field::InhibitIdle => {
                "For games played with a gamepad: GameCore holds logind\u{2019}s idle inhibitor"
            }
            Field::Start => "Runs when the game starts",
            Field::Stop => "Runs when the game ends",
            Field::PowerProfile | Field::ScxScheduler | Field::ScxMode => return None,
        })
    }

    /// Only a game profile can set it (the daemon refuses it in [default] and regex profiles).
    pub fn per_game_only(self) -> bool {
        self == Field::PinCores
    }

    /// What the layer sets for this field, in words; None: it says nothing.
    fn written_in(self, layer: &Layer) -> Option<String> {
        match self {
            Field::X3dMode => layer.x3d_mode.map(x3d_text),
            Field::DisableSplitLock => layer.disable_split_lock.map(split_lock_text),
            Field::PowerProfile => layer.power_profile.map(power_text),
            Field::ScxScheduler => layer.scx_scheduler.as_deref().map(scheduler_text),
            Field::ScxMode => layer.scx_mode.map(scx_mode_text),
            Field::InhibitIdle => layer.inhibit_idle.map(idle_text),
            Field::Nice => layer.nice.map(nice_text),
            Field::CpuWeight => layer.cpu_weight.map(weight_text),
            Field::IoPriority => layer.io_priority.as_deref().map(io_text),
            Field::PinCores => layer.pin_cores.as_deref().map(cores_text),
            Field::Start => layer.start.as_deref().map(command_text),
            Field::Stop => layer.stop.as_deref().map(command_text),
        }
    }

    /// GameCore's values where no profile sets a field.
    fn builtin_layer() -> Layer {
        Layer {
            x3d_mode: Some(config::X3dMode::Cache),
            disable_split_lock: Some(true),
            power_profile: Some(PowerProfile::Performance),
            scx_scheduler: Some(SCX_KEEP.to_string()),
            scx_mode: Some(ScxMode::Auto),
            inhibit_idle: Some(false),
            nice: Some(Nice::Keep),
            cpu_weight: Some(CpuWeight::Keep),
            io_priority: Some(THREADS_KEEP.to_string()),
            pin_cores: Some(THREADS_KEEP.to_string()),
            start: Some(String::new()),
            stop: Some(String::new()),
            free: BTreeMap::new(),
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
            Field::ScxScheduler => &fields.scx_scheduler,
            Field::ScxMode => &fields.scx_mode,
            Field::InhibitIdle => &fields.inhibit_idle,
            Field::Nice => &fields.nice,
            Field::CpuWeight => &fields.cpu_weight,
            Field::IoPriority => &fields.io_priority,
            Field::PinCores => &fields.pin_cores,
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

fn idle_text(inhibit: bool) -> String {
    if inhibit {
        "Kept on while playing"
    } else {
        "Leave alone"
    }
    .to_string()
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

/// A value of `scx_scheduler`, for people: the scheduler by the name scx_loader gives it.
pub fn scheduler_text(scheduler: &str) -> String {
    match scheduler {
        SCX_KEEP => "Leave alone".to_string(),
        SCX_NONE => "Kernel scheduler".to_string(),
        name => name.to_string(),
    }
}

/// A mode of scx_loader, for people.
pub fn scx_mode_name(mode: ScxMode) -> &'static str {
    match mode {
        ScxMode::Auto => "Auto",
        ScxMode::Gaming => "Gaming",
        ScxMode::PowerSave => "Power save",
        ScxMode::LowLatency => "Low latency",
        ScxMode::Server => "Server",
    }
}

fn scx_mode_text(mode: ScxMode) -> String {
    scx_mode_name(mode).to_string()
}

/// A nice value, for people: lower numbers are a higher priority.
pub fn nice_text(nice: Nice) -> String {
    match nice {
        Nice::Keep => "Leave alone".to_string(),
        Nice::Value(0) => "0 (normal)".to_string(),
        Nice::Value(value) if value < 0 => format!("{value} (higher)"),
        Nice::Value(value) => format!("{value} (lower)"),
    }
}

/// A CPU weight, for people: systemd's default is 100.
pub fn weight_text(weight: CpuWeight) -> String {
    match weight {
        CpuWeight::Keep => "Leave alone".to_string(),
        CpuWeight::Value(100) => "100 (default)".to_string(),
        CpuWeight::Value(value) => value.to_string(),
    }
}

/// An I/O priority as the daemon writes it (`best-effort/0`, `realtime/4`, `idle`, `none`),
/// for people.
pub fn io_text(value: &str) -> String {
    match value.split_once('/') {
        Some(("best-effort", level)) => format!("Best effort {level}"),
        Some(("realtime", level)) => format!("Realtime {level}"),
        _ => match value {
            THREADS_KEEP => "Leave alone".to_string(),
            "idle" => "Idle".to_string(),
            "none" => "From CPU priority".to_string(),
            other => other.to_string(),
        },
    }
}

/// A choice of cores (`cache`, `p-cores`, a CPU list), for people.
pub fn cores_text(value: &str) -> String {
    match value {
        THREADS_KEEP => "Leave alone".to_string(),
        "cache" => "Cache cores".to_string(),
        "p-cores" => "P-cores".to_string(),
        list => format!("CPUs {list}"),
    }
}

fn command_text(command: &str) -> String {
    if command.is_empty() {
        "None".to_string()
    } else {
        command.to_string()
    }
}

/// The name of a setting as the daemon reports it, for people. A free setting keeps its name:
/// it is a path or a sysctl, and that is what people look it up by.
pub fn setting_title(name: &str) -> String {
    match name {
        "x3d_mode" => "X3D mode".to_string(),
        "split_lock_mitigate" => "Split-lock mitigation".to_string(),
        "power_profile" => "Power profile".to_string(),
        "sched_ext" => "sched_ext scheduler".to_string(),
        // what the inhibitor is for, as the profiles call it
        "idle_inhibitor" => Field::InhibitIdle.title().to_string(),
        "units" => "Pausing systemd units".to_string(),
        "nice" => "CPU priority (nice)".to_string(),
        "cpu_weight" => "CPU weight of its unit".to_string(),
        "io_priority" => "I/O priority".to_string(),
        "pin_cores" => "Pin to cores".to_string(),
        free if config::is_free(free) => free.to_string(),
        other => other.replace('_', " "),
    }
}

/// What a profile says about a free setting, in words.
fn free_text(value: &str) -> String {
    if value == config::KEEP {
        "Leave alone".to_string()
    } else {
        value.to_string()
    }
}

/// What a row of a free setting says about it: what it is for, in a few words. The link
/// beside it leads to the rest.
fn free_about(name: &str, support: &Machine) -> String {
    support
        .free
        .get(name)
        .and_then(crate::free::FreeInfo::short)
        .unwrap_or_else(|| {
            if config::is_unit(name) {
                "A systemd unit paused while a game runs".to_string()
            } else {
                "A free setting of the configuration file".to_string()
            }
        })
}

/// Why the service cannot use a free setting on this machine, as the daemon says it: a
/// sentence, or None where it can or nobody asked the daemon.
fn free_unavailable(name: &str, support: &Machine) -> Option<String> {
    support
        .free
        .get(name)
        .and_then(crate::free::FreeInfo::unavailable_text)
}

/// A row for a free setting: `value` as a profile writes it, `subtitle` where it is from.
/// One the service cannot use here says so before a game wants it.
fn free_row(name: &str, value: &str, subtitle: &str, support: &Machine) -> Row {
    let unit = config::is_unit(name);
    let mut row = Row::new(
        name,
        // a unit's state is a word ("Frozen"), the value of a sysfs file or sysctl is data
        if unit {
            capitalized(&free_text(value))
        } else {
            free_text(value)
        },
        format!("{subtitle} \u{00b7} {}", free_about(name, support)),
    );
    row.code = !unit;
    row.pill = pill(config::free_kind(name), Tone::Neutral);
    row.link = free_link(name, support);
    if let Some(why) = free_unavailable(name, support) {
        row.pill = pill("Not available here", Tone::Warning);
        row.help = Some(help::SETTING);
        append(&mut row.subtitle, &why);
    }
    row
}

/// The page to read more about a free setting on.
fn free_link(name: &str, support: &Machine) -> Option<String> {
    match support.free.get(name) {
        Some(info) => info.link().map(str::to_string),
        None => crate::free::kernel_docs_link(name),
    }
}

/// A value of a setting as the daemon reports it, in the words the profiles use.
fn state_text(name: &str, value: &str) -> String {
    match (name, value) {
        ("split_lock_mitigate", "0") => "Off".to_string(),
        ("split_lock_mitigate", "1") => "On".to_string(),
        ("power_profile", "power-saver") => "Power saver".to_string(),
        ("x3d_mode" | "power_profile", word) => capitalized(word),
        ("sched_ext", value) => sched_ext_text(value),
        ("idle_inhibitor", "on") => "Screen kept on".to_string(),
        ("idle_inhibitor", "off") => "Blanking allowed".to_string(),
        (unit, state) if config::is_unit(unit) => capitalized(state),
        (_, other) => other.to_string(),
    }
}

/// A value of the sched_ext setting as the daemon reports it (`none`, `scx_lavd/gaming`,
/// `scx_bpfland/["-m","all"]`), for people.
fn sched_ext_text(value: &str) -> String {
    let Some((name, rest)) = value.split_once('/') else {
        return scheduler_text(value);
    };
    let mode = ScxMode::ALL
        .into_iter()
        .find(|mode| mode.to_string() == rest)
        .map(|mode| scx_mode_name(mode).to_string());
    match mode {
        Some(mode) => format!("{name} ({mode})"),
        // started with arguments of its own
        None => format!("{name} {rest}"),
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

pub(crate) fn capitalized(text: &str) -> String {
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
    pub const ADVICE: &str = "the-advice-page-shows-an-error";

    pub const ALL: [&str; 16] = [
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
        ADVICE,
    ];
}

/// A page of the documentation of this program's version, at one of its sections.
pub fn docs(page: &str, section: &str) -> String {
    format!(
        "https://github.com/dMopp/gamecore/blob/v{}/docs/{page}#{section}",
        env!("CARGO_PKG_VERSION")
    )
}

/// Where the units to pause are named, as the window says it: a line for the row and the rest
/// for its tooltip. The window speaks of the general profile; the file calls it [default].
pub const UNITS_DOCS: (&str, &str) = ("quiet.md", "a-quieter-background");
pub const FREE_DOCS: (&str, &str) = ("free-settings.md", "free-settings");

/// Where something of the general profile is written in the configuration file: one short line
/// in the window's words, and the details for the tooltip. `tables`: the tables of [default]
/// that hold it ("units"), `config_path`: the file.
pub fn named_in_general_profile(
    what: &str,
    tables: &[&str],
    config_path: &str,
) -> (String, String) {
    let toml: Vec<String> = tables
        .iter()
        .map(|table| format!("[default.{table}]"))
        .collect();
    let nix: Vec<String> = tables
        .iter()
        .map(|table| format!("services.gamecore.settings.default.{table}"))
        .collect();
    (
        format!(
            "{what} are named in the configuration file, in the general profile ({})",
            toml.join(", ")
        ),
        format!(
            "In {config_path} under {}; on NixOS in {}. The window chooses among what is named \
             there; it cannot add new ones",
            toml.join(" or "),
            nix.join(" or ")
        ),
    )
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
    /// The sched_ext schedulers scx_loader offers here. None: nothing is known, so a scheduler
    /// a profile names is taken to be there.
    pub schedulers: Option<Vec<String>>,
    /// Per scheduler the modes scx_loader has arguments of its own for.
    pub scheduler_modes: BTreeMap<String, Vec<ScxMode>>,
    /// The named choices of `pin_cores` this machine has, with their CPUs (`cache`,
    /// `p-cores`). None: nothing is known, so a named choice is taken to be there.
    pub cores: Option<BTreeMap<String, String>>,
    /// The free settings of the declarative file: what may be chosen for each and what it is
    /// for (`ProfileList::free`).
    pub free: BTreeMap<String, crate::free::FreeInfo>,
    /// A running ananicy-cpp: per game profile its rules name, the settings it sets there,
    /// each with why (`hardware.ananicy.games`), and the name of the program.
    pub ananicy: BTreeMap<String, BTreeMap<String, String>>,
    pub ananicy_program: Option<String>,
    /// The schedulers a running ananicy-cpp keeps GameCore from starting, each with why
    /// (`hardware.ananicy.schedulers`).
    pub ananicy_schedulers: BTreeMap<String, String>,
    /// A sched_ext scheduler that runs without GameCore having started it (the status's
    /// `sched_ext`: a current value, none set by GameCore).
    pub scx_running: Option<String>,
}

/// The command that turns ananicy-cpp off, as the window copies it.
pub const ANANICY_OFF_COMMAND: &str = "sudo systemctl disable --now ananicy-cpp";

/// How to turn ananicy-cpp off, as the window says it.
pub const ANANICY_OFF: &str = "Turn ananicy-cpp off: sudo systemctl disable --now ananicy-cpp \
     (on NixOS services.ananicy.enable = false;).";

/// How to have GameCore set what ananicy-cpp sets for a game, as the window says it.
pub const ANANICY_REMEDY: &str = "To have GameCore set it, remove or override ananicy-cpp's \
     rule for the game, or switch ananicy-cpp off: sudo systemctl disable --now ananicy-cpp \
     (on NixOS services.ananicy.enable = false;).";

impl Machine {
    /// Why ananicy-cpp has the setting `field` of game `key`, where it has.
    pub fn ananicy_has(&self, key: &str, field: Field) -> Option<&String> {
        self.ananicy.get(&key.to_lowercase())?.get(field.key())
    }
}

impl Machine {
    /// What the hardware detection says about a setting of a profile.
    pub fn support(&self, field: Field) -> Option<&Support> {
        // the mode goes with the scheduler and fits wherever that does
        let key = match field {
            Field::ScxMode => Field::ScxScheduler.key(),
            field => field.key(),
        };
        self.support.get(key).or_else(|| {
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

    /// Can scx_loader start this scheduler here? `none` and `keep` always work.
    pub fn offers_scheduler(&self, scheduler: &str) -> bool {
        scheduler == SCX_NONE
            || scheduler == SCX_KEEP
            || self
                .schedulers
                .as_ref()
                .is_none_or(|offered| offered.iter().any(|name| name == scheduler))
    }

    /// Can the game be pinned to `value` here? A CPU list and leaving the cores alone are up to
    /// the daemon; a named choice needs the machine to have it.
    pub fn offers_cores(&self, value: &str) -> bool {
        match value {
            "cache" | "p-cores" => self
                .cores
                .as_ref()
                .is_none_or(|cores| cores.contains_key(value)),
            _ => true,
        }
    }

    /// Is this a mode of the scheduler in scx_loader (one it has arguments of its own for, or
    /// auto)? Where nothing is known, yes.
    pub fn has_mode(&self, scheduler: &str, mode: ScxMode) -> bool {
        self.modes_of(scheduler)
            .is_none_or(|modes| modes.contains(&mode))
    }

    /// The modes scx_loader has for a scheduler it offers here, auto among them. None:
    /// nothing is known (no scheduler, or one that is not offered).
    pub fn modes_of(&self, scheduler: &str) -> Option<&[ScxMode]> {
        if !self.offers_scheduler(scheduler) {
            return None;
        }
        self.scheduler_modes.get(scheduler).map(Vec::as_slice)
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
        schedulers: None,
        scheduler_modes: BTreeMap::new(),
        cores: None,
        ananicy: BTreeMap::new(),
        ananicy_program: None,
        ananicy_schedulers: BTreeMap::new(),
        scx_running: None,
        free: snapshot
            .profiles
            .as_ref()
            .map(|list| list.free.clone())
            .unwrap_or_default(),
    };
    if let Some(support) = machine.support(Field::ScxScheduler).cloned() {
        // forced, a scheduler whose program the daemon does not find is handed over anyway
        let forced = support
            .not_installed
            .iter()
            .flatten()
            .filter(|_| support.forced)
            .cloned();
        machine.schedulers = support
            .values
            .map(|values| values.into_iter().chain(forced).collect());
        machine.scheduler_modes = support
            .modes
            .into_iter()
            .flatten()
            .map(|(name, modes)| {
                let modes = ScxMode::ALL
                    .into_iter()
                    .filter(|mode| modes.contains(&mode.to_string()))
                    .collect();
                (name, modes)
            })
            .collect();
    }
    machine.cores = machine
        .support(Field::PinCores)
        .and_then(|support| support.sets.clone());
    if let Some(ananicy) = snapshot
        .hardware
        .as_ref()
        .ok()
        .and_then(|hardware| hardware.ananicy.as_ref())
    {
        machine.ananicy.clone_from(&ananicy.games);
        machine.ananicy_program = Some(ananicy.program.clone());
        machine.ananicy_schedulers.clone_from(&ananicy.schedulers);
    }
    if let Daemon::Running(status) = &snapshot.daemon {
        machine.scx_running = status
            .settings
            .get("sched_ext")
            .filter(|setting| setting.set.is_none())
            .and_then(|setting| setting.current.as_deref())
            .and_then(|current| current.split('/').next())
            .filter(|name| name.starts_with("scx_"))
            .map(str::to_string);
    }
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

/// What pinning is, next to every place that pins a game: the X3D cache mode is no pinning.
pub const PIN_NOTE: &str = "The game may run on these cores only. The X3D cache mode alone \
     only ranks the cores; pinning is a strict limit, and a game with more busy threads than \
     these cores loses the rest. Use it where a measurement showed a gain.";

/// The value a profile row shows, where the machine may not offer it.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Power(PowerProfile),
    Scheduler(String),
    /// The mode, with the scheduler it goes with.
    Mode(String, ScxMode),
    Cores(String),
}

/// The value of `field` in an effective profile (`layer`, where it says nothing: `fallback`),
/// for the row that shows it.
fn shown(field: Field, layer: &Layer, fallback: &Layer) -> Option<Shown> {
    let scheduler = || {
        layer
            .scx_scheduler
            .clone()
            .or(fallback.scx_scheduler.clone())
    };
    match field {
        Field::PowerProfile => layer
            .power_profile
            .or(fallback.power_profile)
            .map(Shown::Power),
        Field::ScxScheduler => scheduler().map(Shown::Scheduler),
        Field::PinCores => layer
            .pin_cores
            .clone()
            .or(fallback.pin_cores.clone())
            .map(Shown::Cores),
        Field::ScxMode => Some(Shown::Mode(
            scheduler()?,
            layer.scx_mode.or(fallback.scx_mode)?,
        )),
        _ => None,
    }
}

/// Mark a profile row whose setting does nothing on this machine, or whose value (`value`,
/// where the row shows one that can be missing) the machine does not have.
fn mark_support(row: &mut Row, field: Field, value: Option<Shown>, machine: &Machine) {
    // a setting that works here, or about which nothing is known: only the value can be amiss
    let missing_profile = |row: &mut Row| {
        let missing = match &value {
            Some(Shown::Power(profile)) if !machine.offers(*profile) => format!(
                "Skipped on this machine: it does not offer the power profile \u{201c}{}\u{201d}.",
                power_name(*profile)
            ),
            Some(Shown::Scheduler(name)) if !machine.offers_scheduler(name) => format!(
                "Skipped on this machine: scx_loader does not offer the scheduler \u{201c}{name}\u{201d}."
            ),
            Some(Shown::Cores(value)) if !machine.offers_cores(value) => format!(
                "Skipped on this machine: it has no \u{201c}{}\u{201d}.",
                cores_text(value)
            ),
            Some(Shown::Cores(value)) if value != THREADS_KEEP => {
                // what the cores are here, and what pinning is and the cache mode is not
                if let Some(cpus) = machine.cores.as_ref().and_then(|cores| cores.get(value)) {
                    append(&mut row.subtitle, &format!("Here: CPUs {cpus}."));
                }
                append(&mut row.subtitle, PIN_NOTE);
                return;
            }
            Some(Shown::Mode(name, mode))
                if name != SCX_KEEP
                    && name != SCX_NONE
                    && machine.offers_scheduler(name)
                    && !machine.has_mode(name, *mode) =>
            {
                row.pill = pill("Runs as Auto", Tone::Neutral);
                row.help = Some(help::SETTING);
                append(
                    &mut row.subtitle,
                    &format!("Not a mode of {name} in scx_loader: it runs as Auto here."),
                );
                return;
            }
            _ => return,
        };
        row.pill = pill("Not available here", Tone::Warning);
        row.help = Some(help::SETTING);
        append(&mut row.subtitle, &missing);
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
            // the reason in full is in the tooltip and on the Hardware page
            append(
                &mut row.subtitle,
                "No effect on this machine, written anyway (force_settings)",
            );
            row.tooltip = Some(capitalized(&support.explain()));
        }
        (State::NoEffect, false) => {
            row.pill = pill("No effect here", Tone::Neutral);
            row.help = Some(help::SETTING);
            row.dimmed = true;
            append(&mut row.subtitle, "Not written: no effect on this machine");
            row.tooltip = Some(capitalized(&support.explain()));
        }
        (State::NotApplicable, _) => {
            row.pill = pill("Not available here", Tone::Neutral);
            row.help = Some(help::SETTING);
            row.dimmed = true;
            append(
                &mut row.subtitle,
                "Not written: not available on this machine",
            );
            row.tooltip = Some(capitalized(&support.explain()));
        }
    }
}

fn append(text: &mut String, more: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(more);
}

/// A line below the title of a row, written the same way everywhere: a dash between two
/// thoughts is "–", not "-", and no line ends with a full stop. The text comes from the window,
/// from the daemon and from the configuration's descriptions alike.
pub fn tidy(text: &str) -> String {
    text.lines()
        .map(|line| {
            let line = line.replace(" - ", " \u{2013} ");
            let line = line.trim_end();
            match line.strip_suffix('.') {
                Some(rest) if !rest.ends_with('.') => rest.to_string(),
                _ => line.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tidy_rows(rows: &mut [Row]) {
    for row in rows {
        row.subtitle = tidy(&row.subtitle);
    }
}

fn tidy_cards(cards: &mut [Card]) {
    for card in cards {
        card.subtitle = tidy(&card.subtitle);
        tidy_rows(&mut card.rows);
    }
}

pub fn pages(snapshot: &Snapshot, now: u64) -> Pages {
    let mut pages = untidy_pages(snapshot, now);
    tidy_rows(&mut pages.overview.settings);
    tidy_cards(&mut pages.overview.games);
    if let Some(matches) = pages
        .overview
        .template
        .as_mut()
        .and_then(|note| note.matches.as_mut())
    {
        tidy_rows(matches);
    }
    tidy_rows(&mut pages.profiles.general);
    tidy_cards(&mut pages.profiles.regex);
    tidy_cards(&mut pages.profiles.games);
    tidy_rows(&mut pages.profiles.options);
    tidy_rows(&mut pages.hardware.processor);
    tidy_rows(&mut pages.hardware.settings);
    // the newest measurements are worth a glance on the overview too
    pages.overview.measurements = pages
        .bench
        .results
        .iter()
        .take(3)
        .map(|result| (result.title.clone(), result.summary.clone()))
        .collect();
    // every game known, with a profile or without
    let known = pages.profiles.table.iter();
    let seen = pages.profiles.detected.iter();
    let mut library: Vec<(String, String)> = known
        .filter(|line| !line.ignored)
        .map(|line| (line.matches.clone(), line.name.clone()))
        .chain(seen.map(|line| (line.key.clone(), line.name.clone())))
        .collect();
    library.sort();
    pages.overview.library = library;
    // and the CPUs are drawn there as well
    pages.overview.cpus = pages.hardware.cpus;
    pages.overview.cores = pages.hardware.cores.clone();
    if let Daemon::Running(status) = &snapshot.daemon {
        pages.hardware.favoured = favoured(status, &machine(snapshot), pages.hardware.cpus);
        pages.overview.favoured = pages.hardware.favoured.clone();
    }
    pages
}

fn untidy_pages(snapshot: &Snapshot, now: u64) -> Pages {
    let support = machine(snapshot);
    let list = snapshot.profiles.as_ref().ok();
    let problem = problem(&snapshot.daemon);
    Pages {
        banner: problem.as_ref().map(|problem| problem.title.clone()),
        overview: match &snapshot.daemon {
            Daemon::Running(status) => Overview {
                advice: snapshot.advice.as_ref().ok().map(hints),
                ..overview(
                    status,
                    list,
                    &support,
                    &editing(snapshot),
                    snapshot.processes.as_deref(),
                    now,
                )
            },
            _ => Overview {
                problem,
                ..Overview::default()
            },
        },
        hardware: hardware_page(&snapshot.hardware),
        advice: advice_page(&snapshot.advice),
        profiles: profiles(snapshot, &support, now),
        bench: crate::bench::page(snapshot, &support),
    }
}

/// One tip as the Advice page shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TipCard {
    /// The tip's stable id, also what `gamecore advice hide` takes.
    pub id: String,
    pub title: String,
    /// What the check found.
    pub found: String,
    pub why: String,
    /// What to do; only for a hint.
    pub remedy: Option<String>,
    /// The command, or on NixOS the configuration line, that a button copies.
    pub copy: Option<String>,
    /// Title and address of each source.
    pub sources: Vec<(String, String)>,
    pub pill: Option<Pill>,
}

/// The Advice page: what else could be set up for games, hints first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AdvicePage {
    /// The advice could not be read (`help::ADVICE`).
    pub error: Option<String>,
    /// What the page is and which distribution the remedies are written for.
    pub description: String,
    pub hints: Vec<TipCard>,
    /// Hints the user hid; they can be shown again.
    pub hidden: Vec<TipCard>,
    /// Nothing to do: folded away.
    pub fine: Vec<TipCard>,
    /// The machine lacks what the tip is about: folded away.
    pub not_applicable: Vec<TipCard>,
}

/// The hints the user did not hide.
pub fn hints(advice: &Advice) -> usize {
    advice
        .tips
        .iter()
        .filter(|tip| tip.outcome == Outcome::Hint && !tip.hidden)
        .count()
}

fn tip_card(tip: &Tip) -> TipCard {
    TipCard {
        id: tip.id.clone(),
        title: tip.title.clone(),
        // as written: it often starts with a name (`vm.max_map_count`, `/dev/ntsync`)
        found: tip.found.clone(),
        why: tip.why.clone(),
        remedy: tip.remedy.as_ref().map(|remedy| remedy.text.clone()),
        copy: tip.remedy.as_ref().and_then(|remedy| remedy.copy.clone()),
        sources: tip
            .sources
            .iter()
            .map(|source| (source.title.clone(), source.url.clone()))
            .collect(),
        pill: match tip.outcome {
            Outcome::Hint if tip.hidden => pill("Hidden", Tone::Neutral),
            Outcome::Hint => pill("Hint", Tone::Warning),
            Outcome::Fine => pill("Fine", Tone::Good),
            Outcome::NotApplicable => pill("Not applicable", Tone::Neutral),
        },
    }
}

fn advice_page(advice: &Result<Advice, String>) -> AdvicePage {
    let advice = match advice {
        Ok(advice) => advice,
        Err(error) => {
            return AdvicePage {
                error: Some(capitalized(error)),
                ..AdvicePage::default()
            }
        }
    };
    let family = match advice.distribution.family.as_str() {
        "nixos" => Some("NixOS"),
        "arch" => Some("Arch"),
        "fedora" => Some("Fedora"),
        "debian" => Some("Debian"),
        _ => None,
    };
    let written_for = match (family, advice.distribution.name.as_str()) {
        (Some(family), "") => format!(" The remedies are written for the {family} family."),
        (Some(family), name) => {
            format!(" The remedies are written for {name} ({family} family).")
        }
        (None, "") => String::new(),
        (None, name) => {
            format!(" {name} is no distribution GameCore knows; the remedies are general.")
        }
    };
    let cards = |wanted: Outcome, hidden: bool| -> Vec<TipCard> {
        advice
            .tips
            .iter()
            .filter(|tip| {
                tip.outcome == wanted && (wanted != Outcome::Hint || tip.hidden == hidden)
            })
            .map(tip_card)
            .collect()
    };
    AdvicePage {
        error: None,
        description: format!(
            "What else could be set up for games on this machine. GameCore only checks, as \
             you and read-only; it changes none of this itself.{written_for}"
        ),
        hints: cards(Outcome::Hint, false),
        hidden: cards(Outcome::Hint, true),
        fine: cards(Outcome::Fine, false),
        not_applicable: cards(Outcome::NotApplicable, false),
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
        measurements: Vec::new(),
        cpus: 0,
        cores: Vec::new(),
        favoured: None,
        library: Vec::new(),
        problem: None,
        advice: None,
        template: list
            .and_then(|list| template_note(list, processes))
            .filter(|note| note.state.in_use()),
        steam: processes.and_then(|processes| steam_note(processes, editing)),
        gamemode: status
            .gamemode
            .as_ref()
            .map(|gamemode| notice(gamemode, now)),
        games: status
            .games
            .iter()
            .map(|game| game_card(game, list, support, editing, now))
            .collect(),
        settings: {
            let mut settings: Vec<(&String, &SettingStatus)> = status.settings.iter().collect();
            settings.sort_by_key(|(name, _)| setting_order(name));
            settings
                .into_iter()
                .map(|(name, setting)| setting_row(name, setting, support))
                .collect()
        },
        table: {
            // what every game gets from the general profile
            let general = list
                .and_then(|list| list.in_effect(&Origin::General))
                .map(|profile| profile.layer());
            let mut lines: Vec<(String, SettingLine)> = status
                .settings
                .iter()
                .map(|(name, setting)| {
                    let mut row = setting_row(name, setting, support);
                    row.subtitle = tidy(&row.subtitle);
                    let planned = general
                        .as_ref()
                        .and_then(|layer| planned_value(name, layer));
                    let line = SettingLine::from_row(
                        name,
                        setting,
                        &row,
                        &status.games,
                        planned.as_deref(),
                    );
                    (name.clone(), line)
                })
                .collect();
            // what each running game's threads and unit got (nice, I/O priority, CPU weight,
            // cores), and what its profile sets but is not applied, with why
            for game in &status.games {
                for (name, setting) in &game.settings {
                    match lines.iter_mut().find(|(other, _)| other == name) {
                        Some((_, line)) => {
                            if let Some(skipped) = &setting.skipped {
                                line.pill = pill("Not applied", Tone::Neutral);
                                line.details.push(tidy(&format!(
                                    "{}: set in its profile ({}), not applied: {}",
                                    game.name, skipped.value, skipped.reason
                                )));
                            }
                        }
                        None => lines.push((name.clone(), game_line(game, name, setting))),
                    }
                }
            }
            lines.sort_by_key(|(name, _)| setting_order(name));
            lines.into_iter().map(|(_, line)| line).collect()
        },
    }
}

/// The group a setting the daemon reports belongs to.
pub fn setting_group(name: &str) -> Group {
    if name == "units" || config::is_unit(name) {
        return Group::Quiet;
    }
    match setting_order(name).0 {
        place if place < FIELDS.len() => FIELDS[place].group(),
        _ => Group::Free,
    }
}

/// The field of the profiles a setting the daemon reports is set by.
fn setting_field(name: &str) -> Option<Field> {
    match name {
        "x3d_mode" => Some(Field::X3dMode),
        "split_lock_mitigate" => Some(Field::DisableSplitLock),
        "power_profile" => Some(Field::PowerProfile),
        "sched_ext" => Some(Field::ScxScheduler),
        "nice" => Some(Field::Nice),
        "io_priority" => Some(Field::IoPriority),
        "cpu_weight" => Some(Field::CpuWeight),
        "pin_cores" => Some(Field::PinCores),
        "idle_inhibitor" => Some(Field::InhibitIdle),
        _ => None,
    }
}

/// What a profile's layer gives a game for a setting the daemon reports, as people read it.
fn planned_value(name: &str, layer: &Layer) -> Option<String> {
    match setting_field(name) {
        Some(field) => field.written_in(layer),
        None => layer.free.get(name).map(|value| {
            if config::is_unit(name) {
                capitalized(value)
            } else {
                value.clone()
            }
        }),
    }
}

/// Where a setting the daemon reports stands among the others: in the order of the profiles'
/// fields, the units with the quiet ones, the free settings last.
fn setting_order(name: &str) -> (usize, String) {
    let field = setting_field(name);
    let place = match field {
        Some(field) => FIELDS.iter().position(|other| *other == field).unwrap_or(0),
        None if name == "units" || config::is_unit(name) => {
            FIELDS
                .iter()
                .position(|f| *f == Field::InhibitIdle)
                .unwrap_or(0)
                + 1
        }
        None => FIELDS.len() + 1,
    };
    (place, name.to_string())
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

/// Where a running game's settings come from, as the table "Settings right now" says it field
/// by field: "7 settings from its own profile, 6 from the general profile". A daemon that does
/// not say it field by field: the profiles that apply.
fn origins_text(game: &Game) -> String {
    let fields = &game.why.fields;
    let origins = [
        &fields.x3d_mode,
        &fields.disable_split_lock,
        &fields.power_profile,
        &fields.scx_scheduler,
        &fields.scx_mode,
        &fields.inhibit_idle,
        &fields.nice,
        &fields.cpu_weight,
        &fields.io_priority,
        &fields.pin_cores,
        &fields.start,
        &fields.stop,
    ]
    .into_iter()
    .chain(fields.free.values());
    // the strongest layer first
    let mut counts: Vec<(&Origin, usize)> = Vec::new();
    for origin in origins.filter(|origin| **origin != Origin::Builtin) {
        match counts.iter_mut().find(|(seen, _)| *seen == origin) {
            Some((_, count)) => *count += 1,
            None => counts.push((origin, 1)),
        }
    }
    let strength = |origin: &Origin| match origin {
        Origin::Game { .. } => 0,
        Origin::Regex { .. } => 1,
        _ => 2,
    };
    counts.sort_by_key(|(origin, _)| strength(origin));
    if counts.is_empty() {
        return layers_text(&game.why.layers);
    }
    counts
        .iter()
        .enumerate()
        .map(|(place, (origin, count))| {
            let from = match origin {
                Origin::Game { key } if *key == game.key => "its own profile".to_string(),
                Origin::Regex { name } => format!("the regex profile \u{201c}{name}\u{201d}"),
                other => format!("the {other}"),
            };
            match (place, count) {
                (0, 1) => format!("1 setting from {from}"),
                (0, n) => format!("{n} settings from {from}"),
                (_, n) => format!("{n} from {from}"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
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
        scx_scheduler: decided(Field::ScxScheduler).and_then(|layer| layer.scx_scheduler),
        scx_mode: decided(Field::ScxMode).and_then(|layer| layer.scx_mode),
        inhibit_idle: decided(Field::InhibitIdle).and_then(|layer| layer.inhibit_idle),
        nice: decided(Field::Nice).and_then(|layer| layer.nice),
        cpu_weight: decided(Field::CpuWeight).and_then(|layer| layer.cpu_weight),
        io_priority: decided(Field::IoPriority).and_then(|layer| layer.io_priority),
        pin_cores: decided(Field::PinCores).and_then(|layer| layer.pin_cores),
        start: decided(Field::Start).and_then(|layer| layer.start),
        stop: decided(Field::Stop).and_then(|layer| layer.stop),
        // what the game has now: values the declarative file offers, or "keep"
        free: game
            .why
            .fields
            .free
            .iter()
            .filter_map(|(name, origin)| {
                let layer = deciding_layer(origin, Some(list))?;
                Some((name.clone(), layer.free.get(name)?.clone()))
            })
            .collect(),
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
        // what the game runs with, each field as the layer that decided it says
        let running = list.map(|list| running_layer(game, list));
        let value = running
            .as_ref()
            .and_then(|running| shown(field, running, &Layer::default()));
        mark_support(&mut row, field, value, support);
        rows.push(row);
    }
    for (name, setting) in &game.settings {
        rows.push(thread_row(name, setting));
    }
    for (name, origin) in &game.why.fields.free {
        let layer = deciding_layer(origin, list);
        let value = layer
            .as_ref()
            .and_then(|layer| layer.free.get(name).cloned());
        rows.push(free_row(
            name,
            value.as_deref().unwrap_or("?"),
            &format!("From the {origin}"),
            support,
        ));
    }
    #[cfg(feature = "measure")]
    if let Some(held) = &game.temporary {
        // first of all: what the game runs with now is not what its profile says
        rows.insert(
            0,
            Row::new(
                "Overridden for a while",
                held.describe.clone(),
                format!(
                    "Set through the socket by uid {} (gamecore measure), for at most {} more. \
                     The profile applies again when the measurement ends or is interrupted.",
                    held.uid,
                    duration_text(held.until.saturating_sub(now))
                ),
            ),
        );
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
            origins_text(game)
        ),
        pill: if measuring(game) {
            pill("Measuring", Tone::Warning)
        } else {
            pill("Running", Tone::Active)
        },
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

/// Who has a setting a profile asks for but that is not applied, from the daemon's reason:
/// "Decided by scx_lavd" (what a sched_ext scheduler decides itself, also one GameCore did
/// not start), "Decided by ananicy-cpp" (a rule of it), "Blocked by ananicy-cpp" (a scheduler
/// it would get in the way of), "Managed by scx.service" (the scheduler is scx.service's,
/// which GameCore never switches against). None: none of these, the machine lacks it.
pub fn held_label(name: &str, reason: &str) -> Option<String> {
    let scheduler = reason
        .strip_prefix("not with ")
        .or_else(|| reason.strip_prefix("not while "))
        .and_then(|rest| rest.split([':', ' ']).next())
        .or_else(|| {
            reason
                .split_once(" is running (not started by GameCore)")
                .map(|(name, _)| name)
        })
        .filter(|name| name.starts_with("scx_"));
    if let Some(scheduler) = scheduler {
        return Some(format!("Decided by {scheduler}"));
    }
    if name == "sched_ext" && reason.contains("ananicy") {
        return Some("Blocked by ananicy-cpp".to_string());
    }
    if name == "sched_ext" && reason.contains("scx.service") {
        return Some("Managed by scx.service".to_string());
    }
    reason
        .contains("ananicy")
        .then(|| "Decided by ananicy-cpp".to_string())
}

/// What a running game's threads got for one setting (`nice`, `io_priority`, `pin_cores`).
fn thread_row(name: &str, setting: &GameSetting) -> Row {
    let title = format!("{} now", setting_title(name));
    let shown = |value: &str| match name {
        "io_priority" => io_text(value),
        "pin_cores" => format!("CPUs {value}"),
        _ => value.to_string(),
    };
    if let Some(skipped) = &setting.skipped {
        let wanted = match name {
            "pin_cores" => cores_text(&skipped.value),
            "io_priority" => io_text(&skipped.value),
            _ => skipped.value.clone(),
        };
        let mut row = Row::new(
            &title,
            "Not set",
            format!(
                "The game wants {wanted}, which is not set here: {}",
                skipped.reason
            ),
        );
        // set in the profile, not applied: nothing is wrong, another one decides it
        let held = |row: &mut Row, label: &str| {
            row.value = "Not applied".to_string();
            row.subtitle = format!(
                "Set in this profile ({wanted}), not applied: {}",
                skipped.reason.trim_end_matches('.')
            );
            row.pill = pill(label, Tone::Neutral);
            row.dimmed = true;
        };
        if let Some(label) = held_label(name, &skipped.reason) {
            held(&mut row, &label);
            if label.starts_with("Blocked by") {
                // a scheduler ananicy-cpp would get in the way of
                append(&mut row.subtitle, ANANICY_OFF);
            } else if label == "Decided by ananicy-cpp" {
                // nothing is wrong: the other tool has it
                append(&mut row.subtitle, ANANICY_REMEDY);
            }
        } else {
            row.pill = pill("Not available here", Tone::Warning);
            row.help = Some(help::SETTING);
        }
        return row;
    }
    let Some(set) = &setting.set else {
        return Row::new(&title, "Not set", "");
    };
    let restore: Vec<String> = setting
        .restore
        .iter()
        .filter(|value| *value != set)
        .map(|value| shown(value))
        .collect();
    let threads = match setting.threads {
        1 => "1 thread".to_string(),
        count => format!("{count} threads"),
    };
    if let Some(unit) = &setting.unit {
        // the weight is the unit's: say what else gets it
        let mut subtitle = match setting.processes {
            Some(count) => {
                format!("Set on {unit}, which holds {count} processes; all of them share it")
            }
            None => format!("Set on {unit}"),
        };
        if !restore.is_empty() {
            subtitle.push_str(&format!("; it goes back to {}", restore.join(" or ")));
        }
        return Row::new(&title, shown(set), subtitle);
    }
    let subtitle = if restore.is_empty() {
        format!("Set on {threads} of the game")
    } else {
        format!(
            "Set on {threads} of the game; they go back to {} when the game no longer asks for it",
            restore.join(" or ")
        )
    };
    let mut row = Row::new(&title, shown(set), subtitle);
    if let Some(theirs) = &setting.ananicy {
        append(&mut row.subtitle, &capitalized(theirs));
        row.pill = pill("Partly ananicy-cpp", Tone::Neutral);
    }
    row
}

/// Is the game overridden for a measurement? Never without the build feature `measure`.
fn measuring(game: &Game) -> bool {
    #[cfg(feature = "measure")]
    return game.temporary.is_some();
    #[cfg(not(feature = "measure"))]
    {
        let _ = game;
        false
    }
}

fn setting_row(name: &str, setting: &SettingStatus, support_of: &Machine) -> Row {
    let mut row = Row {
        title: setting_title(name),
        ..Row::default()
    };
    let support = setting.support.as_ref();
    let free = config::is_free(name);
    if free {
        row.code = !config::is_unit(name);
        row.pill = pill(config::free_kind(name), Tone::Neutral);
        row.link = free_link(name, support_of);
    }
    let Some(current) = &setting.current else {
        row.value = "Not available".to_string();
        row.dimmed = true;
        row.help = Some(help::SETTING);
        row.subtitle = match support {
            Some(support) if support.state != State::Applicable => capitalized(&support.explain()),
            _ if free => "Not available here: there is no such file.".to_string(),
            _ => "This machine does not have the setting.".to_string(),
        };
        return row;
    };
    row.value = state_text(name, current);
    match (&setting.set, &setting.restore) {
        (Some(set), _) if !holds(name, set, current) => {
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
    for wish in &setting.waiting {
        // a later game wants another sched_ext scheduler; the earlier game keeps its own
        append(
            &mut row.subtitle,
            &format!(
                "Waiting: {} wants {}, set once the game that started first ends.",
                wish.name,
                state_text(name, &wish.value)
            ),
        );
    }
    if let Some(support) = support.filter(|support| support.state == State::NoEffect) {
        if support.forced {
            append(
                &mut row.subtitle,
                "No effect on this machine, written anyway (force_settings)",
            );
        } else {
            row.dimmed = setting.set.is_none();
            row.pill = row.pill.or(pill("No effect here", Tone::Neutral));
            row.help = Some(help::SETTING);
            append(
                &mut row.subtitle,
                "GameCore leaves it alone: no effect on this machine",
            );
        }
        row.tooltip = Some(capitalized(&support.explain()));
    }
    if free {
        if let Some(why) = free_unavailable(name, support_of) {
            // over the kind of the setting, not over what GameCore is doing with it
            if row.pill == pill(config::free_kind(name), Tone::Neutral) {
                row.pill = pill("Not available here", Tone::Warning);
            }
            row.help = Some(help::SETTING);
            append(&mut row.subtitle, &why);
        }
        append(&mut row.subtitle, &free_about(name, support_of));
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
            &if cpu.l3_caches.len() == 1 {
                "L3 cache".to_string()
            } else {
                format!("L3 cache {}", index + 1)
            },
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
    if let Some(power) = &hardware.power {
        let batteries: Vec<String> = power
            .batteries
            .iter()
            .map(|battery| match battery.capacity {
                Some(capacity) => format!("{} {capacity} %", battery.name),
                None => battery.name.clone(),
            })
            .collect();
        processor.push(Row::new(
            "Power",
            if power.on_battery {
                "On battery"
            } else {
                "On AC"
            },
            batteries.join(", "),
        ));
    }

    if let Some(ananicy) = &hardware.ananicy {
        let mut games: Vec<String> = ananicy
            .games
            .iter()
            .map(|(game, held)| {
                let names: Vec<&str> = held.keys().map(String::as_str).collect();
                format!("{game}: {}", names.join(", "))
            })
            .collect();
        if games.is_empty() {
            games.push("its rules name none of the game profiles".to_string());
        }
        processor.push(Row::new(
            &ananicy.program,
            format!("Running, {} rules", ananicy.rules),
            format!(
                "Rules in {}. What they set for a process of a game (nice, I/O priority, CPU \
                 weight, cores) GameCore leaves to it. {}.",
                ananicy.dir,
                capitalized(&games.join("; "))
            ),
        ));
    }

    // in the order of the profiles' fields, as everywhere
    let mut sorted: Vec<_> = hardware.settings.iter().collect();
    sorted.sort_by_key(|(name, _)| setting_order(name));
    let settings = sorted
        .into_iter()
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
    // a hybrid processor by its kinds of core; else by its L3 caches, where there are several
    let cores = match &cpu.hybrid {
        Some(hybrid) => [
            ("Performance cores", Some(&hybrid.performance_cpus)),
            ("Efficiency cores", Some(&hybrid.efficiency_cpus)),
            ("Low-power cores", hybrid.low_power_cpus.as_ref()),
        ]
        .into_iter()
        .filter_map(|(title, cpus)| {
            Some(CoreGroup {
                title: title.to_string(),
                detail: String::new(),
                cpus: cpu_list(cpus?),
            })
        })
        .filter(|group| !group.cpus.is_empty())
        .collect(),
        None if cpu.l3_caches.len() > 1 => cpu
            .l3_caches
            .iter()
            .enumerate()
            .map(|(index, cache)| CoreGroup {
                title: format!("L3 cache {}", index + 1),
                detail: size_text(cache.size_kb),
                cpus: cpu_list(&cache.cpus),
            })
            .collect(),
        None => Vec::new(),
    };
    HardwarePage {
        favoured: None,
        error: None,
        processor,
        settings,
        cpus: cpu.logical_cpus,
        cores,
    }
}

/// The rows of one profile table: what it sets, and for what it leaves open where the value
/// comes from instead (`below`: the layers under it, weakest first).
/// What a field comes to from the layers below a profile, in words, and the layer that decides.
pub fn inherited_text(field: Field, inherited: &config::Effective) -> (String, Origin) {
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
        Field::ScxScheduler => (
            scheduler_text(&inherited.scx_scheduler.value),
            &inherited.scx_scheduler.origin,
        ),
        Field::ScxMode => (
            scx_mode_text(inherited.scx_mode.value),
            &inherited.scx_mode.origin,
        ),
        Field::InhibitIdle => (
            idle_text(inherited.inhibit_idle.value),
            &inherited.inhibit_idle.origin,
        ),
        Field::Nice => (nice_text(inherited.nice.value), &inherited.nice.origin),
        Field::CpuWeight => (
            weight_text(inherited.cpu_weight.value),
            &inherited.cpu_weight.origin,
        ),
        Field::IoPriority => (
            io_text(&inherited.io_priority.value),
            &inherited.io_priority.origin,
        ),
        Field::PinCores => (
            cores_text(&inherited.pin_cores.value),
            &inherited.pin_cores.origin,
        ),
        Field::Start => (
            command_text(&inherited.start.value),
            &inherited.start.origin,
        ),
        Field::Stop => (command_text(&inherited.stop.value), &inherited.stop.origin),
    };
    (value, origin.clone())
}

/// What a profile sets itself, group by group in the order of the fields: the group, the
/// setting as the window names it, and its value in words. Units belong to the quiet group,
/// the other free settings to their own.
pub fn set_here(layer: &Layer) -> Vec<(Group, String, String)> {
    FIELDS
        .iter()
        .filter_map(|field| {
            field
                .written_in(layer)
                .map(|value| (field.group(), field.title().to_string(), value))
        })
        .chain(layer.free.iter().map(|(name, value)| {
            let group = if config::is_unit(name) {
                Group::Quiet
            } else {
                Group::Free
            };
            // a unit's state is a word, written as everywhere else: "Frozen", "Stopped"
            let value = if config::is_unit(name) {
                capitalized(value)
            } else {
                value.clone()
            };
            (group, name.clone(), value)
        }))
        .collect()
}

/// The rows of a profile of `kind`: a setting only a game profile can have is left out of the
/// others.
fn profile_rows(
    kind: Kind,
    layer: &Layer,
    below: &[(Origin, &Layer)],
    support: &Machine,
) -> Vec<Row> {
    let mut rows = layer_rows(layer, below, support);
    if kind != Kind::Game {
        rows.retain(|row| {
            FIELDS
                .iter()
                .find(|field| field.title() == row.title)
                .is_none_or(|field| !field.per_game_only())
        });
    }
    rows
}

fn layer_rows(layer: &Layer, below: &[(Origin, &Layer)], support: &Machine) -> Vec<Row> {
    let inherited = config::resolve(below);
    FIELDS
        .iter()
        .map(|&field| {
            let mut row = match field.written_in(layer) {
                Some(value) => Row::new(field.title(), value, "Own setting"),
                None => {
                    let (value, origin) = inherited_text(field, &inherited);
                    let mut row =
                        Row::new(field.title(), value, format!("Inherited from the {origin}"));
                    row.dimmed = true;
                    row
                }
            };
            row.code = field.is_command() && row.value != "None";
            let underneath = Layer {
                power_profile: Some(inherited.power_profile.value),
                scx_scheduler: Some(inherited.scx_scheduler.value.clone()),
                scx_mode: Some(inherited.scx_mode.value),
                ..Layer::default()
            };
            mark_support(&mut row, field, shown(field, layer, &underneath), support);
            row
        })
        .chain(
            layer
                .free
                .iter()
                .map(|(name, value)| free_row(name, value, "Own setting", support)),
        )
        .chain(
            inherited
                .free
                .iter()
                .filter(|(name, _)| !layer.free.contains_key(*name))
                .map(|(name, decided)| {
                    let from = format!("Inherited from the {}", decided.origin);
                    let mut row = free_row(name, &decided.value, &from, support);
                    row.dimmed = true;
                    row
                }),
        )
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
            Row::new(field.title(), value, "Own setting")
        } else {
            let mut row = Row::new(field.title(), value, format!("Inherited from the {origin}"));
            row.dimmed = true;
            row
        };
        row.code = field.is_command() && row.value != "None";
        let value = shown(field, &effective.profile, &Field::builtin_layer());
        mark_support(&mut row, field, value, support);
        rows.push(row);
    }
    for (name, origin) in &effective.why.fields.free {
        let value = effective.profile.free.get(name).map_or("?", String::as_str);
        let mut row = if origin == own {
            free_row(name, value, "Own setting", support)
        } else {
            let from = format!("Inherited from the {origin}");
            free_row(name, value, &from, support)
        };
        row.dimmed = origin != own;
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

fn profiles(snapshot: &Snapshot, support: &Machine, now: u64) -> Profiles {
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
        (true, false) => format!(
            "From {config_path} (declarative, read-only; on NixOS services.gamecore.settings). \
             The general profile is [default] there."
        ),
        (true, true) => format!(
            "Declarative profiles come from {config_path} (on NixOS services.gamecore.settings) \
             and are read-only here; the general profile is [default] there. Your own are kept \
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
                rows.extend(profile_rows(
                    Kind::Regex,
                    &profile.layer(),
                    &general,
                    support,
                ));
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
                profile_rows(Kind::Game, &layer, &general, support)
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
        general: profile_rows(Kind::General, &general_layer, &[], support),
        regex,
        games,
        options,
        template: template_note(list, None),
        table: {
            // when each game was played last, to sort by
            let mut table = profile_table(list);
            for line in &mut table {
                if let Origin::Game { key } = &line.profile.reference {
                    line.last_played = snapshot
                        .seen
                        .iter()
                        .find(|game| game.key == *key)
                        .map_or(0, |game| game.last_seen);
                }
            }
            table
        },
        detected: detected(&snapshot.seen, list, now),
        ignored: ignored(list),
    }
}

/// The game profiles in effect that ignore their game, by name.
fn ignored(list: &ProfileList) -> Vec<IgnoredLine> {
    let mut lines: Vec<IgnoredLine> = list
        .profiles
        .iter()
        .filter(|profile| profile.kind == Kind::Game && !profile.shadowed && profile.ignored())
        .map(|profile| {
            let key = profile.key.clone().unwrap_or_default();
            let reference = profile_ref(profile, list);
            let kind = if is_appid(&key) {
                format!("Steam AppId {key}")
            } else {
                format!("Program {key}")
            };
            let source = source_pill(reference.source, reference.overrides)
                .map(|pill| pill.text)
                .unwrap_or_default();
            let own = set_here(&profile.layer()).len();
            let stop = match (crate::edit::stop_ignoring(profile, list), profile.source) {
                (crate::edit::StopIgnoring::Delete(_), _) => {
                    "Deletes this profile: the game gets the general profile again".to_string()
                }
                (_, protocol::Source::Config) => "Adds a version of yours without ignore; the \
                     declarative profile stays as it is"
                    .to_string(),
                _ if own == 0 => "Switches ignore off and keeps the profile".to_string(),
                _ => format!(
                    "Switches ignore off and keeps the profile with its {own} own setting{}",
                    if own == 1 { "" } else { "s" }
                ),
            };
            IgnoredLine {
                name: profile.name.clone().unwrap_or_else(|| key.clone()),
                subtitle: format!("{kind} \u{00b7} {source}"),
                stop,
                profile: reference,
            }
        })
        .collect();
    lines.sort_by_key(|line| line.name.to_lowercase());
    lines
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

/// The section of `docs/games.md` about Steam apps that are no games. A test makes sure it is
/// a heading of the file.
pub const STEAM_NON_GAMES: &str = "steam-apps-that-are-no-games";

/// Where `docs/games.md` speaks about Steam apps that are no games, in the version of this
/// program.
pub fn steam_docs() -> String {
    format!(
        "https://github.com/dMopp/gamecore/blob/v{}/docs/games.md#{STEAM_NON_GAMES}",
        env!("CARGO_PKG_VERSION")
    )
}

/// One app running now that Steam calls an application or a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct SteamApp {
    /// The AppId, the key a game profile for it would have.
    pub key: String,
    /// Its title where its manifest gives one, else "Steam app <AppId>".
    pub title: String,
    pub row: Row,
}

/// What the window says about the apps running now that Steam says are no games.
#[derive(Debug, Clone, PartialEq)]
pub struct SteamNote {
    pub title: String,
    pub text: String,
    pub apps: Vec<SteamApp>,
    /// Whether a game profile can be made for one of them from here.
    pub editing: Editing,
    pub link: String,
}

/// The apps among `processes` that are no games because Steam calls them an application or a
/// tool, one each. None when there are none.
pub fn steam_note(processes: &[Process], editing: &Editing) -> Option<SteamNote> {
    let mut found: BTreeMap<String, (String, Option<String>, usize)> = BTreeMap::new();
    for process in processes {
        let Some(game) = &process.game else { continue };
        let Some(kind) = game.steam_type.as_ref().filter(|_| game.ignored) else {
            continue;
        };
        let entry = found
            .entry(game.key.clone())
            .or_insert((kind.clone(), game.title.clone(), 0));
        entry.2 += 1;
    }
    if found.is_empty() {
        return None;
    }
    let apps = found
        .into_iter()
        .map(|(key, (kind, title, count))| {
            let title = title.unwrap_or_else(|| format!("Steam app {key}"));
            let processes = if count == 1 {
                String::new()
            } else {
                format!(" \u{00b7} {count} processes")
            };
            let row = Row::new(
                &title,
                format!("Steam: {kind}"),
                format!(
                    "AppId {key} \u{00b7} Steam calls it {} {}{processes}",
                    if kind.starts_with(['A', 'a']) {
                        "an"
                    } else {
                        "a"
                    },
                    kind.to_lowercase()
                ),
            );
            SteamApp { key, title, row }
        })
        .collect();
    Some(SteamNote {
        title: "Steam apps that are no games".to_string(),
        text: "Steam starts them like games, but calls them an application or a tool, so they \
               get no settings and no start or stop command. A game profile for one makes it a \
               game."
            .to_string(),
        apps,
        editing: editing.clone(),
        link: steam_docs(),
    })
}

/// The section of `docs/games.md` that says where the lists come from and what to do when a
/// launcher is missing. A test makes sure it is a heading of the file.
pub const TEMPLATE_LISTS: &str =
    "where-the-lists-come-from-and-what-to-do-when-a-launcher-is-missing";

/// Where `docs/games.md` says where the lists come from, in the version of this program.
pub fn template_docs() -> String {
    format!(
        "https://github.com/dMopp/gamecore/blob/v{}/docs/games.md#{TEMPLATE_LISTS}",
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
        link: template_docs(),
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
        && layer
            .scx_scheduler
            .as_deref()
            .is_none_or(|scheduler| scheduler == SCX_KEEP)
    {
        return "leaves every setting alone while it runs".to_string();
    }
    let free = match layer.free.len() {
        0 => None,
        1 => Some("a free setting".to_string()),
        count => Some(format!("{count} free settings")),
    };
    let set: Vec<String> = FIELDS
        .iter()
        .filter(|field| field.written_in(layer).is_some())
        .map(|field| {
            match field {
                Field::X3dMode => "the X3D mode",
                Field::DisableSplitLock => "split-lock mitigation",
                Field::PowerProfile => "the power profile",
                Field::ScxScheduler => "the sched_ext scheduler",
                Field::ScxMode => "the scheduler mode",
                Field::InhibitIdle => "screen blanking",
                Field::Nice => "the CPU priority",
                Field::CpuWeight => "the CPU weight of its unit",
                Field::IoPriority => "the I/O priority",
                Field::PinCores => "the cores it may run on",
                Field::Start => "a start command",
                Field::Stop => "a stop command",
            }
            .to_string()
        })
        .chain(free)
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
            "Apps Steam calls an application or a tool",
            if config.steam_non_games {
                "No games"
            } else {
                "Games like the rest"
            },
            "steam_non_games",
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
    #[test]
    fn how_long_ago_is_short_enough_for_a_small_card() {
        assert_eq!(super::ago_short(600), "now");
        assert_eq!(super::ago_short(14 * 3600), "14 h");
        assert_eq!(super::ago_short(31 * 86400 + 5), "31 d");
    }

    #[test]
    fn a_number_stays_with_its_word_and_a_dot_with_the_word_before() {
        assert_eq!(
            super::keep_numbers("14 h ago · 5 starts"),
            "14\u{a0}h ago\u{a0}· 5\u{a0}starts"
        );
        assert_eq!(super::keep_numbers("By Steam"), "By Steam");
    }

    #[test]
    fn a_list_of_cpus_is_read_as_the_kernel_writes_it() {
        assert_eq!(super::cpu_list("0-3,8,10-11"), vec![0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(super::cpu_list(""), Vec::<u32>::new());
        assert_eq!(super::cpu_list("x,2"), vec![2]);
    }

    use super::*;
    use std::path::PathBuf;

    const STATUS_WITH_GAME: &str = include_str!("../tests/fixtures/status-game.json");
    const STATUS_IDLE: &str = include_str!("../tests/fixtures/status-idle.json");
    const HARDWARE: &str = include_str!("../tests/fixtures/hardware-9950x3d.json");
    const ADVICE_HINTS: &str = include_str!("../tests/fixtures/advice-cachyos.json");
    const ADVICE_FINE: &str = include_str!("../tests/fixtures/advice-nixos.json");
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
        file_snapshot(
            status,
            ConfigFile::Read(Box::new(Config::parse(config).unwrap())),
        )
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
        assert_eq!(x3d.subtitle, "Not changed by GameCore");
        assert_eq!(x3d.pill, None);
    }

    #[test]
    fn a_running_game_shows_its_profile_and_which_layer_decided_each_value() {
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 1795951026 + 185);
        let game = &pages.overview.games[0];
        assert_eq!(game.title, "Transport Fever 3 (Steam 3493540)");
        assert_eq!(
            game.subtitle,
            "Steam AppId 3493540 \u{00b7} running for 3 min \u{00b7} 2 settings from the general \
             profile"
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
    fn without_a_game_now_and_normal_are_the_same_on_every_line() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_IDLE).unwrap();
        status["settings"]["fstrim.service"] = serde_json::json!({"current": "stopped"});
        status["settings"]["nix-gc.service"] = serde_json::json!({"current": "running"});
        let pages = pages(&snapshot(&status.to_string(), CONFIG), 0);
        let table = &pages.overview.table;
        assert!(table.len() > 2);
        // in words and in state: nothing is changed while no game runs
        for line in table {
            assert_eq!(line.now, line.normal, "{}", line.title);
            assert!(!line.changed, "{}", line.title);
        }
        let now = |title: &str| {
            table
                .iter()
                .find(|line| line.title == title)
                .map(|line| line.now.clone())
                .unwrap()
        };
        assert_eq!(now("fstrim.service"), "Active (not running)");
        assert_eq!(now("nix-gc.service"), "Active (running)");
    }

    #[test]
    fn without_a_game_the_settings_say_what_the_general_profile_gives_the_next_one() {
        let setting = |current: &str| SettingStatus {
            current: Some(current.to_string()),
            ..SettingStatus::default()
        };
        let row = |title: &str, value: &str| Row {
            title: title.to_string(),
            value: value.to_string(),
            ..Row::default()
        };
        // a unit the general profile pauses: not running now, the pause set up
        let unit = SettingLine::from_row(
            "fstrim.service",
            &setting("stopped"),
            &row("fstrim.service", "Stopped"),
            &[],
            Some("Stopped"),
        );
        assert_eq!(unit.now, "Active (not running)");
        assert_eq!(unit.pill.as_ref().unwrap().text, "Stopped during games");
        assert_eq!(unit.normal, "Active (not running)");
        assert_eq!(unit.by, "General profile (when a game runs)");
        assert!(unit.upcoming && !unit.changed);
        assert_eq!(
            unit.chain[1],
            "A game that starts gets Stopped from the general profile, unless a profile of its \
             own says otherwise"
        );
        // one the profiles leave alone: the system's
        let alone = SettingLine::from_row(
            "nix-gc.service",
            &setting("running"),
            &row("nix-gc", "Running"),
            &[],
            None,
        );
        assert_eq!(
            (alone.now.as_str(), alone.by.as_str()),
            ("Active (running)", "System")
        );
        // while a game runs, GameCore's doing says so
        let mut game = Game {
            key: "3400960".to_string(),
            ..Game::default()
        };
        game.why
            .fields
            .free
            .insert("fstrim.service".to_string(), Origin::General);
        let held = SettingLine::from_row(
            "fstrim.service",
            &SettingStatus {
                current: Some("stopped".to_string()),
                set: Some("stopped".to_string()),
                restore: Some("running".to_string()),
                ..SettingStatus::default()
            },
            &row("fstrim.service", "Stopped"),
            &[game],
            Some("Stopped"),
        );
        assert_eq!(
            (held.now.as_str(), held.normal.as_str()),
            ("Stopped by GameCore", "Active (running)")
        );
        assert_eq!(held.by, "General profile");
    }

    #[test]
    fn games_seen_once_without_a_profile_of_their_own_are_offered_last_played_first() {
        let mut snapshot = snapshot(STATUS_WITH_GAME, CONFIG);
        let seen = |key: &str, name: &str, by: &str, last_seen: u64| protocol::SeenGame {
            key: key.to_string(),
            name: name.to_string(),
            by: by.to_string(),
            regex: (by == "regex").then(|| "wine-games".to_string()),
            last_seen,
            starts: 1,
            ..protocol::SeenGame::default()
        };
        let now = 1_800_000_000;
        snapshot.seen = vec![
            seen(
                "1366540",
                "Dyson Sphere Program",
                "steam",
                now - 31 * 86_400,
            ),
            seen("hots.exe", "Heroes of the Storm", "regex", now - 2 * 3600),
            // a game with a profile of its own is no longer offered
            protocol::SeenGame {
                has_profile: true,
                ..seen("1942280", "Brotato", "steam", now)
            },
        ];
        let detected = pages(&snapshot, now).profiles.detected;
        assert_eq!(
            detected
                .iter()
                .map(|line| (line.name.as_str(), line.how.as_str(), line.last.as_str()))
                .collect::<Vec<_>>(),
            [
                (
                    "Heroes of the Storm",
                    "By the regex profile \u{201c}wine-games\u{201d}",
                    "2 h ago"
                ),
                ("Dyson Sphere Program", "By Steam", "31 days ago"),
            ]
        );
        assert_eq!(detected[0].starts, "1 start");
    }

    #[test]
    fn an_ignored_game_leaves_the_detected_games_and_the_cards_for_a_part_of_its_own() {
        let mut snapshot = socket_snapshot(true);
        let now = 1_800_000_000;
        let seen = |key: &str, name: &str| protocol::SeenGame {
            key: key.to_string(),
            name: name.to_string(),
            by: "steam".to_string(),
            last_seen: now,
            starts: 1,
            ..protocol::SeenGame::default()
        };
        snapshot.seen = vec![seen("1942280", "Brotato"), seen("1366540", "Dyson Sphere")];
        let game = |key: &str, source: protocol::Source, value: serde_json::Value| {
            let mut profile: protocol::Profile = serde_json::from_value(value).unwrap();
            profile.kind = Kind::Game;
            profile.key = Some(key.to_string());
            profile.source = source;
            profile
        };
        let list = snapshot.profiles.as_mut().unwrap();
        // what "Ignore" on Brotato wrote; one the user filled in; one of the declarative file
        list.profiles.extend([
            game(
                "1942280",
                protocol::Source::State,
                serde_json::json!({"name": "Brotato", "ignore": true}),
            ),
            game(
                "launcher.exe",
                protocol::Source::State,
                serde_json::json!({"ignore": true, "nice": -5, "x3d_mode": "cache"}),
            ),
            game(
                "431960",
                protocol::Source::Config,
                serde_json::json!({"name": "Wallpaper Engine", "ignore": true}),
            ),
        ]);
        let profiles = pages(&snapshot, now).profiles;
        // Brotato has a profile now: no longer detected
        assert_eq!(
            profiles
                .detected
                .iter()
                .map(|line| line.name.as_str())
                .collect::<Vec<_>>(),
            ["Dyson Sphere"]
        );
        assert_eq!(
            profiles
                .ignored
                .iter()
                .map(|line| (
                    line.name.as_str(),
                    line.subtitle.as_str(),
                    line.stop.as_str()
                ))
                .collect::<Vec<_>>(),
            [
                (
                    "Brotato",
                    "Steam AppId 1942280 \u{00b7} Custom",
                    "Deletes this profile: the game gets the general profile again"
                ),
                (
                    "launcher.exe",
                    "Program launcher.exe \u{00b7} Custom",
                    "Switches ignore off and keeps the profile with its 2 own settings"
                ),
                (
                    "Wallpaper Engine",
                    "Steam AppId 431960 \u{00b7} Declarative",
                    "Adds a version of yours without ignore; the declarative profile stays as \
                     it is"
                ),
            ]
        );
        // the table of all profiles still has them, marked; the games are not
        let marked: Vec<(&str, bool)> = profiles
            .table
            .iter()
            .filter(|line| matches!(line.profile.reference, Origin::Game { .. }))
            .map(|line| (line.matches.as_str(), line.ignored))
            .collect();
        assert!(marked.contains(&("1942280", true)));
        assert!(marked.contains(&("427520", false)));
        assert!(marked.contains(&("wow.exe", false)));
    }

    #[test]
    fn a_game_with_a_profile_of_its_own_says_so_above_the_table_as_the_table_does() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        let own = serde_json::json!({"kind": "game", "key": "3493540"});
        status["games"][0]["why"]["layers"] = serde_json::json!([{"kind": "general"}, own]);
        status["games"][0]["why"]["fields"]["x3d_mode"] = own.clone();
        status["games"][0]["why"]["fields"]["inhibit_idle"] = own;
        let pages = pages(&snapshot(&status.to_string(), CONFIG), 1795951026 + 185);
        assert_eq!(
            pages.overview.games[0].subtitle,
            "Steam AppId 3493540 \u{00b7} running for 3 min \u{00b7} 2 settings from its own \
             profile, 1 from the general profile"
        );
        let x3d = pages
            .overview
            .table
            .iter()
            .find(|line| line.title == "X3D mode")
            .unwrap();
        assert_eq!(x3d.by, "Transport Fever 3");
    }

    #[cfg(feature = "measure")]
    #[test]
    fn a_game_overridden_for_a_measurement_says_so_first() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        status["games"][0]["override"] = serde_json::json!({
            "settings": {"x3d_mode": "frequency"},
            "describe": "x3d_mode=frequency",
            "uid": 1000,
            "since": 1795951026,
            "until": 1795951026 + 100,
        });
        let measuring = pages(&snapshot(&status.to_string(), CONFIG), 1795951026 + 10);
        let game = &measuring.overview.games[0];
        assert_eq!(game.pill.as_ref().unwrap().text, "Measuring");
        let first = &game.rows[0];
        assert_eq!(
            (first.title.as_str(), first.value.as_str()),
            ("Overridden for a while", "x3d_mode=frequency")
        );
        assert!(first.subtitle.contains("uid 1000"), "{}", first.subtitle);
        assert!(
            first.subtitle.contains("applies again"),
            "{}",
            first.subtitle
        );
        // without one the card is as before
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 1795951026);
        assert_eq!(
            pages.overview.games[0].pill.as_ref().unwrap().text,
            "Running"
        );
        assert_eq!(pages.overview.games[0].rows[0].title, "Why this profile");
    }

    #[cfg(not(feature = "measure"))]
    #[test]
    fn without_the_feature_measure_an_override_is_not_shown() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        status["games"][0]["override"] = serde_json::json!({
            "settings": {"x3d_mode": "frequency"},
            "describe": "x3d_mode=frequency",
            "uid": 1000,
            "since": 1795951026,
            "until": 1795951026 + 100,
        });
        let shown = pages(&snapshot(&status.to_string(), CONFIG), 1795951026 + 10);
        let game = &shown.overview.games[0];
        assert_eq!(game.pill.as_ref().unwrap().text, "Running");
        assert!(game
            .rows
            .iter()
            .all(|row| row.title != "Overridden for a while"));
    }

    const THP: &str = "/sys/kernel/mm/transparent_hugepage/enabled";
    const FREE_CONFIG: &str = r#"
        [default.sysctl]
        "vm.compaction_proactiveness" = 0
        [games.3493540.sysfs]
        "/sys/kernel/mm/transparent_hugepage/enabled" = "always"
        [games.3493540.sysctl]
        "vm.compaction_proactiveness" = "keep"
    "#;

    #[test]
    fn a_free_setting_the_service_cannot_use_says_so_before_a_game_wants_it() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        status["settings"]["vm.compaction_proactiveness"] = serde_json::json!({"current": "20"});
        let mut snapshot = snapshot(&status.to_string(), FREE_CONFIG);
        let list = snapshot.profiles.as_mut().unwrap();
        list.free
            .get_mut("vm.compaction_proactiveness")
            .unwrap()
            .unavailable = Some(
            "not available here: needs CAP_SYS_ADMIN, which the service does not have".to_string(),
        );
        let pages = pages(&snapshot, 1795951026);
        let said = "Not available here: needs CAP_SYS_ADMIN, which the service does not have";
        // in the profile ...
        let general = row(&pages.profiles.general, "vm.compaction_proactiveness");
        assert_eq!(general.pill, pill("Not available here", Tone::Warning));
        assert!(general.subtitle.contains(said), "{}", general.subtitle);
        // ... and among the settings right now, with its value all the same
        let now = row(&pages.overview.settings, "vm.compaction_proactiveness");
        assert_eq!(now.value, "20");
        assert_eq!(now.pill, pill("Not available here", Tone::Warning));
        assert!(now.subtitle.contains(said), "{}", now.subtitle);
        // a setting the service can use is shown as before
        let card = pages
            .profiles
            .games
            .iter()
            .find(|card| card.rows.iter().any(|row| row.title == THP))
            .expect("the game profile");
        assert_eq!(row(&card.rows, THP).pill, pill("sysfs", Tone::Neutral));
    }

    #[test]
    fn free_settings_are_shown_with_their_name_and_where_they_are_set() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        status["games"][0]["why"]["fields"]["free"] =
            serde_json::json!({THP: {"kind": "game", "key": "3493540"}});
        status["settings"][THP] =
            serde_json::json!({"current": "always", "set": "always", "restore": "madvise"});
        status["settings"]["vm.compaction_proactiveness"] = serde_json::json!({"current": null});
        let pages = pages(&snapshot(&status.to_string(), FREE_CONFIG), 1795951026);

        // the settings right now: by their own name
        let thp = row(&pages.overview.settings, THP);
        assert_eq!(thp.value, "always");
        assert!(thp.code);
        assert!(
            thp.subtitle
                .starts_with("Returns to madvise when the last game")
                && thp.subtitle.contains("Transparent huge pages"),
            "{}",
            thp.subtitle
        );
        // what it is for, and where to read more
        assert!(
            thp.subtitle
                .contains("Transparent huge pages for anonymous memory"),
            "{}",
            thp.subtitle
        );
        assert_eq!(
            thp.link.as_deref(),
            Some("https://docs.kernel.org/admin-guide/mm/transhuge.html#global-thp-controls")
        );
        let missing = row(&pages.overview.settings, "vm.compaction_proactiveness");
        assert_eq!(
            missing.link.as_deref(),
            Some("https://docs.kernel.org/admin-guide/sysctl/vm.html#compaction-proactiveness")
        );
        assert_eq!(missing.value, "Not available");
        assert_eq!(
            missing.subtitle,
            "Not available here: there is no such file"
        );

        // the running game: its free settings after the built-in ones
        let game = &pages.overview.games[0];
        let titles: Vec<&str> = game.rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles[titles.len() - 2], THP, "{titles:?}");
        let on_game = row(&game.rows, THP);
        assert_eq!(on_game.value, "always");
        assert!(
            on_game.subtitle.contains("Transparent huge pages"),
            "{}",
            on_game.subtitle
        );

        // the profiles: set here, inherited, kept
        let general = row(&pages.profiles.general, "vm.compaction_proactiveness");
        assert_eq!(general.value, "0");
        assert!(
            general.subtitle.starts_with("Own setting"),
            "{}",
            general.subtitle
        );
        let card = pages
            .profiles
            .games
            .iter()
            .find(|card| card.rows.iter().any(|row| row.title == THP))
            .expect("the game profile");
        assert_eq!(row(&card.rows, THP).value, "always");
        assert_eq!(
            row(&card.rows, "vm.compaction_proactiveness").value,
            "Leave alone"
        );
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
            ("Balanced", "Own setting")
        );
        let of = |index: usize| row(&pages.profiles.games[index].rows, "Power profile").clone();
        assert_eq!(of(0).value, "Power saver");
        assert_eq!(of(1).value, "Leave alone");
        assert_eq!(
            (of(2).value.as_str(), of(2).subtitle.as_str()),
            ("Balanced", "Inherited from the general profile")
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
            "Own setting\nSkipped on this machine: it does not offer the power profile \u{201c}Performance\u{201d}."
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
            ..Machine::default()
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
        let config = ConfigFile::Read(Box::new(
            Config::parse("[default]\npower_profile = \"performance\"").unwrap(),
        ));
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
             power-profiles-daemon does not offer this profile here"
        );
    }

    #[test]
    fn a_setting_without_effect_on_this_machine_is_marked_in_the_game_and_not_offered_as_active() {
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 0);
        let split = row(&pages.overview.games[0].rows, "Split-lock mitigation");
        assert_eq!(split.value, "Off");
        assert!(split.dimmed);
        assert_eq!(split.pill.as_ref().unwrap().text, "No effect here");
        // a short remark; the reason in full is in the tooltip
        assert!(split
            .subtitle
            .contains("Not written: no effect on this machine"));
        assert!(split
            .tooltip
            .as_deref()
            .is_some_and(|tip| tip.starts_with("This processor reports bus-lock detection only")));
        // and the system-wide row says GameCore leaves it alone
        let setting = row(&pages.overview.settings, "Split-lock mitigation");
        assert_eq!(setting.pill.as_ref().unwrap().text, "No effect here");
        assert!(setting
            .subtitle
            .starts_with("Not changed by GameCore\nGameCore leaves it alone"));
    }

    #[test]
    fn a_setting_gamecore_changed_says_what_it_returns_to() {
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 0);
        let x3d = row(&pages.overview.settings, "X3D mode");
        assert_eq!(x3d.value, "Cache");
        assert_eq!(x3d.pill.as_ref().unwrap().text, "Set by GameCore");
        assert_eq!(
            x3d.subtitle,
            "Returns to Frequency when the last game that wants it ends"
        );
    }

    #[test]
    fn the_sched_ext_scheduler_is_shown_with_its_mode_and_a_wish_that_waits() {
        assert_eq!(setting_title("sched_ext"), "sched_ext scheduler");
        assert_eq!(state_text("sched_ext", "none"), "Kernel scheduler");
        assert_eq!(
            state_text("sched_ext", "scx_lavd/gaming"),
            "scx_lavd (Gaming)"
        );
        assert_eq!(
            state_text("sched_ext", "scx_rusty/lowlatency"),
            "scx_rusty (Low latency)"
        );
        assert_eq!(
            state_text("sched_ext", r#"scx_bpfland/["-m","all"]"#),
            r#"scx_bpfland ["-m","all"]"#
        );

        let mut status: serde_json::Value = serde_json::from_str(STATUS_WITH_GAME).unwrap();
        status["settings"]["sched_ext"] = serde_json::json!({
            "current": "scx_lavd/gaming", "set": "scx_lavd/gaming", "restore": "none",
            "waiting": [{"key": "bpf.exe", "name": "Other game (bpf.exe)", "value": "scx_bpfland/auto"}],
            "support": {"state": "applicable", "reason": "scx_loader is running", "profile_key": "scx_scheduler",
                        "values": ["scx_bpfland", "scx_lavd"],
                        "modes": {"scx_bpfland": ["auto", "gaming"], "scx_lavd": ["auto"]}}
        });
        let snapshot = snapshot(&status.to_string(), CONFIG);
        let pages = pages(&snapshot, 0);
        let sched = row(&pages.overview.settings, "sched_ext scheduler");
        assert_eq!(sched.value, "scx_lavd (Gaming)");
        assert_eq!(sched.pill, pill("Set by GameCore", Tone::Active));
        assert_eq!(
            sched.subtitle,
            "Returns to Kernel scheduler when the last game that wants it ends\n\
             Waiting: Other game (bpf.exe) wants scx_bpfland (Auto), set once the game that \
             started first ends"
        );

        // the machine knows the schedulers and, per scheduler, the modes with arguments
        let machine = machine(&snapshot);
        assert_eq!(
            machine.schedulers,
            Some(vec!["scx_bpfland".to_string(), "scx_lavd".to_string()])
        );
        assert!(machine.offers_scheduler("scx_lavd") && machine.offers_scheduler("none"));
        assert!(!machine.offers_scheduler("scx_cake"));
        assert!(machine.has_mode("scx_bpfland", ScxMode::Gaming));
        assert!(!machine.has_mode("scx_lavd", ScxMode::Gaming));
        assert!(machine.has_mode("scx_lavd", ScxMode::Auto));
        assert_eq!(machine.modes_of("scx_lavd"), Some(&[ScxMode::Auto][..]));
        assert_eq!(machine.modes_of("none"), None);
        // the mode row asks about the scheduler's support
        assert_eq!(
            machine
                .support(Field::ScxMode)
                .map(|s| s.profile_key.as_str()),
            Some("scx_scheduler")
        );

        // a profile row: a scheduler scx_loader lacks, a mode that sets nothing of its own
        let layer = |text: &str| -> Layer { toml::from_str(text).unwrap() };
        let cake = layer("scx_scheduler = \"scx_cake\"\nscx_mode = \"gaming\"");
        let rows = layer_rows(&cake, &[], &machine);
        let scheduler = row(&rows, "sched_ext scheduler");
        assert_eq!(scheduler.value, "scx_cake");
        assert_eq!(scheduler.pill, pill("Not available here", Tone::Warning));
        assert!(scheduler
            .subtitle
            .contains("scx_loader does not offer the scheduler"));
        assert_eq!(row(&rows, "Scheduler mode").pill, None);
        let lavd = layer("scx_scheduler = \"scx_lavd\"\nscx_mode = \"gaming\"");
        let rows = layer_rows(&lavd, &[], &machine);
        assert_eq!(row(&rows, "sched_ext scheduler").pill, None);
        let mode = row(&rows, "Scheduler mode");
        assert_eq!(mode.value, "Gaming");
        assert_eq!(mode.pill, pill("Runs as Auto", Tone::Neutral));
        assert!(mode
            .subtitle
            .contains("Not a mode of scx_lavd in scx_loader"));
        assert!(!mode.dimmed, "the scheduler is set all the same");
        // the built-in value leaves the scheduler alone
        let rows = layer_rows(&Layer::default(), &[], &machine);
        assert_eq!(row(&rows, "sched_ext scheduler").value, "Leave alone");
        assert_eq!(row(&rows, "Scheduler mode").pill, None);
    }

    #[test]
    fn a_scheduler_that_is_not_installed_is_offered_only_when_forced() {
        let mut status: serde_json::Value = serde_json::from_str(STATUS_IDLE).unwrap();
        let support = serde_json::json!({
            "state": "applicable", "reason": "scx_loader is running", "profile_key": "scx_scheduler",
            "values": ["scx_lavd"], "not_installed": ["scx_rusty"]
        });
        status["settings"]["sched_ext"] =
            serde_json::json!({"current": "none", "support": support});
        let plain = machine(&snapshot(&status.to_string(), CONFIG));
        assert!(plain.offers_scheduler("scx_lavd"));
        assert!(!plain.offers_scheduler("scx_rusty"));
        status["settings"]["sched_ext"]["support"]["forced"] = true.into();
        let forced = machine(&snapshot(&status.to_string(), CONFIG));
        assert!(forced.offers_scheduler("scx_rusty"));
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
        let row = setting_row("x3d_mode", &setting, &Machine::default());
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
        let row = setting_row("x3d_mode", &setting, &Machine::default());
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
        assert!(game.subtitle.ends_with(
            "1 setting from its own profile, 1 from the regex profile \u{201c}gone\u{201d}, \
             1 from the general profile"
        ));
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
    fn the_hardware_page_says_whether_a_laptop_runs_on_battery() {
        // `gamecore hardware --json --root tests/fixtures/hardware/i5-8350u-laptop`
        let laptop: Hardware =
            serde_json::from_str(include_str!("../tests/fixtures/hardware-laptop.json")).unwrap();
        let page = hardware_page(&Ok(laptop.clone()));
        let power = row(&page.processor, "Power");
        assert_eq!(
            (power.value.as_str(), power.subtitle.as_str()),
            ("On AC", "BAT0 81 %, BAT1 96 %")
        );
        let mut unplugged = laptop;
        if let Some(power) = &mut unplugged.power {
            power.on_battery = true;
        }
        assert_eq!(
            row(&hardware_page(&Ok(unplugged)).processor, "Power").value,
            "On battery"
        );
        // a desktop has no battery and no such row
        let desktop = pages(&snapshot(STATUS_IDLE, CONFIG), 0).hardware;
        assert!(desktop.processor.iter().all(|row| row.title != "Power"));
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
            "From /etc/gamecore/config.toml (declarative, read-only; on NixOS \
             services.gamecore.settings). The general profile is [default] there."
        );
        let x3d = row(&profiles.general, "X3D mode");
        assert_eq!(
            (x3d.value.as_str(), x3d.subtitle.as_str()),
            ("Cache", "Own setting")
        );
        let split = row(&profiles.general, "Split-lock mitigation");
        assert!(split
            .subtitle
            .starts_with("Inherited from the built-in default\nNot written:"));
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
            ("Cache", "Inherited from the general profile")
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
                "Inherited from the regex profile \u{201c}wine-games\u{201d}"
            )
        );
        let start = row(&wow.rows, "Start command");
        assert_eq!(
            (start.value.as_str(), start.subtitle.as_str()),
            ("notify-send hi", "Own setting")
        );
        assert!(start.code);
        let power = row(&wow.rows, "Power profile");
        assert_eq!(power.subtitle, "Inherited from the general profile");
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
        assert_eq!(
            game_purpose(
                "427520",
                &layer("[sysctl]\n\"vm.compaction_proactiveness\" = 10\n\"vm.max_map_count\" = 1"),
                false
            ),
            "sets 2 free settings"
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
    fn apps_steam_says_are_no_games_are_named_with_the_reason() {
        let steam = |key: &str, kind: Option<&str>, title: Option<&str>, ignored: bool| {
            serde_json::json!({"key": key, "by": "steam", "regex": null, "ignored": ignored,
                               "steam_type": kind, "title": title, "running": !ignored,
                               "layers": []})
        };
        let processes = [
            process(
                "reaper",
                steam(
                    "431960",
                    Some("Application"),
                    Some("Wallpaper Engine"),
                    true,
                ),
            ),
            process("reaper", steam("250820", Some("Tool"), None, true)),
            process("reaper", steam("250820", Some("Tool"), None, true)),
            // a game, and an app a game profile takes out: not Steam's doing
            process("reaper", steam("1942280", None, None, false)),
            process("reaper", steam("228980", None, None, true)),
        ];
        let note = steam_note(&processes, &Editing::Allowed).unwrap();
        let rows: Vec<(&str, &str, &str, &str)> = note
            .apps
            .iter()
            .map(|app| {
                (
                    app.key.as_str(),
                    app.row.title.as_str(),
                    app.row.value.as_str(),
                    app.row.subtitle.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "250820",
                    "Steam app 250820",
                    "Steam: Tool",
                    "AppId 250820 \u{00b7} Steam calls it a tool \u{00b7} 2 processes"
                ),
                (
                    "431960",
                    "Wallpaper Engine",
                    "Steam: Application",
                    "AppId 431960 \u{00b7} Steam calls it an application"
                ),
            ]
        );
        assert_eq!(note.apps[1].title, "Wallpaper Engine");
        assert!(note
            .link
            .ends_with("docs/games.md#steam-apps-that-are-no-games"));
        // the button follows the right to change profiles
        let denied = Editing::Denied("no".to_string());
        assert_eq!(steam_note(&processes, &denied).unwrap().editing, denied);
        // nothing of the kind running: no note
        assert_eq!(steam_note(&processes[3..], &Editing::Allowed), None);
        // a daemon from before the field: no note either
        let older = [process(
            "reaper",
            serde_json::json!({"key": "431960", "by": "steam", "ignored": true, "layers": []}),
        )];
        assert_eq!(steam_note(&older, &Editing::Allowed), None);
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
            "https://github.com/dMopp/gamecore/blob/v{}/docs/games.md#where-the-lists-come-from",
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
        // the page that says where the lists of the wine template come from
        assert!(
            anchors(include_str!("../../docs/games.md"))
                .iter()
                .any(|heading| heading == TEMPLATE_LISTS),
            "docs/games.md has no heading for #{TEMPLATE_LISTS}"
        );
        // and the one about Steam apps that are no games
        assert!(
            anchors(include_str!("../../docs/games.md"))
                .iter()
                .any(|heading| heading == STEAM_NON_GAMES),
            "docs/games.md has no heading for #{STEAM_NON_GAMES}"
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

    fn advice(json: &str) -> Advice {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_advice_page_lists_the_hints_first_and_folds_the_rest() {
        let snapshot = Snapshot {
            advice: Ok(advice(ADVICE_HINTS)),
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        let page = pages(&snapshot, 0).advice;
        assert_eq!(page.error, None);
        assert!(
            page.description.contains("CachyOS (Arch family)"),
            "{}",
            page.description
        );
        let ids = |cards: &[TipCard]| cards.iter().map(|card| card.id.clone()).collect::<Vec<_>>();
        assert_eq!(
            ids(&page.hints),
            [
                "ntsync",
                "max-map-count",
                "cpufreq-driver",
                "nvidia-modeset",
                "resizable-bar",
                "competitors",
                "background-load"
            ]
        );
        assert_eq!(ids(&page.fine), ["fd-limit"]);
        assert!(page.hidden.is_empty() && page.not_applicable.is_empty());

        let ntsync = &page.hints[0];
        assert!(ntsync.found.starts_with("/dev/ntsync is missing"));
        assert_eq!(
            ntsync.copy.as_deref(),
            Some("echo ntsync | sudo tee /etc/modules-load.d/ntsync.conf && sudo modprobe ntsync")
        );
        assert!(ntsync
            .remedy
            .as_ref()
            .unwrap()
            .starts_with("Load the module"));
        assert_eq!(ntsync.pill.as_ref().unwrap().tone, Tone::Warning);
        assert!(ntsync.sources[0].1.starts_with("https://"));
        // a hint without a line to copy has no button for it
        let bar = page
            .hints
            .iter()
            .find(|card| card.id == "resizable-bar")
            .unwrap();
        assert!(bar.copy.is_none() && bar.remedy.is_some());
        // the overview names the number, not the tips
        assert_eq!(pages(&snapshot, 0).overview.advice, Some(7));
    }

    #[test]
    fn a_hidden_hint_moves_to_its_own_group_and_is_not_counted() {
        let mut hidden = advice(ADVICE_HINTS);
        for tip in hidden
            .tips
            .iter_mut()
            .filter(|tip| tip.id == "ntsync" || tip.id == "fd-limit")
        {
            tip.hidden = true;
        }
        let snapshot = Snapshot {
            advice: Ok(hidden),
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        let pages = pages(&snapshot, 0);
        assert_eq!(pages.advice.hints.len(), 6);
        // only a hint can be hidden; a fine tip stays where it is
        assert_eq!(pages.advice.hidden.len(), 1);
        assert_eq!(pages.advice.hidden[0].id, "ntsync");
        assert_eq!(pages.advice.hidden[0].pill.as_ref().unwrap().text, "Hidden");
        assert_eq!(pages.advice.fine.len(), 1);
        assert_eq!(pages.overview.advice, Some(6));
    }

    #[test]
    fn a_machine_without_hints_says_so_and_an_unreadable_advice_says_why() {
        let fine = Snapshot {
            advice: Ok(advice(ADVICE_FINE)),
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        let pages = super::pages(&fine, 0);
        assert!(pages.advice.hints.is_empty());
        assert_eq!(pages.advice.fine.len(), 7);
        assert_eq!(pages.advice.not_applicable.len(), 1);
        assert!(pages.advice.description.contains("(NixOS family)"));
        assert_eq!(pages.overview.advice, Some(0));

        let broken = Snapshot {
            advice: Err("unknown command 'advice'".to_string()),
            ..snapshot(STATUS_IDLE, CONFIG)
        };
        let pages = super::pages(&broken, 0);
        assert_eq!(
            pages.advice.error.as_deref(),
            Some("Unknown command 'advice'")
        );
        assert_eq!(pages.overview.advice, None);

        let unknown = Advice {
            distribution: crate::model::Distribution {
                name: "Void Linux".into(),
                family: "other".into(),
                ..Default::default()
            },
            tips: Vec::new(),
        };
        assert!(advice_page(&Ok(unknown))
            .description
            .contains("Void Linux is no distribution GameCore knows"));
    }

    #[test]
    fn priorities_and_cores_are_shown_in_words_and_pinning_says_what_it_is() {
        assert_eq!(nice_text(Nice::Value(-5)), "-5 (higher)");
        assert_eq!(io_text("best-effort/0"), "Best effort 0");
        assert_eq!(io_text("none"), "From CPU priority");
        assert_eq!(cores_text("cache"), "Cache cores");
        assert_eq!(cores_text("0-3"), "CPUs 0-3");

        let machine = Machine {
            cores: Some([("cache".to_string(), "0-7,16-23".to_string())].into()),
            ..Machine::default()
        };
        let game = Layer {
            nice: Some(Nice::Value(-5)),
            pin_cores: Some("cache".to_string()),
            ..Layer::default()
        };
        let rows = layer_rows(&game, &[], &machine);
        let pin = rows.iter().find(|row| row.title == "Pin to cores").unwrap();
        assert_eq!(pin.value, "Cache cores");
        assert!(
            pin.subtitle.contains("Here: CPUs 0-7,16-23"),
            "{}",
            pin.subtitle
        );
        assert!(
            pin.subtitle.contains("only ranks the cores"),
            "{}",
            pin.subtitle
        );
        let p_cores = Layer {
            pin_cores: Some("p-cores".to_string()),
            ..Layer::default()
        };
        let rows = layer_rows(&p_cores, &[], &machine);
        let pin = rows.iter().find(|row| row.title == "Pin to cores").unwrap();
        assert!(
            pin.subtitle.contains("Skipped on this machine"),
            "{}",
            pin.subtitle
        );
        // inherited: leave alone, from the built-in values
        let rows = layer_rows(&Layer::default(), &[], &machine);
        let nice = rows
            .iter()
            .find(|row| row.title == "CPU priority (nice)")
            .unwrap();
        assert_eq!(nice.value, "Leave alone");

        let row = thread_row(
            "nice",
            &GameSetting {
                set: Some("-5".to_string()),
                restore: vec!["0".to_string(), "2".to_string()],
                threads: 42,
                skipped: None,
                ..GameSetting::default()
            },
        );
        assert_eq!(row.title, "CPU priority (nice) now");
        assert_eq!(row.value, "-5");
        assert_eq!(
            row.subtitle,
            "Set on 42 threads of the game; they go back to 0 or 2 when the game no longer asks for it"
        );
        let row = thread_row(
            "pin_cores",
            &GameSetting {
                skipped: Some(crate::model::Skipped {
                    value: "cache".to_string(),
                    reason: "every L3 cache has the same size".to_string(),
                }),
                ..GameSetting::default()
            },
        );
        assert_eq!(row.value, "Not set");
        assert!(row.subtitle.contains("Cache cores, which is not set here"));
        let row = thread_row(
            "cpu_weight",
            &GameSetting {
                set: Some("1000".to_string()),
                restore: vec!["[not set]".to_string()],
                unit: Some("app-steam@1.scope (user 1000)".to_string()),
                processes: Some(57),
                ..GameSetting::default()
            },
        );
        assert_eq!(row.title, "CPU weight of its unit now");
        assert_eq!(
            row.subtitle,
            "Set on app-steam@1.scope (user 1000), which holds 57 processes; all of them share it; it goes back to [not set]"
        );
        assert_eq!(weight_text(CpuWeight::Value(100)), "100 (default)");
    }

    /// Every row subtitle of `pages`, with where it is.
    fn subtitles(pages: &Pages) -> Vec<(String, String)> {
        let rows = |place: &str, rows: &[Row]| -> Vec<(String, String)> {
            rows.iter()
                .map(|row| (format!("{place}: {}", row.title), row.subtitle.clone()))
                .collect()
        };
        let mut all = Vec::new();
        all.extend(rows("settings right now", &pages.overview.settings));
        all.extend(rows("general profile", &pages.profiles.general));
        all.extend(rows("detection", &pages.profiles.options));
        all.extend(rows("processor", &pages.hardware.processor));
        all.extend(rows("hardware settings", &pages.hardware.settings));
        for card in pages
            .overview
            .games
            .iter()
            .chain(&pages.profiles.regex)
            .chain(&pages.profiles.games)
        {
            all.push((format!("card {}", card.title), card.subtitle.clone()));
            all.extend(rows(&card.title, &card.rows));
        }
        all
    }

    #[test]
    fn subtitles_end_without_a_full_stop_and_take_a_dash_not_a_hyphen() {
        for snapshot in [
            snapshot(STATUS_WITH_GAME, CONFIG),
            snapshot(STATUS_IDLE, FREE_CONFIG),
            socket_snapshot(true),
        ] {
            for (place, subtitle) in subtitles(&pages(&snapshot, 1795951026)) {
                for line in subtitle.lines() {
                    assert!(
                        !line.ends_with('.') || line.ends_with("..."),
                        "{place}: {line:?}"
                    );
                    assert!(!line.contains(" - "), "{place}: {line:?}");
                }
            }
        }
        assert_eq!(
            tidy("Set on the unit - for a game.\nNot changed by GameCore."),
            "Set on the unit \u{2013} for a game\nNot changed by GameCore"
        );
        assert_eq!(tidy("and so on..."), "and so on...");
    }

    #[test]
    fn the_settings_stand_group_by_group_in_one_order_everywhere() {
        // each group in one piece, the groups in their order
        let groups: Vec<Group> = FIELDS.iter().map(|field| field.group()).collect();
        let mut sorted = groups.clone();
        sorted.sort();
        assert_eq!(groups, sorted);
        // the priorities side by side, pinning last among them
        let position = |field| FIELDS.iter().position(|other| *other == field).unwrap();
        assert_eq!(position(Field::IoPriority), position(Field::Nice) + 1);
        assert_eq!(position(Field::PinCores), position(Field::CpuWeight) + 1);
        // every field says what it does, in one line without a full stop
        for field in FIELDS {
            assert!(!field.summary().is_empty() && !field.summary().ends_with('.'));
            assert!(!field.summary().contains('\n'));
        }
        // the settings right now in the same order, under the same names
        let pages = pages(&snapshot(STATUS_WITH_GAME, CONFIG), 0);
        let titles: Vec<&str> = pages
            .overview
            .settings
            .iter()
            .map(|row| row.title.as_str())
            .collect();
        let known: Vec<usize> = titles
            .iter()
            .filter_map(|title| FIELDS.iter().position(|field| field.title() == *title))
            .collect();
        let mut in_order = known.clone();
        in_order.sort();
        assert_eq!(known, in_order, "{titles:?}");
        assert_eq!(setting_title("idle_inhibitor"), "Screen blanking");
    }

    #[test]
    fn a_profile_that_cannot_pin_does_not_show_pinning() {
        let pages = pages(&snapshot(STATUS_IDLE, CONFIG), 0);
        assert!(!pages
            .profiles
            .general
            .iter()
            .any(|row| row.title == "Pin to cores"));
        for card in &pages.profiles.regex {
            assert!(!card.rows.iter().any(|row| row.title == "Pin to cores"));
        }
    }

    #[test]
    fn what_a_field_inherits_is_said_with_its_layer() {
        let general = Layer {
            x3d_mode: Some(config::X3dMode::Frequency),
            ..Layer::default()
        };
        let inherited = config::resolve(&[(Origin::General, &general)]);
        assert_eq!(
            inherited_text(Field::X3dMode, &inherited),
            ("Frequency".to_string(), Origin::General)
        );
        assert_eq!(
            inherited_text(Field::PowerProfile, &inherited),
            ("Performance".to_string(), Origin::Builtin)
        );
    }

    #[test]
    fn where_something_of_the_general_profile_is_named_is_said_in_the_windows_words() {
        let (line, details) =
            named_in_general_profile("Units", &["units"], "/etc/gamecore/config.toml");
        assert_eq!(
            line,
            "Units are named in the configuration file, in the general profile ([default.units])"
        );
        assert!(details.contains("/etc/gamecore/config.toml under [default.units]"));
        assert!(details.contains("services.gamecore.settings.default.units"));
        let (line, _) = named_in_general_profile("Free settings", &["sysfs", "sysctl"], "/x.toml");
        assert!(
            line.ends_with("([default.sysfs], [default.sysctl])"),
            "{line}"
        );
        // the pages the rows link to have the sections
        for ((page, section), text) in [
            (UNITS_DOCS, include_str!("../../docs/quiet.md")),
            (FREE_DOCS, include_str!("../../docs/free-settings.md")),
        ] {
            assert!(
                anchors(text).iter().any(|anchor| anchor == section),
                "docs/{page} has no #{section}"
            );
        }
        // the profiles page says once what [default] is called here
        let pages = pages(&socket_snapshot(true), 0);
        assert!(
            pages
                .profiles
                .source
                .contains("the general profile is [default] there"),
            "{}",
            pages.profiles.source
        );
    }

    #[test]
    fn what_a_profile_sets_itself_is_listed_group_by_group() {
        let layer = Layer {
            x3d_mode: Some(config::X3dMode::Frequency),
            nice: Some(Nice::Value(-5)),
            start: Some("notify-send hi".into()),
            free: [("vm.compaction_proactiveness".to_string(), "0".to_string())].into(),
            ..Layer::default()
        };
        let all = set_here(&layer);
        let set: Vec<(Group, &str, &str)> = all
            .iter()
            .map(|(group, title, value)| (*group, title.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            set,
            [
                (Group::Processor, "X3D mode", "Frequency"),
                (Group::Priorities, "CPU priority (nice)", "-5 (higher)"),
                (Group::Commands, "Start command", "notify-send hi"),
                (Group::Free, "vm.compaction_proactiveness", "0"),
            ]
        );
        assert!(set_here(&Layer::default()).is_empty());
    }

    #[test]
    fn a_setting_right_now_belongs_to_the_group_of_its_field() {
        assert_eq!(setting_group("x3d_mode"), Group::Processor);
        assert_eq!(setting_group("split_lock_mitigate"), Group::Processor);
        assert_eq!(setting_group("power_profile"), Group::Power);
        assert_eq!(setting_group("sched_ext"), Group::Scheduler);
        assert_eq!(setting_group("idle_inhibitor"), Group::Quiet);
        assert_eq!(setting_group("nix-gc.service"), Group::Quiet);
        assert_eq!(setting_group("vm.compaction_proactiveness"), Group::Free);
    }

    #[test]
    fn a_setting_right_now_names_the_profile_its_value_comes_from() {
        let setting = |current: &str, set: Option<&str>, restore: Option<&str>| SettingStatus {
            current: Some(current.to_string()),
            set: set.map(str::to_string),
            restore: restore.map(str::to_string),
            ..SettingStatus::default()
        };
        let row = |value: &str| Row {
            title: "X3D mode".to_string(),
            value: value.to_string(),
            ..Row::default()
        };
        let mut game = Game {
            key: "3400960".to_string(),
            name: "Oaken Tower (Steam 3400960)".to_string(),
            ..Game::default()
        };
        game.why.fields.x3d_mode = Origin::General;
        game.why.fields.free.insert(
            "fstrim.service".to_string(),
            Origin::Game {
                key: "3400960".to_string(),
            },
        );
        let games = [game];

        // a game runs and the general profile set the value
        let line = SettingLine::from_row(
            "x3d_mode",
            &setting("cache", Some("cache"), Some("frequency")),
            &row("Cache"),
            &games,
            None,
        );
        assert_eq!(line.by, "General profile");
        assert!(line.by_gamecore);
        assert_eq!(line.normal, "Frequency");
        assert_eq!(
            line.chain,
            ["Oaken Tower \u{2192} inherits from General profile: Cache"]
        );

        // no game: the system's own value
        let line = SettingLine::from_row(
            "x3d_mode",
            &setting("frequency", None, None),
            &row("Frequency"),
            &[],
            None,
        );
        assert_eq!(line.by, "System");
        assert!(!line.by_gamecore);
        assert_eq!(line.normal, "Frequency");

        // a unit to be frozen that does not run: held, nothing changed it
        let line = SettingLine::from_row(
            "btrfs-scrub@-.service",
            &setting("stopped", Some("frozen"), Some("stopped")),
            &setting_row(
                "btrfs-scrub@-.service",
                &setting("stopped", Some("frozen"), Some("stopped")),
                &Machine::default(),
            ),
            &games,
            None,
        );
        assert_eq!(line.now, "Active (not running)");
        assert_eq!(line.pill.as_ref().unwrap().text, "Nothing to pause");
        assert!(!line.changed, "nothing was paused, nothing changed");
        assert!(line.by_gamecore);

        // a unit that does not run is not running, unless GameCore stopped it
        let unit = Row {
            title: "fstrim.service".to_string(),
            value: "Stopped".to_string(),
            ..Row::default()
        };
        let line = SettingLine::from_row(
            "fstrim.service",
            &setting("stopped", None, None),
            &unit,
            &[],
            None,
        );
        assert_eq!(line.now, "Active (not running)");
        let line = SettingLine::from_row(
            "fstrim.service",
            &setting("stopped", Some("stopped"), Some("running")),
            &unit,
            &games,
            None,
        );
        assert_eq!(line.now, "Stopped by GameCore");
        assert_eq!(line.normal, "Active (running)");
        assert_eq!(line.by, "Oaken Tower");
        assert_eq!(
            line.chain,
            ["Oaken Tower \u{2192} its own profile: Stopped"]
        );
    }

    #[test]
    fn the_map_of_the_cpus_shows_where_games_are_steered_to() {
        let support = Machine {
            cores: Some([("cache".to_string(), "0-1,4-5".to_string())].into()),
            ..Machine::default()
        };
        let status = |mode: &str| Status {
            settings: [(
                "x3d_mode".to_string(),
                SettingStatus {
                    current: Some(mode.to_string()),
                    ..SettingStatus::default()
                },
            )]
            .into(),
            ..Status::default()
        };
        let cache = favoured(&status("cache"), &support, 8).unwrap();
        assert_eq!((cache.cpus, cache.word), (vec![0, 1, 4, 5], "preferred"));
        let clock = favoured(&status("frequency"), &support, 8).unwrap();
        assert_eq!(clock.cpus, [2, 3, 6, 7]);
        // nothing known to steer games: no CPU is said to be better than another
        assert_eq!(favoured(&status("cache"), &Machine::default(), 8), None);
        assert_eq!(favoured(&Status::default(), &support, 8), None);

        // a game pinned to some CPUs has the last word
        let mut pinned = status("cache");
        pinned.games = vec![Game {
            settings: [(
                "pin_cores".to_string(),
                GameSetting {
                    set: Some("2-3".to_string()),
                    ..GameSetting::default()
                },
            )]
            .into(),
            ..Game::default()
        }];
        let pinned = favoured(&pinned, &support, 8).unwrap();
        assert_eq!((pinned.cpus, pinned.word), (vec![2, 3], "pinned"));
    }

    #[test]
    fn a_processor_is_called_by_its_short_name() {
        for (long, short) in [
            (
                "13th Gen Intel(R) Core(TM) i7-13700K",
                "Intel Core i7-13700K",
            ),
            (
                "AMD Ryzen Threadripper 7980X 64-Cores",
                "AMD Ryzen Threadripper 7980X",
            ),
            (
                "AMD Ryzen 9 9950X3D 16-Core Processor",
                "AMD Ryzen 9 9950X3D",
            ),
            (
                "Intel(R) Core(TM) i5-8350U CPU @ 1.70GHz",
                "Intel Core i5-8350U",
            ),
        ] {
            assert_eq!(short_cpu_name(long), short);
        }
    }

    #[test]
    fn the_overview_says_what_the_next_game_gets() {
        let line = |current: &str, planned: &str| {
            SettingLine::from_row(
                "x3d_mode",
                &SettingStatus {
                    current: Some(current.to_string()),
                    ..SettingStatus::default()
                },
                &Row {
                    title: "X3D mode".to_string(),
                    value: capitalized(current),
                    ..Row::default()
                },
                &[],
                Some(planned),
            )
        };
        assert_eq!(line("frequency", "Cache").next.as_deref(), Some("Cache"));
        assert_eq!(
            line("cache", "Cache").next,
            None,
            "it has that value already"
        );
        assert_eq!(line("frequency", "Leave alone").next, None);
    }

    #[test]
    fn the_table_right_now_has_each_games_own_settings_and_what_is_not_applied() {
        let status: Status = serde_json::from_value(serde_json::json!({
            "games": [{
                "key": "3400960", "name": "Oaken Tower (Steam 3400960)", "pids": [1], "since": 0,
                "settings": {
                    "nice": {"skipped": {"value": "-5", "reason":
                        "not with scx_lavd: it decides this itself (it reads the nice value as \
                         a task's weight)"}},
                    "io_priority": {"set": "best-effort/0", "threads": 3, "restore": ["none"]},
                    "sched_ext": {"skipped": {"value": "scx_lavd/auto", "reason":
                        "scx_lavd is not started while ananicy-cpp runs: …"}}
                }
            }],
            "settings": {"sched_ext": {"current": "none"}}
        }))
        .unwrap();
        let table = overview(
            &status,
            None,
            &Machine::default(),
            &Editing::Allowed,
            None,
            0,
        )
        .table;
        let line = |title: &str| table.iter().find(|line| line.title == title).unwrap();
        // the game's own: a line each, in their group
        let nice = line("CPU priority (nice)");
        assert_eq!(nice.group, Some(Group::Priorities));
        assert_eq!(nice.now, "Not applied");
        assert_eq!(nice.by, "Oaken Tower (Steam 3400960)");
        assert_eq!(nice.pill, pill("Decided by scx_lavd", Tone::Neutral));
        assert!(nice.dimmed);
        assert!(
            nice.details[0].starts_with("Set in this profile (-5), not applied: not with scx_lavd")
        );
        assert_eq!(line("I/O priority").by, "Oaken Tower (Steam 3400960)");
        // one of the machine: the line it has, with the game's word on it
        let scheduler = line("sched_ext scheduler");
        assert_eq!(scheduler.pill, pill("Not applied", Tone::Neutral));
        assert!(scheduler
            .details
            .iter()
            .any(|detail| detail.starts_with("Oaken Tower (Steam 3400960): set in its profile (scx_lavd/auto), not applied: scx_lavd is not started")));
        // the chain says it too, with who decides - for each kind of reason
        assert_eq!(
            scheduler.chain,
            [
                "Oaken Tower \u{2192} its profile: scx_lavd/auto \u{2013} not applied \
              (blocked by ananicy-cpp)"
            ]
        );
        for (setting, reason, said) in [
            (
                "nice",
                "not with scx_lavd: it decides this itself (…)",
                "decided by scx_lavd",
            ),
            (
                "nice",
                "scx_bpfland is running (not started by GameCore) and decides this itself (…)",
                "decided by scx_bpfland",
            ),
            (
                "nice",
                "ananicy-cpp sets this for Wow.exe (rule in x.rules); GameCore leaves it alone",
                "decided by ananicy-cpp",
            ),
            (
                "x3d_mode",
                "not while scx_lavd runs: the X3D mode is set before a scheduler starts \
              and kept while it runs (…)",
                "decided by scx_lavd",
            ),
            (
                "sched_ext",
                "scx_lavd is not started while ananicy-cpp runs: …",
                "blocked by ananicy-cpp",
            ),
            (
                "sched_ext",
                "schedulers are managed by scx.service (scxcli), GameCore switches them only \
                 through scx_loader",
                "managed by scx.service",
            ),
            (
                "sched_ext",
                "scx_cosmos is running (not started by GameCore), and not through scx_loader \
                 either (by hand, or by another tool): GameCore does not switch against it",
                "decided by scx_cosmos",
            ),
        ] {
            assert_eq!(
                held_label(setting, reason)
                    .map(|label| label.to_lowercase())
                    .as_deref(),
                Some(said),
                "{reason}"
            );
        }
        assert_eq!(held_label("x3d_mode", "the kernel lacks it"), None);
        // in the order of the groups: the scheduler before the priorities
        let at = |title: &str| table.iter().position(|line| line.title == title).unwrap();
        assert!(at("sched_ext scheduler") < at("CPU priority (nice)"));
    }

    #[test]
    fn what_a_sched_ext_scheduler_decides_itself_is_set_in_the_profile_not_applied() {
        let skipped = |name: &str, value: &str, reason: &str| {
            thread_row(
                name,
                &GameSetting {
                    skipped: Some(crate::model::Skipped {
                        value: value.to_string(),
                        reason: reason.to_string(),
                    }),
                    ..GameSetting::default()
                },
            )
        };
        let nice = skipped(
            "nice",
            "-5",
            "not with scx_lavd: it decides this itself (it reads the nice value as a task's weight)",
        );
        assert!(nice.dimmed);
        assert_eq!(nice.value, "Not applied");
        assert_eq!(nice.pill, pill("Decided by scx_lavd", Tone::Neutral));
        assert_eq!(
            nice.subtitle,
            "Set in this profile (-5), not applied: not with scx_lavd: it decides this itself \
             (it reads the nice value as a task's weight)"
        );
        let x3d = skipped(
            "x3d_mode",
            "cache",
            "not with scx_lavd: it decides this itself",
        );
        assert_eq!(x3d.title, "X3D mode now");
        // a scheduler ananicy-cpp would get in the way of: how to turn it off
        let scheduler = skipped(
            "sched_ext",
            "scx_lavd/auto",
            "scx_lavd is not started while ananicy-cpp runs: ananicy-cpp sets nice for Wow.exe \
             (rule in g.rules), which it reads as a task's weight - turn ananicy-cpp off to use \
             it (docs/ananicy.md)",
        );
        assert_eq!(
            scheduler.pill,
            pill("Blocked by ananicy-cpp", Tone::Neutral)
        );
        assert!(scheduler
            .subtitle
            .starts_with("Set in this profile (scx_lavd/auto), not applied"));
        assert!(
            scheduler.subtitle.ends_with(ANANICY_OFF),
            "{}",
            scheduler.subtitle
        );
    }

    #[test]
    fn what_ananicy_cpp_sets_is_said_and_greyed_with_what_to_do() {
        let skipped = thread_row(
            "nice",
            &GameSetting {
                skipped: Some(crate::model::Skipped {
                    value: "-5".to_string(),
                    reason: "ananicy-cpp sets this for Wow.exe (rule in /etc/ananicy.d/g.rules); \
                             GameCore leaves it alone"
                        .to_string(),
                }),
                ..GameSetting::default()
            },
        );
        assert!(skipped.dimmed);
        assert!(
            skipped
                .subtitle
                .contains("services.ananicy.enable = false;"),
            "{}",
            skipped.subtitle
        );
        assert!(skipped
            .subtitle
            .contains("sudo systemctl disable --now ananicy-cpp"));
        let partly = thread_row(
            "io_priority",
            &GameSetting {
                set: Some("best-effort/0".to_string()),
                threads: 3,
                ananicy: Some(
                    "ananicy-cpp sets this for wineserver (rule in x.rules); GameCore leaves \
                     those processes alone"
                        .to_string(),
                ),
                ..GameSetting::default()
            },
        );
        assert!(
            partly
                .subtitle
                .contains("Ananicy-cpp sets this for wineserver"),
            "{}",
            partly.subtitle
        );
        let machine = Machine {
            ananicy: [(
                "wow.exe".to_string(),
                [(
                    "nice".to_string(),
                    "ananicy-cpp sets this for Wow.exe".to_string(),
                )]
                .into(),
            )]
            .into(),
            ..Machine::default()
        };
        assert!(machine.ananicy_has("Wow.exe", Field::Nice).is_some());
        assert!(machine.ananicy_has("wow.exe", Field::IoPriority).is_none());
    }
}

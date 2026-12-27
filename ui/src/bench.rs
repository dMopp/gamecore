//! The Benchmark page: what it offers to measure, how a running measurement is getting on, the
//! measurements made so far, and MangoHud's configuration. No widgets here.
//!
//! A measurement is `gamecore measure --json …`, run by the window as the user who plays
//! (docs/measuring.md): the command switches the setting through the daemon, reads MangoHud's
//! log, prints its lines for people on stderr and the result as JSON on stdout, and keeps the
//! result in `~/.local/state/gamecore/measurements.json`. The window reads that file, and
//! deletes single entries from it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::backend::{Daemon, Snapshot};
use crate::config::{ScxMode, SCX_NONE, THREADS_KEEP};
use crate::edit::Draft;
use crate::flatpak::Steam;
use crate::mangohud::{self, Change, Found, Target};
use crate::model::Outcome;
use crate::protocol::{Kind, Profile, ProfileList, Source};
use crate::view::{self, Field, Machine, Pill, Row, Tone};

/// The guide, in the version of this program.
pub fn guide(section: &str) -> String {
    let anchor = if section.is_empty() {
        String::new()
    } else {
        format!("#{section}")
    };
    format!(
        "https://github.com/dMopp/gamecore/blob/v{}/docs/measuring.md{anchor}",
        env!("CARGO_PKG_VERSION")
    )
}

/// The sections of docs/measuring.md the page links to.
pub mod section {
    pub const TURN_IT_ON: &str = "2-turn-it-on-for-the-game";
    pub const SETTINGS: &str = "3-check-mangohuds-settings-optional";
    pub const MEASURE: &str = "4-measure";
    pub const KEEP: &str = "5-keep-the-result";
    pub const PROBLEMS: &str = "6-when-it-does-not-work";
    pub const ALL: [&str; 5] = [TURN_IT_ON, SETTINGS, MEASURE, KEEP, PROBLEMS];
}

/// The line that runs a Steam game with MangoHud.
pub const STEAM_OPTION: &str = "mangohud %command%";

// --- The results file ---------------------------------------------------------------------

/// One of the two values of a measurement.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Measured {
    pub label: String,
    /// The settings, in the JSON form of a profile.
    pub settings: Value,
}

/// What a comparison found, as `gamecore measure` writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Better(Side),
    Slightly(Side),
    Same,
    Undecided,
    /// Every stretch ran at this many FPS: a frame-rate limit or V-Sync hid any difference.
    Capped(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    A,
    B,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Comparison {
    /// `mean`, `p99` or `p999`.
    pub measure: String,
    pub a_mean: f64,
    pub b_mean: f64,
    pub a_spread: Option<f64>,
    pub b_spread: Option<f64>,
    /// B against A in percent; negative: B has the shorter frame times.
    pub change: f64,
    /// Half the 95 % interval; None after a single round.
    pub margin: Option<f64>,
    pub rounds: usize,
    pub verdict: Verdict,
}

/// A finished measurement, the fields of `gamecore measure --json` the window shows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Record {
    pub game: String,
    #[serde(default)]
    pub name: String,
    pub when: u64,
    pub setting: String,
    pub a: Measured,
    pub b: Measured,
    #[serde(default)]
    pub settle: u64,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub log: String,
    #[serde(default)]
    pub comparisons: Vec<Comparison>,
    pub verdict: Verdict,
    #[serde(default)]
    pub summary: String,
}

impl Record {
    pub fn side(&self, side: Side) -> &Measured {
        match side {
            Side::A => &self.a,
            Side::B => &self.b,
        }
    }

    /// The value that measured better by a margin worth acting on.
    pub fn winner(&self) -> Option<&Measured> {
        match self.verdict {
            Verdict::Better(side) => Some(self.side(side)),
            _ => None,
        }
    }

    pub fn id(&self) -> RecordId {
        RecordId {
            when: self.when,
            game: self.game.clone(),
            setting: self.setting.clone(),
        }
    }
}

/// Which entry of the file a card is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecordId {
    pub when: u64,
    pub game: String,
    pub setting: String,
}

/// `$XDG_STATE_HOME/gamecore/measurements.json`, else `~/.local/state/…`, as `gamecore
/// measure` keeps it.
pub fn records_path() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let state = var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("gamecore/measurements.json"))
}

/// The results, oldest first as in the file. An entry the window cannot read is passed over.
pub fn read_records(path: &Path) -> Result<Vec<Record>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let entries: Vec<Value> =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

/// Delete one result from the file; every other entry stays exactly as it was.
pub fn forget(path: &Path, id: &RecordId) -> Result<(), String> {
    let say = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    let text = fs::read_to_string(path).map_err(|e| say(&e))?;
    let mut entries: Vec<Value> = serde_json::from_str(&text).map_err(|e| say(&e))?;
    let before = entries.len();
    entries.retain(|entry| {
        !(entry["when"].as_u64() == Some(id.when)
            && entry["game"].as_str() == Some(id.game.as_str())
            && entry["setting"].as_str() == Some(id.setting.as_str()))
    });
    if entries.len() == before {
        return Err("the measurement is not in the file any more".to_string());
    }
    let text = serde_json::to_string_pretty(&entries).unwrap_or_default();
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| say(&e))
}

/// The files the page reads besides the daemon's answers, read by the worker thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    /// `~/.config/MangoHud/MangoHud.conf`.
    pub mangohud: Found,
    /// Flatpak Steam's own `MangoHud.conf`, when Steam is installed as a Flatpak.
    pub flatpak: Option<Found>,
    /// None: there is no home directory to look in.
    pub places: Option<mangohud::Both>,
    pub records: Result<Vec<Record>, String>,
    pub records_path: Option<PathBuf>,
}

impl Default for Local {
    fn default() -> Local {
        Local {
            mangohud: Found::default(),
            flatpak: None,
            places: None,
            records: Ok(Vec::new()),
            records_path: None,
        }
    }
}

impl Local {
    /// Read them, for the user the window runs as.
    pub fn read() -> Local {
        let places = mangohud::Both::of_environment();
        let records_path = records_path();
        Local {
            mangohud: places
                .as_ref()
                .map(|both| mangohud::find(&both.host))
                .unwrap_or_default(),
            flatpak: places
                .as_ref()
                .and_then(|both| both.flatpak.as_ref())
                .map(mangohud::find),
            records: match &records_path {
                Some(path) => read_records(path),
                None => Err("there is no home directory (HOME is not set)".to_string()),
            },
            places,
            records_path,
        }
    }

    /// What is read of one of the files.
    pub fn found(&self, target: Target) -> Option<&Found> {
        match target {
            Target::Host => Some(&self.mangohud),
            Target::FlatpakSteam => self.flatpak.as_ref(),
        }
    }
}

// --- What can be measured -----------------------------------------------------------------

/// A setting the form offers, with the values to choose A and B from.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingChoice {
    /// As `gamecore measure` takes it.
    pub name: String,
    pub title: String,
    /// As `gamecore measure` takes them.
    pub values: Vec<String>,
    /// The values chosen at first.
    pub a: String,
    pub b: String,
}

fn choice(name: &str, title: &str, values: Vec<String>, a: &str, b: &str) -> SettingChoice {
    let pick = |wanted: &str, other: usize| {
        if values.iter().any(|value| value == wanted) {
            wanted.to_string()
        } else {
            values.get(other).cloned().unwrap_or_default()
        }
    };
    SettingChoice {
        name: name.to_string(),
        title: title.to_string(),
        a: pick(a, 0),
        b: pick(b, values.len().saturating_sub(1)),
        values,
    }
}

fn strings<T: ToString>(values: impl IntoIterator<Item = T>) -> Vec<String> {
    values.into_iter().map(|value| value.to_string()).collect()
}

/// Does setting this do something here? Unknown counts as yes; the daemon refuses what it
/// would not write (`not_written`), and says why.
fn works(machine: &Machine, field: Field) -> bool {
    machine
        .support(field)
        .is_none_or(|support| match support.state {
            crate::model::State::Applicable => true,
            crate::model::State::NoEffect => support.forced,
            crate::model::State::NotApplicable => false,
        })
}

/// The settings `gamecore measure` takes that do something on this machine, each with the
/// values a profile could have. `inhibit_idle` is never among them: it changes no frame time.
pub fn setting_choices(machine: &Machine) -> Vec<SettingChoice> {
    let mut list = Vec::new();
    if works(machine, Field::X3dMode) {
        list.push(choice(
            "x3d_mode",
            "X3D mode",
            strings(["cache", "frequency"]),
            "cache",
            "frequency",
        ));
    }
    if works(machine, Field::DisableSplitLock) {
        list.push(choice(
            "disable_split_lock",
            "Split-lock mitigation off",
            strings(["true", "false"]),
            "true",
            "false",
        ));
    }
    if works(machine, Field::PowerProfile) {
        let offered = machine.power_profiles.clone().unwrap_or_else(|| {
            use crate::config::PowerProfile::*;
            vec![PowerSaver, Balanced, Performance]
        });
        list.push(choice(
            "power_profile",
            "Power profile",
            strings(offered),
            "performance",
            "balanced",
        ));
    }
    if works(machine, Field::ScxScheduler) {
        let schedulers = machine.schedulers.clone().unwrap_or_default();
        if !schedulers.is_empty() {
            let mut values = vec![SCX_NONE.to_string()];
            for scheduler in &schedulers {
                values.push(scheduler.clone());
                for mode in machine.modes_of(scheduler).unwrap_or_default() {
                    if *mode != ScxMode::Auto {
                        values.push(format!("{scheduler}/{mode}"));
                    }
                }
            }
            let first = schedulers[0].clone();
            list.push(choice(
                "scx_scheduler",
                "sched_ext scheduler",
                values,
                SCX_NONE,
                &first,
            ));
            list.push(choice(
                "scx_mode",
                "sched_ext mode (of the game's scheduler)",
                strings(ScxMode::ALL),
                "auto",
                "gaming",
            ));
        }
    }
    if works(machine, Field::Nice) {
        let mut values = strings(crate::config::Nice::MIN..=crate::config::Nice::MAX);
        values.push(THREADS_KEEP.to_string());
        list.push(choice("nice", "CPU priority (nice)", values, "-5", "keep"));
    }
    if works(machine, Field::CpuWeight) {
        let mut values = strings([10, 25, 50, 100, 200, 500, 1000, 2000, 5000, 10000]);
        values.push(THREADS_KEEP.to_string());
        list.push(choice(
            "cpu_weight",
            "CPU weight of its unit",
            values,
            "1000",
            "keep",
        ));
    }
    if works(machine, Field::IoPriority) {
        let mut values: Vec<String> = (0..8).map(|level| format!("best-effort/{level}")).collect();
        values.extend((0..8).map(|level| format!("realtime/{level}")));
        values.push("idle".to_string());
        values.push(THREADS_KEEP.to_string());
        list.push(choice(
            "io_priority",
            "I/O priority",
            values,
            "best-effort/0",
            "keep",
        ));
    }
    if works(machine, Field::PinCores) {
        let named: Vec<String> = match &machine.cores {
            Some(cores) => cores.keys().cloned().collect(),
            None => Vec::new(),
        };
        if !named.is_empty() {
            let mut values = named.clone();
            values.push(THREADS_KEEP.to_string());
            list.push(choice(
                "pin_cores",
                "Pin to cores",
                values,
                &named[0],
                "keep",
            ));
        }
    }
    for (name, info) in &machine.free {
        if info.values.is_empty() {
            continue;
        }
        let mut values = info.values.clone();
        if !values.iter().any(|value| value == "keep") {
            values.push("keep".to_string());
        }
        let first = values[0].clone();
        list.push(choice(name, name, values, &first, "keep"));
    }
    list
}

/// Why no measurement can start now; None: it can.
pub fn blocked(snapshot: &Snapshot) -> Option<String> {
    let status = match &snapshot.daemon {
        Daemon::Running(status) => status,
        _ => return Some("Measuring needs the GameCore service; it is not running.".to_string()),
    };
    let Some(hello) = &snapshot.hello else {
        return Some(
            "GameCore runs, but nothing answers on its socket; a measurement switches settings \
             through it."
                .to_string(),
        );
    };
    if !hello.write {
        return Some(format!(
            "Only root and members of the group \u{201c}{}\u{201d} may measure: a measurement \
             switches settings of the running game. After being added to the group, log in again.",
            if hello.write_group.is_empty() {
                "wheel"
            } else {
                &hello.write_group
            }
        ));
    }
    if hello.dry_run {
        return Some(
            "The service runs with --dry-run and changes nothing: both values would be the same."
                .to_string(),
        );
    }
    if status.gamemode.is_some() {
        return Some(
            "Feral GameMode is in use; GameCore changes no setting while it is, so nothing can \
             be measured. Start the game without GameMode."
                .to_string(),
        );
    }
    if status.games.is_empty() {
        return Some("No game is running. Start the game with MangoHud first.".to_string());
    }
    None
}

/// Seconds the page counts down after "Start measuring", to go back to the game before anything
/// is switched or logged (`gamecore measure --delay`).
pub const DELAY: u64 = 5;

/// The arguments of `gamecore` for a measurement.
pub fn arguments(game: &str, setting: &str, a: &str, b: &str, rounds: u32) -> Vec<String> {
    strings([
        "measure",
        "--json",
        "--delay",
        &DELAY.to_string(),
        "--game",
        game,
        "--rounds",
        &rounds.to_string(),
        setting,
        a,
        b,
    ])
}

// --- A running measurement ----------------------------------------------------------------

/// How far a running measurement is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The first value is being set.
    Starting,
    /// The command waits for MangoHud's log.
    WaitingForLog,
    /// Stretches are being measured.
    Measuring,
}

/// A measurement the window started, as its lines tell.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub game: String,
    pub setting: String,
    pub a: String,
    pub b: String,
    pub rounds: usize,
    /// Seconds to settle and measured per stretch; the command's defaults.
    pub settle: u64,
    pub duration: u64,
    pub phase: Phase,
    /// Stretches measured so far; there are two per round.
    pub done: usize,
    /// What the command printed for people.
    pub lines: Vec<String>,
    /// The first stretch ran at a steady common frame rate: the command's note about it.
    pub capped: Option<String>,
    /// The command started MangoHud's log through its control socket.
    pub controlled: bool,
    /// The seconds the countdown said were left in its last line, while it counts down.
    pub countdown: Option<u64>,
}

/// What the command's lines begin with, in src/measure/run.rs.
const WAITING: &str = "No MangoHud log is being written";
const STARTED: &str = "Measuring ";
const STRETCH: &str = "round ";
const CAPPED: &str = "Note: the first stretch ran at a steady";
const CONTROLLED: &str = "Started MangoHud's log through its control socket";
/// `countdown_line` in src/measure/run.rs.
const COUNTDOWN: &str = "Starting in ";

impl Run {
    pub fn new(game: &str, setting: &str, a: &str, b: &str, rounds: usize) -> Run {
        Run {
            game: game.to_string(),
            setting: setting.to_string(),
            a: a.to_string(),
            b: b.to_string(),
            rounds,
            settle: 10,
            duration: 30,
            phase: Phase::Starting,
            done: 0,
            lines: Vec::new(),
            capped: None,
            controlled: false,
            countdown: None,
        }
    }

    pub fn stretches(&self) -> usize {
        self.rounds * 2
    }

    /// Take one line the command printed.
    pub fn take(&mut self, line: &str) {
        // the countdown's line, or the first line after it
        self.countdown = line
            .strip_prefix(COUNTDOWN)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|seconds| seconds.parse().ok());
        if line.starts_with(WAITING) {
            self.phase = Phase::WaitingForLog;
        } else if line.starts_with(STARTED) {
            self.phase = Phase::Measuring;
        } else if line.starts_with(STRETCH) && self.phase == Phase::Measuring {
            self.done = (self.done + 1).min(self.stretches());
        } else if line.starts_with(CONTROLLED) {
            self.controlled = true;
        } else if line.starts_with(CAPPED) {
            self.capped = Some(line.trim_start_matches("Note: ").to_string());
        }
        self.lines.push(line.to_string());
    }

    /// The seconds the countdown has left, `since` seconds after its last line; None once it
    /// is over.
    pub fn countdown_left(&self, since: f64) -> Option<u64> {
        let said = self.countdown?;
        let gone = since.max(0.0).floor() as u64;
        Some(said.saturating_sub(gone)).filter(|left| *left > 0)
    }

    /// How much is done, from 0 to 1; `since` is how many seconds ago the current stretch
    /// began.
    pub fn fraction(&self, since: f64) -> f64 {
        if self.phase != Phase::Measuring || self.stretches() == 0 {
            return 0.0;
        }
        let length = (self.settle + self.duration).max(1) as f64;
        let within = if self.done < self.stretches() {
            (since / length).clamp(0.0, 0.99)
        } else {
            0.0
        };
        ((self.done as f64 + within) / self.stretches() as f64).min(1.0)
    }

    /// What is happening, in a sentence; `key` starts MangoHud's log.
    pub fn status(&self, key: &str) -> String {
        match self.phase {
            Phase::Starting | Phase::WaitingForLog if self.controlled => {
                "MangoHud's log was started through its control socket; waiting for its first \
                 lines \u{2026}"
                    .to_string()
            }
            Phase::Starting => format!("Setting {} = {} \u{2026}", self.setting, self.a),
            Phase::WaitingForLog => format!(
                "Waiting for MangoHud's log: go to the game and press {key}. The measurement \
                 begins as soon as the log is written (it waits up to 2 minutes)."
            ),
            Phase::Measuring if self.done >= self.stretches() => {
                "Working out the result \u{2026}".to_string()
            }
            Phase::Measuring => {
                let round = self.done / 2;
                let second = self.done % 2 == 1;
                // A B, B A, A B …
                let a_first = round.is_multiple_of(2);
                let (letter, value) = if a_first != second {
                    ("A", &self.a)
                } else {
                    ("B", &self.b)
                };
                format!(
                    "Round {} of {}: {letter} {} = {value}. Do not touch anything until it is done.",
                    round + 1,
                    self.rounds,
                    self.setting
                )
            }
        }
    }

    /// The time it takes once the log runs.
    pub fn length_text(&self) -> String {
        length_text(self.rounds, self.settle, self.duration)
    }
}

/// How long `rounds` rounds take once MangoHud logs, as `gamecore measure` says it:
/// `5 min 20 s`.
pub fn length_text(rounds: usize, settle: u64, duration: u64) -> String {
    let seconds = rounds as u64 * 2 * (settle + duration);
    match (seconds / 60, seconds % 60) {
        (0, seconds) => format!("{seconds} s"),
        (minutes, 0) => format!("{minutes} min"),
        (minutes, seconds) => format!("{minutes} min {seconds} s"),
    }
}

/// How a measurement the window started ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// The result, as `gamecore measure --json` printed it.
    Done(Box<Record>),
    /// Stopped with "Cancel": nothing was saved.
    Interrupted,
    /// Why it failed, in the command's words.
    Failed(String),
}

/// What the command's exit, its stdout and its lines for people come to.
pub fn ended(code: Option<i32>, stdout: &str, lines: &[String]) -> Ended {
    match code {
        Some(0) => match serde_json::from_str::<Record>(stdout) {
            Ok(record) => Ended::Done(Box::new(record)),
            Err(error) => {
                Ended::Failed(format!("unexpected answer of 'gamecore measure': {error}"))
            }
        },
        Some(130) => Ended::Interrupted,
        // killed by a signal before it could say anything
        None => Ended::Interrupted,
        Some(_) => {
            // the command's own message begins with its name and may go on for a few lines
            let start = lines
                .iter()
                .rposition(|line| line.starts_with("gamecore: "))
                .unwrap_or(lines.len().saturating_sub(3));
            let text = lines[start..].join("\n");
            let text = text.strip_prefix("gamecore: ").unwrap_or(&text).trim();
            Ended::Failed(if text.is_empty() {
                "the gamecore program failed without a message".to_string()
            } else {
                text.to_string()
            })
        }
    }
}

// --- The page -----------------------------------------------------------------------------

/// One of MangoHud's files as the page shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct FileCard {
    pub target: Target,
    pub title: String,
    pub file: String,
    /// Who reads the file.
    pub reader: String,
    /// MangoHud reads it right now (Flatpak Steam's own file is not read while it gets the
    /// host's folder).
    pub read: bool,
    /// What the file says about logging, one row per key that matters.
    pub settings: Vec<Row>,
    /// What a set-up would change; empty: nothing.
    pub changes: Vec<Change>,
    /// Why the window does not write the file.
    pub refused: Option<String>,
    /// The key that starts and stops the log.
    pub key: String,
    /// A note about files of single games.
    pub others: Option<String>,
    /// The last set-up can be undone.
    pub undo: Option<String>,
}

/// MangoHud as the page shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MangoCard {
    /// Whether MangoHud is installed, as the tip `measuring` of the advice found it (for
    /// Flatpak Steam too).
    pub installed: Row,
    /// The command or configuration line that installs it.
    pub install: Option<String>,
    /// Steam as a Flatpak: whether MangoHud's extension is there.
    pub flatpak: Option<Row>,
    /// The command that installs the extension, when it is missing.
    pub flatpak_install: Option<String>,
    /// How to turn MangoHud on in a game, as (where, launch option).
    pub launch: Vec<(String, String)>,
    /// `~/.config/MangoHud/MangoHud.conf`, and Flatpak Steam's own when it is installed.
    pub files: Vec<FileCard>,
    /// The key that starts the log, in the file games read first.
    pub key: String,
}

/// One past measurement.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultCard {
    pub id: RecordId,
    /// The game's name.
    pub game: String,
    /// What came out, in a few words: "Cache is faster".
    pub headline: String,
    pub title: String,
    pub subtitle: String,
    pub pill: Option<Pill>,
    pub summary: String,
    pub rows: Vec<Row>,
    /// The value that measured better, worth putting into the game's profile.
    pub winner: Option<String>,
    /// The game's profile has that value already, as the running daemon has it.
    pub in_profile: bool,
    /// The frame times of the two values side by side, one pair per measure: drawn as bars.
    pub bars: Vec<Bars>,
}

/// One measure of a result, A and B: what it is, and each value's label and frame time in ms.
#[derive(Debug, Clone, PartialEq)]
pub struct Bars {
    /// `mean`, `p99` or `p999`.
    pub measure: String,
    pub title: String,
    pub a: (String, f64),
    pub b: (String, f64),
    /// The side the measure found better beyond the noise; None: no difference worth a word.
    pub better: Option<Side>,
}

impl Bars {
    /// The measure as a frame rate, as players know it, with the rates of A and B: 1000 / mean
    /// is the average frame rate, 1000 / the 99th percentile the "1 % low".
    pub fn rates(&self) -> (&'static str, f64, f64) {
        let name = match self.measure.as_str() {
            "p99" => "1 % low",
            "p999" => "0.1 % low",
            _ => "Average",
        };
        let rate = |time: f64| if time > 0.0 { 1000.0 / time } else { 0.0 };
        (name, rate(self.a.1), rate(self.b.1))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BenchPage {
    pub mangohud: MangoCard,
    /// The running games, as (key, name).
    pub games: Vec<(String, String)>,
    pub settings: Vec<SettingChoice>,
    pub blocked: Option<String>,
    pub results: Vec<ResultCard>,
    pub results_error: Option<String>,
    /// Where the results are kept.
    pub results_file: String,
}

fn row(title: &str, subtitle: &str, value: &str) -> Row {
    Row {
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        value: value.to_string(),
        ..Row::default()
    }
}

/// MangoHud as the page shows it; the changes are those without `autostart_log`, which the
/// set-up dialog offers.
pub fn mango_card(snapshot: &Snapshot) -> MangoCard {
    let found = &snapshot.bench.mangohud;
    let tip = snapshot
        .advice
        .as_ref()
        .ok()
        .and_then(|advice| advice.tips.iter().find(|tip| tip.id == "measuring"));
    let (installed, install) = match (tip, &snapshot.advice) {
        (Some(tip), _) if tip.outcome == Outcome::Fine => (
            Row {
                pill: Some(Pill {
                    text: "Installed".to_string(),
                    tone: Tone::Good,
                }),
                ..row("MangoHud", &tip.found, "")
            },
            None,
        ),
        (Some(tip), _) => (
            Row {
                pill: Some(Pill {
                    text: "Not found".to_string(),
                    tone: Tone::Warning,
                }),
                ..row(
                    "MangoHud",
                    &match &tip.remedy {
                        Some(remedy) => format!("{} {}", tip.found, remedy.text),
                        None => tip.found.clone(),
                    },
                    "",
                )
            },
            tip.remedy.as_ref().and_then(|remedy| remedy.copy.clone()),
        ),
        (None, Err(error)) => (
            row(
                "MangoHud",
                &format!("Whether it is installed is not known: {error}"),
                "",
            ),
            None,
        ),
        (None, Ok(_)) => (
            row(
                "MangoHud",
                "Whether it is installed is not known: this gamecore does not check it.",
                "",
            ),
            None,
        ),
    };
    let local = &snapshot.bench;
    let steam = local.places.as_ref().and_then(|both| both.steam.clone());
    let mut files = Vec::new();
    if let Some(both) = &local.places {
        let host_dir = &both.host.dir;
        files.push(file_card(
            &local.mangohud,
            &both.host,
            steam.as_ref(),
            host_dir,
        ));
        if let (Some(places), Some(found)) = (&both.flatpak, &local.flatpak) {
            files.push(file_card(found, places, steam.as_ref(), host_dir));
        }
    }
    let mut launch = vec![("Steam".to_string(), STEAM_OPTION.to_string())];
    let (flatpak, flatpak_install) = match &steam {
        None => (None, None),
        Some(steam) => {
            launch.push(("Steam as a Flatpak".to_string(), FLATPAK_OPTION.to_string()));
            let installed = format!(
                "Installed {}. ",
                if steam.user {
                    "for you (--user)"
                } else {
                    "for the system"
                }
            );
            match &steam.extension {
                Some(extension) => (
                    Some(Row {
                        pill: Some(Pill {
                            text: "Extension installed".to_string(),
                            tone: Tone::Good,
                        }),
                        ..row(
                            "Steam as a Flatpak",
                            &format!(
                                "{installed}MangoHud's Flatpak extension is there ({}).",
                                mangohud::tilde(&extension.display().to_string(), &found.home)
                            ),
                            "",
                        )
                    }),
                    None,
                ),
                None => (
                    Some(Row {
                        pill: Some(Pill {
                            text: "Extension missing".to_string(),
                            tone: Tone::Warning,
                        }),
                        ..row(
                            "Steam as a Flatpak",
                            &format!(
                                "{installed}Games in it need MangoHud's Flatpak extension, {}; \
                                 MangoHud on this system does not reach into the sandbox.",
                                crate::flatpak::EXTENSION
                            ),
                            "",
                        )
                    }),
                    Some(steam.install_extension()),
                ),
            }
        }
    };
    MangoCard {
        installed,
        install,
        flatpak,
        flatpak_install,
        launch,
        key: files
            .first()
            .map_or_else(|| mangohud::DEFAULT_TOGGLE.to_string(), |f| f.key.clone()),
        files,
    }
}

/// The launch option that turns MangoHud on in Flatpak Steam: its `PATH` has no `mangohud`
/// (flatpak.rs), the extension's Vulkan layer is turned on by the variable.
pub const FLATPAK_OPTION: &str = "MANGOHUD=1 %command%";

/// One of the files, for the user whose home is `places.home`.
/// `host_dir` is the host's `~/.config/MangoHud`, which Flatpak Steam may get instead of its
/// own folder.
pub fn file_card(
    found: &Found,
    places: &mangohud::Places,
    steam: Option<&Steam>,
    host_dir: &Path,
) -> FileCard {
    let text = found.text();
    let home = &places.home;
    let options = mangohud::options(text);
    let shown = |key: &str, default: &str| {
        options
            .get(key)
            .filter(|value| !value.is_empty())
            .map_or_else(|| format!("{default} (default)"), Clone::clone)
    };
    let tilde = |path: &Path| mangohud::tilde(&path.display().to_string(), home);
    let folder = mangohud::log_folder(text, home);
    // where a game in Flatpak Steam that reads this file writes its log, on this side
    let sandboxed = places
        .sandbox
        .as_ref()
        .map(|steam| steam.on_host(&folder, home))
        .filter(|there| *there != folder);
    let (title, reader, read) = match (places.target, steam) {
        (Target::Host, None) => (
            "MangoHud's settings".to_string(),
            "MangoHud reads this file for every game on this system.".to_string(),
            true,
        ),
        (Target::Host, Some(steam)) if steam.shares_config => (
            "MangoHud's settings".to_string(),
            format!(
                "MangoHud reads this file for every game on this system, and in Flatpak Steam \
                 too, which gets this folder read-only (its permission xdg-config/MangoHud){}.",
                if places.dir.is_dir() {
                    ""
                } else {
                    " once the folder exists"
                }
            ),
            true,
        ),
        (Target::Host, Some(_)) => (
            "MangoHud's settings".to_string(),
            "MangoHud reads this file for every game on this system; Flatpak Steam does not \
             (it has no permission for the folder) and reads its own file below."
                .to_string(),
            true,
        ),
        (Target::FlatpakSteam, steam) => {
            let host = steam.is_some_and(|steam| steam.shares_config && host_dir.is_dir());
            (
                "Flatpak Steam's own settings".to_string(),
                if host {
                    format!(
                        "Not read now: while {} exists, Flatpak Steam gets that folder instead \
                         of this one (its permission xdg-config/MangoHud), so set up the file \
                         above.",
                        tilde(host_dir)
                    )
                } else {
                    "MangoHud in Flatpak Steam reads this file.".to_string()
                },
                !host,
            )
        }
    };
    let settings = vec![
        row(
            "Log",
            "Every frame (0) is what a measurement needs.",
            &format!("log_interval={}", shown("log_interval", "0")),
        ),
        row(
            "Length of a log",
            "0: until it is stopped. A shorter log ends a measurement early.",
            &format!("log_duration={}", shown("log_duration", "0")),
        ),
        row(
            "Folder of the logs",
            &match &sandboxed {
                Some(there) => format!(
                    "Where gamecore measure looks for the log. A game in Flatpak Steam writes \
                     it to {} on this side.",
                    tilde(there)
                ),
                None => "Where gamecore measure looks for the log.".to_string(),
            },
            &tilde(&folder),
        ),
        row(
            "Start of the log",
            "Started by a key, or a few seconds after the game starts (autostart_log).",
            &match options.get("autostart_log").filter(|v| v.as_str() != "0") {
                Some(seconds) => format!("by itself after {seconds} s"),
                None => format!("key {}", mangohud::toggle_key(text)),
            },
        ),
    ];
    FileCard {
        target: places.target,
        title,
        file: tilde(&found.file),
        reader,
        read,
        settings,
        changes: mangohud::changes(text, &places.logs, false),
        refused: found.refused.clone(),
        key: mangohud::toggle_key(text),
        others: (!found.others.is_empty()).then(|| {
            format!(
                "MangoHud reads a file of its own instead of MangoHud.conf for some programs: {}. \
                 Their settings win for those games, and the window does not change them.",
                found.others.join(", ")
            )
        }),
        undo: found.record.as_ref().map(|record| match &record.backup {
            Some(backup) => format!(
                "GameCore changed MangoHud.conf on {}; the file as it was is kept in {}.",
                date_text(record.since),
                tilde(backup)
            ),
            None => format!(
                "GameCore created MangoHud.conf on {}; undoing removes it.",
                date_text(record.since)
            ),
        }),
    }
}

fn percent(value: f64) -> String {
    let sign = if value > 0.0 {
        "+"
    } else if value < 0.0 {
        "\u{2212}"
    } else {
        "\u{b1}"
    };
    format!("{sign}{:.1} %", value.abs())
}

fn measure_title(measure: &str) -> &str {
    match measure {
        "mean" => "Mean frame time",
        "p99" => "99th percentile (1 % low)",
        "p999" => "99.9th percentile (0.1 % low)",
        other => other,
    }
}

fn verdict_pill(record: &Record) -> Option<Pill> {
    let (text, tone) = match record.verdict {
        Verdict::Better(side) => (format!("{} better", record.side(side).label), Tone::Good),
        Verdict::Slightly(_) => ("Too small to matter".to_string(), Tone::Neutral),
        Verdict::Same => ("No difference".to_string(), Tone::Neutral),
        Verdict::Undecided => ("Undecided".to_string(), Tone::Warning),
        Verdict::Capped(rate) => (format!("Capped at {rate} FPS"), Tone::Warning),
    };
    Some(Pill { text, tone })
}

/// Does the game's profile, as the running daemon merges it, have these settings?
fn profile_has(snapshot: &Snapshot, game: &str, settings: &Value) -> bool {
    let Some(effective) = snapshot.effective.get(game) else {
        return false;
    };
    let mut merged = Profile::default();
    merged.set_layer(effective.profile.clone());
    let Ok(profile) = serde_json::to_value(&merged) else {
        return false;
    };
    let Some(settings) = settings.as_object() else {
        return false;
    };
    !settings.is_empty()
        && settings.iter().all(|(key, value)| match value {
            Value::Object(table) => table
                .iter()
                .all(|(name, value)| profile[key][name] == *value),
            value => profile[key] == *value,
        })
}

pub fn result_card(record: &Record, snapshot: &Snapshot) -> ResultCard {
    let game = if record.name.is_empty() {
        record.game.clone()
    } else {
        record.name.clone()
    };
    let mut rows = Vec::new();
    for comparison in &record.comparisons {
        let spread =
            |spread: Option<f64>| spread.map_or("\u{2013}".to_string(), |s| format!("{s:.1} %"));
        let interval = match comparison.margin {
            Some(margin) => format!(
                "B against A {} \u{b1} {:.1} % (95 %)",
                percent(comparison.change),
                margin
            ),
            None => format!("B against A {} in one round", percent(comparison.change)),
        };
        rows.push(row(
            measure_title(&comparison.measure),
            &format!(
                "{interval}; rounds scatter A {}, B {}",
                spread(comparison.a_spread),
                spread(comparison.b_spread)
            ),
            &format!(
                "A {:.2} ms \u{b7} B {:.2} ms",
                comparison.a_mean, comparison.b_mean
            ),
        ));
    }
    let rounds = record.comparisons.first().map_or(0, |c| c.rounds);
    rows.push(row(
        "Rounds",
        &format!(
            "Each value {} s to settle and {} s measured per round.",
            record.settle, record.duration
        ),
        &rounds.to_string(),
    ));
    if !record.log.is_empty() {
        rows.push(Row {
            code: true,
            ..row("MangoHud log", &record.log, "")
        });
    }
    let winner = record.winner();
    let pill = verdict_pill(record);
    ResultCard {
        id: record.id(),
        game: game.to_string(),
        headline: match winner {
            Some(winner) => crate::view::capitalized(&format!("{} is faster", winner.label)),
            None => pill.as_ref().map(|p| p.text.clone()).unwrap_or_default(),
        },
        title: format!(
            "{game}: {} \u{2013} {} against {}",
            record.setting, record.a.label, record.b.label
        ),
        subtitle: date_text(record.when),
        pill,
        summary: record.summary.clone(),
        rows,
        winner: winner.map(|w| w.label.clone()),
        in_profile: winner.is_some_and(|w| profile_has(snapshot, &record.game, &w.settings)),
        bars: record
            .comparisons
            .iter()
            .map(|comparison| Bars {
                measure: comparison.measure.clone(),
                title: measure_title(&comparison.measure).to_string(),
                a: (record.a.label.clone(), comparison.a_mean),
                b: (record.b.label.clone(), comparison.b_mean),
                better: match comparison.verdict {
                    Verdict::Better(side) | Verdict::Slightly(side) => Some(side),
                    _ => None,
                },
            })
            .collect(),
    }
}

pub fn page(snapshot: &Snapshot, machine: &Machine) -> BenchPage {
    let games = match &snapshot.daemon {
        Daemon::Running(status) => status
            .games
            .iter()
            .map(|game| {
                let name = view::game_title(game).unwrap_or_else(|| game.key.clone());
                (game.key.clone(), name)
            })
            .collect(),
        _ => Vec::new(),
    };
    let (results, results_error) = match &snapshot.bench.records {
        Ok(records) => (
            records
                .iter()
                .rev()
                .map(|record| result_card(record, snapshot))
                .collect(),
            None,
        ),
        Err(error) => (Vec::new(), Some(error.clone())),
    };
    BenchPage {
        mangohud: mango_card(snapshot),
        games,
        settings: setting_choices(machine),
        blocked: blocked(snapshot),
        results,
        results_error,
        results_file: snapshot
            .bench
            .records_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
    }
}

// --- Into the game's profile ---------------------------------------------------------------

/// A draft of the game's profile with the value that measured better: the user's own game
/// profile changed, a declarative one overridden, or a new one. The editor opens with it;
/// nothing is saved before the user saves.
pub fn into_profile(record: &Record, list: &ProfileList) -> Result<Draft, String> {
    let winner = record
        .winner()
        .ok_or("no value measured better by a margin worth acting on")?;
    let reference = crate::model::Origin::Game {
        key: record.game.clone(),
    };
    let mut draft = match list.in_effect(&reference) {
        Some(profile) => Draft::edit(profile, list.revision),
        None => {
            let mut draft = Draft::new(Kind::Game, list.revision);
            draft.profile.key = Some(record.game.clone());
            if !record.name.is_empty() {
                draft.profile.name = Some(record.name.clone());
            }
            draft
        }
    };
    let mut profile = serde_json::to_value(&draft.profile).map_err(|e| e.to_string())?;
    let settings = winner
        .settings
        .as_object()
        .ok_or("the measurement names no settings")?;
    for (key, value) in settings {
        match value {
            // a free setting: sysfs, sysctl, units
            Value::Object(table) => {
                let target = &mut profile[key];
                if !target.is_object() {
                    *target = Value::Object(serde_json::Map::new());
                }
                for (name, value) in table {
                    target[name] = value.clone();
                }
            }
            value => profile[key] = value.clone(),
        }
    }
    let merged: Profile = serde_json::from_value(profile).map_err(|e| e.to_string())?;
    draft.profile = Profile {
        source: Source::State,
        shadowed: false,
        order: None,
        template: None,
        ..merged
    };
    Ok(draft)
}

// --- Dates --------------------------------------------------------------------------------

/// A unix time as the local date and time: `2026-11-30 20:15`.
pub fn date_text(when: u64) -> String {
    let time = when as libc::time_t;
    // SAFETY: localtime_r writes only into `tm`, which lives on this stack.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let converted = unsafe { libc::localtime_r(&time, &mut tm) };
    if converted.is_null() {
        return when.to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

#[cfg(test)]
mod tests;

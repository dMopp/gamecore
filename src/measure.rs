//! A/B measurement (`gamecore measure`): switch one setting back and forth under a running
//! game and compare the frame times MangoHud logs, so that a choice such as `cache` against
//! `frequency` rests on a measurement.
//!
//! This file holds what can be worked out without a game: reading MangoHud's CSV log, the
//! figures of a stretch of frames, the comparison of the two values with the noise between
//! rounds, the order of the rounds, and the file the results are kept in. `run.rs` drives a
//! measurement through the daemon's socket (`overrides.set`).
//!
//! The log format follows MangoHud's `src/logging.cpp` (`writeFileHeaders`, `try_log`, read
//! on 2026-11-30 at the master branch, release 0.8.4): a few lines of system information, then
//! a header line that names the columns, then one line per frame (`log_interval = 0`, the
//! default) or per interval, each flushed as it is written. `frametime` is the time of that
//! frame in milliseconds, `elapsed` the nanoseconds since logging began. Columns are found by
//! name, so a release with more or fewer columns reads the same.

pub mod run;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One frame as MangoHud logged it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Nanoseconds since logging began.
    pub elapsed: u64,
    /// The time of the frame in milliseconds.
    pub frametime: f64,
}

/// Follows a MangoHud log as it grows: every call to `read` returns the frames written since
/// the last one. A line that is not finished yet waits for the next call.
pub struct LogReader {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    /// Indices of `frametime` and `elapsed` once the header line has been read.
    columns: Option<(usize, usize)>,
    /// Lines after the header that were not a frame (none in a healthy log).
    pub rejected: usize,
}

impl LogReader {
    pub fn new(path: &Path) -> LogReader {
        LogReader {
            path: path.to_path_buf(),
            offset: 0,
            partial: Vec::new(),
            columns: None,
            rejected: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Has the header line of the frame columns been read?
    pub fn has_header(&self) -> bool {
        self.columns.is_some()
    }

    /// The frames that were added since the last call.
    pub fn read(&mut self) -> io::Result<Vec<Frame>> {
        let mut file = fs::File::open(&self.path)?;
        let length = file.metadata()?.len();
        if length < self.offset {
            return Err(io::Error::other(
                "the log became shorter: it was replaced while it was read",
            ));
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut fresh = Vec::new();
        file.take(length - self.offset).read_to_end(&mut fresh)?;
        self.offset += fresh.len() as u64;
        self.partial.extend_from_slice(&fresh);
        let Some(end) = self.partial.iter().rposition(|byte| *byte == b'\n') else {
            return Ok(Vec::new());
        };
        let complete: Vec<u8> = self.partial.drain(..=end).collect();
        let text = String::from_utf8_lossy(&complete);
        let mut frames = Vec::new();
        for line in text.lines() {
            self.line(line.trim(), &mut frames);
        }
        Ok(frames)
    }

    fn line(&mut self, line: &str, frames: &mut Vec<Frame>) {
        if line.is_empty() {
            return;
        }
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let Some((frametime, elapsed)) = self.columns else {
            let find = |name: &str| fields.iter().position(|field| *field == name);
            if let (Some(frametime), Some(elapsed)) = (find("frametime"), find("elapsed")) {
                self.columns = Some((frametime, elapsed));
            }
            return;
        };
        let frame =
            fields
                .get(frametime)
                .zip(fields.get(elapsed))
                .and_then(|(frametime, elapsed)| {
                    let frametime: f64 = frametime.parse().ok()?;
                    // older releases may print the count in a float form
                    let elapsed = elapsed
                        .parse::<u64>()
                        .ok()
                        .or_else(|| elapsed.parse::<f64>().ok().map(|ns| ns as u64))?;
                    (frametime.is_finite() && frametime > 0.0)
                        .then_some(Frame { elapsed, frametime })
                });
        match frame {
            Some(frame) => frames.push(frame),
            None => self.rejected += 1,
        }
    }
}

/// The figures of a stretch of frames. Frame times in milliseconds; lower is better.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Figures {
    pub frames: usize,
    /// Logged time the stretch covers.
    pub seconds: f64,
    /// Mean frame time; 1000 / mean is the average frame rate.
    pub mean: f64,
    /// The 99th and 99.9th percentile of the frame times: what "1 % low" and "0.1 % low"
    /// frame rates are made of (1000 / p99). None for p99.9 below 1000 frames, where it would
    /// be one or no frame.
    pub p99: f64,
    pub p999: Option<f64>,
    /// The frame times add up to about the time logged: every frame is in the log
    /// (`log_interval = 0`). With an interval the log holds samples, and the percentiles are
    /// those of the samples.
    pub every_frame: bool,
}

/// Fewest frames a stretch must have to count.
pub const MIN_FRAMES: usize = 100;
/// Below this many frames the 99.9th percentile is not given.
const P999_FRAMES: usize = 1000;

/// The nearest-rank percentile of sorted values.
fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

impl Figures {
    /// None when there are fewer than `MIN_FRAMES` frames.
    pub fn of(frames: &[Frame]) -> Option<Figures> {
        if frames.len() < MIN_FRAMES {
            return None;
        }
        let mut times: Vec<f64> = frames.iter().map(|frame| frame.frametime).collect();
        times.sort_by(f64::total_cmp);
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        let span = frames.last()?.elapsed.saturating_sub(frames[0].elapsed) as f64 / 1e6;
        // the first frame ended at the start of the span; the others fill it
        let filled: f64 = frames[1..].iter().map(|frame| frame.frametime).sum();
        let every_frame = span > 0.0 && (0.75..=1.33).contains(&(filled / span));
        Some(Figures {
            frames: frames.len(),
            seconds: span / 1000.0,
            mean,
            p99: percentile(&times, 0.99),
            p999: (times.len() >= P999_FRAMES).then(|| percentile(&times, 0.999)),
            every_frame,
        })
    }
}

/// One of the two values being compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    A,
    B,
}

impl Side {
    pub fn letter(self) -> &'static str {
        match self {
            Side::A => "A",
            Side::B => "B",
        }
    }
}

/// The order of the stretches: A B, B A, A B … Swapping the order every round keeps a slow
/// drift (the machine warming up, a scene getting busier) from favouring either value.
pub fn order(rounds: usize) -> Vec<(usize, Side)> {
    (0..rounds)
        .flat_map(|round| {
            let pair = if round % 2 == 0 {
                [Side::A, Side::B]
            } else {
                [Side::B, Side::A]
            };
            pair.map(|side| (round, side))
        })
        .collect()
}

/// Where one stretch is in the log: its round and value, the `elapsed` of the last frame
/// logged before the value was in place, and of the last frame of the stretch – logged before
/// the next value was asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub round: usize,
    pub side: Side,
    pub start: u64,
    pub end: u64,
}

/// One stretch, measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    pub round: usize,
    pub side: Side,
    pub figures: Option<Figures>,
}

/// Cut the frames into stretches: each runs from its start to its end, and its first `settle`
/// nanoseconds are left out, while the value takes hold. What lies between the end of one and
/// the start of the next, while the daemon switches, belongs to neither.
pub fn stretches(frames: &[Frame], marks: &[Mark], settle: u64) -> Vec<Stretch> {
    marks
        .iter()
        .map(|mark| {
            let from = mark.start.saturating_add(settle);
            let inside: Vec<Frame> = frames
                .iter()
                .filter(|frame| frame.elapsed > from && frame.elapsed <= mark.end)
                .copied()
                .collect();
            Stretch {
                round: mark.round,
                side: mark.side,
                figures: Figures::of(&inside),
            }
        })
        .collect()
}

/// The figure a comparison is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Measure {
    Mean,
    P99,
    P999,
}

impl Measure {
    pub const ALL: [Measure; 3] = [Measure::Mean, Measure::P99, Measure::P999];

    fn of(self, figures: &Figures) -> Option<f64> {
        match self {
            Measure::Mean => Some(figures.mean),
            Measure::P99 => Some(figures.p99),
            Measure::P999 => figures.p999,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Measure::Mean => "mean frame time",
            Measure::P99 => "99th percentile frame time (1 % low)",
            Measure::P999 => "99.9th percentile frame time (0.1 % low)",
        }
    }
}

/// What a comparison says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// The difference is larger than the noise between rounds, and at least `WORTH` percent.
    Better(Side),
    /// Larger than the noise, but under `WORTH` percent: real, too small to matter.
    Slightly(Side),
    /// Within the noise.
    Same,
    /// Fewer than two complete rounds: the noise cannot be told.
    Undecided,
}

/// A difference smaller than this many percent is not worth acting on, even when it is real.
pub const WORTH: f64 = 1.0;

/// The comparison of one figure between A and B.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub measure: Measure,
    /// The figure per complete round, in milliseconds.
    pub a: Vec<f64>,
    pub b: Vec<f64>,
    /// Mean of all rounds.
    pub a_mean: f64,
    pub b_mean: f64,
    /// How much the rounds of each value scatter: standard deviation over mean, in percent.
    pub a_spread: Option<f64>,
    pub b_spread: Option<f64>,
    /// B against A per round, (B − A) / A in percent; negative: B has the shorter frame times.
    pub change: f64,
    /// Half the width of the 95 % confidence interval of `change` (Student's t over the
    /// rounds, paired by round). None with a single round.
    pub margin: Option<f64>,
    pub rounds: usize,
    pub verdict: Verdict,
}

/// The two-sided 97.5 % quantile of Student's t distribution for `df` degrees of freedom.
fn student_t(df: usize) -> f64 {
    const TABLE: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
        2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
        2.052, 2.048, 2.045, 2.042,
    ];
    TABLE.get(df.wrapping_sub(1)).copied().unwrap_or(2.0)
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Sample standard deviation; None for fewer than two values.
fn deviation(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return None;
    }
    let mean = mean(values);
    let sum: f64 = values.iter().map(|value| (value - mean).powi(2)).sum();
    Some((sum / (values.len() - 1) as f64).sqrt())
}

/// Compare A and B on one figure, over the rounds in which both were measured. None when no
/// round is complete or the figure is missing (p99.9 of short stretches).
pub fn compare(stretches: &[Stretch], measure: Measure) -> Option<Comparison> {
    let mut by_round: BTreeMap<usize, (Option<f64>, Option<f64>)> = BTreeMap::new();
    for stretch in stretches {
        let value = stretch.figures.as_ref().and_then(|f| measure.of(f));
        let entry = by_round.entry(stretch.round).or_default();
        match stretch.side {
            Side::A => entry.0 = value,
            Side::B => entry.1 = value,
        }
    }
    let pairs: Vec<(f64, f64)> = by_round
        .values()
        .filter_map(|(a, b)| Some(((*a)?, (*b)?)))
        .collect();
    if pairs.is_empty() {
        return None;
    }
    let a: Vec<f64> = pairs.iter().map(|(a, _)| *a).collect();
    let b: Vec<f64> = pairs.iter().map(|(_, b)| *b).collect();
    let changes: Vec<f64> = pairs.iter().map(|(a, b)| (b - a) / a * 100.0).collect();
    let change = mean(&changes);
    let margin = deviation(&changes)
        .map(|sd| student_t(changes.len() - 1) * sd / (changes.len() as f64).sqrt());
    let winner = if change < 0.0 { Side::B } else { Side::A };
    let verdict = match margin {
        None => Verdict::Undecided,
        Some(margin) if change.abs() <= margin => Verdict::Same,
        Some(_) if change.abs() < WORTH => Verdict::Slightly(winner),
        Some(_) => Verdict::Better(winner),
    };
    let spread = |values: &[f64]| deviation(values).map(|sd| sd / mean(values) * 100.0);
    Some(Comparison {
        measure,
        a_mean: mean(&a),
        b_mean: mean(&b),
        a_spread: spread(&a),
        b_spread: spread(&b),
        rounds: pairs.len(),
        a,
        b,
        change,
        margin,
        verdict,
    })
}

/// One of the two values as it was measured: the words of the command line and the settings
/// the daemon was asked for (the JSON form of a profile).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Value {
    pub label: String,
    pub settings: serde_json::Value,
}

/// A finished measurement, as `gamecore measure --json` prints it and the results file keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The game's key and its name in messages.
    pub game: String,
    pub name: String,
    /// Unix time the measurement finished.
    pub when: u64,
    /// What was switched: a setting name of a profile (`x3d_mode`), or a free setting.
    pub setting: String,
    pub a: Value,
    pub b: Value,
    /// Seconds each value had to settle, and was measured, per stretch.
    pub settle: u64,
    pub duration: u64,
    pub log: String,
    pub stretches: Vec<Stretch>,
    pub comparisons: Vec<Comparison>,
    /// The comparison of the mean frame time decides.
    pub verdict: Verdict,
    /// The outcome in a sentence.
    pub summary: String,
}

fn percent(value: f64) -> String {
    let sign = if value > 0.0 {
        "+"
    } else if value < 0.0 {
        "−"
    } else {
        "±"
    };
    format!("{sign}{:.1} %", value.abs())
}

impl Record {
    pub fn label(&self, side: Side) -> &str {
        match side {
            Side::A => &self.a.label,
            Side::B => &self.b.label,
        }
    }

    /// The comparison of the mean frame time.
    pub fn decisive(&self) -> Option<&Comparison> {
        self.comparisons.iter().find(|c| c.measure == Measure::Mean)
    }

    /// The value that measured better, if one did by a margin worth acting on.
    pub fn winner(&self) -> Option<Side> {
        match self.verdict {
            Verdict::Better(side) => Some(side),
            _ => None,
        }
    }
}

/// The outcome in a sentence, honest about the noise.
pub fn summary(setting: &str, labels: (&str, &str), comparison: Option<&Comparison>) -> String {
    let Some(c) = comparison else {
        return "no complete round: nothing can be said".to_string();
    };
    let name = |side: Side| match side {
        Side::A => labels.0,
        Side::B => labels.1,
    };
    let interval = |c: &Comparison| match c.margin {
        Some(margin) => format!(
            "B against A {} (95 % interval {} to {}, {} rounds)",
            percent(c.change),
            percent(c.change - margin),
            percent(c.change + margin),
            c.rounds
        ),
        None => format!("B against A {} in one round", percent(c.change)),
    };
    match c.verdict {
        Verdict::Better(side) => format!(
            "{setting} = {} measured better: {:.1} % shorter mean frame time, larger than the \
             noise between rounds; {}",
            name(side),
            c.change.abs(),
            interval(c)
        ),
        Verdict::Slightly(side) => format!(
            "{setting} = {} measured a little better, more than the noise, but by {:.1} % \
             only, below the {WORTH:.0} % worth acting on; {}",
            name(side),
            c.change.abs(),
            interval(c)
        ),
        Verdict::Same => format!(
            "no difference larger than the noise between {} and {}; {}",
            labels.0,
            labels.1,
            interval(c)
        ),
        Verdict::Undecided => format!(
            "one complete round only: the noise cannot be told, so nothing can be said; {}",
            interval(c)
        ),
    }
}

/// Where the results are kept: `$XDG_STATE_HOME/gamecore/measurements.json`, else
/// `~/.local/state/gamecore/measurements.json`. Per user: a measurement is of the user's game.
pub fn records_path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|dir| !dir.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })?;
    Some(state.join("gamecore/measurements.json"))
}

/// How many results the file keeps, newest last.
const KEPT: usize = 100;

pub fn read_records(path: &Path) -> Result<Vec<Record>, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Add `record` to the file, keeping the newest `KEPT`.
pub fn save_record(path: &Path, record: &Record) -> Result<(), String> {
    let mut records = read_records(path)?;
    records.push(record.clone());
    let excess = records.len().saturating_sub(KEPT);
    records.drain(..excess);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&records).unwrap_or_default();
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The newest result per game and setting.
pub fn latest(records: &[Record]) -> Vec<&Record> {
    let mut newest: BTreeMap<(&str, &str), &Record> = BTreeMap::new();
    for record in records {
        newest.insert((&record.game, &record.setting), record);
    }
    let mut list: Vec<&Record> = newest.into_values().collect();
    list.sort_by_key(|record| std::cmp::Reverse(record.when));
    list
}

/// MangoHud's own options that matter here, read from its configuration text: one `key=value`
/// per line (`#` starts a comment), or comma-separated as in `MANGOHUD_CONFIG`.
pub fn mangohud_options(text: &str, separator: char) -> BTreeMap<String, String> {
    text.split(separator)
        .filter_map(|line| {
            let line = line.split('#').next()?.trim();
            let (key, value) = line.split_once('=').unwrap_or((line, ""));
            let key = key.trim();
            (!key.is_empty()).then(|| (key.to_string(), value.trim().to_string()))
        })
        .collect()
}

/// The folders MangoHud may write its log to, as far as this user's configuration and the
/// game's environment tell: `output_folder` of every MangoHud configuration file in
/// `config_dir` (`~/.config/MangoHud`), of `MANGOHUD_CONFIGFILE` and `MANGOHUD_CONFIG` in
/// `env`, and the home directory, which MangoHud takes when no folder is set. Only read.
pub fn log_folders(
    config_dir: &Path,
    env: &[BTreeMap<String, String>],
    home: &Path,
) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let mut add = |options: &BTreeMap<String, String>| {
        if let Some(folder) = options.get("output_folder").filter(|f| !f.is_empty()) {
            let folder = match folder.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => PathBuf::from(folder),
            };
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
    };
    for vars in env {
        if let Some(inline) = vars.get("MANGOHUD_CONFIG") {
            add(&mangohud_options(inline, ','));
        }
        if let Some(file) = vars.get("MANGOHUD_CONFIGFILE") {
            if let Ok(text) = fs::read_to_string(file) {
                add(&mangohud_options(&text, '\n'));
            }
        }
    }
    let mut files: Vec<PathBuf> = fs::read_dir(config_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "conf"))
        .collect();
    files.sort();
    for file in files {
        if let Ok(text) = fs::read_to_string(&file) {
            add(&mangohud_options(&text, '\n'));
        }
    }
    let home = home.to_path_buf();
    if !folders.contains(&home) {
        folders.push(home);
    }
    folders
}

/// The log MangoHud is writing now: of the CSV files in `folders` (not the `_summary.csv` it
/// writes at the end), the newest one changed within `fresh` seconds of `now`.
pub fn current_log(folders: &[PathBuf], now: std::time::SystemTime, fresh: u64) -> Option<PathBuf> {
    folders
        .iter()
        .flat_map(|folder| fs::read_dir(folder).into_iter().flatten().flatten())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.ends_with(".csv") && !name.ends_with("_summary.csv")
        })
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            let age = now.duration_since(modified).unwrap_or_default().as_secs();
            (age <= fresh).then(|| (modified, entry.path()))
        })
        .max()
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests;

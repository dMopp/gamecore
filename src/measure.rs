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

pub mod control;
pub mod flatpak;
pub mod reload;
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
    /// Every stretch ran at the same steady frame rate, this many FPS: a frame-rate limit or
    /// V-Sync held the game, and hid any difference (`capped`). Only of a whole measurement.
    Capped(u32),
}

/// A difference smaller than this many percent is not worth acting on, even when it is real.
pub const WORTH: f64 = 1.0;

/// Frame rates a limit or V-Sync commonly holds a game at: refresh rates of displays and the
/// usual limits of games and MangoHud (`fps_limit`).
pub const COMMON_RATES: [u32; 25] = [
    24, 25, 30, 40, 45, 48, 50, 60, 72, 75, 90, 100, 120, 144, 165, 170, 175, 180, 200, 240, 280,
    300, 360, 480, 500,
];
/// A mean frame time this close to 1000/N ms, in percent, is N frames per second. (59.94 Hz,
/// the refresh rate of many displays, is 0.1 % from 60.)
pub const CAP_CLOSE: f64 = 0.5;
/// Stretch means that differ by less than this, in percent, come from a held frame rate: a
/// calm scene of a game that runs free scatters by a few tenths of a percent between rounds.
/// (The first real measurement, held at 60 FPS, scattered by 0.005 %.)
pub const CAP_STEADY: f64 = 0.02;
/// A single stretch this close to 1000/N ms, in percent, is worth a note while the
/// measurement goes on.
pub const CAP_EARLY: f64 = 0.2;

/// The common frame rate `mean` (a frame time in ms) is within `close` percent of.
pub fn common_rate(mean: f64, close: f64) -> Option<u32> {
    COMMON_RATES.into_iter().find(|rate| {
        let held = 1000.0 / f64::from(*rate);
        ((mean - held) / held * 100.0).abs() <= close
    })
}

/// The frame rate the game was held at in every stretch, if it was: all means within
/// `CAP_CLOSE` of the same common rate, or all within `CAP_STEADY` of each other. A measurement
/// of a capped game says nothing: both values reach the cap, whatever they would do without.
pub fn capped(stretches: &[Stretch]) -> Option<u32> {
    let means: Vec<f64> = stretches
        .iter()
        .filter_map(|stretch| stretch.figures.as_ref().map(|figures| figures.mean))
        .collect();
    if means.len() < 2 {
        return None;
    }
    if let Some(rate) = common_rate(means[0], CAP_CLOSE) {
        if means
            .iter()
            .all(|mean| common_rate(*mean, CAP_CLOSE) == Some(rate))
        {
            return Some(rate);
        }
    }
    let low = means.iter().copied().fold(f64::INFINITY, f64::min);
    let high = means.iter().copied().fold(0.0, f64::max);
    ((high / low - 1.0) * 100.0 < CAP_STEADY).then(|| (1000.0 / mean(&means)).round() as u32)
}

/// What a capped measurement says.
pub fn capped_summary(rate: u32) -> String {
    format!(
        "the game ran at a steady {rate} FPS in every stretch, probably a frame-rate limit or \
         V-Sync; turn it off and measure again – a capped game hides any difference"
    )
}

/// The note after the first stretch when it ran at a common frame rate.
pub fn capped_note(rate: u32) -> String {
    format!(
        "Note: the first stretch ran at a steady {rate} FPS – probably a frame-rate limit or \
         V-Sync, which hides any difference. Ctrl+C stops; turn it off and measure again."
    )
}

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
        Verdict::Capped(rate) => capped_summary(rate),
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
/// `env`, and the home directory, which MangoHud takes when no folder is set. With Steam as a
/// Flatpak (`steam`) also what MangoHud in it is told – the configuration it reads, and the
/// environment of a game that runs in it (`FLATPAK_ID`) – and its home directory, each where
/// it is on the host (`flatpak::Steam::on_host`). Only read.
pub fn log_folders(
    config_dir: &Path,
    env: &[BTreeMap<String, String>],
    home: &Path,
    steam: Option<&flatpak::Steam>,
) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let named = |options: &BTreeMap<String, String>| {
        options
            .get("output_folder")
            .filter(|f| !f.is_empty())
            .map(|folder| match folder.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => PathBuf::from(folder),
            })
    };
    let mut add = |folder: PathBuf| {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    };
    let conf_files = |dir: &Path| {
        let mut files: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "conf"))
            .collect();
        files.sort();
        files
    };
    for vars in env {
        // a game in Flatpak Steam names paths as the sandbox has them
        let sandboxed = steam.filter(|_| {
            vars.get("FLATPAK_ID")
                .is_some_and(|id| id == flatpak::STEAM)
        });
        let on_host = |path: PathBuf| match sandboxed {
            Some(steam) => steam.on_host(&path, home),
            None => path,
        };
        if let Some(folder) = vars
            .get("MANGOHUD_CONFIG")
            .and_then(|inline| named(&mangohud_options(inline, ',')))
        {
            add(on_host(folder));
        }
        if let Some(file) = vars.get("MANGOHUD_CONFIGFILE") {
            if let Ok(text) = fs::read_to_string(on_host(PathBuf::from(file))) {
                if let Some(folder) = named(&mangohud_options(&text, '\n')) {
                    add(on_host(folder));
                }
            }
        }
    }
    for file in conf_files(config_dir) {
        if let Ok(text) = fs::read_to_string(&file) {
            if let Some(folder) = named(&mangohud_options(&text, '\n')) {
                add(folder);
            }
        }
    }
    if let Some(steam) = steam {
        for file in conf_files(&steam.config_dir(config_dir)) {
            if let Ok(text) = fs::read_to_string(&file) {
                if let Some(folder) = named(&mangohud_options(&text, '\n')) {
                    add(steam.on_host(&folder, home));
                }
            }
        }
    }
    add(home.to_path_buf());
    if let Some(steam) = steam {
        add(steam.on_host(home, home));
    }
    folders
}

/// Every value of MangoHud's option `key` the game may have: from `MANGOHUD_CONFIG` and
/// `MANGOHUD_CONFIGFILE` of its environment, the configuration files of `config_dir`, and of
/// the folder Flatpak Steam reads (`steam`). Only read.
pub fn configured(
    config_dir: &Path,
    env: &[BTreeMap<String, String>],
    home: &Path,
    steam: Option<&flatpak::Steam>,
    key: &str,
) -> Vec<String> {
    let mut values = Vec::new();
    let mut add = |options: BTreeMap<String, String>| {
        if let Some(value) = options.get(key).filter(|value| !value.is_empty()) {
            if !values.contains(value) {
                values.push(value.clone());
            }
        }
    };
    for vars in env {
        let sandboxed = steam.filter(|_| {
            vars.get("FLATPAK_ID")
                .is_some_and(|id| id == flatpak::STEAM)
        });
        if let Some(inline) = vars.get("MANGOHUD_CONFIG") {
            add(mangohud_options(inline, ','));
        }
        if let Some(file) = vars.get("MANGOHUD_CONFIGFILE") {
            let file = match sandboxed {
                Some(steam) => steam.on_host(Path::new(file), home),
                None => PathBuf::from(file),
            };
            if let Ok(text) = fs::read_to_string(file) {
                add(mangohud_options(&text, '\n'));
            }
        }
    }
    let mut dirs = vec![config_dir.to_path_buf()];
    if let Some(steam) = steam {
        dirs.push(steam.config_dir(config_dir));
    }
    for dir in dirs {
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "conf"))
            .collect();
        files.sort();
        for file in files {
            if let Ok(text) = fs::read_to_string(&file) {
                add(mangohud_options(&text, '\n'));
            }
        }
    }
    values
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

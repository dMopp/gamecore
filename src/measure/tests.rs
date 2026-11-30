use super::*;
use crate::testutil::TempDir;
use std::io::Write;

/// A real log of MangoHud 0.8.4, see tests/fixtures/mangohud/README.md.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mangohud")
        .join(name)
}

const IMMEDIATE: &str = "vkcube-immediate_2026-11-30_08-44-39.csv";
const PLAIN: &str = "vkcube_2026-11-30_08-43-42.csv";
const VERSIONED: &str = "vkcube-versioned_2026-11-30_08-43-52.csv";
const INTERVAL: &str = "vkcube-interval_2026-11-30_08-44-02.csv";
const SUMMARY: &str = "vkcube_2026-11-30_08-43-42_summary.csv";

fn frames_of(name: &str) -> Vec<Frame> {
    let mut reader = LogReader::new(&fixture(name));
    let frames = reader.read().unwrap();
    assert_eq!(reader.rejected, 0, "{name}");
    frames
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6 * b.abs().max(1.0)
}

#[test]
fn every_format_of_mangohud_s_log_is_read_by_the_names_of_its_columns() {
    // plain and with log_versioning: the lines before the header are passed over, the
    // unquoted comma in the GPU name of the system line included
    for name in [PLAIN, VERSIONED] {
        let frames = frames_of(name);
        assert_eq!(frames.len(), 7, "{name}");
        assert!(frames[0].frametime > 16.0 && frames[0].frametime < 17.0);
        assert!(frames.windows(2).all(|w| w[0].elapsed < w[1].elapsed));
    }
    let frames = frames_of(PLAIN);
    assert_eq!(
        frames[0],
        Frame {
            elapsed: 33277537,
            frametime: 16.6233
        }
    );
    assert_eq!(frames_of(IMMEDIATE).len(), 1200);
    assert_eq!(frames_of(INTERVAL).len(), 30);
    // the summary MangoHud writes at the end has no frames
    assert!(frames_of(SUMMARY).is_empty());

    // a release with other columns in another order reads the same
    let dir = TempDir::new("measure-columns");
    let path = dir.path().join("other.csv");
    fs::write(
        &path,
        "elapsed,gpu_load,frametime\n1000,5,16.5\n2000,6,16.7\n",
    )
    .unwrap();
    let frames = LogReader::new(&path).read().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1].frametime, 16.7);
    assert_eq!(frames[1].elapsed, 2000);
}

#[test]
fn a_growing_log_is_followed_and_a_half_written_line_waits() {
    let text = fs::read_to_string(fixture(VERSIONED)).unwrap();
    let dir = TempDir::new("measure-grow");
    let path = dir.path().join("game_2026-11-30_10-00-00.csv");
    let mut file = fs::File::create(&path).unwrap();
    let mut reader = LogReader::new(&path);
    let mut seen = Vec::new();
    // MangoHud flushes line by line; a reader may still come in the middle of one
    for piece in text.as_bytes().chunks(37) {
        file.write_all(piece).unwrap();
        file.flush().unwrap();
        seen.extend(reader.read().unwrap());
    }
    assert!(reader.has_header());
    assert_eq!(seen, frames_of(VERSIONED));
    assert!(reader.read().unwrap().is_empty());

    // a log that is replaced while it is read is not taken for a longer one
    fs::write(&path, "fps,frametime,elapsed\n").unwrap();
    assert!(reader.read().is_err());
}

#[test]
fn the_figures_of_a_real_log_are_the_mean_and_the_nearest_rank_percentiles() {
    let figures = Figures::of(&frames_of(IMMEDIATE)).unwrap();
    // worked out apart from this code, with Python, over the same file
    assert_eq!(figures.frames, 1200);
    assert!(close(figures.mean, 0.411978), "{figures:?}");
    assert!(close(figures.p99, 0.860693), "{figures:?}");
    assert!(close(figures.p999.unwrap(), 1.93329), "{figures:?}");
    assert!(close(figures.seconds, 0.494117879), "{figures:?}");
    assert!(figures.every_frame);

    // too few frames to say anything
    assert_eq!(Figures::of(&frames_of(PLAIN)), None);
    // the 99.9th percentile needs 1000 frames
    let few = Figures::of(&frames_of(IMMEDIATE)[..999]).unwrap();
    assert_eq!(few.p999, None);
}

#[test]
fn a_log_with_an_interval_holds_samples_and_is_told_from_one_with_every_frame() {
    // log_interval=100 repeats the last frame time every 100 ms: the times fill a sixth of
    // the time logged. Repeated to have enough lines, the log keeps its proportions.
    let samples = frames_of(INTERVAL);
    let mut many = Vec::new();
    for copy in 0..5u64 {
        let shift = copy * 3_000_000_000;
        many.extend(samples.iter().map(|frame| Frame {
            elapsed: frame.elapsed + shift,
            frametime: frame.frametime,
        }));
    }
    let figures = Figures::of(&many).unwrap();
    assert!(!figures.every_frame, "{figures:?}");
    assert!(Figures::of(&frames_of(IMMEDIATE)).unwrap().every_frame);
}

#[test]
fn the_rounds_alternate_their_order() {
    use Side::{A, B};
    assert_eq!(order(3), [(0, A), (0, B), (1, B), (1, A), (2, A), (2, B)]);
    assert!(order(0).is_empty());
}

/// Frames of `ms` each, as a game at a steady rate logs them, from `start` for `seconds`,
/// with a small wobble from `seed`.
fn steady(start: u64, seconds: f64, ms: f64, wobble: f64, seed: &mut u64) -> Vec<Frame> {
    let mut frames = Vec::new();
    let mut at = start;
    let end = start + (seconds * 1e9) as u64;
    while at < end {
        // xorshift: the same numbers on every run
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        let unit = (*seed % 10_000) as f64 / 10_000.0 - 0.5;
        let frametime = ms * (1.0 + wobble * unit);
        at += (frametime * 1e6) as u64;
        frames.push(Frame {
            elapsed: at,
            frametime,
        });
    }
    frames
}

/// A whole measurement: `rounds` rounds in the usual order, each value `settle` + `measured`
/// seconds long, A at `a` ms per frame and B at `b` ms, each round `drift` percent slower than
/// the one before, and a wobble per frame. Returns the stretches as `run` cuts them.
fn measured(rounds: usize, a: f64, b: f64, drift: f64, wobble: f64) -> Vec<Stretch> {
    let (settle, measured) = (5.0, 20.0);
    let mut seed = 0x2545_F491_4F6C_DD1D;
    let mut frames = Vec::new();
    let mut marks = Vec::new();
    let mut at = 0;
    for (index, (round, side)) in order(rounds).into_iter().enumerate() {
        let start = at;
        let base = if side == Side::A { a } else { b };
        // the drift goes on within a round, stretch by stretch
        let ms = base * (1.0 + drift / 100.0 * index as f64 / 2.0);
        let stretch = steady(at, settle + measured, ms, wobble, &mut seed);
        at = stretch.last().unwrap().elapsed;
        frames.extend(stretch);
        marks.push(Mark {
            round,
            side,
            start,
            end: at,
        });
        // while the daemon switches: frames of neither value, which must not count
        let between = steady(at, 0.3, 50.0, 0.0, &mut seed);
        at = between.last().unwrap().elapsed;
        frames.extend(between);
    }
    stretches(&frames, &marks, (settle * 1e9) as u64)
}

#[test]
fn stretches_leave_the_settling_time_out() {
    let mut seed = 1;
    // a value that takes hold only after a while: slow frames in the first 2 s
    let mut frames = steady(0, 2.0, 30.0, 0.0, &mut seed);
    let at = frames.last().unwrap().elapsed;
    frames.extend(steady(at, 10.0, 10.0, 0.0, &mut seed));
    let end = frames.last().unwrap().elapsed;
    let mark = Mark {
        round: 0,
        side: Side::A,
        start: 0,
        end,
    };
    let cut = stretches(&frames, &[mark], 3_000_000_000);
    let figures = cut[0].figures.as_ref().unwrap();
    assert!(close(figures.mean, 10.0), "{figures:?}");
    assert!(close(figures.p99, 10.0), "{figures:?}");
    // without settling the slow start is in it
    let all = stretches(&frames, &[mark], 0);
    // and what comes after its end is not
    let early = Mark {
        end: end / 2,
        ..mark
    };
    let half = stretches(&frames, &[early], 3_000_000_000);
    assert!(half[0].figures.as_ref().unwrap().frames < cut[0].figures.as_ref().unwrap().frames);
    assert!(all[0].figures.as_ref().unwrap().mean > 10.5);
}

#[test]
fn a_difference_larger_than_the_noise_is_found_and_named() {
    // B 5 % faster, frames wobbling by ±10 %, the machine drifting 1 % slower per round
    let cut = measured(4, 10.0, 9.5, 1.0, 0.2);
    let mean = compare(&cut, Measure::Mean).unwrap();
    assert_eq!(mean.rounds, 4);
    assert_eq!(mean.verdict, Verdict::Better(Side::B));
    assert!((mean.change + 5.0).abs() < 0.5, "{mean:?}");
    assert!(mean.margin.unwrap() < 1.0, "{mean:?}");
    assert!(mean.a_spread.unwrap() > 0.0);
    let text = summary("x3d_mode", ("cache", "frequency"), Some(&mean));
    assert!(
        text.starts_with("x3d_mode = frequency measured better: 5."),
        "{text}"
    );
    assert!(text.contains("larger than the noise"), "{text}");
    assert!(text.contains("4 rounds"), "{text}");
    // the other way round it is A
    let cut = measured(4, 9.5, 10.0, 1.0, 0.2);
    assert_eq!(
        compare(&cut, Measure::Mean).unwrap().verdict,
        Verdict::Better(Side::A)
    );
}

#[test]
fn without_a_difference_the_answer_is_that_there_is_none() {
    // both values the same; the rounds differ by a few percent at random
    let mut seed = 7u64;
    let mut cut = measured(4, 10.0, 10.0, 0.0, 0.2);
    for stretch in &mut cut {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let noise = 1.0 + ((seed >> 33) % 600) as f64 / 10_000.0 - 0.03;
        let figures = stretch.figures.as_mut().unwrap();
        figures.mean *= noise;
        figures.p99 *= noise;
    }
    let mean = compare(&cut, Measure::Mean).unwrap();
    assert_eq!(mean.verdict, Verdict::Same, "{mean:?}");
    let text = summary("x3d_mode", ("cache", "frequency"), Some(&mean));
    assert!(
        text.starts_with("no difference larger than the noise between cache and frequency"),
        "{text}"
    );
}

#[test]
fn a_real_but_tiny_difference_is_said_to_be_too_small_to_matter() {
    let cut = measured(4, 10.0, 9.95, 0.0, 0.02);
    let mean = compare(&cut, Measure::Mean).unwrap();
    assert_eq!(mean.verdict, Verdict::Slightly(Side::B), "{mean:?}");
    let text = summary("x3d_mode", ("cache", "frequency"), Some(&mean));
    assert!(text.contains("below the 1 % worth acting on"), "{text}");
}

#[test]
fn one_round_cannot_tell_the_noise_and_says_so() {
    let cut = measured(1, 10.0, 9.0, 0.0, 0.2);
    let mean = compare(&cut, Measure::Mean).unwrap();
    assert_eq!(mean.verdict, Verdict::Undecided);
    assert_eq!(mean.margin, None);
    assert!(summary("x", ("a", "b"), Some(&mean)).starts_with("one complete round only"));
    // an unfinished round does not count: its A has no B
    let mut cut = measured(2, 10.0, 9.0, 0.0, 0.2);
    cut.pop();
    assert_eq!(compare(&cut, Measure::Mean).unwrap().rounds, 1);
    assert_eq!(compare(&[], Measure::Mean), None);
    assert_eq!(
        summary("x", ("a", "b"), None),
        "no complete round: nothing can be said"
    );
}

#[test]
fn mangohud_s_folder_is_found_in_its_configuration_and_the_game_s_environment() {
    let dir = TempDir::new("measure-config");
    let home = dir.path().join("home");
    let config = home.join(".config/MangoHud");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("MangoHud.conf"),
        "# logging\nfps_limit=0\noutput_folder = ~/mangologs  # mine\nlog_interval=0\n",
    )
    .unwrap();
    fs::write(config.join("wine-Game.conf"), "output_folder=/games/logs\n").unwrap();
    fs::write(config.join("notes.txt"), "output_folder=/not/this\n").unwrap();
    let own = dir.path().join("own.conf");
    fs::write(&own, "output_folder=/from/configfile\n").unwrap();
    let env = BTreeMap::from([
        (
            "MANGOHUD_CONFIG".to_string(),
            "autostart_log=1,output_folder=/from/env".to_string(),
        ),
        ("MANGOHUD_CONFIGFILE".to_string(), own.display().to_string()),
    ]);
    let folders = log_folders(&config, &[env], &home);
    assert_eq!(
        folders,
        [
            PathBuf::from("/from/env"),
            PathBuf::from("/from/configfile"),
            home.join("mangologs"),
            PathBuf::from("/games/logs"),
            home.clone(),
        ]
    );
    assert_eq!(log_folders(&dir.path().join("none"), &[], &home), [home]);

    let options = mangohud_options("a=1,b , c = x", ',');
    assert_eq!(options["a"], "1");
    assert_eq!(options["b"], "");
    assert_eq!(options["c"], "x");
}

#[test]
fn the_log_being_written_is_the_newest_csv_and_never_a_summary() {
    let dir = TempDir::new("measure-current");
    let folder = dir.path().to_path_buf();
    let now = std::time::SystemTime::now();
    assert_eq!(current_log(std::slice::from_ref(&folder), now, 10), None);
    fs::write(folder.join("game_2026-11-30_10-00-00.csv"), "x").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(folder.join("game_2026-11-30_09-00-00_summary.csv"), "x").unwrap();
    fs::write(folder.join("notes.txt"), "x").unwrap();
    let now = std::time::SystemTime::now();
    assert_eq!(
        current_log(std::slice::from_ref(&folder), now, 10),
        Some(folder.join("game_2026-11-30_10-00-00.csv"))
    );
    // too old to be the one being written
    let later = now + std::time::Duration::from_secs(60);
    assert_eq!(current_log(&[folder], later, 10), None);
}

fn record(game: &str, setting: &str, when: u64, verdict: Verdict) -> Record {
    Record {
        game: game.to_string(),
        name: game.to_string(),
        when,
        setting: setting.to_string(),
        a: Value {
            label: "cache".to_string(),
            settings: serde_json::json!({"x3d_mode": "cache"}),
        },
        b: Value {
            label: "frequency".to_string(),
            settings: serde_json::json!({"x3d_mode": "frequency"}),
        },
        settle: 10,
        duration: 30,
        log: "/home/u/game.csv".to_string(),
        stretches: Vec::new(),
        comparisons: Vec::new(),
        verdict,
        summary: String::new(),
    }
}

#[test]
fn results_are_kept_per_user_newest_last_and_the_latest_per_game_and_setting_counts() {
    let dir = TempDir::new("measure-records");
    let path = dir.path().join("state/gamecore/measurements.json");
    assert!(read_records(&path).unwrap().is_empty());
    save_record(&path, &record("wow.exe", "x3d_mode", 1, Verdict::Same)).unwrap();
    save_record(
        &path,
        &record("wow.exe", "x3d_mode", 2, Verdict::Better(Side::B)),
    )
    .unwrap();
    save_record(&path, &record("427520", "x3d_mode", 3, Verdict::Undecided)).unwrap();
    let records = read_records(&path).unwrap();
    assert_eq!(records.len(), 3);
    let latest = latest(&records);
    assert_eq!(latest.len(), 2);
    assert_eq!((latest[0].game.as_str(), latest[0].when), ("427520", 3));
    assert_eq!(latest[1].winner(), Some(Side::B));
    assert_eq!(latest[1].label(Side::B), "frequency");
    for when in 4..(KEPT as u64 + 10) {
        save_record(&path, &record("wow.exe", "x3d_mode", when, Verdict::Same)).unwrap();
    }
    let records = read_records(&path).unwrap();
    assert_eq!(records.len(), KEPT);
    assert_eq!(records.last().unwrap().when, KEPT as u64 + 9);
    fs::write(&path, "not json").unwrap();
    assert!(read_records(&path).is_err());
}

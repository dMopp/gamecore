use super::*;
use crate::backend::ConfigFile;
use crate::config::{Layer, X3dMode};
use crate::edit::Intent;
use crate::model::{Advice, Status};
use crate::protocol::{Effective, Hello};
use std::collections::BTreeMap;

use crate::flatpak::Steam;

/// alice's places, as the window finds them.
fn alice(steam: Option<Steam>) -> mangohud::Both {
    mangohud::Both::new(
        Path::new("/home/alice"),
        Path::new("/home/alice/.config"),
        Path::new("/home/alice/.local/state"),
        steam,
    )
}

/// Written by the daemon's test `the_results_file_the_window_reads_is_what_this_program_writes`.
const RESULTS: &str = include_str!("../../../tests/fixtures/measure/measurements.json");
const STATUS_WITH_GAME: &str = include_str!("../../tests/fixtures/status-game.json");
const STATUS_IDLE: &str = include_str!("../../tests/fixtures/status-idle.json");
const HARDWARE: &str = include_str!("../../tests/fixtures/hardware-9950x3d.json");
const PROFILES: &str = include_str!("../../tests/fixtures/profiles-list.json");

fn records() -> Vec<Record> {
    let entries: Vec<Value> = serde_json::from_str(RESULTS).unwrap();
    entries
        .into_iter()
        .map(|entry| serde_json::from_value(entry).unwrap())
        .collect()
}

fn snapshot(status: &str, write: bool) -> Snapshot {
    let mut snapshot = Snapshot::without_socket(
        Daemon::Running(serde_json::from_str(status).unwrap()),
        Ok(serde_json::from_str(HARDWARE).unwrap()),
        ConfigFile::Missing,
        Path::new("/etc/gamecore/config.toml"),
    );
    snapshot.hello = Some(Hello {
        protocol: 2,
        write,
        write_group: "wheel".into(),
        ..Hello::default()
    });
    snapshot.profiles = Ok(serde_json::from_str(PROFILES).unwrap());
    snapshot
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let path = std::env::temp_dir().join(format!("gamecore-bench-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    Dir(path)
}

#[test]
fn the_results_file_of_gamecore_measure_is_read() {
    let records = records();
    assert_eq!(records.len(), 2);
    let wow = &records[0];
    assert_eq!(
        (wow.game.as_str(), wow.setting.as_str()),
        ("wow.exe", "x3d_mode")
    );
    assert_eq!(wow.verdict, Verdict::Better(Side::B));
    assert_eq!(wow.winner().unwrap().label, "frequency");
    assert_eq!(
        wow.winner().unwrap().settings,
        serde_json::json!({"x3d_mode": "frequency"})
    );
    assert_eq!(wow.comparisons.len(), 3);
    assert_eq!(records[1].verdict, Verdict::Same);
    assert!(records[1].winner().is_none());

    // a missing file is no result yet; a broken one says where
    let dir = dir("read");
    assert_eq!(read_records(&dir.0.join("none.json")), Ok(Vec::new()));
    fs::write(dir.0.join("broken.json"), "[{").unwrap();
    assert!(read_records(&dir.0.join("broken.json"))
        .unwrap_err()
        .contains("broken.json"));
}

#[test]
fn one_result_is_deleted_and_the_others_stay_as_they_were() {
    let dir = dir("forget");
    let path = dir.0.join("measurements.json");
    fs::write(&path, RESULTS).unwrap();
    let records = records();
    forget(&path, &records[0].id()).unwrap();
    let left: Vec<Value> = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let before: Vec<Value> = serde_json::from_str(RESULTS).unwrap();
    // the entry left is the one of the file, every key of it (stretches too)
    assert_eq!(left, before[1..]);
    assert!(forget(&path, &records[0].id())
        .unwrap_err()
        .contains("not in the file"));
}

#[test]
fn a_result_card_says_which_value_won_by_how_much_and_when() {
    let snapshot = snapshot(STATUS_WITH_GAME, true);
    let card = result_card(&records()[0], &snapshot);
    assert_eq!(
        card.title,
        "World of Warcraft: x3d_mode \u{2013} cache against frequency"
    );
    assert_eq!(card.pill.as_ref().unwrap().text, "frequency better");
    assert_eq!(card.pill.as_ref().unwrap().tone, Tone::Good);
    assert_eq!(card.winner.as_deref(), Some("frequency"));
    assert!(card
        .summary
        .starts_with("x3d_mode = frequency measured better"));
    let mean = &card.rows[0];
    assert_eq!(mean.title, "Mean frame time");
    assert_eq!(mean.value, "A 6.82 ms \u{b7} B 6.52 ms");
    assert!(
        mean.subtitle
            .starts_with("B against A \u{2212}4.4 % \u{b1} 0.2 % (95 %)"),
        "{}",
        mean.subtitle
    );
    assert_eq!(card.rows[3].title, "Rounds");
    assert_eq!(card.rows[3].value, "4");
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d$")
        .unwrap()
        .is_match(&card.subtitle));
    assert!(!card.in_profile);

    // once the game's profile has it, as the daemon merges it, the card says so
    let mut with = snapshot.clone();
    with.effective.insert(
        "wow.exe".to_string(),
        Effective {
            profile: Layer {
                x3d_mode: Some(X3dMode::Frequency),
                ..Layer::default()
            },
            ..Effective::default()
        },
    );
    assert!(result_card(&records()[0], &with).in_profile);

    let same = result_card(&records()[1], &snapshot);
    assert_eq!(same.pill.unwrap().text, "No difference");
    assert_eq!(same.winner, None);
}

#[test]
fn the_value_that_won_goes_into_the_game_profile_through_the_editor() {
    let list: ProfileList = serde_json::from_str(PROFILES).unwrap();
    // the user's own profile of the game: changed in place, everything else in it kept
    let draft = into_profile(&records()[0], &list).unwrap();
    assert_eq!(draft.intent, Intent::Edit);
    assert_eq!(draft.profile.key.as_deref(), Some("wow.exe"));
    assert_eq!(draft.profile.x3d_mode, Some(X3dMode::Frequency));
    assert_eq!(draft.profile.start.as_deref(), Some("notify-send hi"));
    assert_eq!(draft.revision, list.revision);

    // a declarative profile is overridden, a free setting lands in its table
    let mut record = records()[1].clone();
    record.verdict = Verdict::Better(Side::A);
    let draft = into_profile(&record, &list).unwrap();
    assert_eq!(draft.intent, Intent::Override);
    assert_eq!(draft.profile.x3d_mode, Some(X3dMode::Frequency));
    assert_eq!(
        draft.profile.sysctl,
        BTreeMap::from([("vm.compaction_proactiveness".to_string(), "0".to_string())])
    );
    assert_eq!(draft.profile.source, Source::State);

    // no profile yet: a new one, named after the game
    let mut record = records()[0].clone();
    record.game = "3493540".to_string();
    record.name = "Transport Fever 3".to_string();
    let draft = into_profile(&record, &list).unwrap();
    assert_eq!(draft.intent, Intent::New);
    assert_eq!(draft.profile.kind, Kind::Game);
    assert_eq!(draft.profile.name.as_deref(), Some("Transport Fever 3"));
    assert_eq!(draft.profile.x3d_mode, Some(X3dMode::Frequency));

    // nothing measured better: nothing to put in
    assert!(into_profile(&records()[1], &list).is_err());
}

#[test]
fn a_running_measurement_is_followed_by_its_lines() {
    let mut run = Run::new("World of Warcraft", "x3d_mode", "cache", "frequency", 2);
    assert_eq!(
        run.status("Shift_L+F2"),
        "Setting x3d_mode = cache \u{2026}"
    );
    assert_eq!(run.fraction(5.0), 0.0);
    run.take(
        "No MangoHud log is being written (looked for a *.csv changed in the last 5 s in /home/a).",
    );
    assert_eq!(run.phase, Phase::WaitingForLog);
    assert!(run.status("F10").contains("press F10"));
    run.take("Measuring World of Warcraft: x3d_mode = cache (A) against frequency (B)");
    assert_eq!(run.phase, Phase::Measuring);
    assert!(run
        .status("")
        .starts_with("Round 1 of 2: A x3d_mode = cache"));
    // halfway through the first of four stretches of 40 s
    assert!((run.fraction(20.0) - 0.125).abs() < 1e-9);
    run.take("round 1  A cache          4410 frames  mean 6.80 ms (147.1 fps)  99 % 9.91 ms  99.9 % 14.02 ms");
    assert!(run
        .status("")
        .starts_with("Round 1 of 2: B x3d_mode = frequency"));
    run.take("round 1  B frequency      4395 frames  mean 6.82 ms");
    // the second round begins with B
    assert!(run.status("").starts_with("Round 2 of 2: B"));
    run.take("round 2  B frequency      4395 frames  mean 6.82 ms");
    assert!(run.status("").starts_with("Round 2 of 2: A"));
    run.take("round 2  A cache          4410 frames  mean 6.80 ms");
    assert_eq!(run.done, 4);
    assert_eq!(run.fraction(30.0), 1.0);
    assert_eq!(run.status(""), "Working out the result \u{2026}");
    assert_eq!(run.lines.len(), 6);
    assert_eq!(run.length_text(), "2 min 40 s");
    assert_eq!(length_text(4, 10, 30), "5 min 20 s");
    assert_eq!(length_text(3, 10, 30), "4 min");
    assert_eq!(length_text(1, 5, 10), "30 s");
}

#[test]
fn how_a_measurement_ended_comes_from_its_exit_and_its_lines() {
    assert!(
        matches!(ended(Some(0), "", &[]), Ended::Failed(_)),
        "no JSON is no result"
    );
    let one =
        serde_json::to_string(&serde_json::from_str::<Vec<Value>>(RESULTS).unwrap()[0]).unwrap();
    match super::ended(Some(0), &one, &[]) {
        Ended::Done(record) => assert_eq!(record.game, "wow.exe"),
        other => panic!("{other:?}"),
    }
    assert_eq!(super::ended(Some(130), "", &[]), Ended::Interrupted);
    assert_eq!(super::ended(None, "", &[]), Ended::Interrupted);
    let lines: Vec<String> = [
        "Measuring World of Warcraft: x3d_mode = cache (A) against frequency (B)",
        "gamecore: MangoHud's log has not grown for 10 s: logging was stopped",
        "Nothing was saved; the game has its profile again.",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        super::ended(Some(1), "", &lines),
        Ended::Failed(
            "MangoHud's log has not grown for 10 s: logging was stopped\nNothing was saved; \
             the game has its profile again."
                .to_string()
        )
    );
}

#[test]
fn what_can_be_measured_is_what_does_something_here() {
    let snapshot = snapshot(STATUS_WITH_GAME, true);
    let machine = view::machine(&snapshot);
    let choices = setting_choices(&machine);
    let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
    // split-lock mitigation has no effect on this processor; inhibit_idle is never measured
    assert!(names.contains(&"x3d_mode"), "{names:?}");
    assert!(!names.contains(&"disable_split_lock"), "{names:?}");
    assert!(!names.contains(&"inhibit_idle"));
    let x3d = &choices[0];
    assert_eq!((x3d.a.as_str(), x3d.b.as_str()), ("cache", "frequency"));
    let power = choices.iter().find(|c| c.name == "power_profile").unwrap();
    assert_eq!(
        (power.a.as_str(), power.b.as_str()),
        ("performance", "balanced")
    );
    if let Some(nice) = choices.iter().find(|c| c.name == "nice") {
        assert_eq!((nice.a.as_str(), nice.b.as_str()), ("-5", "keep"));
        assert_eq!(nice.values.len(), 41);
    }

    // schedulers with their modes, and a free setting with what the file offers
    let mut machine = machine;
    machine.schedulers = Some(vec!["scx_lavd".to_string()]);
    machine
        .scheduler_modes
        .insert("scx_lavd".to_string(), vec![ScxMode::Auto, ScxMode::Gaming]);
    machine.free.insert(
        "vm.compaction_proactiveness".to_string(),
        crate::free::FreeInfo {
            kind: "sysctl".to_string(),
            values: vec!["0".to_string(), "20".to_string()],
            ..Default::default()
        },
    );
    let choices = setting_choices(&machine);
    let scx = choices.iter().find(|c| c.name == "scx_scheduler").unwrap();
    assert_eq!(scx.values, ["none", "scx_lavd", "scx_lavd/gaming"]);
    assert_eq!((scx.a.as_str(), scx.b.as_str()), ("none", "scx_lavd"));
    let free = choices
        .iter()
        .find(|c| c.name == "vm.compaction_proactiveness")
        .unwrap();
    assert_eq!(free.values, ["0", "20", "keep"]);
    assert_eq!((free.a.as_str(), free.b.as_str()), ("0", "keep"));

    assert_eq!(
        arguments("wow.exe", "nice", "-5", "keep", 4),
        [
            "measure", "--json", "--delay", "5", "--game", "wow.exe", "--rounds", "4", "nice",
            "-5", "keep"
        ]
    );
}

#[test]
fn a_measurement_needs_the_service_the_right_and_a_game() {
    assert_eq!(blocked(&snapshot(STATUS_WITH_GAME, true)), None);
    assert!(blocked(&snapshot(STATUS_WITH_GAME, false))
        .unwrap()
        .contains("group \u{201c}wheel\u{201d}"));
    assert!(blocked(&snapshot(STATUS_IDLE, true))
        .unwrap()
        .starts_with("No game is running"));
    let mut dry = snapshot(STATUS_WITH_GAME, true);
    dry.hello.as_mut().unwrap().dry_run = true;
    assert!(blocked(&dry).unwrap().contains("--dry-run"));
    let mut no_socket = snapshot(STATUS_WITH_GAME, true);
    no_socket.hello = None;
    assert!(blocked(&no_socket).unwrap().contains("socket"));
    let stopped = Snapshot {
        daemon: Daemon::NotRunning,
        ..snapshot(STATUS_IDLE, true)
    };
    assert!(blocked(&stopped).unwrap().contains("not running"));
    let mut gamemode: Status = serde_json::from_str(STATUS_WITH_GAME).unwrap();
    gamemode.gamemode = Some(Default::default());
    let with_gamemode = Snapshot {
        daemon: Daemon::Running(gamemode),
        ..snapshot(STATUS_WITH_GAME, true)
    };
    assert!(blocked(&with_gamemode).unwrap().contains("GameMode"));
}

#[test]
fn the_mangohud_card_says_whether_it_is_installed_and_what_a_set_up_would_change() {
    let mut snapshot = snapshot(STATUS_WITH_GAME, true);
    snapshot.bench.mangohud = Found {
        file: PathBuf::from("/home/alice/.config/MangoHud/MangoHud.conf"),
        text: Some("fps\nlog_interval=100\ntoggle_logging=F10\n".to_string()),
        others: vec!["wine-wow.conf".to_string()],
        home: PathBuf::from("/home/alice"),
        ..Found::default()
    };
    snapshot.bench.places = Some(alice(None));
    snapshot.advice = Ok(serde_json::from_value::<Advice>(serde_json::json!({
        "tips": [{"id": "measuring", "title": "MangoHud", "outcome": "fine",
                  "found": "MangoHud is installed (/usr/bin/mangohud)"}]
    }))
    .unwrap());
    let card = mango_card(&snapshot);
    assert_eq!(card.installed.pill.as_ref().unwrap().text, "Installed");
    assert_eq!(
        card.installed.subtitle,
        "MangoHud is installed (/usr/bin/mangohud)"
    );
    assert_eq!(card.key, "F10");
    assert_eq!(card.files.len(), 1);
    assert_eq!(card.flatpak, None);
    assert_eq!(
        card.launch,
        [("Steam".to_string(), "mangohud %command%".to_string())]
    );
    let file = &card.files[0];
    assert_eq!(file.file, "~/.config/MangoHud/MangoHud.conf");
    assert!(file.read);
    let lines: Vec<String> = file.changes.iter().map(Change::line).collect();
    assert_eq!(
        lines,
        [
            "log_interval=100 \u{2192} log_interval=0",
            "output_folder=/home/alice/mangologs (new line)",
            "control=mangohud-%p (new line)"
        ]
    );
    assert_eq!(file.settings[0].value, "log_interval=100");
    assert_eq!(file.settings[1].value, "log_duration=0 (default)");
    assert_eq!(file.settings[2].value, "/home/alice");
    assert_eq!(file.settings[3].value, "key F10");
    assert!(file.others.clone().unwrap().contains("wine-wow.conf"));
    assert_eq!(file.undo, None);

    // not installed: the line that installs it, to copy
    snapshot.advice = Ok(serde_json::from_value::<Advice>(serde_json::json!({
        "tips": [{"id": "measuring", "title": "MangoHud", "outcome": "hint",
                  "found": "MangoHud is not installed.",
                  "remedy": {"text": "Install it.",
                             "copy": "environment.systemPackages = [ pkgs.mangohud ];"}}]
    }))
    .unwrap());
    let card = mango_card(&snapshot);
    assert_eq!(card.installed.pill.unwrap().text, "Not found");
    assert_eq!(
        card.install.as_deref(),
        Some("environment.systemPackages = [ pkgs.mangohud ];")
    );
    // an advice that could not be asked says so
    snapshot.advice = Err("no answer".to_string());
    assert!(mango_card(&snapshot)
        .installed
        .subtitle
        .contains("not known: no answer"));
}

#[test]
fn the_page_lists_the_running_games_and_the_results_newest_first() {
    let mut snapshot = snapshot(STATUS_WITH_GAME, true);
    snapshot.bench.records = Ok(records());
    let page = page(&snapshot, &view::machine(&snapshot));
    assert_eq!(page.games.len(), 1);
    assert_eq!(page.games[0].0, "3493540");
    assert_eq!(page.blocked, None);
    assert_eq!(page.results.len(), 2);
    assert_eq!(page.results[0].id.game, "427520", "newest first");
    snapshot.bench.records = Err("broken".to_string());
    let page = super::page(&snapshot, &view::machine(&snapshot));
    assert_eq!(page.results_error.as_deref(), Some("broken"));
}

/// The headings of a Markdown page as GitHub makes anchors of them.
fn anchors(markdown: &str) -> Vec<String> {
    markdown
        .lines()
        .filter_map(|line| line.strip_prefix('#'))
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
fn every_section_of_the_guide_the_page_links_to_is_there() {
    let page = include_str!("../../../docs/measuring.md");
    let headings = anchors(page);
    for section in section::ALL {
        assert!(
            headings.iter().any(|heading| heading == section),
            "docs/measuring.md has no heading for #{section}"
        );
    }
    assert_eq!(
        guide(section::MEASURE),
        format!(
            "https://github.com/dMopp/gamecore/blob/v{}/docs/measuring.md#4-measure",
            env!("CARGO_PKG_VERSION")
        )
    );
}

fn flatpak_steam(home: &Path, extension: bool) -> Steam {
    Steam {
        user: false,
        extension: extension.then(|| {
            PathBuf::from("/var/lib/flatpak/runtime/org.freedesktop.Platform.VulkanLayer.MangoHud")
        }),
        shares_config: true,
        persists_home: true,
        app_dir: home.join(".var/app/com.valvesoftware.Steam"),
    }
}

#[test]
fn with_steam_as_a_flatpak_both_files_are_shown_and_who_reads_which() {
    let mut snapshot = snapshot(STATUS_WITH_GAME, true);
    let home = Path::new("/home/alice");
    let steam = flatpak_steam(home, false);
    let both = alice(Some(steam.clone()));
    snapshot.bench.mangohud = Found {
        file: both.host.file(),
        home: home.to_path_buf(),
        ..Found::default()
    };
    snapshot.bench.flatpak = Some(Found {
        file: both.flatpak.as_ref().unwrap().file(),
        text: Some("fps\n".to_string()),
        home: home.to_path_buf(),
        ..Found::default()
    });
    snapshot.bench.places = Some(both);
    let card = mango_card(&snapshot);
    assert_eq!(
        card.launch,
        [
            ("Steam".to_string(), "mangohud %command%".to_string()),
            (
                "Steam as a Flatpak".to_string(),
                "MANGOHUD=1 %command%".to_string()
            ),
        ]
    );
    let flatpak = card.flatpak.as_ref().unwrap();
    assert_eq!(flatpak.pill.as_ref().unwrap().text, "Extension missing");
    assert_eq!(
        card.flatpak_install.as_deref(),
        Some("flatpak install flathub org.freedesktop.Platform.VulkanLayer.MangoHud")
    );

    assert_eq!(card.files.len(), 2);
    let (host, own) = (&card.files[0], &card.files[1]);
    assert_eq!(host.target, Target::Host);
    assert!(
        host.reader.contains("in Flatpak Steam too"),
        "{}",
        host.reader
    );
    assert!(
        host.reader.contains("once the folder exists"),
        "{}",
        host.reader
    );
    // the host's file names no folder: a game in Flatpak Steam writes to its home there
    assert_eq!(host.settings[2].value, "/home/alice");
    assert!(
        host.settings[2]
            .subtitle
            .contains("~/.var/app/com.valvesoftware.Steam on this side"),
        "{}",
        host.settings[2].subtitle
    );
    assert_eq!(own.target, Target::FlatpakSteam);
    assert_eq!(
        own.file,
        "~/.var/app/com.valvesoftware.Steam/config/MangoHud/MangoHud.conf"
    );
    // without ~/.config/MangoHud (none in this test) it reads its own
    assert!(own.read, "{}", own.reader);
    assert_eq!(
        own.changes.iter().map(Change::line).collect::<Vec<_>>(),
        [
            "output_folder=/home/alice/.var/app/com.valvesoftware.Steam/mangologs (new line)",
            "control=mangohud-%p (new line)"
        ]
    );

    // with the extension, nothing to install; the host's folder there: its own is not read
    let dir = std::env::temp_dir().join(format!("gamecore-bench-flatpak-{}", std::process::id()));
    let home = dir.join("home");
    fs::create_dir_all(home.join(".config/MangoHud")).unwrap();
    let steam = flatpak_steam(&home, true);
    let both = mangohud::Both::new(
        &home,
        &home.join(".config"),
        &home.join(".local/state"),
        Some(steam),
    );
    snapshot.bench.mangohud = mangohud::find(&both.host);
    snapshot.bench.flatpak = both.flatpak.as_ref().map(mangohud::find);
    snapshot.bench.places = Some(both);
    let card = mango_card(&snapshot);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(card.flatpak_install, None);
    assert_eq!(
        card.flatpak.unwrap().pill.unwrap().text,
        "Extension installed"
    );
    assert!(!card.files[0].reader.contains("once the folder exists"));
    assert!(!card.files[1].read);
    assert!(
        card.files[1].reader.starts_with("Not read now"),
        "{}",
        card.files[1].reader
    );
}

#[test]
fn a_measurement_held_at_a_frame_rate_says_so_and_proposes_nothing() {
    let mut record = records()[1].clone();
    record.verdict = serde_json::from_value(serde_json::json!({"capped": 60})).unwrap();
    record.summary = "the game ran at a steady 60 FPS in every stretch, probably a frame-rate \
                      limit or V-Sync; turn it off and measure again – a capped game hides any \
                      difference"
        .to_string();
    assert_eq!(record.verdict, Verdict::Capped(60));
    assert!(record.winner().is_none());
    let card = result_card(&record, &snapshot(STATUS_WITH_GAME, true));
    let pill = card.pill.unwrap();
    assert_eq!(
        (pill.text.as_str(), pill.tone),
        ("Capped at 60 FPS", Tone::Warning)
    );
    assert_eq!(card.winner, None);
    assert!(card.summary.contains("turn it off and measure again"));

    // the command's note after the first stretch
    let mut run = Run::new(
        "World of Warcraft",
        "scx_scheduler",
        "scx_lavd/gaming",
        "none",
        4,
    );
    run.take("Measuring World of Warcraft: scx_scheduler = scx_lavd/gaming (A) against none (B)");
    run.take("round 1  A scx_lavd/gaming   1801 frames  mean 16.67 ms (60.0 fps)");
    assert_eq!(run.capped, None);
    run.take(
        "Note: the first stretch ran at a steady 60 FPS – probably a frame-rate limit or \
         V-Sync, which hides any difference. Ctrl+C stops; turn it off and measure again.",
    );
    assert!(run
        .capped
        .as_deref()
        .unwrap()
        .starts_with("the first stretch ran at a steady 60 FPS"));
    assert_eq!(run.done, 1, "a note is no stretch");
}

#[test]
fn a_log_started_through_the_control_socket_needs_no_key() {
    let mut run = Run::new("World of Warcraft", "x3d_mode", "cache", "frequency", 2);
    run.take("Started MangoHud's log through its control socket mangohud-17 (MangoHud 0.8.4).");
    assert!(run.controlled);
    assert!(run
        .status("Shift_L+F2")
        .starts_with("MangoHud's log was started"));
    assert!(!run.status("Shift_L+F2").contains("press"));
    run.take("Measuring World of Warcraft: x3d_mode = cache (A) against frequency (B)");
    assert!(run.status("").starts_with("Round 1 of 2"));
}

#[test]
fn the_countdown_is_followed_second_by_second() {
    let mut run = Run::new("World of Warcraft", "x3d_mode", "cache", "frequency", 2);
    assert_eq!(run.countdown_left(0.0), None);
    run.take("Starting in 5 s – switch to the game.");
    assert_eq!(run.countdown_left(0.0), Some(5));
    assert_eq!(run.countdown_left(0.9), Some(5));
    assert_eq!(run.countdown_left(2.1), Some(3));
    run.take("Starting in 1 s – switch to the game.");
    assert_eq!(run.countdown_left(0.5), Some(1));
    assert_eq!(run.countdown_left(1.0), None, "over after its last second");
    // the next line ends it at once
    run.take("Started MangoHud's log through its control socket mangohud-17.");
    assert_eq!(run.countdown_left(0.0), None);
    assert_eq!(run.done, 0, "a countdown line is no stretch");
}

#[test]
fn a_result_is_told_as_frame_rates() {
    let records = records();
    let card = result_card(&records[0], &snapshot(STATUS_IDLE, true));
    assert_eq!(card.headline, "Frequency is faster");
    assert_eq!(card.game, "World of Warcraft");
    let rates: Vec<_> = card
        .bars
        .iter()
        .map(|bars| {
            let (name, a, b) = bars.rates();
            (name, a.round(), b.round())
        })
        .collect();
    assert_eq!(rates[0], ("Average", 147.0, 153.0));
    assert_eq!((rates[1].0, rates[2].0), ("1 % low", "0.1 % low"));
    // no difference: the headline claims none
    let same = result_card(&records[1], &snapshot(STATUS_IDLE, true));
    assert_eq!(
        (same.headline.as_str(), same.winner),
        ("No difference", None)
    );
}

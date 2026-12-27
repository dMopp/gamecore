//! The real window under a headless compositor: it is started once and led through the states
//! it has to cope with. What it shows is read from the lines it prints with GAMECORE_UI_TRACE
//! (one `state …` line per answer it has put on screen, one `alive` line every 250 ms from
//! its main loop).
//!
//! Needs the headless Wayland compositor `weston` on PATH. Without it the test says so and
//! passes, so that a build without a compositor (a package build, for one) does not fail.

#[path = "support/mock.rs"]
mod mock;

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use gamecore_ui::config::{self, Config, PowerProfile};
use gamecore_ui::protocol::{Kind, PowerForm, Profile, Source};
use mock::{Mock, Mode};

const IDLE: &str = include_str!("fixtures/status-idle.json");
const GAME: &str = include_str!("fixtures/status-game.json");
const HARDWARE: &str = include_str!("fixtures/hardware-9950x3d.json");

/// A `gamecore` that answers from files next to it, and hangs while a file `hang` exists.
const FAKE_GAMECORE: &str = r#"#!/bin/sh
dir=$(dirname "$0")
[ -e "$dir/hang" ] && sleep 600
case "$1" in
  status) [ -f "$dir/../run/status.json" ] || { echo "gamecore: no status - is the gamecore service running?" >&2; exit 1; }
          cat "$dir/../run/status.json" ;;
  hardware) cat "$dir/hardware.json" ;;
esac
"#;

struct Session {
    dir: PathBuf,
    weston: Child,
    /// A session bus of the test's own, for the window's actions; None: the window has none.
    bus: Option<Child>,
    app: Child,
    lines: Receiver<(Instant, String)>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.app.kill();
        let _ = self.app.wait();
        let _ = self.weston.kill();
        let _ = self.weston.wait();
        if let Some(bus) = &mut self.bus {
            let _ = bus.kill();
            let _ = bus.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn on_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
    })
}

impl Session {
    fn start(name: &str, weston: &Path, dbus_daemon: Option<&Path>) -> Session {
        // short, because a socket path has to fit into 107 bytes
        let dir = PathBuf::from(format!("/tmp/gc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["bin", "run", "xdg"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        fs::set_permissions(dir.join("xdg"), fs::Permissions::from_mode(0o700)).unwrap();
        let fake = dir.join("bin/gamecore");
        fs::write(&fake, FAKE_GAMECORE).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("bin/hardware.json"), HARDWARE).unwrap();
        fs::write(
            dir.join("config.toml"),
            "[games.427520]\nname = \"Factorio\"\n",
        )
        .unwrap();

        let weston = Command::new(weston)
            .args([
                "--backend=headless",
                "--socket=gc-smoke",
                "--width=1000",
                "--height=900",
            ])
            .env("XDG_RUNTIME_DIR", dir.join("xdg"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("cannot start weston");
        let socket = dir.join("xdg/gc-smoke");
        let started = Instant::now();
        while !socket.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "weston did not come up"
            );
            thread::sleep(Duration::from_millis(50));
        }

        let path = format!(
            "{}:{}",
            dir.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let bus = dbus_daemon.map(|program| {
            // no folder of services: nothing of the desktop is started on it
            let conf = dir.join("bus.conf");
            fs::write(
                &conf,
                format!(
                    "<busconfig><type>session</type><listen>unix:path={}</listen>\
                     <policy context=\"default\"><allow send_destination=\"*\"/>\
                     <allow receive_sender=\"*\"/>\
                     <allow own=\"*\"/></policy></busconfig>",
                    dir.join("bus").display()
                ),
            )
            .unwrap();
            let bus = Command::new(program)
                .arg("--nofork")
                .arg("--config-file")
                .arg(&conf)
                .stdout(Stdio::null())
                .spawn()
                .expect("cannot start dbus-daemon");
            wait_until("the session bus", || dir.join("bus").exists());
            bus
        });
        let mut app = Command::new(env!("CARGO_BIN_EXE_gamecore-ui"));
        app.arg("--socket")
            .arg(dir.join("run/gamecore.sock"))
            .arg("--config")
            .arg(dir.join("config.toml"))
            .env("XDG_RUNTIME_DIR", dir.join("xdg"))
            .env("WAYLAND_DISPLAY", "gc-smoke")
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("GTK_A11Y", "none")
            .env("GSETTINGS_BACKEND", "memory")
            .env("HOME", &dir)
            .env("RUNTIME_DIRECTORY", dir.join("run"))
            .env("PATH", path)
            .env("GAMECORE_UI_TRACE", "1")
            // the window's choices go to the test's folder, never to the user's
            .env("GAMECORE_UI_CHOICES", dir.join("window.json"))
            // no session bus: the test must not meet a GameCore window that is really open
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DISPLAY")
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if bus.is_some() {
            app.env("DBUS_SESSION_BUS_ADDRESS", bus_address(&dir));
        }
        let mut app = app.spawn().expect("cannot start gamecore-ui");
        let (sender, lines) = mpsc::channel();
        let output = app.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if sender.send((Instant::now(), line)).is_err() {
                    break;
                }
            }
        });
        Session {
            dir,
            weston,
            bus,
            app,
            lines,
        }
    }

    /// Wait until the window shows a state whose line contains every one of `parts`. Returns
    /// the longest pause between two signs of life of the main loop on the way there.
    fn expect(&mut self, what: &str, parts: &[&str]) -> Duration {
        let deadline = Instant::now() + Duration::from_secs(25);
        let (mut last_alive, mut longest, mut last_state) =
            (None::<Instant>, Duration::ZERO, String::new());
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok((at, line)) = self.lines.recv_timeout(remaining) else {
                let exited = self.app.try_wait().ok().flatten();
                panic!("{what}: never shown. Last state: {last_state:?}; the window exited: {exited:?}");
            };
            if line == "alive" {
                if let Some(before) = last_alive {
                    longest = longest.max(at.duration_since(before));
                }
                last_alive = Some(at);
            } else if line.starts_with("state ") {
                if parts.iter().all(|part| line.contains(part)) {
                    return longest;
                }
                last_state = line;
            }
        }
    }

    /// The number after `at=` in the next line that begins with `start`.
    fn place(&mut self, start: &str) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (_, line) = self
                .lines
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("the window never said {start:?}"));
            let at = line.strip_prefix(start).and_then(|rest| {
                rest.split_whitespace()
                    .find_map(|part| part.strip_prefix("at="))
            });
            if let Some(at) = at {
                return at.parse().unwrap();
            }
        }
    }

    /// What a click does, through the window's actions.
    fn act(&self, action: &str, parameter: Option<&str>) {
        let done = Command::new("gdbus")
            .args(["call", "--session", "--dest", "io.github.dmopp.GameCore"])
            .args(["--object-path", "/io/github/dmopp/GameCore/window/1"])
            .args(["--method", "org.gtk.Actions.Activate", action])
            .arg(parameter.map_or("[]".to_string(), |text| format!("[<'{text}'>]")))
            .arg("{}")
            .env("DBUS_SESSION_BUS_ADDRESS", bus_address(&self.dir))
            .output()
            .expect("cannot start gdbus");
        assert!(
            done.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

fn bus_address(dir: &Path) -> String {
    format!("unix:path={}", dir.join("bus").display())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "never happened: {what}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// What the window sent the daemon to check last: the key of the profile and its scheduler.
fn last_checked(daemon: &Mock) -> (String, String) {
    let sent = daemon.calls("profiles.check").pop().unwrap_or_default();
    let text = |name: &str| sent["profile"][name].as_str().unwrap_or("-").to_string();
    (text("key"), text("scx_scheduler"))
}

#[test]
fn what_is_not_saved_in_the_editor_beside_the_profiles_is_never_lost_unasked() {
    let (Some(weston), Some(dbus_daemon), Some(_)) =
        (on_path("weston"), on_path("dbus-daemon"), on_path("gdbus"))
    else {
        eprintln!("skipped: this test needs `weston`, `dbus-daemon` and `gdbus` on PATH.");
        return;
    };
    let mut session = Session::start("editor", &weston, Some(&dbus_daemon));
    let daemon = Mock::start(&session.file("run/gamecore.sock"));
    let own = |key: &str| Profile {
        kind: Kind::Game,
        key: Some(key.to_string()),
        source: Source::State,
        ..Profile::default()
    };
    daemon.with(|state| {
        state.scx = true;
        state.custom = vec![own("10"), own("20")];
        state.status = serde_json::from_str(IDLE).unwrap();
        state.hardware = serde_json::from_str(HARDWARE).unwrap();
    });
    session.expect("both profiles", &["profiles=2", "editing=allowed"]);
    let checked = |key: &str, scheduler: &str| {
        wait_until(&format!("{key} checked with {scheduler}"), || {
            last_checked(&daemon) == (key.to_string(), scheduler.to_string())
        });
    };

    session.act("edit", Some("game:10"));
    checked("10", "-");
    session.act("editor-choose", Some("scheduler=none"));
    checked("10", "none");

    // the page is made anew: somebody else added a profile
    daemon.with(|state| {
        state.custom.push(own("30"));
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect("the third profile", &["profiles=3", "chosen=2"]);
    thread::sleep(Duration::from_millis(600));

    // another profile is chosen: the window asks first, and keeps the changes
    session.act("edit", Some("game:20"));
    session.act("editor-answer", Some("keep"));
    session.act("editor-choose", Some("scheduler=keep"));
    checked("10", "keep");

    // saved: with the revision of before the other change it is refused once, then taken
    session.act("editor-save", None);
    wait_until("the first try", || daemon.calls("profiles.set").len() == 1);
    wait_until("the second try", || {
        session.act("editor-save", None);
        daemon.with(|state| state.custom[0].scx_scheduler.as_deref() == Some("keep"))
    });

    // nothing is unsaved any more: another one opens unasked
    session.expect("the page with the saved profile", &["profiles=3"]);
    thread::sleep(Duration::from_millis(600));
    session.act("edit", Some("game:20"));
    checked("20", "-");

    // and changes go when the user says so
    session.act("editor-choose", Some("scheduler=none"));
    checked("20", "none");
    session.act("edit", Some("game:30"));
    session.act("editor-answer", Some("discard"));
    checked("30", "-");
    assert!(daemon.with(|state| state.custom[1].scx_scheduler.is_none()));
}

#[test]
fn a_game_forgotten_leaves_the_page_where_it_was_scrolled_to() {
    let (Some(weston), Some(dbus_daemon), Some(_)) =
        (on_path("weston"), on_path("dbus-daemon"), on_path("gdbus"))
    else {
        eprintln!("skipped: this test needs `weston`, `dbus-daemon` and `gdbus` on PATH.");
        return;
    };
    let mut session = Session::start("forget", &weston, Some(&dbus_daemon));
    let daemon = Mock::start(&session.file("run/gamecore.sock"));
    daemon.with(|state| {
        state.status = serde_json::from_str(IDLE).unwrap();
        state.hardware = serde_json::from_str(HARDWARE).unwrap();
        state.seen = Some(
            (0..20)
                .map(|n| {
                    serde_json::json!({
                        "key": format!("{}", 900_000 + n), "name": format!("Game {n}"),
                        "source": "steam", "first_seen": 1_700_000_000, "last_seen": 1_700_000_000,
                        "starts": 1,
                    })
                })
                .collect(),
        );
    });
    session.expect("the window", &["view=content", "editing=allowed"]);
    session.act("page", Some("profiles"));
    thread::sleep(Duration::from_millis(800));
    for left in [19, 18] {
        session.act("choose-entry", Some("Forget"));
        let before = session.place("chosen page=profiles");
        assert!(before > 500, "the last game is far down the page: {before}");
        wait_until("the game is forgotten", || {
            daemon.with(|state| state.seen.as_ref().map(Vec::len)) == Some(left)
        });
        thread::sleep(Duration::from_millis(800));
        session.act("check-widths", None);
        let after = session.place("scroll page=profiles");
        // the page is one line shorter, and its end was in sight
        assert!(
            (before - 120..=before).contains(&after),
            "scrolled from {before} to {after}"
        );
    }
}

#[test]
fn the_window_follows_the_daemon_through_every_state_and_never_hangs() {
    let Some(weston) = on_path("weston") else {
        eprintln!(
            "skipped: this test runs the window under the headless Wayland compositor `weston`, \
             which is not on PATH. Install weston and run the test again."
        );
        return;
    };
    let mut session = Session::start("smoke", &weston, None);

    // --- a daemon without socket, asked through its command line ---------------------------
    session.expect(
        "daemon not running",
        &[
            "view=problem",
            "title=\"GameCore is not running\"",
            "profiles=1",
            "editing=denied",
        ],
    );

    fs::write(session.file("run/status.json"), IDLE).unwrap();
    // nothing is chosen while no sheet is open: no line of a table, no card
    session.expect(
        "no game",
        &["view=content", "games=0", "title=\"\"", "chosen=0"],
    );

    fs::write(session.file("run/status.json"), GAME).unwrap();
    session.expect("a game is active", &["view=content", "games=1"]);

    fs::write(session.file("run/status.json"), IDLE).unwrap();
    session.expect("the game ended", &["view=content", "games=0"]);

    // the daemon's program hangs: the window says so and its main loop keeps turning
    fs::write(session.file("bin/hang"), "").unwrap();
    let pause = session.expect(
        "no answer",
        &["view=problem", "title=\"GameCore does not answer\""],
    );
    assert!(
        pause < Duration::from_millis(1500),
        "the main loop stood still for {pause:?}"
    );
    fs::remove_file(session.file("bin/hang")).unwrap();
    session.expect("answers again", &["view=content", "games=0"]);

    fs::write(session.file("run/status.json"), "{ this is not JSON").unwrap();
    session.expect(
        "a status that is not JSON",
        &[
            "view=problem",
            "title=\"GameCore gave an answer that cannot be shown\"",
        ],
    );
    fs::write(session.file("run/status.json"), IDLE).unwrap();
    session.expect("readable again", &["view=content"]);

    fs::write(session.file("config.toml"), "[games.427520\nname = ").unwrap();
    session.expect(
        "a broken configuration file",
        &["view=content", "profiles=error"],
    );
    fs::write(
        session.file("config.toml"),
        "[games.427520]\nname = \"Factorio\"\n",
    )
    .unwrap();
    session.expect("the file is fine again", &["profiles=1", "editing=denied"]);

    // --- the daemon gets its socket --------------------------------------------------------
    let daemon = Mock::start(&session.file("run/gamecore.sock"));
    let example = Config::parse(include_str!("../../config.example.toml")).unwrap();
    daemon.with(|state| {
        state.config = mock::profiles_of(&example, Source::Config);
        state.status = serde_json::from_str(IDLE).unwrap();
        state.hardware = serde_json::from_str(HARDWARE).unwrap();
    });
    // two regex and three game profiles, and this user may change them
    session.expect(
        "the socket answers",
        &[
            "view=content",
            "games=0",
            "profiles=5",
            "editing=allowed",
            "template=\"Not in use\"",
            "chosen=0",
        ],
    );

    // the wine template in use, and a launcher it takes out running
    let wine = Config::parse(include_str!("../../src/templates/wine.toml")).unwrap();
    // and beside its lists one ten times as long, of 3000 lines
    let huge: String = (0..3000)
        .map(|n| format!("  | program{n:04}   # number {n}\n"))
        .collect();
    daemon.with(|state| {
        state.config = mock::profiles_of(&wine, Source::Config);
        state.custom = vec![Profile {
            kind: Kind::Regex,
            name: Some("huge".to_string()),
            source: Source::State,
            pattern: Some(format!("(?x) ^(\n    first\n{huge})\\.exe$")),
            ignore: Some(true),
            ..Profile::default()
        }];
        state.processes = vec![serde_json::json!({"pid": 20, "uid": 1000, "user": "alice",
            "name": "battle.net.exe", "cmdline": "C:\\Battle.net\\Battle.net.exe"})];
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    let pause = session.expect(
        "the wine template is in use",
        &[
            "view=content",
            "template=\"Active\"",
            "matched=1",
            "profiles=6",
        ],
    );
    assert!(
        pause < Duration::from_millis(1500),
        "showing patterns of thousands of lines stopped the main loop for {pause:?}"
    );
    // a daemon from before it said so
    daemon.with(|state| {
        state.templates = false;
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    // the window compares with its own template and sees the same
    session.expect(
        "a daemon that does not mark templates",
        &["view=content", "template=\"Active\"", "matched=1"],
    );
    daemon.with(|state| {
        state.templates = true;
        state.custom = Vec::new();
        state.config = mock::profiles_of(&example, Source::Config);
        state.processes = Vec::new();
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect(
        "the example again",
        &["profiles=5", "template=\"Not in use\"", "steam=0"],
    );

    // an app Steam calls a tool runs: the Overview names it
    daemon.with(|state| {
        state.processes = vec![serde_json::json!({"pid": 30, "uid": 1000, "user": "alice",
            "name": "reaper", "cmdline": "reaper SteamLaunch AppId=250820 -- vrstartup.sh",
            "steam": {"key": "250820", "steam_type": "Tool", "title": "SteamVR"}})];
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect("a Steam tool running", &["view=content", "steam=1"]);
    // a game profile for it, as "Treat as a game" saves one: it is a game, the note goes
    daemon.with(|state| {
        state.custom = vec![Profile {
            kind: Kind::Game,
            key: Some("250820".to_string()),
            source: Source::State,
            ..Profile::default()
        }];
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect("the tool made a game", &["profiles=6", "steam=0"]);
    daemon.with(|state| {
        state.custom = Vec::new();
        state.processes = Vec::new();
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect("the example again", &["profiles=5", "steam=0"]);

    // a game starts: the event makes the window ask at once
    daemon.with(|state| {
        state.status = serde_json::from_str(GAME).unwrap();
        state.emit("game_started", serde_json::json!({}));
    });
    session.expect(
        "a game through the socket",
        &["view=content", "games=1", "keep=\"Save as game profile\""],
    );

    daemon.with(|state| state.write = false);
    session.expect(
        "no right to write",
        &["editing=denied", "keep=\"Save as game profile (off)\""],
    );

    // the daemon takes requests and never answers
    daemon.with(|state| state.mode = Mode::Mute);
    let pause = session.expect(
        "a socket that does not answer",
        &["view=problem", "title=\"GameCore does not answer\""],
    );
    assert!(
        pause < Duration::from_millis(1500),
        "the main loop stood still for {pause:?}"
    );

    daemon.with(|state| state.mode = Mode::Garbage);
    session.expect(
        "a socket that answers nonsense",
        &[
            "view=problem",
            "title=\"GameCore gave an answer that cannot be shown\"",
        ],
    );

    daemon.with(|state| {
        state.mode = Mode::Normal;
        state.write = true;
    });
    session.expect(
        "the socket is fine again",
        &["view=content", "games=1", "editing=allowed"],
    );

    // the running game gets a game profile of the user's: the card offers to edit it
    daemon.with(|state| {
        state.custom = vec![Profile {
            kind: Kind::Game,
            key: Some("3493540".to_string()),
            source: Source::State,
            x3d_mode: Some(config::X3dMode::Cache),
            ..Profile::default()
        }];
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect(
        "a running game with a profile of its own",
        &["view=content", "games=1", "keep=\"Edit\""],
    );

    // the power profile by name, as a daemon of protocol version 2 writes it
    let general = |power| Profile {
        kind: Kind::General,
        source: Source::State,
        power_profile: Some(power),
        ..Profile::default()
    };
    daemon.with(|state| {
        state.custom = vec![general(PowerProfile::Balanced)];
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect(
        "a power profile chosen by name",
        &["view=content", "power=\"Balanced\""],
    );
    // and a daemon from before that: version 1, `performance` on or off
    daemon.with(|state| {
        state.power = PowerForm::Switch;
        state.custom = vec![general(PowerProfile::Keep)];
        state.revision += 1;
        state.emit("config_changed", serde_json::json!({}));
    });
    session.expect(
        "the power profile of an older daemon",
        &["view=content", "power=\"Leave alone\"", "editing=allowed"],
    );

    // the daemon goes away: back to what its command line says
    drop(daemon);
    fs::remove_file(session.file("run/status.json")).unwrap();
    session.expect(
        "the daemon stopped",
        &["view=problem", "title=\"GameCore is not running\""],
    );
    assert!(
        session.app.try_wait().unwrap().is_none(),
        "the window ended on its own"
    );
}

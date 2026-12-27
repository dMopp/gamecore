//! The client against the real daemon, in a dry run that touches nothing.
//!
//! Runs when GAMECORE_BIN names a `gamecore` that has the socket (`feat/socket` or later):
//!
//!   GAMECORE_BIN=/path/to/gamecore cargo test --test real_daemon
//!
//! Without it the test says so and passes: the daemon is built apart from this program.
//! The same calls run against the stand-in in tests/protocol.rs; here they show that the
//! stand-in and this client mean the same as the daemon.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gamecore_ui::backend::{Daemon, Session, Source as Where};
use gamecore_ui::config::{Config, PowerProfile, X3dMode};
use gamecore_ui::edit::{from_game, Draft, FromGame};
use gamecore_ui::model::{Game, Origin, State as SupportState};
use gamecore_ui::protocol::{
    Checked, Client, Deleted, Effective, Exported, Hello, Imported, Kind, PowerForm, Profile,
    ProfileList, RegexTest, Source, PROTOCOLS,
};
use gamecore_ui::view::{self, Editing};
use serde_json::{json, Value};

const CONFIG: &str = r#"
[default]
x3d_mode = "cache"
performance = true

[[regex]]
name = "launchers"
pattern = '^(battle\.net|agent)\.exe$'
priority = 100
ignore = true

[[regex]]
name = "wine-games"
pattern = '\.exe$'

[games.427520]
name = "Factorio"
x3d_mode = "frequency"
"#;

struct Running {
    daemon: Child,
    dir: PathBuf,
    socket: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        // SIGTERM, so that the daemon removes its socket itself
        let _ = Command::new("kill")
            .arg(self.daemon.id().to_string())
            .status();
        let _ = self.daemon.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(binary: &Path) -> Running {
    let dir = PathBuf::from(format!("/tmp/gc-real-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("state")).unwrap();
    std::fs::create_dir_all(dir.join("run")).unwrap();
    std::fs::write(dir.join("config.toml"), CONFIG).unwrap();
    let socket = dir.join("run/gamecore.sock");
    let daemon = Command::new(binary)
        .args(["run", "--dry-run", "--config"])
        .arg(dir.join("config.toml"))
        .arg("--socket")
        .arg(&socket)
        .env("STATE_DIRECTORY", dir.join("state"))
        .env("RUNTIME_DIRECTORY", dir.join("run"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("cannot start the daemon");
    let started = Instant::now();
    while !socket.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the daemon did not open its socket"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Running {
        daemon,
        dir,
        socket,
    }
}

fn game(key: &str) -> Profile {
    Profile {
        kind: Kind::Game,
        key: Some(key.to_string()),
        ..Profile::default()
    }
}

#[test]
fn the_real_daemon_answers_as_the_protocol_and_the_stand_in_say() {
    let Some(binary) = std::env::var_os("GAMECORE_BIN") else {
        eprintln!("skipped: GAMECORE_BIN does not name a gamecore with the socket");
        return;
    };
    let running = start(Path::new(&binary));
    let mut client = Client::connect(&running.socket, Duration::from_secs(5)).unwrap();

    let hello: Hello = client.ask("hello", Value::Null).unwrap();
    assert!(PROTOCOLS.contains(&hello.protocol), "{hello:?}");
    assert!(hello.dry_run);
    assert!(hello.write, "who starts a daemon of their own may write");
    let first = hello.revision;

    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    assert_eq!(list.revision, first);
    assert_eq!(list.regex_order, ["launchers", "wine-games"]);
    assert!(list
        .profiles
        .iter()
        .all(|profile| profile.source == Source::Config));
    assert_eq!(
        list.builtin.as_ref().unwrap().x3d_mode,
        Some(X3dMode::Cache)
    );
    let wine = list
        .in_effect(&Origin::Regex {
            name: "wine-games".into(),
        })
        .unwrap();
    assert_eq!(wine.order, Some(2));

    // check, then save a new game profile
    let mut profile = game("Wow.exe");
    profile.x3d_mode = Some(X3dMode::Keep);
    let checked: Checked = client
        .ask("profiles.check", json!({"profile": profile}))
        .unwrap();
    assert!(checked.created && !checked.overrides);
    assert_eq!(checked.profile.key.as_deref(), Some("wow.exe"));
    let mut listener = Client::connect(&running.socket, Duration::from_secs(5)).unwrap();
    listener.call("subscribe", Value::Null).unwrap();
    let saved: Checked = client
        .ask(
            "profiles.set",
            json!({"profile": profile, "if_revision": first}),
        )
        .unwrap();
    assert_eq!(saved.revision, Some(first + 1));
    let event = listener
        .next_event(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(event.event, "config_changed");
    assert_eq!(event.data["cause"], "socket");

    // what it comes to after merging
    let effective: Effective = client
        .ask("profiles.effective", json!({"key": "wow.exe"}))
        .unwrap();
    assert_eq!(effective.regex.as_deref(), Some("wine-games"));
    assert_eq!(effective.profile.x3d_mode, Some(X3dMode::Keep));
    assert_eq!(
        effective.why.fields.x3d_mode,
        Origin::Game {
            key: "wow.exe".into()
        }
    );
    assert_eq!(effective.why.fields.power_profile, Origin::General);
    assert_eq!(effective.why.layers.len(), 3);

    // override a declarative profile, then take the override away again
    let mut factorio = game("427520");
    factorio.name = Some("Factorio".into());
    factorio.x3d_mode = Some(X3dMode::Cache);
    let saved: Checked = client
        .ask("profiles.set", json!({"profile": factorio}))
        .unwrap();
    assert!(saved.overrides);
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let reference = Origin::Game {
        key: "427520".into(),
    };
    assert!(list.declared(&reference).unwrap().shadowed);
    assert_eq!(
        list.in_effect(&reference).unwrap().x3d_mode,
        Some(X3dMode::Cache)
    );
    let deleted: Deleted = client
        .ask(
            "profiles.delete",
            json!({"profile": {"kind": "game", "key": "427520"}}),
        )
        .unwrap();
    assert!(deleted.uncovered);

    // what the daemon refuses, by name
    let refused = |client: &mut Client, method: &str, params: Value| {
        client.call(method, params).unwrap_err().name().to_string()
    };
    let declared = json!({"profile": {"kind": "game", "key": "427520"}});
    assert_eq!(
        refused(&mut client, "profiles.delete", declared),
        "read_only"
    );
    let bad = json!({"profile": {"kind": "regex", "name": "x", "pattern": "("}});
    assert_eq!(
        refused(&mut client, "profiles.check", bad),
        "invalid_pattern"
    );
    let empty = json!({"profile": {"kind": "game", "key": ""}});
    assert_eq!(
        refused(&mut client, "profiles.check", empty),
        "invalid_profile"
    );
    let stale = json!({"profile": game("a.exe"), "if_revision": first});
    assert_eq!(refused(&mut client, "profiles.set", stale), "conflict");
    let gone = json!({"profile": {"kind": "regex", "name": "nope"}});
    assert_eq!(refused(&mut client, "profiles.delete", gone), "not_found");
    assert_eq!(
        refused(&mut client, "regex.test", json!({"pattern": "a{"})),
        "invalid_pattern"
    );

    // the live preview: this very test process is running
    let test: RegexTest = client
        .ask(
            "regex.test",
            json!({"pattern": "real_daemon", "target": "cmdline"}),
        )
        .unwrap();
    assert!(
        test.total >= 1,
        "the test's own process should match: {test:?}"
    );
    assert!(test.scanned >= test.total);

    // export what is in effect and take it in again
    let exported: Exported = client
        .ask("profiles.export", json!({"source": "effective"}))
        .unwrap();
    assert_eq!(exported.format, "toml");
    let parsed = Config::parse(&exported.text).unwrap();
    assert!(parsed.games.contains_key("wow.exe"), "{}", exported.text);
    let text = "poll_interval = 1\n[games.\"new.exe\"]\nstart = 'echo \"hi\"'\n";
    let dry: Imported = client
        .ask("profiles.import", json!({"text": text, "dry_run": true}))
        .unwrap();
    assert_eq!(
        dry.added,
        [Origin::Game {
            key: "new.exe".into()
        }]
    );
    assert_eq!(dry.ignored, ["poll_interval"]);
    let replace: Imported = client
        .ask(
            "profiles.import",
            json!({"text": text, "mode": "replace", "dry_run": true}),
        )
        .unwrap();
    assert_eq!(
        replace.removed,
        [Origin::Game {
            key: "wow.exe".into()
        }]
    );
    let broken = json!({"text": "[games"});
    assert_eq!(
        refused(&mut client, "profiles.import", broken),
        "invalid_profile"
    );

    // the power profile, the way this daemon writes it: version 1 as `performance` on or off,
    // version 2 by name
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let form = list.power_form();
    assert_eq!(form == PowerForm::Named, hello.protocol >= 2);
    let general = list.in_effect(&Origin::General).unwrap();
    assert_eq!(
        general.layer().power_profile,
        Some(PowerProfile::Performance)
    );
    let chosen = match form {
        PowerForm::Named => PowerProfile::Balanced,
        PowerForm::Switch => PowerProfile::Keep,
    };
    let mut draft = Draft::edit(general, list.revision);
    draft.profile.power_profile = Some(chosen);
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, form))
        .unwrap();
    assert!(saved.overrides);
    assert_eq!(saved.profile.layer().power_profile, Some(chosen));
    let effective: Effective = client
        .ask("profiles.effective", json!({"key": "wow.exe"}))
        .unwrap();
    assert_eq!(effective.profile.power_profile, Some(chosen));
    assert_eq!(effective.why.fields.power_profile, Origin::General);
    let exported: Exported = client
        .ask("profiles.export", json!({"source": "effective"}))
        .unwrap();
    assert_eq!(
        Config::parse(&exported.text).unwrap().general.power_profile,
        Some(chosen),
        "{}",
        exported.text
    );
    if form == PowerForm::Named {
        // the old key is still read, and comes back under the new one
        let old = json!({"profile": {"kind": "game", "key": "old.exe", "performance": false}});
        let checked: Checked = client.ask("profiles.check", old).unwrap();
        assert_eq!(
            (checked.profile.power_profile, checked.profile.performance),
            (Some(PowerProfile::Keep), None)
        );
        let both = json!({"profile": {"kind": "game", "key": "old.exe",
                                      "performance": true, "power_profile": "balanced"}});
        assert_eq!(
            refused(&mut client, "profiles.check", both),
            "invalid_profile"
        );
    }

    // and the window's own way of asking makes pages of it
    let source = Where {
        socket: running.socket.clone(),
        config_path: running.dir.join("config.toml"),
        ..Where::default()
    };
    let snapshot = source.fetch(&mut Session::default());
    assert!(
        matches!(snapshot.daemon, Daemon::Running(_)),
        "{:?}",
        snapshot.daemon
    );
    assert!(snapshot.hardware.is_ok());
    assert!(snapshot.effective.contains_key("wow.exe"));
    let pages = view::pages(&snapshot, 0);
    assert_eq!(pages.profiles.editing, Editing::Allowed);
    let wow = pages
        .profiles
        .games
        .iter()
        .find(|card| card.id == "game:wow.exe")
        .unwrap();
    assert_eq!(wow.pill.as_ref().unwrap().text, "Custom");
    assert!(wow
        .rows
        .iter()
        .any(|row| row.title == "Regex profile" && row.value == "wine-games"));
    let power = pages
        .profiles
        .general
        .iter()
        .find(|row| row.title == "Power profile")
        .unwrap();
    assert_eq!(power.value, view::power_name(chosen));
    if form == PowerForm::Named {
        // version 2 says which profiles the machine offers ([] where it has none)
        assert!(view::machine(&snapshot).power_profiles.is_some());
    }

    // a game no profile names, kept in a game profile of its own as its card does it; the
    // daemon's own answer stands in for the status of a running game
    let machine = view::machine(&snapshot);
    let list = snapshot.profiles.as_ref().unwrap();
    let effective: Effective = client
        .ask("profiles.effective", json!({"key": "doom.exe"}))
        .unwrap();
    let doom = Game {
        key: "doom.exe".to_string(),
        name: "doom.exe".to_string(),
        why: effective.why,
        ..Game::default()
    };
    assert_eq!(FromGame::of("doom.exe", list), FromGame::New);
    let draft = from_game(&doom, list, &machine);
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, list.power_form()))
        .unwrap();
    assert!(saved.created);
    let now: Effective = client
        .ask("profiles.effective", json!({"key": "doom.exe"}))
        .unwrap();
    // the values stay what they were, and the game profile decides what works here
    assert_eq!(now.profile, effective.profile);
    let own = Origin::Game {
        key: "doom.exe".into(),
    };
    for (field, origin) in [
        (view::Field::X3dMode, &now.why.fields.x3d_mode),
        (
            view::Field::DisableSplitLock,
            &now.why.fields.disable_split_lock,
        ),
        (view::Field::PowerProfile, &now.why.fields.power_profile),
    ] {
        let works = machine.support(field).is_none_or(|support| {
            support.state == SupportState::Applicable
                || (support.state == SupportState::NoEffect && support.forced)
        });
        // a machine with only the CPU governor offers `performance` and no other profile
        let works = works && (field != view::Field::PowerProfile || machine.offers(chosen));
        assert_eq!(origin == &own, works, "{field:?}: {origin:?}");
    }
    assert_eq!(now.why.fields.start, own);

    // the catch-all of the configuration is the wine template's, its exceptions are not -
    // whether the daemon says so or the window compares with its own template
    assert_eq!(
        view::template_use(list, "wine"),
        Some(view::TemplateUse::Partly {
            missing: vec![
                "wine-steam".into(),
                "wine-system".into(),
                "wine-launchers".into(),
                "wine-launcher-dirs".into(),
            ],
            changed: vec![],
        })
    );
    // so the window asked what runs now; the daemon's answer reads
    assert!(snapshot.processes.is_some());

    // the template's longest list, with its lines, indentation and comments, there and back
    let template = Config::parse(include_str!("../../src/templates/wine.toml")).unwrap();
    let system = template
        .regex
        .iter()
        .find(|rule| rule.name == "wine-system")
        .unwrap();
    let mut draft = Draft::new(Kind::Regex, list.revision);
    draft.profile.name = Some("wine-system".into());
    draft.profile.pattern = Some(system.pattern.clone());
    draft.profile.priority = Some(system.priority);
    draft.profile.ignore = Some(true);
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    draft.revision = list.revision;
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, list.power_form()))
        .unwrap();
    assert_eq!(
        saved.profile.pattern.as_deref(),
        Some(system.pattern.as_str())
    );
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let stored = list
        .in_effect(&Origin::Regex {
            name: "wine-system".into(),
        })
        .unwrap();
    assert_eq!(stored.pattern.as_deref(), Some(system.pattern.as_str()));
    if list.templates.is_some() {
        assert_eq!(stored.template.as_deref(), Some("wine"));
    }
    // overridden in the editor with one name more: the daemon keeps it as it was typed
    let mut draft = Draft::edit(stored, list.revision);
    let changed = system.pattern.replace(")\\.exe$", "  | gcdemo\n)\\.exe$");
    assert_ne!(changed, system.pattern);
    draft.profile.pattern = Some(changed.clone());
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, list.power_form()))
        .unwrap();
    assert_eq!(saved.profile.pattern.as_deref(), Some(changed.as_str()));
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let stored = list
        .in_effect(&Origin::Regex {
            name: "wine-system".into(),
        })
        .unwrap();
    assert_eq!(stored.pattern.as_deref(), Some(changed.as_str()));
    assert_eq!(stored.template, None);
    // and the daemon matches with it: Wine's explorer is no game, the new name neither
    for (program, ignored) in [("explorer.exe", true), ("gcdemo.exe", true)] {
        let effective: Effective = client
            .ask("profiles.effective", json!({"key": program}))
            .unwrap();
        assert_eq!(effective.ignore, ignored, "{program}");
    }
}

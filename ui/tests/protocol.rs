//! The client against the stand-in daemon: every method of docs/protocol.md the window uses.

#[path = "support/mock.rs"]
mod mock;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gamecore_ui::backend::{Session, Source as Where};
use gamecore_ui::config::{Config, PowerProfile, X3dMode};
use gamecore_ui::edit::{from_game, Draft, FromGame};
use gamecore_ui::model::Origin;
use gamecore_ui::model::{Game, State as SupportState, Support};
use gamecore_ui::protocol::{
    CallError, Checked, Client, Deleted, Effective, Exported, Hello, Imported, Kind, PowerForm,
    Profile, ProfileList, RegexTest, Source,
};
use gamecore_ui::view::{self, Machine};
use mock::{Mock, Mode};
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

struct Fixture {
    mock: Mock,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gamecore-ui-proto-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mock = Mock::start(&dir.join("gamecore.sock"));
    mock.with(|state| {
        state.config = mock::profiles_of(&Config::parse(CONFIG).unwrap(), Source::Config);
        state.processes = vec![
            json!({"pid": 10, "uid": 1000, "user": "alice", "name": "wow.exe", "cmdline": "C:\\WoW\\Wow.exe -launcherlogin"}),
            json!({"pid": 11, "uid": 1000, "user": "alice", "name": "agent.exe", "cmdline": "C:\\Battle.net\\Agent.exe"}),
            json!({"pid": 12, "uid": 1000, "user": "alice", "name": "firefox", "cmdline": "firefox"}),
        ];
    });
    Fixture { mock, dir }
}

fn client(fixture: &Fixture) -> Client {
    Client::connect(&fixture.mock.path, Duration::from_secs(2)).unwrap()
}

fn game(key: &str) -> Profile {
    Profile {
        kind: Kind::Game,
        key: Some(key.to_string()),
        ..Profile::default()
    }
}

#[test]
fn hello_says_who_answers_and_whether_this_connection_may_write() {
    let fixture = fixture("hello");
    let hello: Hello = client(&fixture).ask("hello", Value::Null).unwrap();
    assert_eq!((hello.protocol, hello.write, hello.revision), (2, true, 1));
    assert_eq!(hello.write_group, "wheel");
}

#[test]
fn the_list_holds_both_layers_and_the_order_of_the_regex_profiles() {
    let fixture = fixture("list");
    let list: ProfileList = client(&fixture).ask("profiles.list", Value::Null).unwrap();
    assert_eq!(list.regex_order, ["launchers", "wine-games"]);
    assert!(list
        .profiles
        .iter()
        .all(|profile| profile.source == Source::Config));
    let wine = list
        .in_effect(&Origin::Regex {
            name: "wine-games".into(),
        })
        .unwrap();
    assert_eq!(wine.order, Some(2));
}

#[test]
fn a_new_game_profile_is_checked_saved_and_listed() {
    let fixture = fixture("set");
    let mut client = client(&fixture);
    let mut profile = game("Wow.exe");
    profile.x3d_mode = Some(X3dMode::Keep);
    let checked: Checked = client
        .ask("profiles.check", json!({"profile": profile}))
        .unwrap();
    assert!(checked.created && !checked.overrides);
    assert_eq!(checked.profile.key.as_deref(), Some("wow.exe"));
    assert_eq!(checked.revision, None);
    let saved: Checked = client
        .ask(
            "profiles.set",
            json!({"profile": profile, "if_revision": 1}),
        )
        .unwrap();
    assert_eq!(saved.revision, Some(2));
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let stored = list
        .in_effect(&Origin::Game {
            key: "wow.exe".into(),
        })
        .unwrap();
    assert_eq!(
        (stored.source, stored.x3d_mode),
        (Source::State, Some(X3dMode::Keep))
    );
}

#[test]
fn overriding_a_declarative_profile_shadows_it_and_deleting_uncovers_it() {
    let fixture = fixture("override");
    let mut client = client(&fixture);
    let mut factorio = game("427520");
    factorio.name = Some("Factorio".into());
    factorio.x3d_mode = Some(X3dMode::Cache);
    let saved: Checked = client
        .ask("profiles.set", json!({"profile": factorio}))
        .unwrap();
    assert!(saved.overrides);
    let reference = Origin::Game {
        key: "427520".into(),
    };
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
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
    // what is left is declarative, and that cannot be deleted
    let error = client
        .call(
            "profiles.delete",
            json!({"profile": {"kind": "game", "key": "427520"}}),
        )
        .unwrap_err();
    assert_eq!(error.name(), "read_only");
}

#[test]
fn what_the_daemon_refuses_comes_back_by_name() {
    let fixture = fixture("errors");
    let mut client = client(&fixture);
    let bad_pattern = json!({"profile": {"kind": "regex", "name": "x", "pattern": "("}});
    assert_eq!(
        client
            .call("profiles.check", bad_pattern)
            .unwrap_err()
            .name(),
        "invalid_pattern"
    );
    let no_key = json!({"profile": {"kind": "game", "key": ""}});
    assert_eq!(
        client.call("profiles.check", no_key).unwrap_err().name(),
        "invalid_profile"
    );
    let stale = json!({"profile": game("a.exe"), "if_revision": 7});
    assert_eq!(
        client.call("profiles.set", stale).unwrap_err().name(),
        "conflict"
    );
    let gone = json!({"profile": {"kind": "regex", "name": "nope"}});
    assert_eq!(
        client.call("profiles.delete", gone).unwrap_err().name(),
        "not_found"
    );

    fixture.mock.with(|state| state.write = false);
    let error = client
        .call("profiles.set", json!({"profile": game("a.exe")}))
        .unwrap_err();
    assert_eq!(error.name(), "permission_denied");
    // checking stays open to everyone
    assert!(client
        .call("profiles.check", json!({"profile": game("a.exe")}))
        .is_ok());

    fixture.mock.with(|state| {
        state.write = true;
        state.storage_fails = true;
    });
    let error = client
        .call("profiles.set", json!({"profile": game("a.exe")}))
        .unwrap_err();
    assert_eq!(error.name(), "storage_failed");
    assert!(fixture.mock.with(|state| state.custom.is_empty()));
}

#[test]
fn the_effective_profile_names_the_layer_behind_every_value() {
    let fixture = fixture("effective");
    let mut client = client(&fixture);
    let effective: Effective = client
        .ask("profiles.effective", json!({"key": "wow.exe"}))
        .unwrap();
    assert_eq!(effective.regex.as_deref(), Some("wine-games"));
    assert_eq!(effective.profile.x3d_mode, Some(X3dMode::Cache));
    assert_eq!(effective.why.fields.x3d_mode, Origin::General);
    assert_eq!(effective.why.layers.len(), 2);
    let launcher: Effective = client
        .ask("profiles.effective", json!({"key": "agent.exe"}))
        .unwrap();
    assert!(launcher.ignore);
}

#[test]
fn a_pattern_is_tried_against_the_running_processes() {
    let fixture = fixture("regex");
    let mut client = client(&fixture);
    let test: RegexTest = client
        .ask("regex.test", json!({"pattern": "\\.EXE$"}))
        .unwrap();
    assert_eq!((test.total, test.scanned), (2, 3));
    let wow = &test.matches[0];
    assert_eq!(wow.name, "wow.exe");
    assert_eq!(
        wow.game.as_ref().unwrap().regex.as_deref(),
        Some("wine-games")
    );
    assert!(test.matches[1].game.as_ref().unwrap().ignored);
    let by_cmdline: RegexTest = client
        .ask(
            "regex.test",
            json!({"pattern": "launcherlogin", "target": "cmdline"}),
        )
        .unwrap();
    assert_eq!(by_cmdline.total, 1);
    let error = client
        .call("regex.test", json!({"pattern": "a{"}))
        .unwrap_err();
    assert_eq!(error.name(), "invalid_pattern");
}

#[test]
fn exported_profiles_can_be_imported_again() {
    let fixture = fixture("export");
    let mut client = client(&fixture);
    let exported: Exported = client
        .ask("profiles.export", json!({"source": "effective"}))
        .unwrap();
    assert_eq!((exported.format.as_str(), exported.count), ("toml", 4));
    assert!(Config::parse(&exported.text).is_ok(), "{}", exported.text);

    let text = format!(
        "{}\npoll_interval = 1\n[games.\"new.exe\"]\nstart = 'echo \"hi\"'\n",
        "version = 1"
    );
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
    assert_eq!(dry.revision, 1);
    assert!(fixture.mock.with(|state| state.custom.is_empty()));
    let done: Imported = client
        .ask("profiles.import", json!({"text": text}))
        .unwrap();
    assert_eq!(done.revision, 2);
    let again: Imported = client
        .ask(
            "profiles.import",
            json!({"text": "[games.\"other.exe\"]\n", "mode": "replace", "dry_run": true}),
        )
        .unwrap();
    assert_eq!(
        again.removed,
        [Origin::Game {
            key: "new.exe".into()
        }]
    );
    let broken = client
        .call("profiles.import", json!({"text": "[games"}))
        .unwrap_err();
    assert_eq!(broken.name(), "invalid_profile");
}

#[test]
fn a_change_through_the_socket_is_announced_to_subscribers() {
    let fixture = fixture("events");
    let mut listener = client(&fixture);
    listener.call("subscribe", Value::Null).unwrap();
    client(&fixture)
        .call("profiles.set", json!({"profile": game("a.exe")}))
        .unwrap();
    let event = listener
        .next_event(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert_eq!(event.event, "config_changed");
    assert_eq!(event.data, json!({"revision": 2, "cause": "socket"}));
    assert_eq!(
        listener.next_event(Duration::from_millis(50)).unwrap(),
        None
    );
}

#[test]
fn a_daemon_that_takes_the_request_and_never_answers_costs_only_the_time_limit() {
    let fixture = fixture("mute");
    fixture.mock.with(|state| state.mode = Mode::Mute);
    let mut client = Client::connect(&fixture.mock.path, Duration::from_millis(300)).unwrap();
    let started = Instant::now();
    assert_eq!(client.call("status", Value::Null), Err(CallError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn an_answer_that_is_not_json_is_an_error_not_a_crash() {
    let fixture = fixture("garbage");
    fixture.mock.with(|state| state.mode = Mode::Garbage);
    assert!(matches!(
        client(&fixture).call("status", Value::Null),
        Err(CallError::Broken(_))
    ));
}

/// The power profile through a whole round - read, change, save, read again, merged, exported -
/// against a daemon that writes it in `form`.
fn power_profile_round(form: PowerForm, chosen: PowerProfile) {
    let fixture = fixture(match form {
        PowerForm::Named => "power-named",
        PowerForm::Switch => "power-switch",
    });
    fixture.mock.with(|state| state.power = form);
    let mut client = client(&fixture);
    let hello: Hello = client.ask("hello", Value::Null).unwrap();
    assert_eq!(hello.protocol == 1, form == PowerForm::Switch);
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    assert_eq!(list.power_form(), form);
    // `performance = true` of the file reads as the performance profile either way
    let general = list.in_effect(&Origin::General).unwrap();
    assert_eq!(
        general.layer().power_profile,
        Some(PowerProfile::Performance)
    );
    assert_eq!(
        (
            general.power_profile.is_some(),
            general.performance.is_some()
        ),
        (form == PowerForm::Named, form == PowerForm::Switch)
    );

    // override the general profile with another choice, as the editor does
    let mut draft = Draft::edit(general, list.revision);
    draft.profile.power_profile = Some(chosen);
    let checked: Checked = client
        .ask("profiles.check", draft.params(false, form))
        .unwrap();
    assert!(checked.overrides);
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, form))
        .unwrap();
    assert_eq!(saved.profile.layer().power_profile, Some(chosen));
    let sent = &fixture.mock.calls("profiles.set")[0]["profile"];
    match form {
        PowerForm::Named => {
            assert_eq!(sent["power_profile"], json!(chosen));
            assert_eq!(sent.get("performance"), None);
        }
        PowerForm::Switch => {
            assert_eq!(sent["performance"], json!(chosen.as_switch().unwrap()));
            assert_eq!(sent.get("power_profile"), None);
        }
    }

    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let general = list.in_effect(&Origin::General).unwrap();
    assert_eq!(general.source, Source::State);
    assert_eq!(general.layer().power_profile, Some(chosen));

    // a game without a setting of its own inherits it, and the daemon says from where
    let effective: Effective = client
        .ask("profiles.effective", json!({"key": "427520"}))
        .unwrap();
    assert_eq!(effective.profile.power_profile, Some(chosen));
    assert_eq!(effective.why.fields.power_profile, Origin::General);

    let exported: Exported = client.ask("profiles.export", json!({})).unwrap();
    let again = Config::parse(&exported.text).unwrap();
    assert_eq!(again.general.power_profile, Some(chosen));
}

#[test]
fn a_daemon_that_names_the_power_profile_takes_each_of_the_profiles() {
    for chosen in [
        PowerProfile::Balanced,
        PowerProfile::PowerSaver,
        PowerProfile::Performance,
        PowerProfile::Keep,
    ] {
        power_profile_round(PowerForm::Named, chosen);
    }
}

#[test]
fn a_daemon_from_before_the_choice_is_still_told_performance_true_or_false() {
    power_profile_round(PowerForm::Switch, PowerProfile::Keep);
    power_profile_round(PowerForm::Switch, PowerProfile::Performance);
}

#[test]
fn a_daemon_from_before_the_choice_refuses_the_new_key_and_one_after_takes_the_old() {
    let fixture = fixture("power-keys");
    let mut client = client(&fixture);
    let named = json!({"profile": {"kind": "game", "key": "a.exe", "power_profile": "balanced"}});
    let old = json!({"profile": {"kind": "game", "key": "b.exe", "performance": false}});

    fixture.mock.with(|state| state.power = PowerForm::Switch);
    let refused = client.ask::<Checked>("profiles.check", named.clone());
    assert_eq!(refused.unwrap_err().name(), "invalid_profile");

    fixture.mock.with(|state| state.power = PowerForm::Named);
    let checked: Checked = client.ask("profiles.check", named).unwrap();
    assert_eq!(checked.profile.power_profile, Some(PowerProfile::Balanced));
    // the old key is still taken, and comes back under the new one
    let checked: Checked = client.ask("profiles.check", old).unwrap();
    assert_eq!(
        (checked.profile.power_profile, checked.profile.performance),
        (Some(PowerProfile::Keep), None)
    );
}

/// Keep a running game's settings in a game profile of its own, as the button on its card
/// does: the status names the layers, the profiles say the values, `profiles.set` saves.
fn keep_running_game(form: PowerForm) {
    let fixture = fixture(match form {
        PowerForm::Named => "keep-named",
        PowerForm::Switch => "keep-switch",
    });
    fixture.mock.with(|state| state.power = form);
    let mut client = client(&fixture);
    // a machine where split-lock does nothing
    let machine = Machine {
        support: [(
            "disable_split_lock".to_string(),
            Support {
                state: SupportState::NoEffect,
                profile_key: "disable_split_lock".to_string(),
                ..Support::default()
            },
        )]
        .into(),
        power_profiles: None,
        ..Machine::default()
    };
    let running = |client: &mut Client, key: &str, name: &str| {
        let effective: Effective = client
            .ask("profiles.effective", json!({"key": key}))
            .unwrap();
        Game {
            key: key.to_string(),
            name: name.to_string(),
            pids: vec![10],
            why: effective.why,
            ..Game::default()
        }
    };

    // no profile names it yet: a new one with every value it has now
    let wow = running(&mut client, "wow.exe", "wow.exe");
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    assert_eq!(FromGame::of("wow.exe", &list), FromGame::New);
    let draft = from_game(&wow, &list, &machine);
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, list.power_form()))
        .unwrap();
    assert!(saved.created && !saved.overrides);
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let stored = list
        .in_effect(&Origin::Game {
            key: "wow.exe".into(),
        })
        .unwrap();
    assert_eq!(stored.source, Source::State);
    assert_eq!(stored.x3d_mode, Some(X3dMode::Cache));
    assert_eq!(
        stored.layer().power_profile,
        Some(PowerProfile::Performance)
    );
    assert_eq!(
        stored.disable_split_lock, None,
        "does nothing here, so inherited"
    );
    assert_eq!(
        (stored.start.as_deref(), stored.stop.as_deref()),
        (Some(""), Some(""))
    );
    // from now on the game profile decides, not the general one
    let now: Effective = client
        .ask("profiles.effective", json!({"key": "wow.exe"}))
        .unwrap();
    let game_layer = Origin::Game {
        key: "wow.exe".into(),
    };
    assert_eq!(now.why.fields.x3d_mode, game_layer);
    assert_eq!(now.why.fields.power_profile, game_layer);
    assert_eq!(now.why.fields.disable_split_lock, Origin::Builtin);

    // the second time it is the user's own: opened as it is
    assert_eq!(FromGame::of("wow.exe", &list), FromGame::Edit);
    assert_eq!(
        from_game(&wow, &list, &machine),
        Draft::edit(stored, list.revision)
    );

    // a declarative game profile is overridden, its own values kept
    let factorio = running(&mut client, "427520", "Factorio (Steam 427520)");
    assert_eq!(FromGame::of("427520", &list), FromGame::Override);
    let draft = from_game(&factorio, &list, &machine);
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, list.power_form()))
        .unwrap();
    assert!(saved.overrides);
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let own = list
        .in_effect(&Origin::Game {
            key: "427520".into(),
        })
        .unwrap();
    assert_eq!(own.source, Source::State);
    assert_eq!(own.name.as_deref(), Some("Factorio"));
    assert_eq!(own.x3d_mode, Some(X3dMode::Frequency));
    assert_eq!(own.layer().power_profile, Some(PowerProfile::Performance));
}

#[test]
fn a_running_game_is_kept_in_a_game_profile_of_its_own() {
    keep_running_game(PowerForm::Named);
}

#[test]
fn a_running_game_is_kept_in_a_game_profile_on_a_daemon_from_before_the_choice() {
    keep_running_game(PowerForm::Switch);
}

/// A running game's scheduler goes into its own profile on a daemon that knows the sched_ext
/// keys; a daemon from before them is not sent them, and saving works on both.
#[test]
fn the_scheduler_of_a_running_game_is_kept_only_where_the_daemon_knows_it() {
    for scx in [true, false] {
        let fixture = fixture(if scx { "scx-new" } else { "scx-old" });
        fixture.mock.with(|state| {
            state.scx = scx;
            state.config = mock::profiles_of(
                &Config::parse("[default]\nscx_scheduler = \"scx_lavd\"\nscx_mode = \"gaming\"")
                    .unwrap(),
                Source::Config,
            );
        });
        let mut client = client(&fixture);
        let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
        assert_eq!(list.knows_scx(), scx);
        let effective: Effective = client
            .ask("profiles.effective", json!({"key": "game.exe"}))
            .unwrap();
        let game = Game {
            key: "game.exe".to_string(),
            name: "game.exe".to_string(),
            why: effective.why,
            ..Game::default()
        };
        let machine = Machine {
            schedulers: Some(vec!["scx_lavd".to_string()]),
            ..Machine::default()
        };
        let draft = from_game(&game, &list, &machine);
        let params = draft.params(true, list.power_form());
        if scx {
            assert_eq!(params["profile"]["scx_scheduler"], "scx_lavd", "{params}");
            assert_eq!(params["profile"]["scx_mode"], "gaming", "{params}");
        } else {
            assert!(params["profile"].get("scx_scheduler").is_none(), "{params}");
            assert!(params["profile"].get("scx_mode").is_none(), "{params}");
        }
        let saved: Checked = client.ask("profiles.set", params).unwrap();
        assert!(saved.created);
    }
}

/// The list of the wine template as the window learns about it: which of its profiles are in
/// effect, and what they decide about the programs running now.
#[test]
fn the_profiles_of_the_wine_template_are_marked_and_what_they_decide_is_listed() {
    let fixture = fixture("template");
    let wine = include_str!("../../src/templates/wine.toml");
    fixture.mock.with(|state| {
        state.config = mock::profiles_of(&Config::parse(wine).unwrap(), Source::Config);
        state.processes = vec![
            json!({"pid": 20, "uid": 1000, "user": "alice", "name": "battle.net.exe", "cmdline": "C:\\Battle.net\\Battle.net.exe"}),
            json!({"pid": 21, "uid": 1000, "user": "alice", "name": "wow.exe", "cmdline": "C:\\WoW\\Wow.exe"}),
            json!({"pid": 22, "uid": 1000, "user": "alice", "name": "firefox", "cmdline": "firefox"}),
        ];
    });
    let source = Where {
        socket: fixture.mock.path.clone(),
        ..Where::default()
    };
    let snapshot = source.fetch(&mut Session::default());
    let list = snapshot.profiles.as_ref().unwrap();
    assert_eq!(
        view::template_use(list, "wine"),
        Some(view::TemplateUse::Full)
    );
    let processes = snapshot.processes.as_deref().expect("asked while in use");
    let found: Vec<(String, String, bool)> = view::template_matches(list, processes, "wine")
        .into_iter()
        .map(|found| (found.program, found.profile, found.ignored))
        .collect();
    assert_eq!(
        found,
        [
            ("battle.net.exe".into(), "wine-launchers".into(), true),
            ("wow.exe".into(), "wine-games".into(), false),
        ]
    );
    assert_eq!(
        fixture.mock.calls("processes.list")[0],
        json!({"games_only": true, "limit": 2000})
    );

    // the catch-all with a pattern of one's own: only part of the template is in use
    let mut client = client(&fixture);
    let mine =
        json!({"profile": {"kind": "regex", "name": "wine-games", "pattern": "^w.*\\.exe$"}});
    let _: Checked = client.ask("profiles.set", mine).unwrap();
    let snapshot = source.fetch(&mut Session::default());
    assert_eq!(
        view::template_use(snapshot.profiles.as_ref().unwrap(), "wine"),
        Some(view::TemplateUse::Partly {
            missing: vec![],
            changed: vec!["wine-games".into()],
        })
    );

    // a daemon from before the mark: the window compares with its own template and comes to
    // the same, and asks what runs as before
    fixture.mock.with(|state| state.templates = false);
    let asked = fixture.mock.calls("processes.list").len();
    let snapshot = source.fetch(&mut Session::default());
    assert_eq!(
        view::template_use(snapshot.profiles.as_ref().unwrap(), "wine"),
        Some(view::TemplateUse::Partly {
            missing: vec![],
            changed: vec!["wine-games".into()],
        })
    );
    assert!(snapshot.processes.is_some());
    assert_eq!(fixture.mock.calls("processes.list").len(), asked + 1);
    // without its own pattern for the catch-all, the whole template is in use again
    let _: Deleted = client
        .ask(
            "profiles.delete",
            json!({"profile": {"kind": "regex", "name": "wine-games"}}),
        )
        .unwrap();
    let snapshot = source.fetch(&mut Session::default());
    assert_eq!(
        view::template_use(snapshot.profiles.as_ref().unwrap(), "wine"),
        Some(view::TemplateUse::Full)
    );
}

/// A pattern of many lines, as the template's lists are written, goes to the daemon and comes
/// back unchanged: line breaks, indentation and comments included.
#[test]
fn a_pattern_of_many_lines_is_saved_and_listed_as_it_was_written() {
    let fixture = fixture("multiline");
    let wine = Config::parse(include_str!("../../src/templates/wine.toml")).unwrap();
    fixture
        .mock
        .with(|state| state.config = mock::profiles_of(&wine, Source::Config));
    let mut client = client(&fixture);
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let declared = list
        .in_effect(&Origin::Regex {
            name: "wine-system".into(),
        })
        .unwrap()
        .clone();
    let written = declared.pattern.clone().unwrap();
    assert!(written.contains("\n  # ") && written.contains("\n  | "));
    // override it as the editor does, with one more name at the end of the list
    let mut draft = Draft::edit(&declared, list.revision);
    let changed = written.replace(")\\.exe$", "  | gcdemo\n)\\.exe$");
    draft.profile.pattern = Some(changed.clone());
    let saved: Checked = client
        .ask("profiles.set", draft.params(true, list.power_form()))
        .unwrap();
    assert_eq!(saved.profile.pattern.as_deref(), Some(changed.as_str()));
    let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
    let own = list
        .in_effect(&Origin::Regex {
            name: "wine-system".into(),
        })
        .unwrap();
    assert_eq!(own.source, Source::State);
    assert_eq!(own.pattern.as_deref(), Some(changed.as_str()));
    // changed, so no longer the template's
    assert_eq!(own.template, None);
}

/// A running game's priorities and cores go into its own profile on a daemon that knows the
/// keys; a daemon from before them is not sent them. A setting without effect here, or cores
/// the machine lacks, are left to be inherited.
#[test]
fn the_priorities_and_cores_of_a_running_game_are_kept_only_where_the_daemon_knows_them() {
    for threads in [true, false] {
        let fixture = fixture(if threads {
            "threads-new"
        } else {
            "threads-old"
        });
        fixture.mock.with(|state| {
            state.threads = threads;
            // a daemon from before the keys cannot have them in its files either
            let text = if threads {
                "[default]\nnice = -5\nio_priority = \"best-effort/0\"\n\
                 [games.\"game.exe\"]\npin_cores = \"cache\"\n"
            } else {
                "[games.\"game.exe\"]\nx3d_mode = \"cache\"\n"
            };
            state.config = mock::profiles_of(&Config::parse(text).unwrap(), Source::Config);
        });
        let mut client = client(&fixture);
        let list: ProfileList = client.ask("profiles.list", Value::Null).unwrap();
        assert_eq!(list.knows_threads(), threads);
        let mut why = gamecore_ui::model::Why::default();
        why.fields.nice = Origin::General;
        why.fields.io_priority = Origin::General;
        why.fields.pin_cores = Origin::Game {
            key: "game.exe".to_string(),
        };
        let game = Game {
            key: "game.exe".to_string(),
            name: "game.exe".to_string(),
            why,
            ..Game::default()
        };
        // I/O priorities do nothing here
        let support = |key: &str, state| Support {
            state,
            profile_key: key.to_string(),
            ..Support::default()
        };
        let machine = Machine {
            support: [
                (
                    "nice".to_string(),
                    support("nice", SupportState::Applicable),
                ),
                (
                    "io_priority".to_string(),
                    support("io_priority", SupportState::NoEffect),
                ),
            ]
            .into(),
            cores: Some([("cache".to_string(), "0-7,16-23".to_string())].into()),
            ..Machine::default()
        };
        let draft = from_game(&game, &list, &machine);
        let params = draft.params(true, list.power_form());
        let profile = &params["profile"];
        if threads {
            assert_eq!(profile["nice"], -5, "{params}");
            assert_eq!(profile["pin_cores"], "cache", "{params}");
            assert!(profile.get("io_priority").is_none(), "{params}");
        } else {
            assert!(profile.get("nice").is_none(), "{params}");
        }
        let saved: Checked = client.ask("profiles.set", params).unwrap();
        assert!(saved.created || !saved.overrides);
    }
}

#[test]
fn a_daemon_started_anew_is_asked_again_for_what_a_game_gets() {
    use gamecore_ui::backend::{Session, Source as Backend};
    use gamecore_ui::config::X3dMode;
    let dir = std::env::temp_dir().join(format!("gc-anew-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = Backend {
        socket: dir.join("sock"),
        program: "/nonexistent/gamecore".into(),
        config_path: dir.join("config.toml"),
        runtime_dir: dir.clone(),
        timeout: Duration::from_secs(5),
    };
    // both count their revisions from 1
    let start = |mode| {
        let daemon = Mock::start(&source.socket);
        daemon.with(|state| {
            state.custom = vec![Profile {
                x3d_mode: Some(mode),
                ..game("10")
            }];
        });
        daemon
    };
    let mut session = Session::default();
    let mode = |session: &mut Session| source.fetch(session).effective["10"].profile.x3d_mode;
    let first = start(X3dMode::Cache);
    let before = mode(&mut session);
    drop(first);
    let _ = source.fetch(&mut session);
    let _second = start(X3dMode::Frequency);
    let after = mode(&mut session);
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(before, after);
}

#[test]
fn while_nothing_happens_only_the_status_is_asked_again() {
    use gamecore_ui::backend::{Daemon, Session, Source as Backend};
    let dir = std::env::temp_dir().join(format!("gc-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = Backend {
        socket: dir.join("sock"),
        program: "/nonexistent/gamecore".into(),
        config_path: dir.join("config.toml"),
        runtime_dir: dir.clone(),
        timeout: Duration::from_secs(5),
    };
    let daemon = Mock::start(&source.socket);
    let asked = |method: &str| daemon.calls(method).len();
    let mut session = Session::default();
    let first = source.look(&mut session);
    assert_eq!((asked("status"), asked("hardware")), (1, 1));
    let second = source.look(&mut session);
    assert_eq!((asked("status"), asked("hardware")), (2, 1));
    assert_eq!(asked("processes.list"), 1);
    assert!(matches!(second.daemon, Daemon::Running(_)));
    assert_eq!(first.profiles, second.profiles);
    // asked for everything: something was announced, or a page was opened
    source.fetch(&mut session);
    assert_eq!((asked("status"), asked("hardware")), (3, 2));
    // the daemon is gone: the last answers are not shown as if it were there
    drop(daemon);
    let gone = source.look(&mut session);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!matches!(gone.daemon, Daemon::Running(_)));
}

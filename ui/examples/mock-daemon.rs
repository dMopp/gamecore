//! A stand-in daemon for trying the window before the real daemon has its socket.
//!
//!   cargo run --example mock-daemon -- /tmp/gc/gamecore.sock [CONFIG.toml]
//!   cargo run -- --socket /tmp/gc/gamecore.sock
//!
//! It speaks docs/protocol.md, takes the declarative profiles from CONFIG.toml (default
//! /etc/gamecore/config.toml), passes on what the real `gamecore status --json` and `gamecore
//! hardware --json` say, and lists this user's processes. Profiles changed through it live in
//! memory only: nothing on the system is touched, and no setting follows a profile.
//!
//! It speaks version 2 of the protocol (the power profile by name). Two variables change that:
//!
//!   GAMECORE_MOCK_PROTOCOL=1                           a daemon from before: `performance` on or off
//!   GAMECORE_MOCK_POWER_PROFILES=balanced,power-saver  the profiles this machine offers
//!   GAMECORE_MOCK_READ_ONLY=1                          this user may not change profiles
//!   GAMECORE_MOCK_GAME=3400960=Oaken\ Tower            a Steam game shown as running, for pictures;
//!   GAMECORE_MOCK_SEEN=1                               games seen once, for "Detected games";
//!   GAMECORE_MOCK_HELD=ananicy,scx                     for pictures of what is not applied: a
//!                                                      running ananicy-cpp with a rule for wow.exe
//!                                                      (and the schedulers it keeps from starting);
//!                                                      the shown game's own profile with scx_lavd,
//!                                                      nice not applied under it;
//!                                                      with scx-service too, scx.service runs
//!                                                      scx_cosmos: the scheduler is not started
//!                                                      and nice is decided by scx_cosmos
//!   GAMECORE_MOCK_STATUS=FILE                          the status to report, as JSON, instead of asking
//!                                                      `gamecore status --json`; a game's `since` of 0
//!                                                      or less counts as seconds before now
//!   GAMECORE_MOCK_HARDWARE=FILE                        the hardware to report, as JSON, instead of
//!                                                      asking `gamecore hardware --json` (which a
//!                                                      sandbox without systemd answers otherwise)
//!   GAMECORE_MOCK_CUSTOM=daemon                        the user's own profiles from the running daemon;
//!                                                      no process is started, nothing is set
//!                                                      (default: all three)

#[path = "../tests/support/mock.rs"]
mod mock;

use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use gamecore_ui::config::Config;
use gamecore_ui::protocol::{PowerForm, Source};
use serde_json::{json, Value};

fn ask(arguments: &[&str]) -> Option<Value> {
    let output = Command::new("gamecore").args(arguments).output().ok()?;
    serde_json::from_slice(&output.stdout).ok()
}

/// This user's processes, roughly as the daemon names them: the program without its
/// directory, in lower case.
fn processes() -> Vec<Value> {
    let own = unsafe_free_uid();
    let mut processes = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        use std::os::unix::fs::MetadataExt;
        if entry.metadata().map(|meta| meta.uid()).ok() != Some(own) {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let arguments: Vec<String> = raw
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        let Some(program) = arguments.first() else {
            continue;
        };
        let name = program
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(program)
            .to_lowercase();
        processes.push(json!({
            "pid": pid, "uid": own, "user": std::env::var("USER").unwrap_or_default(),
            "name": name, "cmdline": arguments.join(" "),
        }));
    }
    processes.sort_by_key(|process| process["pid"].as_u64());
    processes
}

/// Make a report of the installed daemon say what a daemon of version 2 says about the power
/// profile: the key of the setting, and the profiles the machine offers. The status wraps the
/// verdict in `support`, the hardware report is the verdict itself.
fn name_power_profiles(report: &mut Value, offered: &[String]) {
    let power = &mut report["settings"]["power_profile"];
    if !power.is_object() {
        return;
    }
    let support = if power.get("support").is_some() {
        &mut power["support"]
    } else {
        power
    };
    if support.is_object() {
        support["profile_key"] = json!("power_profile");
        support["values"] = json!(offered);
    }
}

/// The uid this program runs as, without a call into libc.
fn unsafe_free_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").map_or(0, |meta| meta.uid())
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let Some(socket) = arguments.next() else {
        eprintln!("usage: mock-daemon SOCKET [CONFIG.toml]");
        std::process::exit(2);
    };
    let config = arguments
        .next()
        .unwrap_or_else(|| "/etc/gamecore/config.toml".to_string());
    if let Some(dir) = Path::new(&socket).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let daemon = mock::Mock::start(Path::new(&socket));
    let declared = std::fs::read_to_string(&config)
        .ok()
        .and_then(|text| Config::parse(&text).ok())
        .map(|config| mock::profiles_of(&config, Source::Config))
        .unwrap_or_default();
    let old = std::env::var("GAMECORE_MOCK_PROTOCOL").as_deref() == Ok("1");
    let read_only = std::env::var("GAMECORE_MOCK_READ_ONLY").as_deref() == Ok("1");
    let offered: Vec<String> = std::env::var("GAMECORE_MOCK_POWER_PROFILES")
        .unwrap_or_else(|_| "performance,balanced,power-saver".to_string())
        .split(',')
        .map(|profile| profile.trim().to_string())
        .filter(|profile| !profile.is_empty())
        .collect();
    // games seen once by a real start, as the daemon keeps them (GAMECORE_MOCK_SEEN=1)
    let seen = std::env::var("GAMECORE_MOCK_SEEN").is_ok_and(|on| on == "1");
    // the user's own profiles as the running daemon has them, read only
    // (GAMECORE_MOCK_CUSTOM=daemon)
    let custom: Vec<gamecore_ui::protocol::Profile> =
        if std::env::var("GAMECORE_MOCK_CUSTOM").is_ok_and(|from| from == "daemon") {
            ask(&["call", "profiles.list"])
                .and_then(|list| {
                    serde_json::from_value::<Vec<gamecore_ui::protocol::Profile>>(
                        list["profiles"].clone(),
                    )
                    .ok()
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|profile: &gamecore_ui::protocol::Profile| profile.source == Source::State)
                .collect()
        } else {
            Vec::new()
        };
    // many profiles and seen games, for how the window copes (GAMECORE_MOCK_MANY=1): 100
    // game profiles, half of them Steam games with pictures in Steam's cache, 15 regex
    // profiles and 50 games seen once
    // GAMECORE_MOCK_MANY=30: that many game profiles; =1: a hundred
    let many: usize = match std::env::var("GAMECORE_MOCK_MANY").ok().as_deref() {
        Some("1") => 100,
        Some(count) => count.parse().unwrap_or(0),
        None => 0,
    };
    let cached: Vec<String> = std::env::var_os("HOME")
        .map(|home| Path::new(&home).join(".local/share/Steam/appcache/librarycache"))
        .and_then(|cache| std::fs::read_dir(cache).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_digit()))
        .collect();
    daemon.with(|state| {
        if many > 0 {
            let profile = |value: Value| serde_json::from_value(value).ok();
            for n in 0..many {
                let (key, name) = match cached.get(n / 2) {
                    Some(appid) if n % 2 == 0 => (appid.clone(), format!("Steam game {appid}")),
                    _ => (format!("game-{n:03}.exe"), format!("Program game number {n}")),
                };
                state.custom.extend(profile(json!({"kind": "game", "key": key, "name": name,
                    "source": "state", "x3d_mode": "cache"})));
            }
            for n in 0..15 {
                state.custom.extend(profile(json!({"kind": "regex", "name": format!("many-{n:02}"),
                    "pattern": format!("^many-{n:02}-.*\\.exe$"), "source": "state"})));
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            let seen: Vec<Value> = (0..50)
                .map(|n| {
                    let (key, kind) = match cached.get(50 + n) {
                        Some(appid) if n % 2 == 0 => (appid.clone(), "steam"),
                        _ => (format!("seen-{n:03}.exe"), "program"),
                    };
                    json!({"key": key, "kind": kind, "name": format!("Seen game {n}"),
                           "by": if kind == "steam" { "steam" } else { "regex" },
                           "regex": if kind == "steam" { Value::Null } else { json!("wine-games") },
                           "first_seen": now - 86_400 * 40, "last_seen": now - 3_600 * n as u64,
                           "starts": n + 1, "uid": 1000, "user": "player",
                           "has_profile": false, "running": false})
                })
                .collect();
            state.seen = Some(seen);
        }
        if seen {
            let day = 24 * 60 * 60;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            state.seen = Some(vec![
                json!({"key": "1942280", "name": "Brotato", "by": "steam", "kind": "steam", "has_profile": false, "running": false, "user": "player",
                       "first_seen": now - 20 * day, "last_seen": now - 2 * 60 * 60, "starts": 14}),
                // no profile of the example configuration matches these: they get the general one
                json!({"key": "1794680", "name": "Vampire Survivors", "by": "steam", "kind": "steam", "has_profile": false, "running": false, "user": "player",
                       "first_seen": now - 9 * day, "last_seen": now - 3 * day, "starts": 5}),
                json!({"key": "1366540", "name": "Dyson Sphere Program", "by": "steam", "kind": "steam", "has_profile": false, "running": false, "user": "player",
                       "first_seen": now - 40 * day, "last_seen": now - 31 * day, "starts": 2}),
            ]);
        }
        state.config = declared;
        state.custom.extend(custom);
        state.write = !read_only;
        // what today's daemon knows; a daemon of protocol 1 knew none of it
        state.scx = !old;
        state.threads = !old;
        if old {
            state.power = PowerForm::Switch;
        }
    });
    println!(
        "stand-in daemon on {socket} (protocol version {}); declarative profiles from {config}; \
         Ctrl-C ends it",
        if old { 1 } else { 2 }
    );
    let shown_game = std::env::var("GAMECORE_MOCK_GAME").ok().and_then(|spec| {
        let (key, name) = spec.split_once('=')?;
        Some((key.to_string(), name.to_string()))
    });
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
        .saturating_sub(47 * 60);
    let held: Vec<String> = std::env::var("GAMECORE_MOCK_HELD")
        .unwrap_or_default()
        .split(',')
        .map(|part| part.trim().to_string())
        .collect();
    let ananicy = held.iter().any(|part| part == "ananicy");
    let scx = held.iter().any(|part| part == "scx");
    let scx_service = held.iter().any(|part| part == "scx-service");
    if let (true, Some((key, name))) = (scx, &shown_game) {
        // the shown game's own profile: a scheduler, and nice, which it decides itself
        daemon.with(|state| {
            state.custom.extend(
                serde_json::from_value(json!({"kind": "game", "key": key, "name": name,
                    "source": "state", "scx_scheduler": "scx_lavd", "nice": -5,
                    "io_priority": "best-effort/0"}))
                .ok(),
            );
        });
    }
    if ananicy {
        // a game ananicy-cpp's rules name
        daemon.with(|state| {
            state.custom.extend(
                serde_json::from_value(json!({"kind": "game", "key": "wow.exe",
                    "name": "World of Warcraft", "source": "state"}))
                .ok(),
            );
        });
    }
    const SCX_SERVICE: &str = "two programs start sched_ext schedulers here: scx.service runs \
                               one, and scx_loader is installed too; GameCore switches them only \
                               through scx_loader and never against scx.service";
    const RULE: &str = "ananicy-cpp sets this for Wow.exe (rule in \
                        /etc/ananicy.d/00-default/Games/wow.rules, type Game)";
    let mut games = Value::Null;
    loop {
        let mut status = match std::env::var_os("GAMECORE_MOCK_STATUS") {
            Some(file) => std::fs::read(file)
                .ok()
                .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
                .map(|mut status| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |since| since.as_secs() as i64);
                    for game in status["games"].as_array_mut().into_iter().flatten() {
                        if let Some(before) = game["since"].as_i64().filter(|since| *since <= 0) {
                            game["since"] = json!(now + before);
                        }
                    }
                    status
                }),
            None => ask(&["status", "--json"]),
        };
        if let (Some(status), Some((key, name))) = (status.as_mut(), &shown_game) {
            // as the daemon reports a running game: the profiles that apply and the values
            // they ask for, as the real daemon resolves them for this key
            let effective = ask(&[
                "call",
                "profiles.effective",
                &json!({ "key": key }).to_string(),
            ])
            .unwrap_or(Value::Null);
            let why = effective["why"].clone();
            status["games"] = json!([{
                "key": key,
                "name": format!("{name} (Steam {key})"),
                "pids": [],
                "since": started,
                "profile": effective["describe"].clone(),
                "why": why,
            }]);
            let profile = &effective["profile"];
            let wanted = |setting: &str| -> Option<Value> {
                let (field, value) = match setting {
                    "x3d_mode" => ("x3d_mode", profile["x3d_mode"].clone()),
                    "power_profile" => ("power_profile", profile["power_profile"].clone()),
                    "idle_inhibitor" => (
                        "inhibit_idle",
                        match profile["inhibit_idle"].as_bool() {
                            Some(true) => json!("on"),
                            _ => Value::Null,
                        },
                    ),
                    free => {
                        let value = ["units", "sysctl", "sysfs"]
                            .iter()
                            .find_map(|kind| profile[*kind].get(free).cloned())
                            .unwrap_or(Value::Null);
                        let builtin = why["fields"]["free"][free]["kind"] == "builtin";
                        return (!builtin && value.is_string()).then_some(value);
                    }
                };
                let builtin = why["fields"][field]["kind"] == "builtin";
                (!builtin && value.is_string() && value != "keep").then_some(value)
            };
            // what is set in the profile but not applied, as the daemon says it
            let mut kept = serde_json::Map::new();
            if scx && scx_service {
                kept.insert(
                    "nice".into(),
                    json!({"skipped": {"value": "-5", "reason":
                    "scx_cosmos is running (not started by GameCore) and decides this itself \
                     (it reads the nice value as a task's weight)"}}),
                );
                kept.insert(
                    "sched_ext".into(),
                    json!({"skipped": {"value": "scx_lavd/auto", "reason": SCX_SERVICE}}),
                );
            } else if scx {
                kept.insert(
                    "nice".into(),
                    json!({"skipped": {"value": "-5", "reason":
                    "not with scx_lavd: it decides this itself (it reads the nice value as a \
                     task's weight)"}}),
                );
            }
            if scx {
                kept.insert(
                    "io_priority".into(),
                    json!({"set": "best-effort/0", "threads": 38,
                    "restore": ["none"]}),
                );
            }
            if ananicy && scx {
                kept.insert(
                    "sched_ext".into(),
                    json!({"skipped": {"value": "scx_lavd/auto",
                    "reason": "scx_lavd is not started while ananicy-cpp runs: ananicy-cpp \
                     sets nice for Wow.exe (rule in /etc/ananicy.d/00-default/Games/wow.rules), \
                     which it reads as a task's weight - turn ananicy-cpp off to use it \
                     (docs/ananicy.md)"}}),
                );
            }
            if !kept.is_empty() {
                status["games"][0]["settings"] = Value::Object(kept);
            }
            if let Some(settings) = status["settings"].as_object_mut() {
                for (setting, entry) in settings.iter_mut() {
                    let Some(value) = wanted(setting) else {
                        continue;
                    };
                    let before = entry["current"].clone();
                    // a unit to be frozen that does not run stays as it is
                    let now = if value == "frozen" && before == "stopped" {
                        before.clone()
                    } else {
                        value.clone()
                    };
                    entry["set"] = value;
                    entry["current"] = now;
                    entry["restore"] = before;
                }
            }
        }
        let mut hardware = match std::env::var_os("GAMECORE_MOCK_HARDWARE") {
            Some(file) => std::fs::read(file)
                .ok()
                .and_then(|text| serde_json::from_slice::<Value>(&text).ok()),
            None => ask(&["hardware", "--json"]),
        };
        if let (true, Some(hardware)) = (scx_service, hardware.as_mut()) {
            // scx.service runs, and scx_loader is installed too (what `gamecore hardware` says)
            hardware["settings"]["sched_ext"] = json!({
                "state": "not_applicable", "reason": SCX_SERVICE,
                "hint": "use one of the two: to let GameCore switch per game, stop and disable \
                         scx.service (scxcli start default does both); to keep scx.service, \
                         leave scx_scheduler out of the profiles",
                "profile_key": "scx_scheduler", "forced": false, "values": []
            });
        }
        if let (true, Some(hardware)) = (ananicy, hardware.as_mut()) {
            // a running ananicy-cpp with CachyOS-like rules: nice for every game of type Game
            let offered: Vec<String> = hardware["settings"]["sched_ext"]["values"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect();
            let schedulers: serde_json::Map<String, Value> = offered
                .iter()
                .map(|name| {
                    (
                        name.clone(),
                        json!(format!(
                            "{name} is not started while ananicy-cpp runs: ananicy-cpp sets nice \
                         for Wow.exe (rule in /etc/ananicy.d/00-default/Games/wow.rules), which \
                         it reads as a task's weight - turn ananicy-cpp off to use it \
                         (docs/ananicy.md)"
                        )),
                    )
                })
                .collect();
            hardware["ananicy"] = json!({
                "program": "ananicy-cpp", "pid": 1234, "dir": "/etc/ananicy.d",
                "rules": 2186, "broken": 0,
                "games": {"wow.exe": {"nice": RULE, "io_priority": RULE}},
                "sets": {"nice": "for Wow.exe (rule in /etc/ananicy.d/00-default/Games/wow.rules)",
                         "ioclass": "for Wow.exe (rule in /etc/ananicy.d/00-default/Games/wow.rules)",
                         "sched": "for Wow.exe (rule in /etc/ananicy.d/00-default/Games/wow.rules)"},
                "schedulers": schedulers,
            });
        }
        if !old {
            for report in [&mut status, &mut hardware].into_iter().flatten() {
                name_power_profiles(report, &offered);
            }
        }
        let processes = processes();
        daemon.with(|state| {
            if let Some(status) = status {
                // a game came or went: tell the window, as the daemon would
                if status["games"] != games {
                    games = status["games"].clone();
                    state.emit("game_changed", json!({}));
                }
                state.status = status;
            }
            if let Some(hardware) = hardware {
                state.hardware = hardware;
            }
            state.processes = processes;
        });
        thread::sleep(Duration::from_secs(1));
    }
}

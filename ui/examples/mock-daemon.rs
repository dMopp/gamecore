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
    daemon.with(|state| {
        state.config = declared;
        state.write = !read_only;
        if old {
            state.power = PowerForm::Switch;
        }
    });
    println!(
        "stand-in daemon on {socket} (protocol version {}); declarative profiles from {config}; \
         Ctrl-C ends it",
        if old { 1 } else { 2 }
    );
    let mut games = Value::Null;
    loop {
        let mut status = ask(&["status", "--json"]);
        let mut hardware = ask(&["hardware", "--json"]);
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

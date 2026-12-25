//! `gamecore measure`: one measurement, driven through the daemon's socket.
//!
//! The daemon switches the setting (`overrides.set`, a temporary override of the running
//! game); this process only watches MangoHud's log and works out the figures. The override
//! is bound to this process's connection: when it ends – done, Ctrl+C, killed – the daemon
//! drops the override and the game's profile applies again. A restarted daemon knows of no
//! override at all. Nothing is written into a profile and nothing into MangoHud's files (the
//! window's Benchmark page does that on a click of the user, not this command).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};

use super::{
    compare, current_log, log_folders, order, records_path, save_record, stretches, summary,
    Figures, Frame, LogReader, Mark, Measure, Record, Side, Stretch, Value, Verdict,
};
use crate::client::{Failure, Session};
use crate::{free, scanner, units};

/// Why `inhibit_idle` is not measured: holding the idle inhibitor changes whether the screen
/// blanks, not how the game runs, so its frame times cannot tell the two values apart.
pub const NOT_MEASURED_IDLE: &str = "inhibit_idle is not measured: it decides whether the \
     screen blanks, not how the game runs, so the frame times cannot tell its values apart";

pub const USAGE: &str = "\
usage: gamecore measure [--game KEY] [--rounds N] [--settle S] [--duration S] [--log FILE]
                        [--wait S] [--delay S] [--json] [--socket PATH] SETTING [A B]

Switches SETTING of the running game between A and B, round after round (A B, B A, ...),
and compares the frame times MangoHud logs. SETTING is a key of a profile (x3d_mode,
disable_split_lock, power_profile, scx_scheduler, scx_mode, nice, cpu_weight, io_priority,
pin_cores; each with two values, such as '-5 keep' or 'cache keep') or a free setting of the
declarative configuration (its path or sysctl name). x3d_mode defaults to 'cache frequency',
disable_split_lock to 'true false'; scx_scheduler takes 'scx_lavd' or 'scx_lavd/gaming', a
mode only the scheduler has (one it lacks runs as auto and is refused). A systemd unit of the
configuration compares 'frozen' or 'stopped' with 'keep' (running) - while it runs. The
idle inhibitor (inhibit_idle) changes no frame time and is not measured.
Defaults: 4 rounds, 10 s to settle and 30 s measured per value. --delay S counts S seconds
down before anything is switched or logged, to go back to the game (default 0). Needs the
group that may change profiles (wheel), MangoHud in the game and its log running
(Shift_L+F2).";

/// What was asked for.
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub game: Option<String>,
    pub setting: String,
    pub a: Value,
    pub b: Value,
    pub rounds: usize,
    pub settle: u64,
    pub duration: u64,
    pub log: Option<PathBuf>,
    pub wait: u64,
    /// Seconds counted down before the first step, to go back to the game.
    pub delay: u64,
    pub json: bool,
    pub socket: Option<PathBuf>,
}

/// The settings a value of `setting` is, in the JSON form of a profile.
pub fn settings_for(setting: &str, value: &str) -> Result<Json, String> {
    let truth = |value: &str| match value {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        other => Err(format!(
            "disable_split_lock is true or false, not '{other}'"
        )),
    };
    Ok(match setting {
        "x3d_mode" | "power_profile" | "scx_mode" => json!({ setting: value }),
        "disable_split_lock" => json!({ setting: truth(value)? }),
        "scx_scheduler" => match value.split_once('/') {
            Some((scheduler, mode)) => json!({"scx_scheduler": scheduler, "scx_mode": mode}),
            None => json!({"scx_scheduler": value}),
        },
        "inhibit_idle" => return Err(NOT_MEASURED_IDLE.to_string()),
        // a number, or "keep"
        "nice" | "cpu_weight" => match value.parse::<i64>() {
            Ok(number) => json!({ setting: number }),
            Err(_) => json!({ setting: value }),
        },
        "io_priority" | "pin_cores" => json!({ setting: value }),
        free if free::Kind::of(free).is_some() => {
            let table = free::Kind::of(free).map_or("", free::Kind::table);
            json!({ table: { free: value } })
        }
        other => {
            return Err(format!(
                "'{other}' is no setting: use x3d_mode, disable_split_lock, power_profile, \
                 scx_scheduler, scx_mode, nice, cpu_weight, io_priority, pin_cores, or a free \
                 setting of the configuration (a sysfs path, a sysctl, a systemd unit)"
            ))
        }
    })
}

fn number(
    args: &mut std::slice::Iter<String>,
    flag: &str,
    min: u64,
    max: u64,
) -> Result<u64, String> {
    let text = args.next().ok_or(format!("{flag} needs a number"))?;
    match text.parse::<u64>() {
        Ok(number) if (min..=max).contains(&number) => Ok(number),
        _ => Err(format!("{flag} is a whole number from {min} to {max}")),
    }
}

pub fn parse(args: &[String]) -> Result<Plan, String> {
    let mut plan = Plan {
        game: None,
        setting: String::new(),
        a: Value {
            label: String::new(),
            settings: Json::Null,
        },
        b: Value {
            label: String::new(),
            settings: Json::Null,
        },
        rounds: 4,
        settle: 10,
        duration: 30,
        log: None,
        wait: 120,
        delay: 0,
        json: false,
        socket: None,
    };
    let mut positional = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--game" => plan.game = Some(args.next().ok_or("--game needs a key")?.to_lowercase()),
            "--rounds" => plan.rounds = number(&mut args, "--rounds", 1, 20)? as usize,
            "--settle" => plan.settle = number(&mut args, "--settle", 0, 600)?,
            "--duration" => plan.duration = number(&mut args, "--duration", 2, 1800)?,
            "--wait" => plan.wait = number(&mut args, "--wait", 0, 3600)?,
            "--delay" => plan.delay = number(&mut args, "--delay", 0, 300)?,
            "--log" => plan.log = Some(PathBuf::from(args.next().ok_or("--log needs a file")?)),
            "--socket" => {
                plan.socket = Some(PathBuf::from(args.next().ok_or("--socket needs a path")?))
            }
            "--json" => plan.json = true,
            "--help" | "-h" => return Err(USAGE.to_string()),
            // a negative number is a value (nice -5), not an option
            flag if flag.starts_with('-')
                && flag.len() > 1
                && !flag[1..].starts_with(|c: char| c.is_ascii_digit()) =>
            {
                return Err(format!("unknown option '{flag}'\n\n{USAGE}"))
            }
            _ => positional.push(arg.clone()),
        }
    }
    let (setting, a, b) = match positional.as_slice() {
        [setting] if setting == "x3d_mode" => (setting.clone(), "cache".into(), "frequency".into()),
        [setting] if setting == "disable_split_lock" => {
            (setting.clone(), "true".into(), "false".into())
        }
        [setting, a, b] => (setting.clone(), a.clone(), b.clone()),
        [_] => return Err(format!("name the two values to compare\n\n{USAGE}")),
        _ => return Err(USAGE.to_string()),
    };
    if a == b {
        return Err(format!("A and B are both '{a}': nothing to compare"));
    }
    plan.a = Value {
        settings: settings_for(&setting, &a)?,
        label: a,
    };
    plan.b = Value {
        settings: settings_for(&setting, &b)?,
        label: b,
    };
    plan.setting = setting;
    Ok(plan)
}

/// How a measurement ended without a result.
enum Stop {
    /// Ctrl+C or another signal.
    Interrupted,
    /// Something went wrong; why, in a sentence.
    Failed(String),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Stop {
        match failure {
            Failure::Gone(why) => Stop::Failed(format!(
                "{why}: the daemon was stopped or restarted, and a new one applies the \
                 profile again"
            )),
            refused => Stop::Failed(format!("the daemon refused: {refused}")),
        }
    }
}

/// Where the lines for people go: stdout, or stderr when stdout is for `--json`.
struct Out {
    json: bool,
}

impl Out {
    fn say(&self, text: impl AsRef<str>) {
        if self.json {
            eprintln!("{}", text.as_ref());
        } else {
            println!("{}", text.as_ref());
        }
    }
}

/// How long a log may stand still before the measurement gives up.
const STALL: Duration = Duration::from_secs(10);
/// How long the daemon may take to bring a setting to its value.
const SWITCH: Duration = Duration::from_secs(15);
/// How often the log is read, and the daemon asked whether all is as it should be.
const POLL: Duration = Duration::from_millis(200);
const CHECK: Duration = Duration::from_secs(2);

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn minutes(seconds: u64) -> String {
    match seconds {
        0..=89 => format!("{seconds} s"),
        _ => format!("{} min {} s", seconds / 60, seconds % 60),
    }
}

/// `gamecore measure …`. `default_socket` is the daemon's socket unless `--socket` says.
pub fn measure(args: &[String], default_socket: PathBuf) -> Result<ExitCode, String> {
    let plan = parse(args)?;
    let out = Out { json: plan.json };
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&stop))
            .map_err(|e| format!("cannot install signal handler: {e}"))?;
    }
    let socket = plan.socket.clone().unwrap_or(default_socket);
    let mut session = Session::connect(&socket)?;
    let hello = session
        .call("hello", json!({}))
        .map_err(|e| e.to_string())?;
    if hello["write"] != true {
        return Err(format!(
            "only root and members of the group {} may switch settings; a measurement \
             switches them",
            hello["write_group"].as_str().unwrap_or("wheel")
        ));
    }
    if hello["dry_run"] == true {
        return Err(
            "the daemon runs with --dry-run and changes nothing: both values would be the same"
                .to_string(),
        );
    }
    let status = session
        .call("status", json!({}))
        .map_err(|e| e.to_string())?;
    if !status["gamemode"].is_null() {
        return Err(
            "Feral GameMode is in use; GameCore changes no setting while it is, so nothing \
             can be measured"
                .to_string(),
        );
    }
    let game = pick_game(&status, plan.game.as_deref())?;

    // time to go back to the game before anything happens; Ctrl+C here changes nothing
    let mut alive = Alive::default();
    match countdown(&out, plan.delay, &stop, &mut || alive.keep(&mut session)) {
        Ok(()) => {}
        Err(Stop::Interrupted) => {
            out.say("\nInterrupted before it began: nothing was changed.");
            return Ok(ExitCode::from(130));
        }
        Err(Stop::Failed(why)) => return Err(why),
    }
    let mut logging = Logging::default();
    let result = run(&plan, &out, &mut session, &game, &stop, &mut logging);
    // whatever happened: the override goes, the profile applies again. When the connection
    // is gone the daemon has dropped it already.
    let cleared = session.call("overrides.clear", json!({}));
    logging.finish(&out);
    match result {
        Ok(record) => {
            if cleared.is_ok() {
                out.say(format!(
                    "\nThe override is cleared: {} has its profile again ({}).",
                    record.name,
                    now_values(&mut session, &record)
                ));
            }
            report(&plan, &out, &record);
            Ok(ExitCode::SUCCESS)
        }
        Err(Stop::Interrupted) => {
            out.say("\nInterrupted: nothing was saved; the game has its profile again.");
            Ok(ExitCode::from(130))
        }
        Err(Stop::Failed(why)) => {
            let back = if cleared.is_ok() {
                "the game has its profile again"
            } else {
                "the daemon has dropped the override"
            };
            Err(format!("{why}\nNothing was saved; {back}."))
        }
    }
}

/// MangoHud's log as far as this measurement had to do with it.
#[derive(Default)]
struct Logging {
    /// MangoHud's control socket for the game, when its configuration names one and MangoHud
    /// answers on it.
    control: Option<super::control::Control>,
    /// The configuration names a socket, but MangoHud does not answer on it.
    silent: bool,
    /// The log that was read.
    log: Option<PathBuf>,
    /// Without a socket: the files of settings MangoHud reads for the game and watches, to
    /// have it reload them (reload.rs).
    reload: Vec<PathBuf>,
    /// Why they cannot be used for it, if they cannot.
    no_reload: Option<String>,
    /// The lines `autostart_log=1` this measurement appended to start the log.
    appended: Vec<super::reload::Appended>,
    /// Where they are on record.
    record: Option<PathBuf>,
}

/// What is said when nothing could stop MangoHud's log.
fn still_logging(silent: bool, no_reload: Option<&str>) -> String {
    if let Some(why) = no_reload {
        return format!(
            "MangoHud is still logging: press Shift_L+F2 in the game to stop it ({why})."
        );
    }
    if silent {
        return "MangoHud is still logging: press Shift_L+F2 in the game to stop it.".to_string();
    }
    format!(
        "MangoHud is still logging: press Shift_L+F2 in the game to stop it. With control={} in \
         MangoHud.conf (the window's Benchmark page sets it up), gamecore measure starts and \
         stops the log itself – where MangoHud answers on it, which under Proton/DXVK it often \
         does not.",
        super::control::SUGGESTED
    )
}

impl Logging {
    /// The measurement is over: MangoHud's log ends with it, through its control socket, or
    /// the user is told to end it.
    fn finish(&mut self, out: &Out) {
        match (&mut self.control, &self.log) {
            (Some(control), _) => match control.logging(false) {
                Ok(()) => out.say(format!(
                    "MangoHud's log is stopped (its control socket {}).",
                    control.name
                )),
                Err(error) => out.say(format!(
                    "MangoHud's log could not be stopped through its control socket {} \
                     ({error}): press Shift_L+F2 in the game to stop it.",
                    control.name
                )),
            },
            (None, _) if !self.appended.is_empty() => {
                for appended in &self.appended {
                    let file = appended.file.display();
                    match appended.undo() {
                        Ok(true) if self.log.as_deref().is_none_or(log_ended) => out.say(format!(
                            "MangoHud's log is stopped: {file} is as it was before, and reloading \
                             it ended the log."
                        )),
                        Ok(true) => out.say(format!(
                            "{file} is as it was before, but MangoHud did not stop logging when \
                             it reloaded it: press Shift_L+F2 in the game to stop it."
                        )),
                        Ok(false) => out.say(format!(
                            "{file} was changed during the measurement, so the line \
                             autostart_log=1 gamecore measure appended is left in it: take it \
                             out, and MangoHud stops logging."
                        )),
                        Err(error) => out.say(format!(
                            "The line autostart_log=1 could not be taken out of {file} ({error}): \
                             take it out, and MangoHud stops logging."
                        )),
                    }
                }
                if let Some(record) = &self.record {
                    super::reload::forget(record, &self.appended);
                }
            }
            (None, Some(_)) if !self.reload.is_empty() => {
                let mut stopped = Vec::new();
                for file in &self.reload {
                    match super::reload::nudge(file) {
                        Ok(()) => stopped.push(file.display().to_string()),
                        Err(error) => out.say(format!(
                            "MangoHud's settings ({}) could not be reloaded ({error}).",
                            file.display()
                        )),
                    }
                }
                if stopped.is_empty() {
                    out.say(still_logging(self.silent, None));
                } else if self.log.as_deref().is_none_or(log_ended) {
                    out.say(format!(
                        "MangoHud's log is stopped: it reloaded its settings ({}, unchanged).",
                        stopped.join(", ")
                    ));
                } else {
                    out.say(format!(
                        "MangoHud did not stop logging when its settings ({}) were reloaded: \
                         press Shift_L+F2 in the game to stop it.",
                        stopped.join(", ")
                    ));
                }
            }
            (None, Some(_)) => out.say(still_logging(self.silent, self.no_reload.as_deref())),
            (None, None) => {}
        }
    }
}

/// Has MangoHud stopped writing `log`? MangoHud reloads 100 ms after the change and flushes
/// every frame; a log that does not grow for half a second after that has ended.
fn log_ended(log: &Path) -> bool {
    let size = || std::fs::metadata(log).map_or(0, |meta| meta.len());
    std::thread::sleep(Duration::from_millis(700));
    let before = size();
    std::thread::sleep(Duration::from_millis(600));
    size() == before
}

/// Lines `autostart_log=1` a measurement that was killed left in MangoHud's settings: taken out.
fn undo_left_behind(out: &Out) {
    let Some(record) = records_path().map(|path| path.with_file_name(AUTOSTART_RECORD)) else {
        return;
    };
    for said in take_out(&record) {
        out.say(said);
    }
}

/// Take out what `record` lists and forget it, except for a file that is there and cannot be
/// changed now: the next measurement tries again. What there is to say about each file.
fn take_out(record: &Path) -> Vec<String> {
    let mut said = Vec::new();
    let mut done = super::reload::left_behind(record);
    for appended in done.clone() {
        let file = appended.file.display();
        let left = match appended.undo() {
            Ok(true) => {
                said.push(format!(
                    "Took out the line autostart_log=1 an earlier measurement that was stopped \
                     left in {file}."
                ));
                continue;
            }
            Ok(false) => "the file was changed since".to_string(),
            Err(error) if appended.file.exists() => {
                said.push(format!(
                    "An earlier measurement that was stopped left the line autostart_log=1 in \
                     {file}, and it could not be taken out ({error}): take it out, or MangoHud \
                     logs every game. The next measurement tries again."
                ));
                done.retain(|other| *other != appended);
                continue;
            }
            Err(error) => error,
        };
        // nothing to say when whoever changed the file took the line out, or the file is gone
        let still_there = std::fs::read_to_string(&appended.file)
            .is_ok_and(|text| text.lines().any(|line| line.trim() == appended.line.trim()));
        if still_there {
            said.push(format!(
                "An earlier measurement that was stopped left the line autostart_log=1 in {file}, \
                 and it could not be taken out ({left}): take it out, or MangoHud logs every game."
            ));
        }
    }
    super::reload::forget(record, &done);
    said
}

/// The record of the lines appended to MangoHud's settings, next to the results.
const AUTOSTART_RECORD: &str = "mangohud-autostart.json";

/// The words of a second of the countdown; the window reads them (ui/src/bench.rs).
pub fn countdown_line(left: u64) -> String {
    format!("Starting in {left} s – switch to the game.")
}

/// The daemon closes a connection nothing was asked on for five minutes, and drops its
/// override: something is asked this often while there is nothing else to ask.
const ALIVE: Duration = Duration::from_secs(60);

struct Alive {
    asked: Instant,
}

impl Default for Alive {
    fn default() -> Alive {
        Alive {
            asked: Instant::now(),
        }
    }
}

impl Alive {
    fn keep(&mut self, session: &mut Session) -> Result<(), Stop> {
        if self.asked.elapsed() >= ALIVE {
            session.call("hello", json!({}))?;
            self.asked = Instant::now();
        }
        Ok(())
    }
}

/// Count `delay` seconds down, a line a second, with a call of `alive` each; Err when stopped
/// meanwhile.
fn countdown(
    out: &Out,
    delay: u64,
    stop: &AtomicBool,
    alive: &mut dyn FnMut() -> Result<(), Stop>,
) -> Result<(), Stop> {
    for left in (1..=delay).rev() {
        out.say(countdown_line(left));
        alive()?;
        let second = Instant::now() + Duration::from_secs(1);
        while Instant::now() < second {
            if stop.load(Ordering::Relaxed) {
                return Err(Stop::Interrupted);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

/// The game to measure: the one named, or the only one running.
fn pick_game(status: &Json, wanted: Option<&str>) -> Result<Game, String> {
    let games: Vec<Game> = status["games"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|game| Game {
            key: game["key"].as_str().unwrap_or_default().to_string(),
            name: game["name"].as_str().unwrap_or_default().to_string(),
            pids: game["pids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|pid| pid.as_u64().map(|pid| pid as u32))
                .collect(),
            others: 0,
        })
        .collect();
    let count = games.len();
    let listed = || {
        games
            .iter()
            .map(|game| format!("{} ({})", game.key, game.name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut found = match wanted {
        Some(key) => games
            .iter()
            .find(|game| game.key == key)
            .cloned()
            .ok_or_else(|| match count {
                0 => format!("no game runs; start '{key}' first"),
                _ => format!("'{key}' does not run; running: {}", listed()),
            })?,
        None => match games.as_slice() {
            [game] => game.clone(),
            [] => return Err("no game runs; start the game first, then measure".to_string()),
            _ => {
                return Err(format!(
                    "several games run; name one with --game: {}",
                    listed()
                ))
            }
        },
    };
    found.others = count - 1;
    Ok(found)
}

#[derive(Debug, Clone)]
struct Game {
    key: String,
    name: String,
    pids: Vec<u32>,
    /// Other games running at the same time.
    others: usize,
}

/// The settings an override names, now, in words: `x3d_mode=cache`.
fn now_values(session: &mut Session, record: &Record) -> String {
    let wanted: Vec<String> = setting_names(&record.a.settings);
    let Ok(status) = session.call("status", json!({})) else {
        return "the daemon did not say what the setting is now".to_string();
    };
    wanted
        .iter()
        .map(|name| {
            let current = &status["settings"][name]["current"];
            format!("{name}={}", current.as_str().unwrap_or("?"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The names of the settings (as `status.settings` has them) a profile in JSON form sets.
fn setting_names(settings: &Json) -> Vec<String> {
    let mut names = Vec::new();
    for (key, value) in settings.as_object().into_iter().flatten() {
        match key.as_str() {
            "x3d_mode" => names.push("x3d_mode".to_string()),
            "disable_split_lock" => names.push("split_lock_mitigate".to_string()),
            "power_profile" => names.push("power_profile".to_string()),
            "scx_scheduler" | "scx_mode" => {
                if !names.iter().any(|name| name == "sched_ext") {
                    names.push("sched_ext".to_string());
                }
            }
            "nice" | "cpu_weight" | "io_priority" | "pin_cores" => names.push(key.clone()),
            "sysfs" | "sysctl" | "units" => names.extend(
                value
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, _)| k.clone()),
            ),
            _ => {}
        }
    }
    names
}

/// What the daemon says each setting is to be: by setting name, the value, or None for
/// "back to what it was before the games".
type Wants = BTreeMap<String, Option<String>>;

/// Ask the daemon to switch, and wait until the settings have the values. The switch is in
/// place when it returns.
fn switch(
    session: &mut Session,
    game: &Game,
    value: &Value,
    ttl: u64,
    stop: &AtomicBool,
) -> Result<(), Stop> {
    let answer = session.call(
        "overrides.set",
        json!({"game": game.key, "settings": value.settings, "ttl": ttl}),
    )?;
    let wants: Wants = serde_json::from_value(answer["wants"].clone()).unwrap_or_default();
    let deadline = Instant::now() + SWITCH;
    loop {
        let status = session.call("status", json!({}))?;
        let mut waiting = Vec::new();
        // the settings of the game's threads and of its unit are the game's own
        let own = status["games"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["key"] == game.key.as_str())
            .map(|entry| entry["settings"].clone())
            .unwrap_or_default();
        for (name, value) in &wants {
            let per_game = PER_GAME.contains(&name.as_str());
            let setting = if per_game {
                &own[name]
            } else {
                &status["settings"][name]
            };
            if let Some(skipped) = setting.get("skipped").filter(|s| !s.is_null()) {
                return Err(Stop::Failed(format!(
                    "{name} cannot be '{}' here: {}",
                    skipped["value"].as_str().unwrap_or("?"),
                    skipped["reason"].as_str().unwrap_or("not offered")
                )));
            }
            // per game the daemon says what it gave, not what a thread has right now
            let current = if per_game { "set" } else { "current" };
            let done = match value {
                Some(value) => setting[current]
                    .as_str()
                    .is_some_and(|current| reached(name, current, value)),
                None => setting["set"].is_null(),
            };
            if !done {
                waiting.push(format!(
                    "{name} is '{}', not '{}'",
                    setting[current].as_str().unwrap_or("unknown"),
                    value.as_deref().unwrap_or("its own value")
                ));
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Stop::Failed(format!(
                "the daemon did not switch in {} s: {}",
                SWITCH.as_secs(),
                waiting.join(", ")
            )));
        }
        if stop.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        std::thread::sleep(POLL);
    }
}

/// The settings that belong to the game rather than to the machine: the status has them below
/// the game (`games[].settings`), with the value the daemon gave.
const PER_GAME: [&str; 4] = ["nice", "cpu_weight", "io_priority", "pin_cores"];

/// Is a setting where a value asks it to be? The same value, or for a unit what the daemon
/// takes for as quiet: a stopped unit is left stopped where the value is frozen.
fn reached(name: &str, current: &str, want: &str) -> bool {
    match free::Kind::of(name) {
        Some(free::Kind::Unit) => units::fits(current, want),
        _ => current == want,
    }
}

/// Start MangoHud's log by having it reload its settings with `autostart_log=1` appended; the
/// line is on record before it is written, and taken out when the measurement ends.
fn start_by_reload(out: &Out, logging: &mut Logging) {
    let Some(record) = records_path().map(|path| path.with_file_name(AUTOSTART_RECORD)) else {
        return;
    };
    let planned: Result<Vec<_>, String> = logging
        .reload
        .iter()
        .map(|file| super::reload::Appended::plan(file))
        .collect();
    let started = planned.and_then(|planned| {
        // beside what an earlier measurement left and could not be taken out yet
        let mut all = super::reload::left_behind(&record);
        all.extend(planned.iter().cloned());
        super::reload::keep(&record, &all)?;
        for appended in &planned {
            appended.apply()?;
            logging.appended.push(appended.clone());
        }
        Ok(())
    });
    logging.record = Some(record);
    match started {
        Ok(()) => {
            let files: Vec<String> = logging
                .appended
                .iter()
                .map(|appended| appended.file.display().to_string())
                .collect();
            out.say(format!(
                "Started MangoHud's log by having it reload its settings: {} has \
                 autostart_log=1 until the measurement ends.",
                files.join(", ")
            ));
            // every Vulkan instance reloads, 100 ms after the change; the log that goes on is
            // the newest
            std::thread::sleep(Duration::from_secs(2));
        }
        Err(error) => out.say(format!(
            "MangoHud's log could not be started by a reload of its settings ({error})."
        )),
    }
}

/// The MangoHud log of the game: the file named, or the one being written in a folder
/// MangoHud's configuration or the game's environment names. Waits for it up to `plan.wait`
/// seconds, after telling what to do.
fn find_log(
    plan: &Plan,
    out: &Out,
    session: &mut Session,
    game: &Game,
    stop: &AtomicBool,
    logging: &mut Logging,
) -> Result<PathBuf, Stop> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
        .join("MangoHud");
    let env: Vec<BTreeMap<String, String>> = game
        .pids
        .iter()
        .map(|pid| {
            scanner::read_environ(Path::new("/proc"), *pid)
                .into_iter()
                .filter(|(name, _)| name.starts_with("MANGOHUD") || name == "FLATPAK_ID")
                .collect()
        })
        .collect();
    let steam = super::flatpak::find(Path::new("/"), &home);
    // MangoHud's control socket, if its configuration names one: it starts and stops the log
    let names = super::configured(&config, &env, &home, steam.as_ref(), "control");
    match super::control::find(&names, &game.pids, Path::new("/proc")) {
        super::control::Found::Answered(control) => logging.control = Some(control),
        super::control::Found::Silent { name, why } => {
            logging.silent = true;
            out.say(format!(
                "MangoHud's control socket {name} does not answer ({why}). MangoHud serves it \
                 only in the Vulkan instance that draws, and under Proton/DXVK another instance \
                 of the game often holds it. Start and stop the log with Shift_L+F2."
            ));
        }
        super::control::Found::Absent => {}
    }
    // no socket that answers: MangoHud is made to reload the file it reads instead
    if logging.control.is_none() {
        let proc = Path::new("/proc");
        let mut first_error = None;
        for pid in super::reload::with_mangohud(proc, &game.pids) {
            let process = super::reload::Process::read(proc, pid);
            match super::reload::file_read(&process, Path::new("/"), &home, &config, steam.as_ref())
            {
                Ok(file) if !logging.reload.contains(&file) => logging.reload.push(file),
                Ok(_) => {}
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        let blocked = logging.reload.iter().find_map(|file| {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            if super::reload::starts_by_itself(&text) {
                Some(format!(
                    "autostart_log is set in {}: a reload would start the log again",
                    file.display()
                ))
            } else if std::fs::OpenOptions::new().write(true).open(file).is_err() {
                Some(format!("{} cannot be written by you", file.display()))
            } else {
                None
            }
        });
        match blocked {
            Some(why) => {
                logging.no_reload = Some(why);
                logging.reload.clear();
            }
            None if logging.reload.is_empty() => logging.no_reload = first_error,
            None => {}
        }
    }
    if let Some(path) = &plan.log {
        return if path.is_file() {
            logging.log = Some(path.clone());
            Ok(path.clone())
        } else {
            Err(Stop::Failed(format!("{}: no such file", path.display())))
        };
    }
    let folders = log_folders(&config, &env, &home, steam.as_ref());
    if current_log(&folders, SystemTime::now(), 5).is_none() {
        if let Some(control) = &mut logging.control {
            match control.logging(true) {
                Ok(()) => out.say(format!(
                    "Started MangoHud's log through its control socket {}{}.",
                    control.name,
                    control
                        .version
                        .as_ref()
                        .map_or(String::new(), |version| format!(" ({version})"))
                )),
                Err(error) => out.say(format!(
                    "MangoHud's control socket {} did not take the command ({error}).",
                    control.name
                )),
            }
        } else if !logging.reload.is_empty() {
            start_by_reload(out, logging);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(plan.wait);
    let mut told = false;
    let mut alive = Alive::default();
    loop {
        alive.keep(session)?;
        if let Some(path) = current_log(&folders, SystemTime::now(), 5) {
            logging.log = Some(path.clone());
            return Ok(path);
        }
        if !told {
            told = true;
            let shown: Vec<String> = folders.iter().map(|f| f.display().to_string()).collect();
            let total = plan.rounds as u64 * 2 * (plan.settle + plan.duration);
            let flatpak = match &steam {
                Some(steam) => format!(
                    "\x20   Steam as a Flatpak: MANGOHUD=1 %command% instead, with MangoHud's\n\
                     \x20   Flatpak extension{}; it reads {}\n",
                    if steam.extension.is_some() {
                        String::new()
                    } else {
                        format!(" ({})", steam.install_extension())
                    },
                    steam.config_dir(&config).join("MangoHud.conf").display()
                ),
                None => String::new(),
            };
            out.say(format!(
                "No MangoHud log is being written (looked for a *.csv changed in the last 5 s \
                 in {}).\n\
                 MangoHud has to run in the game and log every frame:\n\
                 \x20 - start the game with MangoHud (Steam launch options: mangohud %command%)\n\
                 {flatpak}\
                 \x20 - start logging in the game with Shift_L+F2 (MangoHud's toggle_logging),\n\
                 \x20   or set autostart_log=1 in ~/.config/MangoHud/MangoHud.conf, or set\n\
                 \x20   control=mangohud-%p there: then this command starts and stops the log\n\
                 \x20 - keep log_interval=0 (the default: every frame) and log_duration=0 or longer\n\
                 \x20   than the measurement, about {}\n\
                 \x20 - output_folder decides where the log goes (default: your home directory);\n\
                 \x20   or name the file with --log FILE\n\
                 gamecore measure sets none of these lines; the window's Benchmark page can set\n\
                 them on a click.\n\
                 Waiting up to {} for the log (Ctrl+C to stop) ...",
                shown.join(", "),
                minutes(total),
                minutes(plan.wait)
            ));
        }
        if Instant::now() >= deadline {
            return Err(Stop::Failed(
                "no MangoHud log appeared, so nothing was measured".to_string(),
            ));
        }
        if stop.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Everything that is read of the log, and when it last grew.
struct Log {
    reader: LogReader,
    frames: Vec<Frame>,
    grew: Instant,
}

impl Log {
    fn pull(&mut self) -> Result<(), Stop> {
        let fresh = self
            .reader
            .read()
            .map_err(|error| Stop::Failed(format!("{}: {error}", self.reader.path().display())))?;
        if !fresh.is_empty() {
            self.grew = Instant::now();
            self.frames.extend(fresh);
        }
        if self.grew.elapsed() >= STALL {
            return Err(Stop::Failed(format!(
                "MangoHud's log has not grown for {} s: logging was stopped (Shift_L+F2, \
                 log_duration), the game is paused or in a menu that renders nothing, or a new \
                 log was begun",
                STALL.as_secs()
            )));
        }
        Ok(())
    }

    fn last(&self) -> u64 {
        self.frames.last().map_or(0, |frame| frame.elapsed)
    }
}

/// Is the game still there, with our override on it?
fn still_ours(session: &mut Session, game: &Game) -> Result<(), Stop> {
    let status = session.call("status", json!({}))?;
    let entry = status["games"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["key"] == game.key.as_str());
    match entry {
        None => Err(Stop::Failed(format!("{} ended", game.name))),
        Some(entry) if entry.get("override").is_none_or(Json::is_null) => Err(Stop::Failed(
            "the override was ended by someone else (overrides.clear) or GameMode came into use"
                .to_string(),
        )),
        Some(_) => Ok(()),
    }
}

fn run(
    plan: &Plan,
    out: &Out,
    session: &mut Session,
    game: &Game,
    stop: &AtomicBool,
    logging: &mut Logging,
) -> Result<Record, Stop> {
    let ttl = plan.settle + plan.duration + 60;
    // A first, before anything else: whether the daemon takes it is the first thing to know.
    // It is to hold while the command waits for the log, too.
    switch(session, game, &plan.a, (ttl + plan.wait).min(3600), stop)?;
    // not before: a measurement the daemon refuses because another one runs would take out the
    // line that one appended
    undo_left_behind(out);
    let path = find_log(plan, out, session, game, stop, logging)?;
    let mut log = Log {
        reader: LogReader::new(&path),
        frames: Vec::new(),
        grew: Instant::now(),
    };
    log.pull()?;
    if !log.reader.has_header() {
        // the first lines may still be on their way
        std::thread::sleep(Duration::from_secs(1));
        log.pull()?;
        if !log.reader.has_header() {
            return Err(Stop::Failed(format!(
                "{} has no line naming the columns frametime and elapsed: not a MangoHud log",
                path.display()
            )));
        }
    }

    let schedule = order(plan.rounds);
    let total = schedule.len() as u64 * (plan.settle + plan.duration);
    let sequence: Vec<&str> = schedule.iter().map(|(_, side)| side.letter()).collect();
    out.say(format!(
        "Measuring {}: {} = {} (A) against {} (B)",
        game.name, plan.setting, plan.a.label, plan.b.label
    ));
    out.say(format!("MangoHud log: {}", path.display()));
    out.say(format!(
        "{} round(s), each value {} s to settle and {} s measured, in the order {} (about {}).",
        plan.rounds,
        plan.settle,
        plan.duration,
        sequence.join(" "),
        minutes(total)
    ));
    if game.others > 0 {
        out.say(format!(
            "Note: {} other game(s) run as well; they get the same values while this one is measured.",
            game.others
        ));
    }
    out.say("Ctrl+C stops; the game has its profile again either way.\n");

    let settle = plan.settle * 1_000_000_000;
    let length = (plan.settle + plan.duration) * 1_000_000_000;
    let mut marks = Vec::new();
    for (round, side) in schedule {
        let value = match side {
            Side::A => &plan.a,
            Side::B => &plan.b,
        };
        switch(session, game, value, ttl, stop)?;
        log.pull()?;
        let start = log.last();
        let mut checked = Instant::now();
        while log.last() < start.saturating_add(length) {
            if stop.load(Ordering::Relaxed) {
                return Err(Stop::Interrupted);
            }
            std::thread::sleep(POLL);
            log.pull()?;
            if checked.elapsed() >= CHECK {
                checked = Instant::now();
                still_ours(session, game)?;
            }
        }
        let mark = Mark {
            round,
            side,
            start,
            end: log.last(),
        };
        marks.push(mark);
        let done = stretches(&log.frames, &[mark], settle);
        out.say(stretch_line(&done[0], value));
        // a held frame rate shows in the first stretch already: say so, while there is time
        if marks.len() == 1 {
            let rate = done[0]
                .figures
                .as_ref()
                .and_then(|figures| super::common_rate(figures.mean, super::CAP_EARLY));
            if let Some(rate) = rate {
                out.say(super::capped_note(rate));
            }
        }
    }
    let stretches = stretches(&log.frames, &marks, settle);
    let comparisons: Vec<_> = Measure::ALL
        .into_iter()
        .filter_map(|measure| compare(&stretches, measure))
        .collect();
    let decisive = comparisons.iter().find(|c| c.measure == Measure::Mean);
    let (verdict, summary) = match super::capped(&stretches) {
        Some(rate) => (Verdict::Capped(rate), super::capped_summary(rate)),
        None => (
            decisive.map_or(Verdict::Undecided, |c| c.verdict),
            summary(&plan.setting, (&plan.a.label, &plan.b.label), decisive),
        ),
    };
    Ok(Record {
        game: game.key.clone(),
        name: game.name.clone(),
        when: unix_now(),
        setting: plan.setting.clone(),
        a: plan.a.clone(),
        b: plan.b.clone(),
        settle: plan.settle,
        duration: plan.duration,
        log: path.display().to_string(),
        stretches,
        comparisons,
        verdict,
        summary,
    })
}

fn stretch_line(stretch: &Stretch, value: &Value) -> String {
    let head = format!(
        "round {}  {} {:<12}",
        stretch.round + 1,
        stretch.side.letter(),
        value.label
    );
    match &stretch.figures {
        None => format!(
            "{head}  too few frames to count (fewer than {})",
            super::MIN_FRAMES
        ),
        Some(f) => format!(
            "{head}  {:>6} frames  mean {:.2} ms ({:.1} fps)  99 % {:.2} ms  99.9 % {}",
            f.frames,
            f.mean,
            1000.0 / f.mean,
            f.p99,
            f.p999.map_or("–".to_string(), |p| format!("{p:.2} ms"))
        ),
    }
}

fn report(plan: &Plan, out: &Out, record: &Record) {
    if plan.json {
        println!(
            "{}",
            serde_json::to_string_pretty(record).unwrap_or_default()
        );
    } else {
        print!("{}", describe(record));
    }
    let sampled = record
        .stretches
        .iter()
        .filter_map(|s| s.figures.as_ref())
        .any(|f: &Figures| !f.every_frame);
    if sampled {
        out.say(
            "\nNote: the log holds samples, not every frame (MangoHud's log_interval is not 0); \
             the percentiles are those of the samples. Set log_interval=0 for frame times.",
        );
    }
    match records_path() {
        Some(path) => match save_record(&path, record) {
            Ok(()) => out.say(format!(
                "\nSaved to {}; 'gamecore advice' shows the result. No profile was changed.",
                path.display()
            )),
            Err(error) => out.say(format!("\nNot saved: {error}")),
        },
        None => out.say("\nNot saved: neither XDG_STATE_HOME nor HOME is set."),
    }
    if let Some(side) = record.winner() {
        let value = match side {
            Side::A => &record.a,
            Side::B => &record.b,
        };
        out.say(format!(
            "To keep it, set {} in the game profile of {} (in the window, or in the \
             configuration).",
            profile_words(&value.settings),
            record.game
        ));
    }
}

/// Settings in the JSON form of a profile, as they are written in TOML.
pub fn profile_words(settings: &Json) -> String {
    let mut parts = Vec::new();
    for (key, value) in settings.as_object().into_iter().flatten() {
        match value {
            Json::Object(table) => {
                for (name, value) in table {
                    parts.push(format!("{key}.\"{name}\" = {value}"));
                }
            }
            other => parts.push(format!("{key} = {other}")),
        }
    }
    parts.join(", ")
}

/// The result in words, as `gamecore measure` prints it at the end.
pub fn describe(record: &Record) -> String {
    let mut text = String::from("\nResult (lower frame times are better):\n");
    for comparison in &record.comparisons {
        let spread = |value: Option<f64>| {
            value.map_or(String::new(), |s| format!(", rounds scatter {s:.1} %"))
        };
        text.push_str(&format!("  {}:\n", comparison.measure.title()));
        text.push_str(&format!(
            "    A {:<12} {:.3} ms{}\n",
            record.a.label,
            comparison.a_mean,
            spread(comparison.a_spread)
        ));
        text.push_str(&format!(
            "    B {:<12} {:.3} ms{}\n",
            record.b.label,
            comparison.b_mean,
            spread(comparison.b_spread)
        ));
        let verdict = match comparison.verdict {
            Verdict::Better(side) => format!("{} better", record.label(side)),
            Verdict::Slightly(side) => format!("{} a little better, under 1 %", record.label(side)),
            Verdict::Same => "within the noise".to_string(),
            Verdict::Undecided => "one round: noise unknown".to_string(),
            Verdict::Capped(rate) => format!("held at {rate} FPS"),
        };
        let margin = comparison
            .margin
            .map_or(String::new(), |m| format!(" ± {m:.1} %"));
        text.push_str(&format!(
            "    B against A {:+.1} %{margin} (95 %) – {verdict}\n",
            comparison.change
        ));
    }
    text.push_str(&crate::wrap(
        &format!("Verdict: {}.", record.summary),
        "",
        "",
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn priorities_cores_and_the_cpu_weight_can_be_measured() {
        let plan = parse(&args("pin_cores cache keep")).unwrap();
        assert_eq!(plan.a.settings, json!({"pin_cores": "cache"}));
        assert_eq!(plan.b.settings, json!({"pin_cores": "keep"}));
        // a negative number is a value, not an option
        let plan = parse(&args("nice -5 keep")).unwrap();
        assert_eq!(plan.a.settings, json!({"nice": -5}));
        assert_eq!(plan.b.settings, json!({"nice": "keep"}));
        let plan = parse(&args("cpu_weight 1000 100")).unwrap();
        assert_eq!(plan.a.settings, json!({"cpu_weight": 1000}));
        let plan = parse(&args("io_priority best-effort/0 keep")).unwrap();
        assert_eq!(plan.a.settings, json!({"io_priority": "best-effort/0"}));
        // the status has them below the game, by the same name
        assert_eq!(
            setting_names(&json!({"nice": -5, "pin_cores": "cache", "cpu_weight": 50})),
            ["cpu_weight", "nice", "pin_cores"]
        );
        // a value that is no value of the setting is the daemon's to refuse, as for the others
        assert!(settings_for("nice", "loud").is_ok());
    }

    #[test]
    fn a_countdown_goes_before_anything_and_can_be_stopped() {
        assert_eq!(
            parse(&args("x3d_mode")).unwrap().delay,
            0,
            "scripts stay as they were"
        );
        assert_eq!(parse(&args("--delay 5 x3d_mode")).unwrap().delay, 5);
        assert!(parse(&args("--delay 301 x3d_mode")).is_err());
        assert!(parse(&args("--delay x3d_mode")).is_err());
        assert_eq!(countdown_line(5), "Starting in 5 s – switch to the game.");
        let out = Out { json: true };
        let started = Instant::now();
        assert!(countdown(&out, 0, &AtomicBool::new(false), &mut || Ok(())).is_ok());
        assert!(started.elapsed() < Duration::from_millis(100));
        // stopped during it: at once, nothing more
        let started = Instant::now();
        assert!(matches!(
            countdown(&out, 5, &AtomicBool::new(true), &mut || Ok(())),
            Err(Stop::Interrupted)
        ));
        assert!(started.elapsed() < Duration::from_millis(200));
        let started = Instant::now();
        let mut asked = 0;
        let mut alive = || {
            asked += 1;
            Ok(())
        };
        assert!(countdown(&out, 1, &AtomicBool::new(false), &mut alive).is_ok());
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(asked, 1);
    }

    #[test]
    fn a_connection_with_nothing_to_ask_is_kept_alive() {
        use std::io::{BufRead, BufReader, Write};
        assert!(ALIVE * 3 < crate::socket::IDLE_TIMEOUT);
        let dir = crate::testutil::TempDir::new("alive");
        let path = dir.path().join("sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let daemon = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                let request: Json = serde_json::from_str(&line.unwrap()).unwrap();
                asked.push(request["method"].as_str().unwrap().to_string());
                let answer = json!({"jsonrpc": "2.0", "id": request["id"], "result": {}});
                stream.write_all(format!("{answer}\n").as_bytes()).unwrap();
            }
            asked
        });
        let mut session = Session::connect(&path).unwrap();
        let mut alive = Alive::default();
        assert!(alive.keep(&mut session).is_ok());
        alive.asked = Instant::now().checked_sub(ALIVE).unwrap();
        assert!(alive.keep(&mut session).is_ok());
        assert!(alive.keep(&mut session).is_ok());
        drop(session);
        assert_eq!(daemon.join().unwrap(), ["hello"]);
    }

    #[test]
    fn a_line_left_in_a_file_that_was_changed_since_is_named() {
        use super::super::reload::{keep, Appended};
        let dir = crate::testutil::TempDir::new("left-behind");
        let (conf, record) = (dir.path().join("MangoHud.conf"), dir.path().join("r.json"));
        let leave = |after: &str| {
            std::fs::write(&conf, "fps\n").unwrap();
            let appended = Appended::plan(&conf).unwrap();
            keep(&record, std::slice::from_ref(&appended)).unwrap();
            appended.apply().unwrap();
            let text = std::fs::read_to_string(&conf).unwrap();
            std::fs::write(&conf, text + after).unwrap();
        };
        leave("");
        assert!(take_out(&record)[0].starts_with("Took out"));
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "fps\n");
        leave("gpu_temp\n");
        let said = take_out(&record);
        assert!(said[0].contains("could not be taken out"), "{said:?}");
        assert!(said[0].contains("MangoHud.conf"), "{said:?}");
        assert!(!record.exists());
        // a file that cannot be read (here: a folder in its place): named, and tried again
        leave("");
        let aside = dir.path().join("aside");
        std::fs::rename(&conf, &aside).unwrap();
        std::fs::create_dir(&conf).unwrap();
        assert!(take_out(&record)[0].contains("tries again"));
        std::fs::remove_dir(&conf).unwrap();
        std::fs::rename(&aside, &conf).unwrap();
        assert!(take_out(&record)[0].starts_with("Took out"));
        assert!(!record.exists());
        // somebody took it out themselves: nothing to say
        leave("");
        std::fs::write(&conf, "fps\ngpu_temp\n").unwrap();
        assert!(take_out(&record).is_empty());
    }

    #[test]
    fn the_command_line_names_a_setting_and_its_two_values() {
        let plan = parse(&args("x3d_mode")).unwrap();
        assert_eq!(plan.a.settings, json!({"x3d_mode": "cache"}));
        assert_eq!(plan.b.settings, json!({"x3d_mode": "frequency"}));
        assert_eq!((plan.rounds, plan.settle, plan.duration), (4, 10, 30));

        let plan = parse(&args(
            "--game Wow.exe --rounds 6 --settle 5 --duration 20 --json disable_split_lock",
        ))
        .unwrap();
        assert_eq!(plan.game.as_deref(), Some("wow.exe"));
        assert_eq!(plan.a.settings, json!({"disable_split_lock": true}));
        assert_eq!(plan.b.settings, json!({"disable_split_lock": false}));
        assert_eq!(
            (plan.rounds, plan.settle, plan.duration, plan.json),
            (6, 5, 20, true)
        );

        let plan = parse(&args("scx_scheduler none scx_lavd/gaming")).unwrap();
        assert_eq!(plan.a.settings, json!({"scx_scheduler": "none"}));
        assert_eq!(
            plan.b.settings,
            json!({"scx_scheduler": "scx_lavd", "scx_mode": "gaming"})
        );
        let thp = "/sys/kernel/mm/transparent_hugepage/enabled";
        let plan = parse(&args(&format!("{thp} always madvise"))).unwrap();
        assert_eq!(plan.b.settings, json!({"sysfs": {thp: "madvise"}}));
        // a unit is told from a sysctl by its type, although its name holds a dot
        let unit = parse(&args("btrfs-scrub@-.service frozen keep")).unwrap();
        assert_eq!(
            unit.a.settings,
            json!({"units": {"btrfs-scrub@-.service": "frozen"}})
        );
        assert_eq!(
            unit.b.settings,
            json!({"units": {"btrfs-scrub@-.service": "keep"}})
        );
        assert_eq!(
            parse(&args("inhibit_idle true false")).unwrap_err(),
            NOT_MEASURED_IDLE
        );
        let plan = parse(&args("vm.compaction_proactiveness 0 20")).unwrap();
        assert_eq!(
            plan.a.settings,
            json!({"sysctl": {"vm.compaction_proactiveness": "0"}})
        );

        for wrong in [
            "",
            "power_profile",
            "x3d_mode cache cache",
            "nonsense a b",
            "disable_split_lock maybe false",
            "--rounds 0 x3d_mode",
            "--duration 1 x3d_mode",
            "--bogus x3d_mode",
            "x3d_mode cache",
        ] {
            assert!(parse(&args(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_game_is_the_one_named_or_the_only_one() {
        let status = json!({"games": [
            {"key": "wow.exe", "name": "World of Warcraft (wow.exe)", "pids": [4]},
            {"key": "427520", "name": "Factorio (Steam 427520)", "pids": [5, 6]},
        ]});
        let game = pick_game(&status, Some("427520")).unwrap();
        assert_eq!((game.pids, game.others), (vec![5, 6], 1));
        assert!(pick_game(&status, None).unwrap_err().contains("--game"));
        assert!(pick_game(&status, Some("x.exe"))
            .unwrap_err()
            .contains("wow.exe"));
        let one = json!({"games": [{"key": "wow.exe", "name": "WoW", "pids": [4]}]});
        assert_eq!(pick_game(&one, None).unwrap().others, 0);
        assert!(pick_game(&json!({"games": []}), None)
            .unwrap_err()
            .starts_with("no game runs"));
    }

    #[test]
    fn the_settings_named_are_found_by_the_names_the_status_uses() {
        assert_eq!(setting_names(&json!({"x3d_mode": "cache"})), ["x3d_mode"]);
        assert_eq!(
            setting_names(&json!({"disable_split_lock": true})),
            ["split_lock_mitigate"]
        );
        assert_eq!(
            setting_names(&json!({"scx_scheduler": "scx_lavd", "scx_mode": "gaming"})),
            ["sched_ext"]
        );
        assert_eq!(setting_names(&json!({"sysctl": {"vm.x": "1"}})), ["vm.x"]);
        assert_eq!(
            setting_names(&json!({"units": {"gc-scrub.service": "frozen"}})),
            ["gc-scrub.service"]
        );
        // a stopped unit is as quiet as a frozen one, as the daemon has it
        assert!(reached("gc-scrub.service", "stopped", "frozen"));
        assert!(!reached("gc-scrub.service", "running", "frozen"));
        assert!(!reached("vm.x", "stopped", "frozen"));
        assert_eq!(
            profile_words(&json!({"x3d_mode": "frequency"})),
            "x3d_mode = \"frequency\""
        );
        assert_eq!(
            profile_words(&json!({"sysctl": {"vm.x": "1"}})),
            "sysctl.\"vm.x\" = \"1\""
        );
    }
}

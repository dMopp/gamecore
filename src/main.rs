//! GameCore: per-game system tuning. See README.md and docs/.

mod advice;
mod ananicy;
mod api;
mod client;
mod config;
mod daemon;
mod free;
mod hardware;
mod idle;
mod knobs;
mod log;
#[cfg(feature = "measure")]
mod measure;
mod notify;
mod profile;
#[cfg(test)]
mod proptests;
mod scanner;
mod schedlock;
mod script;
mod seen;
mod socket;
mod steamapps;
mod store;
mod tasks;
#[cfg(test)]
#[path = "templates/tests.rs"]
mod template_tests;
#[cfg(test)]
mod testutil;
mod units;
mod user;
mod watch;
mod weight;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use config::Config;
use daemon::{Daemon, SettingStatus, Status};
use knobs::Tuner;

use steamapps::{AppType, SteamApps};
use store::{Store, DEFAULT_CONFIG};

const DEFAULT_RUNTIME_DIR: &str = "/run/gamecore";

/// Ready-made configuration parts: name, what it is for, the TOML text.
const TEMPLATES: &[(&str, &str, &str)] = &[(
    "wine",
    "Wine and Proton games that Steam does not start (Battle.net, Lutris, Heroic ...)",
    include_str!("templates/wine.toml"),
)];

/// The lines of `--help` about `gamecore measure`, only where it is built in.
#[cfg(feature = "measure")]
macro_rules! measure_usage {
    (command) => {
        "  gamecore measure [--game KEY] [--rounds N] [--settle S] [--duration S] SETTING [A B]
                                             switch a setting of the running game back and
                                             forth and compare MangoHud's frame times
"
    };
    (text) => {
        "'measure' needs MangoHud logging in the game and the group that may change profiles; it
changes no profile, and the game has its profile again when it ends or is interrupted
('gamecore measure --help' says more). "
    };
}
#[cfg(not(feature = "measure"))]
macro_rules! measure_usage {
    ($part:ident) => {
        ""
    };
}

const USAGE: &str = concat!(
    "\
GameCore - per-game system tuning: X3D cache mode, split-lock mitigation, power profile,
sched_ext scheduler, priorities, core pinning, paused units, free sysfs and sysctl settings;
tips on top ('gamecore advice')

Usage:
  gamecore run [--config FILE] [--dry-run] [--verbose] [--socket PATH]
                                             watch for games and apply their profiles
  gamecore status [--json]                   what the running daemon is doing
  gamecore scan [--config FILE] [--all]      games and Windows programs running right now;
                                             --all: every program, by the name profiles use
  gamecore check [--no-hardware] [FILE]      validate a configuration file
  gamecore template [NAME]                   print a ready-made part of a configuration
  gamecore hardware [--json] [--config FILE] [--root DIR]
                                             the CPU and which settings fit it
  gamecore advice [--json] [--all] [--root DIR] [--config FILE]
                                             what else could be set up for games here
  gamecore advice hide|unhide ID             do not show a tip, or show it again
  gamecore seen [--json] [--socket PATH]     the games the daemon has seen starting, and
                                             which of them have no profile yet
  gamecore seen forget KEY...                take games off that list (profile rights)
",
    measure_usage!(command),
    "  gamecore restore-leftovers                 put back what a daemon that is gone had changed;
                                             the service runs it whenever the daemon ends
  gamecore call [--socket PATH] [--follow] METHOD [PARAMS]
                                             ask the running daemon through its socket

The configuration defaults to /etc/gamecore/config.toml. 'run --dry-run' changes nothing and
only reports what it would do; it needs no root. 'run --verbose' also logs why it does what
it does (debug level in the journal). 'check' adds notes about settings that do not fit this
machine's CPU (never an error; --no-hardware leaves them out). 'hardware' reads the
configuration for its force_settings. '--root DIR' reads DIR/sys and DIR/proc instead of this
machine, e.g. a tree from tests/fixtures/hardware; then only a --config FILE applies.
'advice' only reads and changes nothing; run it as the user who plays (some tips are about
that user). Hidden tips are kept in ~/.config/gamecore/advice.toml; --all shows them too.
",
    measure_usage!(text),
    "'call' sends one request (PARAMS is a JSON object)
and prints the result; docs/protocol.md lists the methods, e.g. 'gamecore call
profiles.list'. '--follow' then prints every event."
);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, rest) = match args.split_first() {
        Some((command, rest)) => (command.as_str(), rest),
        None => ("--help", &[][..]),
    };
    if command != "run" {
        // Rust ignores SIGPIPE by default and then panics when a pager or `head` closes the
        // pipe. For the one-shot commands the usual behaviour is right: end quietly.
        // SAFETY: restores the default disposition before any other thread exists.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    let result = match command {
        "run" => run(rest),
        "status" => status(rest),
        "scan" => scan(rest),
        "check" => check(rest),
        "template" => template(rest),
        "hardware" => hardware(rest),
        "advice" => advice(rest),
        "seen" => seen(rest),
        "restore-leftovers" => restore_leftovers(rest),
        #[cfg(feature = "measure")]
        "measure" => {
            return match measure::run::measure(rest, runtime_dir().join(SOCKET_NAME)) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("gamecore: {message}");
                    ExitCode::FAILURE
                }
            }
        }
        "call" => match call(rest) {
            Ok(code) => return code,
            Err(message) => Err(message),
        },
        "--version" | "-V" => {
            println!("gamecore {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "--help" | "-h" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command '{other}'\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("gamecore: {message}");
            ExitCode::FAILURE
        }
    }
}

struct Options {
    config: Option<String>,
    dry_run: bool,
    verbose: bool,
    json: bool,
    /// Read /sys and /proc below this directory instead (a captured tree, for testing).
    root: Option<String>,
    /// `check`: say nothing about this machine's hardware (the file is checked on a build host).
    no_hardware: bool,
    /// `run`: listen here; `call`: connect here. Else the socket in the runtime directory.
    socket: Option<String>,
    /// `call`: stay connected and print the events.
    follow: bool,
    /// `scan`: also every other program of a regular user, by name.
    all: bool,
    positional: Vec<String>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        config: None,
        dry_run: false,
        verbose: false,
        json: false,
        root: None,
        no_hardware: false,
        socket: None,
        follow: false,
        all: false,
        positional: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                options.config = Some(args.next().ok_or("--config needs a file")?.clone())
            }
            "--dry-run" | "-n" => options.dry_run = true,
            "--verbose" | "-v" => options.verbose = true,
            "--json" => options.json = true,
            "--no-hardware" => options.no_hardware = true,
            "--follow" => options.follow = true,
            "--all" => options.all = true,
            "--socket" => {
                options.socket = Some(args.next().ok_or("--socket needs a path")?.clone())
            }
            "--root" => options.root = Some(args.next().ok_or("--root needs a directory")?.clone()),
            flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            _ => options.positional.push(arg.clone()),
        }
    }
    Ok(options)
}

/// How many profiles of each kind are in effect, for the lines the daemon logs when it starts
/// and when it has loaded its configuration again; and how many entries of the second layer
/// are among them, if any.
fn profile_counts(config: &Config) -> String {
    let state = &config.state;
    let own = state.games.len() + state.regex.len() + usize::from(state.general.is_some());
    let own = if own == 0 {
        String::new()
    } else {
        format!(", {own} of them or [default] from the daemon's own file")
    };
    format!(
        "{} game profile(s), {} regex profile(s){own}",
        config.games.len(),
        config.regex.len()
    )
}

const SOCKET_NAME: &str = "gamecore.sock";

/// `gamecore call METHOD [PARAMS]`: one request to the running daemon.
fn call(args: &[String]) -> Result<ExitCode, String> {
    let options = options(args)?;
    let (method, params) = match options.positional.as_slice() {
        [method] => (method, serde_json::json!({})),
        [method, params] => match serde_json::from_str::<serde_json::Value>(params) {
            Ok(params) if params.is_object() => (method, params),
            Ok(_) => {
                return Err("PARAMS must be a JSON object, e.g. '{\"key\":\"wow.exe\"}'".to_string())
            }
            Err(error) => return Err(format!("PARAMS is not JSON: {error}")),
        },
        _ => {
            return Err(
                "usage: gamecore call [--socket PATH] [--follow] METHOD [PARAMS]".to_string(),
            )
        }
    };
    let socket = match &options.socket {
        Some(path) => PathBuf::from(path),
        None => runtime_dir().join(SOCKET_NAME),
    };
    client::call(&socket, method, params, options.follow)
}

/// `gamecore seen [--json]`, `gamecore seen forget KEY...`: the games the daemon has seen
/// starting (`games.seen`, `games.forget`).
fn seen(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let socket = match &options.socket {
        Some(path) => PathBuf::from(path),
        None => runtime_dir().join(SOCKET_NAME),
    };
    let mut session = client::Session::connect(&socket)?;
    match options.positional.split_first() {
        None => {
            let answer = session
                .call("games.seen", serde_json::json!({}))
                .map_err(|failure| failure.to_string())?;
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&answer).unwrap_or_default()
                );
            } else {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                print!("{}", seen_report(&answer, now));
            }
            Ok(())
        }
        Some((verb, keys)) if verb == "forget" && !keys.is_empty() => {
            let answer = session
                .call("games.forget", serde_json::json!({ "keys": keys }))
                .map_err(|failure| failure.to_string())?;
            let forgotten: Vec<&str> = answer["forgotten"]
                .as_array()
                .map(|keys| keys.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&answer).unwrap_or_default()
                );
            } else if forgotten.is_empty() {
                println!("none of them was on the list");
            } else {
                println!("forgotten: {}", forgotten.join(", "));
            }
            Ok(())
        }
        _ => Err(
            "usage: gamecore seen [--json] [--socket PATH] | gamecore seen forget KEY..."
                .to_string(),
        ),
    }
}

/// How long ago `then` was, in words: "5 min ago", "3 h ago", "2 days ago".
fn ago(now: u64, then: u64) -> String {
    let seconds = now.saturating_sub(then);
    match seconds {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        86_400..=172_799 => "1 day ago".to_string(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

/// What `gamecore seen` prints of an answer of `games.seen`.
fn seen_report(answer: &serde_json::Value, now: u64) -> String {
    let games = answer["games"].as_array().cloned().unwrap_or_default();
    if games.is_empty() {
        return "No game seen starting yet. GameCore notes every game it looks after; \
                ignored programs and apps that are no games are left out.\n"
            .to_string();
    }
    let without = games
        .iter()
        .filter(|game| game["has_profile"] == serde_json::json!(false))
        .count();
    // a daemon from before the key says nothing: not ignored
    let ignored = games
        .iter()
        .filter(|game| game["ignored"] == serde_json::json!(true))
        .count();
    let mut out = format!(
        "Games seen starting, last started first ({} of at most {}; {without} without a profile{}):\n",
        games.len(),
        answer["limit"],
        if ignored > 0 {
            format!(", {ignored} ignored")
        } else {
            String::new()
        }
    );
    for game in &games {
        let text = |key: &str| game[key].as_str().unwrap_or_default().to_string();
        let key = text("key");
        let name = text("name");
        let shown = if name.is_empty() || name.eq_ignore_ascii_case(&key) {
            key.clone()
        } else {
            format!("{name} ({key})")
        };
        let by = match (text("by").as_str(), game["regex"].as_str()) {
            ("regex", Some(rule)) => format!("regex \"{rule}\""),
            ("profile", _) => "game profile".to_string(),
            ("steam", _) => "Steam".to_string(),
            (other, _) => other.to_string(),
        };
        let starts = game["starts"].as_u64().unwrap_or(0);
        let mut facts = vec![
            format!("{starts} start{}", if starts == 1 { "" } else { "s" }),
            format!("last {}", ago(now, game["last_seen"].as_u64().unwrap_or(0))),
            format!("by {by}"),
            text("user"),
        ];
        if game["running"] == serde_json::json!(true) {
            facts.push("running".to_string());
        }
        let profile = if game["ignored"] == serde_json::json!(true) {
            "ignored: its game profile says ignore = true".to_string()
        } else if game["has_profile"] == serde_json::json!(true) {
            "has a profile".to_string()
        } else if game["kind"] == "steam" {
            format!("no profile: [games.{key}]")
        } else {
            format!("no profile: [games.\"{key}\"]")
        };
        out.push_str(&format!(
            "  {shown}\n      {}; {profile}\n",
            facts.join(", ")
        ));
    }
    out
}

fn runtime_dir() -> PathBuf {
    // systemd sets this for RuntimeDirectory=; it may list several, colon-separated
    std::env::var("RUNTIME_DIRECTORY")
        .ok()
        .and_then(|dirs| dirs.split(':').next().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_RUNTIME_DIR))
}

/// `gamecore restore-leftovers`: put back what a daemon that is gone left changed, from
/// `restore.json` alone - the units it paused above all. The service runs it after every end
/// of the daemon (`ExecStopPost=`): a clean stop has put everything back already and leaves no
/// file, so it only acts after a crash, a kill or a daemon that cannot start again (a
/// configuration that does not load, systemd's start limit). It reads no configuration, so a
/// broken one does not keep it from its job, and it refuses while a daemon answers on the
/// socket. What cannot be put back stays in the file, for the next daemon to try again.
fn restore_leftovers(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let runtime = runtime_dir();
    let state = runtime.join("restore.json");
    if !state.exists() {
        return Ok(());
    }
    let socket = options
        .socket
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| runtime.join(SOCKET_NAME));
    if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        return Err(format!(
            "a daemon answers on {}; it puts its settings back itself",
            socket.display()
        ));
    }
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err(format!(
            "{} is left over from a daemon that is gone, but only root can put it back",
            state.display()
        ));
    }
    let mut tuner = Tuner::new(knobs::system_knobs(), Some(state.clone()), false);
    tuner.recover();
    let left: Vec<&str> = tuner.changed().keys().map(String::as_str).collect();
    if left.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "could not put back {}; kept in {} for the next daemon",
            left.join(", "),
            state.display()
        ))
    }
}

/// Hold the runtime directory for this daemon as long as the returned file lives. Two daemons
/// would put back each other's settings, and the second would take the socket of the first.
fn only_daemon(runtime: &Path) -> Result<std::fs::File, String> {
    let busy = |why: String| format!("{}: {why}", runtime.display());
    let dir = std::fs::File::open(runtime).map_err(|error| busy(error.to_string()))?;
    match dir.try_lock() {
        Ok(()) => Ok(dir),
        Err(std::fs::TryLockError::WouldBlock) => Err(busy(
            "a GameCore daemon is running already; stop it first (systemctl stop gamecore), or \
             watch only with --dry-run"
                .to_string(),
        )),
        Err(std::fs::TryLockError::Error(error)) => {
            log::warn(busy(format!("cannot be locked: {error}")));
            Ok(dir)
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    log::set_verbose(options.verbose);
    // first of all, before anything else is started: what systemd expects to hear from us
    let mut systemd = notify::Notifier::from_env();
    let mut store = Store::new(options.config.clone(), &store::state_dir());
    let config = store.load()?;
    log::debug(|| {
        format!(
            "configuration: {}, scanning every {:?}, a game counts as ended after {:?}",
            store.files(),
            config.poll_interval,
            config.grace
        )
    });

    // SAFETY: geteuid has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    if !root && !options.dry_run {
        log::warn("not running as root: games are recognised, but settings cannot be changed (use --dry-run to only watch)");
    }
    if !root && options.dry_run {
        log::info(
            "dry run without root: a free setting counts as written where root could write \
             it; whether the sandbox of the service lets it shows only when the service runs",
        );
    }

    let runtime = runtime_dir();
    let writable = !options.dry_run && std::fs::create_dir_all(&runtime).is_ok() && root;
    // before anything is put back: what is in the directory may belong to a daemon at work
    let _only = if writable {
        Some(only_daemon(&runtime)?)
    } else {
        None
    };
    let mut tuner = Tuner::new(
        knobs::system_knobs(),
        writable.then(|| runtime.join("restore.json")),
        options.dry_run,
    );
    tuner.recover();

    log::info(format!(
        "gamecore {} started{}: {}, Steam detection {}",
        env!("CARGO_PKG_VERSION"),
        if options.dry_run { " (dry run)" } else { "" },
        profile_counts(&config),
        if config.detect_steam { "on" } else { "off" },
    ));
    // What the machine can do, as far as it shows without asking the bus (see `ask_the_bus`).
    // That is enough to know which settings are without effect, and the first scan needs to
    // know; the whole picture follows once the daemon is ready.
    let mut hardware = hardware::detect(&hardware::Roots::system(), None);
    hardware.force(&config.force_settings);
    tuner.leave_alone(hardware.without_effect());
    tuner.force(&hardware.forced_settings());

    let stop = Arc::new(AtomicBool::new(false));
    let reload = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(signal, Arc::clone(&stop))
            .map_err(|e| format!("cannot install signal handler: {e}"))?;
    }
    signal_hook::flag::register(signal_hook::consts::SIGHUP, Arc::clone(&reload))
        .map_err(|e| format!("cannot install signal handler: {e}"))?;

    // the settings of the games' own threads: what a dead run left goes back first
    let mut tasks = tasks::Tasks::new(
        PathBuf::from("/proc"),
        writable.then(|| runtime.join("threads.json")),
        options.dry_run,
    );
    tasks.recover();

    let mut daemon = Daemon::new(
        config,
        tuner,
        PathBuf::from("/proc"),
        writable.then(|| runtime.join("status.json")),
        options.dry_run,
    );
    daemon.set_tasks(tasks);
    // the CPU weight of the games' units, likewise
    let mut weights = weight::Weights::new(
        writable.then(|| runtime.join("weights.json")),
        options.dry_run,
    );
    weights.recover();
    daemon.set_weights(weights);
    daemon.leave_alone(hardware.without_effect());
    daemon.set_cores(hardware.core_sets());
    if writable {
        // games a previous run of the daemon was looking after (restart of the service)
        daemon.resume(runtime.join("games.json"), Instant::now());
        // the games seen starting, for the window's "detected games"; a dry run keeps them in
        // memory only
        daemon.keep_seen(store::state_dir().join("seen.json"));
    }
    // The socket for the UI and `gamecore call`. It is there before the daemon reports ready;
    // requests are answered from the first wait on, which is after that report (answering
    // `status` asks the bus, see `ask_the_bus`). A daemon without its socket still does its
    // job, so failing to open it is a warning.
    let socket_path = match &options.socket {
        Some(path) => Some(PathBuf::from(path)),
        None => writable.then(|| runtime.join(SOCKET_NAME)),
    };
    let mut server = socket_path.and_then(|path| match socket::Server::bind(&path) {
        Ok(server) => {
            log::debug(|| format!("listening on {}", path.display()));
            Some(server)
        }
        Err(error) => {
            log::warn(format!(
                "cannot listen on {}: {error}; the UI and 'gamecore call' cannot reach this daemon",
                path.display()
            ));
            None
        }
    });
    let mut service = api::Service::new(knobs::system_knobs(), options.dry_run);
    if server.is_some() {
        daemon.record_events();
    }
    // what scx_loader offers, read again for the socket once it is a few seconds old
    let mut scx = hardware::ScxFresh::system(Instant::now());
    let mut started = false;
    // Started by hand (a terminal, a dry run) nobody waits for the daemon to be ready, so it
    // may ask the bus at once: what the machine can do is said before the first game.
    let mut looked = false;
    if !systemd.waits() {
        hardware = first_look(&mut daemon, &mut scx);
        looked = true;
    }
    while !stop.load(Ordering::Relaxed) {
        let reloading = reload.swap(false, Ordering::Relaxed);
        if reloading {
            systemd.reloading();
            match store.load() {
                Ok(config) => {
                    log::info(format!(
                        "configuration reloaded: {}",
                        profile_counts(&config)
                    ));
                    daemon.set_config(config);
                    service.config_changed("reload");
                }
                Err(error) => log::warn(format!(
                    "reload failed, keeping the previous configuration: {error}"
                )),
            }
            if started {
                look_again(&mut hardware, hardware::detect_system(), &mut daemon);
                scx.seen(Instant::now());
            } else {
                // Before the first scan the bus has not been asked yet and is not asked now
                // (see `ask_the_bus`); the whole look follows that scan. What the new
                // configuration forces applies at once.
                hardware.force(&daemon.config().force_settings);
                daemon.leave_alone(hardware.without_effect());
                daemon.force(&hardware.forced_settings());
                daemon.set_cores(hardware.core_sets());
            }
        }
        daemon.tick(Instant::now());

        // Ready means: the configuration is loaded, the games of a previous run are taken
        // over, and one scan has brought the settings to what the running games ask for.
        // After a reload it means the same for the new configuration.
        if !started || reloading {
            systemd.ready();
        }
        if !started {
            started = true;
            if !looked {
                hardware = first_look(&mut daemon, &mut scx);
            }
        }
        if let Some(server) = &mut server {
            service.after_scan(&mut daemon, server);
        }

        // the next scan: after poll_interval, or at once when a game's process ends
        let now = Instant::now();
        let wake = daemon.next_scan(now, now + daemon.config().poll_interval);
        loop {
            // from here and not once per scan: the scan interval may be longer than the
            // interval systemd expects to hear from us in
            systemd.alive(Instant::now());
            if Instant::now() >= wake
                || stop.load(Ordering::Relaxed)
                || reload.load(Ordering::Relaxed)
            {
                break;
            }
            // Where the daemon used to sleep it now serves its socket: a tenth of a second
            // at most, less when a client wants something. `serve` never blocks on a client.
            let exits = daemon.exit_fds();
            let Some(server) = &mut server else {
                if watch::wait(&exits, Duration::from_millis(100)) {
                    break;
                }
                continue;
            };
            let mut context = api::Context {
                daemon: &mut daemon,
                store: &mut store,
                hardware: &mut hardware,
                scx: &mut scx,
            };
            let ended = server.serve(
                Duration::from_millis(100),
                &exits,
                &mut |peer, method, params| service.handle(&mut context, peer, method, params),
            );
            // what a connection held ends with it (a temporary override)
            #[cfg(feature = "measure")]
            service.closed(&mut context, server.take_closed());
            // a request changed the profiles: scan now, so the settings follow at once
            if service.take_rescan() {
                break;
            }
            // a game's process ended: scan now, so that the game ends at once
            if ended {
                break;
            }
        }
    }
    // the socket goes first: nobody is to ask a daemon that is on its way out
    drop(server);
    systemd.stopping();
    daemon.shutdown();
    log::info("gamecore stopped, all settings restored; running games are left as they are");
    Ok(())
}

/// The whole look at the machine, once at start: why a setting is missing or does nothing
/// here, and what the settings are now. Asks the bus (see `ask_the_bus`).
fn first_look(daemon: &mut Daemon, scx: &mut hardware::ScxFresh) -> hardware::Hardware {
    let mut hardware = ask_the_bus();
    scx.seen(Instant::now());
    hardware.force(&daemon.config().force_settings);
    note_ananicy(&mut hardware, daemon.config(), &hardware::Roots::system());
    log_remarks(hardware.remarks());
    daemon.leave_alone(hardware.without_effect());
    daemon.force(&hardware.forced_settings());
    daemon.set_cores(hardware.core_sets());
    log::info(format!("settings now: {}", settings_now(daemon)));
    hardware
}

/// Remarks about the hardware go to the log; one flagged as a warning goes there as a warning.
fn log_remarks(remarks: Vec<(bool, String)>) {
    for (warning, remark) in remarks {
        if warning {
            log::warn(remark);
        } else {
            log::info(remark);
        }
    }
}

/// The machine, including whether power-profiles-daemon answers.
///
/// Called only after systemd was told that the daemon is ready. Asking power-profiles-daemon
/// starts it through the bus, and at boot it is started after multi-user.target, which waits
/// for this service to be ready: asked before, the daemon would wait for something that waits
/// for it, until the bus gives up (25 s per bus name).
fn ask_the_bus() -> hardware::Hardware {
    hardware::detect_system()
}

/// The value of every setting at this moment, for the log. It asks the bus as well, so the
/// same holds as for `ask_the_bus`.
fn settings_now(daemon: &mut Daemon) -> String {
    settings_line(
        knobs::read_all(&mut knobs::system_knobs())
            .into_iter()
            .chain(daemon.read_free()),
    )
}

/// Settings and their values in one line; a missing one in the words of a game's line.
fn settings_line(values: impl IntoIterator<Item = (String, Option<String>)>) -> String {
    values
        .into_iter()
        .map(|(name, value)| match value {
            Some(value) => format!("{name}={value}"),
            None => format!("{name}: not available here"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// On reload the hardware is looked at again, not on every scan: a driver may have been loaded
/// since the start, and what a setting can do decides whether the daemon writes it. So does
/// `force_settings` of the configuration the daemon has now, hence after loading that.
fn look_again(known: &mut hardware::Hardware, mut found: hardware::Hardware, daemon: &mut Daemon) {
    found.force(&daemon.config().force_settings);
    note_ananicy(&mut found, daemon.config(), &hardware::Roots::system());
    for change in found.changes_since(known) {
        log::info(change);
    }
    daemon.leave_alone(found.without_effect());
    daemon.force(&found.forced_settings());
    daemon.set_cores(found.core_sets());
    *known = found;
}

fn check(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let path = options
        .positional
        .first()
        .map(String::as_str)
        .or(options.config.as_deref())
        .unwrap_or(DEFAULT_CONFIG);
    let mut config = Config::load(path)?;
    let roots = match &options.root {
        Some(root) => hardware::Roots::under(Path::new(root)),
        None => hardware::Roots::system(),
    };
    // two names of one file in a profile are a mistake on any machine that has the file
    if !options.no_hardware {
        config
            .one_name_per_file(&|name| free::file_name(name, &roots))
            .map_err(|error| format!("{path}: {error}"))?;
    }
    print!("{}", check_report(path, &config));
    // A profile that uses a setting this machine cannot apply gets a note, not an error: one
    // configuration is shared between machines, so what does not fit here may be exactly right
    // on the next one.
    if !options.no_hardware {
        let mut found = match &options.root {
            Some(root) => hardware::detect_tree(&hardware::Roots::under(Path::new(root))),
            None => hardware::detect_system(),
        };
        found.force(&config.force_settings);
        let power = found.value_notes(knobs::POWER_PROFILE, &power_profiles_used(&config));
        let (schedulers, modes) = scx_used(&config);
        let schedulers = found.value_notes(knobs::SCHED_EXT, &schedulers);
        let free = free_notes(&config, &roots);
        let pin = found.pin_notes(&pin_used(&config));
        let free: Vec<String> = free
            .into_iter()
            .chain(ananicy_notes(&config, &roots))
            .collect();
        for note in found
            .notes(&settings_used(&config))
            .into_iter()
            .chain(power)
            .chain(pin)
            .chain(schedulers)
            .chain(found.mode_notes(&modes))
            .chain(free)
        {
            println!("{note}");
        }
    }
    Ok(())
}

/// Per free setting, who sets it to which value: like [`settings_used`]. "keep" is left out.
fn free_used(config: &Config) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
    use profile::{Layer, Origin};
    let mut used: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    let mut add = |who: String, layer: &Layer| {
        for (name, value) in &layer.free {
            if let Some(value) = value {
                let values = used.entry(name.clone()).or_default();
                values.entry(value.clone()).or_default().push(who.clone());
            }
        }
    };
    add(Origin::General.to_string(), &config.general);
    for rule in config.regex.in_order().filter(|rule| !rule.ignore) {
        add(rule.origin().to_string(), &rule.layer);
    }
    for (key, game) in config.games.iter().filter(|(_, game)| !game.ignore) {
        add(Origin::Game { key: key.clone() }.to_string(), &game.layer);
    }
    used
}

/// What `gamecore check` says about the free settings on the machine below `roots`: one that
/// is not there, cannot be written or leads outside its tree, and a value its file does not
/// offer. Notes, as for the built-in settings: the configuration may be right for another
/// machine. A setting that leads outside its tree is a warning.
fn free_notes(config: &Config, roots: &hardware::Roots) -> Vec<String> {
    let mut notes = Vec::new();
    // what was only checked for root, when run by another user
    let mut for_root = Vec::new();
    for (name, values) in free_used(config) {
        let kind = free::Kind::of(&name).map_or("", free::Kind::table);
        if free::Kind::of(&name) == Some(free::Kind::Unit) {
            notes.extend(unit_notes(&name, &values));
            continue;
        }
        let Some(mut knob) = free::knob_under(&name, roots) else {
            continue;
        };
        // `check` runs outside the service and cannot see its namespaces or capabilities
        if let Some(why) = packaged_without(&name) {
            notes.push(format!(
                "note: {kind} {name} is skipped by the service as it is packaged: {why}"
            ));
            continue;
        }
        let trouble = knob.trouble();
        if let Some(trouble) = &trouble {
            let level = if trouble.starts_with("refused") {
                "warning"
            } else {
                "note"
            };
            notes.push(format!(
                "{level}: {kind} {name} is skipped on this machine: {trouble}"
            ));
            // a file that is there but cannot be written still tells which values it takes
            if !trouble.starts_with("not available here") {
                continue;
            }
        }
        let mut fits = false;
        for (value, who) in values {
            match knobs::Knob::offers(&mut knob, &value) {
                Ok(()) => fits = true,
                Err(reason) if Some(&reason) != trouble.as_ref() => notes.push(format!(
                    "note: {kind} {name} = \"{value}\" (set by {}) is skipped on this machine: {reason}",
                    who.join(", ")
                )),
                Err(_) => {}
            }
        }
        if fits && !free::as_root() {
            for_root.push(name);
        }
    }
    // names in different profiles that lead to one file are one setting
    let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in free_used(config).into_keys() {
        if let Some(file) = free::file_name(&name, roots) {
            files.entry(file).or_default().push(name);
        }
    }
    for (file, names) in files.into_iter().filter(|(_, names)| names.len() > 1) {
        notes.push(format!(
            "note: {} lead to the same file here ({file}): one setting, the game that started \
             first keeps it",
            names.join(" and ")
        ));
    }
    if !for_root.is_empty() {
        notes.push(format!(
            "note: checked without root: root can write {} here; whether the sandbox of the \
             service lets it shows when the service sets {}",
            for_root.join(", "),
            if for_root.len() == 1 { "it" } else { "them" }
        ));
    }
    notes
}

/// Why the service as it is packaged does not write the free setting `name`, whatever the
/// machine: a sysctl of a namespace the service has of its own, or one whose handler asks
/// for a capability the service does not keep. `check` and `hardware` run outside the
/// service and cannot try.
fn packaged_without(name: &str) -> Option<String> {
    if let Some(option) = free::namespaced(name) {
        return Some(format!(
            "it runs with {option}, in a namespace of its own, where this sysctl does not \
             reach the system"
        ));
    }
    free::packaged_without(name)
}

/// What `gamecore check` says about one unit of the table `units` on this machine: it is not
/// there, it is refused, or it cannot be frozen. `values`: per state, who asks for it.
fn unit_notes(name: &str, values: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let Some(mut knob) = units::UnitKnob::new(name) else {
        return Vec::new();
    };
    if let Some(trouble) = knob.trouble() {
        return vec![format!(
            "note: units {name} is skipped on this machine: {trouble}"
        )];
    }
    values
        .iter()
        .filter_map(|(value, who)| {
            let reason = knobs::Knob::offers(&mut knob, value).err()?;
            let level = if reason.starts_with("refused") {
                "warning"
            } else {
                "note"
            };
            Some(format!(
                "{level}: units {name} = \"{value}\" (set by {}) is skipped on this machine: {reason}",
                who.join(", ")
            ))
        })
        .collect()
}

/// Per setting, who switches it on: the general profile, every regex profile and every game
/// profile that sets it itself, and GameCore's built-in default where the general profile says
/// nothing. A profile with `ignore = true` applies to no game and is left out.
fn settings_used(config: &Config) -> BTreeMap<&'static str, Vec<String>> {
    use profile::{Layer, Origin};
    let mut used: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut add = |who: String, layer: &Layer| {
        for (setting, on) in [
            (
                knobs::X3D_MODE,
                layer.x3d_mode.is_some_and(|mode| mode.sysfs().is_some()),
            ),
            (knobs::SPLIT_LOCK, layer.disable_split_lock == Some(true)),
            (knobs::IDLE_INHIBITOR, layer.inhibit_idle == Some(true)),
            (
                knobs::POWER_PROFILE,
                layer
                    .power_profile
                    .is_some_and(|profile| profile.name().is_some()),
            ),
            (
                knobs::SCHED_EXT,
                layer
                    .scx_scheduler
                    .as_ref()
                    .is_some_and(|scheduler| *scheduler != profile::ScxScheduler::Keep),
            ),
            (
                tasks::NICE,
                layer.nice.is_some_and(|nice| nice.wish().is_some()),
            ),
            (
                tasks::IO_PRIORITY,
                layer.io_priority.is_some_and(|prio| prio.wish().is_some()),
            ),
            (
                tasks::PIN_CORES,
                layer
                    .pin_cores
                    .as_ref()
                    .is_some_and(|cores| cores.wish().is_some()),
            ),
            (
                weight::CPU_WEIGHT,
                layer
                    .cpu_weight
                    .is_some_and(|weight| weight.wish().is_some()),
            ),
        ] {
            if on {
                used.entry(setting).or_default().push(who.clone());
            }
        }
    };
    // what a game gets for the settings [default] leaves alone
    let general = &config.general;
    let builtin = Layer {
        x3d_mode: general
            .x3d_mode
            .is_none()
            .then_some(config.default.x3d_mode),
        disable_split_lock: general
            .disable_split_lock
            .is_none()
            .then_some(config.default.disable_split_lock),
        power_profile: general
            .power_profile
            .is_none()
            .then_some(config.default.power_profile),
        ..Layer::default()
    };
    add(hardware::BUILT_IN.to_string(), &builtin);
    add(Origin::General.to_string(), general);
    for rule in config.regex.in_order().filter(|rule| !rule.ignore) {
        add(rule.origin().to_string(), &rule.layer);
    }
    for (key, game) in config.games.iter().filter(|(_, game)| !game.ignore) {
        add(Origin::Game { key: key.clone() }.to_string(), &game.layer);
    }
    used
}

/// Per power profile, who asks for it: like [`settings_used`], by value. "keep" asks for
/// nothing and is left out.
fn power_profiles_used(config: &Config) -> BTreeMap<String, Vec<String>> {
    use profile::Origin;
    let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |who: String, profile: Option<profile::PowerProfile>| {
        if let Some(name) = profile.and_then(profile::PowerProfile::name) {
            wanted.entry(name.to_string()).or_default().push(who);
        }
    };
    match config.general.power_profile {
        None => add(
            hardware::BUILT_IN.to_string(),
            Some(config.default.power_profile),
        ),
        set => add(Origin::General.to_string(), set),
    }
    for rule in config.regex.in_order().filter(|rule| !rule.ignore) {
        add(rule.origin().to_string(), rule.layer.power_profile);
    }
    for (key, game) in config.games.iter().filter(|(_, game)| !game.ignore) {
        add(
            Origin::Game { key: key.clone() }.to_string(),
            game.layer.power_profile,
        );
    }
    wanted
}

/// Per `pin_cores` value, the game profiles that ask for it ("keep" asks for nothing). Only a
/// game's own profile can set it.
fn pin_used(config: &Config) -> BTreeMap<String, Vec<String>> {
    let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, game) in config.games.iter().filter(|(_, game)| !game.ignore) {
        if let Some(value) = game.layer.pin_cores.as_ref().and_then(|cores| cores.wish()) {
            let origin = profile::Origin::Game { key: key.clone() };
            wanted.entry(value).or_default().push(origin.to_string());
        }
    }
    wanted
}

/// Who asks for which sched_ext scheduler, and for which mode with it: per scheduler name the
/// profiles that name it themselves, per (scheduler, mode) the profiles that set either of the
/// two themselves. A regex or game profile is taken on top of [default]; `none` and `keep` start
/// no scheduler and are left out, as are profiles with `ignore = true`.
#[allow(clippy::type_complexity)]
fn scx_used(
    config: &Config,
) -> (
    BTreeMap<String, Vec<String>>,
    BTreeMap<(String, String), Vec<String>>,
) {
    use profile::{Layer, Origin, ScxScheduler};
    let mut schedulers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut modes: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let general = &config.general;
    let mut add = |origin: Origin, layer: &Layer| {
        let mut layers = vec![(Origin::General, general)];
        if origin != Origin::General {
            layers.push((origin.clone(), layer));
        }
        let profile = profile::resolve("", "", false, &layers).profile;
        let ScxScheduler::Named(name) = &profile.scx_scheduler else {
            return;
        };
        if layer.scx_scheduler.is_some() {
            schedulers
                .entry(name.clone())
                .or_default()
                .push(origin.to_string());
        }
        if layer.scx_scheduler.is_some() || layer.scx_mode.is_some() {
            modes
                .entry((name.clone(), profile.scx_mode.key().to_string()))
                .or_default()
                .push(origin.to_string());
        }
    };
    add(Origin::General, general);
    for rule in config.regex.in_order().filter(|rule| !rule.ignore) {
        add(rule.origin(), &rule.layer);
    }
    for (key, game) in config.games.iter().filter(|(_, game)| !game.ignore) {
        add(Origin::Game { key: key.clone() }, &game.layer);
    }
    (schedulers, modes)
}

/// What `gamecore check` prints for a valid configuration.
fn check_report(path: &str, config: &Config) -> String {
    let mut out = format!(
        "{path}: ok (format version {}), {} game profile(s), {} regex profile(s); default: {}\n",
        config::VERSION,
        config.games.len(),
        config.regex.len(),
        config.default.describe()
    );
    if !config.force_settings.is_empty() {
        out.push_str(&format!(
            "forced, written even where the detection sees no effect: {}\n",
            config
                .force_settings
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let free = free_used(config);
    if !free.is_empty() {
        out.push_str("free settings, by the profiles that set them (others can only choose among these values):\n");
    }
    for (name, values) in &free {
        let kind = free::Kind::of(name).map_or("", free::Kind::table);
        for (value, who) in values {
            out.push_str(&format!(
                "  {kind:<6} {name} = \"{value}\": {}\n",
                who.join(", ")
            ));
        }
    }
    if config.regex.len() > 0 {
        out.push_str("regex profiles, the first that matches applies:\n");
    }
    for rule in config.regex.in_order() {
        // a pattern written over several lines, on one
        let pattern = rule
            .pattern
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let pattern = if pattern.chars().count() > 60 {
            format!("{}…", pattern.chars().take(60).collect::<String>())
        } else {
            pattern
        };
        let target = match rule.target {
            profile::Target::Name => "name",
            profile::Target::Cmdline => "cmdline",
        };
        out.push_str(&format!(
            "  priority {:<5} {:<18} {target:<8} {}{pattern}\n",
            rule.priority,
            rule.name,
            if rule.ignore { "ignore: " } else { "" },
        ));
    }
    for note in sched_notes(config) {
        out.push_str(&note);
        out.push('\n');
    }
    out
}

fn template(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    print!(
        "{}",
        template_text(options.positional.first().map(String::as_str))?
    );
    Ok(())
}

/// The template of that name; without a name the list of templates.
fn template_text(name: Option<&str>) -> Result<String, String> {
    let Some(name) = name else {
        let mut list = String::from("Templates (gamecore template NAME prints one):\n");
        for (name, purpose, _) in TEMPLATES {
            list.push_str(&format!("  {name:<10} {purpose}\n"));
        }
        return Ok(list);
    };
    TEMPLATES
        .iter()
        .find(|(known, _, _)| *known == name)
        .map(|(_, _, text)| text.to_string())
        .ok_or_else(|| {
            let known: Vec<&str> = TEMPLATES.iter().map(|(name, _, _)| *name).collect();
            format!("unknown template '{name}'; there is: {}", known.join(", "))
        })
}

/// The CPU and what each setting can do on it. `--root DIR` reads a captured tree
/// (`DIR/sys`, `DIR/proc`) instead of this machine, as the tests do.
fn hardware(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let found = hardware_for(&options, Path::new(DEFAULT_CONFIG))?;
    if options.json {
        println!("{}", found.to_json());
    } else {
        print!("{}", found.describe());
    }
    Ok(())
}

/// The hardware `gamecore hardware` shows, with what the configuration forces.
fn hardware_for(options: &Options, system_config: &Path) -> Result<hardware::Hardware, String> {
    let mut found = match &options.root {
        Some(root) => {
            let root = Path::new(root);
            if !root.join("proc/cpuinfo").exists() {
                return Err(format!("{}: no proc/cpuinfo below it", root.display()));
            }
            hardware::detect_tree(&hardware::Roots::under(root))
        }
        None => hardware::detect_system(),
    };
    // What is forced stands in the configuration: the one named with --config, else this
    // machine's. A captured tree is another machine, so only a named configuration applies.
    let config = match (&options.config, &options.root) {
        (Some(path), _) => Some(Config::load(path)?),
        (None, None) if system_config.exists() => {
            // the hardware is worth showing even while the configuration has a mistake
            Config::load(&system_config.to_string_lossy())
                .map_err(|error| eprintln!("gamecore: {error} (shown without force_settings)"))
                .ok()
        }
        _ => None,
    };
    if let Some(config) = config {
        found.force(&config.force_settings);
        let roots = match &options.root {
            Some(root) => hardware::Roots::under(Path::new(root)),
            None => hardware::Roots::system(),
        };
        found.free = free_unavailable(&config, &roots);
        note_ananicy(&mut found, &config, &roots);
    }
    Ok(found)
}

/// ananicy-cpp below `roots` (its process, its rules below `etc` next to `proc`).
fn ananicy_below(roots: &hardware::Roots) -> Option<ananicy::Ananicy> {
    let etc = roots
        .proc
        .parent()
        .map_or_else(|| PathBuf::from("/etc"), |root| root.join("etc"));
    ananicy::find(&roots.proc, &etc)
}

/// Which game profiles of `config` a running ananicy-cpp has rules for, into `found`.
fn note_ananicy(found: &mut hardware::Hardware, config: &Config, roots: &hardware::Roots) {
    if found.ananicy.is_none() {
        return;
    }
    let keys: Vec<String> = config.games.keys().cloned().collect();
    found.ananicy_games(ananicy_below(roots).as_ref(), &keys);
}

/// What `gamecore check` says about profiles that name a sched_ext scheduler and get from
/// another profile a setting the scheduler decides itself: not applied while it runs, a note
/// (a profile that sets both itself is refused when the configuration is read).
fn sched_notes(config: &Config) -> Vec<String> {
    let mut resolved = vec![("default".to_string(), config.default.clone())];
    for index in 0..config.regex.len() {
        if let Some(rule) = config.regex.get(index) {
            let profile = config.resolve(&rule.name, Some(index)).profile;
            resolved.push((format!("regex \"{}\"", rule.name), profile));
        }
    }
    // a game with a profile of its own also gets the regex profile that matches its name
    for key in config.games.keys() {
        let regex = config.regex.winner(key, &[]);
        resolved.push((format!("games.{key}"), config.resolve(key, regex).profile));
    }
    let mut notes = Vec::new();
    for (place, profile) in resolved.iter().filter(|(_, profile)| !profile.ignore) {
        for (setting, reason) in profile.sched_locks() {
            notes.push(format!("note: {place}: {setting} is not applied: {reason}"));
        }
    }
    notes
}

/// What `gamecore check` says about the game profiles ananicy-cpp has a rule for: per profile
/// the settings it asks for that GameCore would leave to ananicy-cpp. Notes, as a running
/// ananicy-cpp is a matter of the machine.
fn ananicy_notes(config: &Config, roots: &hardware::Roots) -> Vec<String> {
    let Some(ananicy) = ananicy_below(roots) else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    for (key, _) in config
        .games
        .iter()
        .filter(|(key, game)| !game.ignore && !config::is_appid(key))
    {
        let Some(rule) = ananicy.rules.named([key.as_str()]).into_iter().next() else {
            continue;
        };
        // what a scheduler of the profile decides itself is not asked for in the first place
        let profile = config.resolve(key, None).profile.applied();
        let mut asks = profile.thread_wishes();
        asks.extend(
            profile
                .cpu_weight
                .wish()
                .map(|value| (weight::CPU_WEIGHT.to_string(), value)),
        );
        let held = ananicy.held(&rule.name);
        let left: Vec<&str> = held
            .keys()
            .filter(|setting| asks.contains_key(*setting))
            .map(String::as_str)
            .collect();
        if left.is_empty() {
            continue;
        }
        notes.push(format!(
            "note: games.{key}: {} is running and has a rule for {}: GameCore leaves {} of it \
             to ananicy-cpp ({})",
            ananicy.program,
            rule.name,
            left.join(", "),
            held[left[0]]
        ));
    }
    // a scheduler it would get in the way of is not started
    let mut profiles = vec![("default".to_string(), config.default.clone())];
    for key in config.games.keys() {
        let regex = config.regex.winner(key, &[]);
        profiles.push((format!("games.{key}"), config.resolve(key, regex).profile));
    }
    for (place, profile) in profiles.iter().filter(|(_, profile)| !profile.ignore) {
        let Some(scheduler) = profile.scx_named() else {
            continue;
        };
        if let Some(why) = schedlock::blocked_by(scheduler, &ananicy.program, &ananicy.sets) {
            notes.push(format!("note: {place}: {why}"));
        }
    }
    notes
}

/// The files and sysctls of the configuration the service could not use on the machine below
/// `roots`, with why, as `gamecore hardware` shows them. Run outside the service, it goes by
/// how the service is packaged for what only shows inside it ([`packaged_without`]).
fn free_unavailable(config: &Config, roots: &hardware::Roots) -> BTreeMap<String, String> {
    config
        .free_names()
        .into_iter()
        .filter(|name| free::Kind::of(name) != Some(free::Kind::Unit))
        .filter_map(|name| {
            let why = match packaged_without(&name) {
                Some(why) if why.starts_with("not available here") => why,
                Some(why) => format!(
                    "not available here: the service {}",
                    why.strip_prefix("it ").unwrap_or(&why)
                ),
                None => free::knob_under(&name, roots)?.trouble()?,
            };
            Some((name, why))
        })
        .collect()
}

fn scan(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let mut store = Store::new(options.config.clone(), &store::state_dir());
    let config = store.load()?;
    if !store.config_present() {
        println!("note: configuration: {}\n", store.files());
    }
    let procs = scanner::read_procs(Path::new("/proc"), config.min_uid);
    print!("{}", scan_report(&config, &procs, &SteamApps::new()));
    if options.all {
        // a uid without a passwd entry may be anyone's
        let logs_in = |uid| user::lookup(uid).is_none_or(|user| user.logs_in());
        print!("\n{}", programs_report(config.min_uid, &procs, logs_in));
    }
    Ok(())
}

/// What `gamecore scan --all` adds: every program of a regular user by the name a game profile
/// would use. Only the name: a command line can hold what is nobody's business, a password
/// among it.
/// Users who cannot log in (`logs_in`) are left out: a build user of Nix compiles as uid 30001.
fn programs_report(min_uid: u32, procs: &[scanner::Proc], logs_in: impl Fn(u32) -> bool) -> String {
    let mut names: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for proc in procs.iter().filter(|proc| logs_in(proc.uid)) {
        names
            .entry(scanner::process_name(&proc.argv))
            .or_default()
            .push(proc.pid);
    }
    let mut out = format!(
        "Every program running now (users with uid >= {min_uid} who can log in; a name from here \
         can be a key in [games]):\n"
    );
    if names.is_empty() {
        out.push_str("  (none)\n");
    }
    for (name, pids) in &names {
        out.push_str(&format!("  {name:<28} pids {}\n", join(pids)));
    }
    out
}

/// Who says that `key` is no game: its game profile, else the regex profile that won.
fn ignored_by(config: &Config, key: &str, regex: Option<usize>) -> String {
    match regex.and_then(|index| config.regex.get(index)) {
        _ if config.games.contains_key(key) => format!("game profile \"{key}\""),
        Some(rule) => format!("regex \"{}\"", rule.name),
        None => String::new(),
    }
}

/// What `gamecore scan` prints: the games among `procs`, what the configuration takes out,
/// and every Windows program, each with the rule that decided.
fn scan_report(config: &Config, procs: &[scanner::Proc], steam: &SteamApps) -> String {
    let names = config.process_names();
    let steam_ids = config.steam_ids();

    // unlike the daemon, also keep what the configuration says is no game
    let mut games: BTreeMap<String, (Option<usize>, Vec<u32>)> = BTreeMap::new();
    let mut ignored: BTreeMap<String, (Option<usize>, Vec<u32>)> = BTreeMap::new();
    // and what Steam says is no game: its type, the uid to look up the title, the pids
    let mut steam_typed: BTreeMap<String, (AppType, u32, Vec<u32>)> = BTreeMap::new();
    for proc in procs {
        if let Some(hit) = scanner::classify(proc, &names, &steam_ids, config, steam) {
            if let Some(kind) = hit.steam_type {
                let entry = steam_typed
                    .entry(hit.key)
                    .or_insert((kind, proc.uid, Vec::new()));
                entry.2.push(proc.pid);
                continue;
            }
            let group = if hit.ignored {
                &mut ignored
            } else {
                &mut games
            };
            let entry = group.entry(hit.key).or_insert((hit.regex, Vec::new()));
            entry.1.push(proc.pid);
        }
    }

    let mut out = String::from("Games running now:\n");
    if games.is_empty() {
        out.push_str("  (none)\n");
    }
    for (key, (regex, pids)) in &games {
        let resolved = config.resolve(key, *regex);
        out.push_str(&format!(
            "  {key:<28} pids {:<18} {}\n  {:<28} profile: {}\n",
            join(pids),
            resolved.profile.describe(),
            "",
            resolved.why.describe()
        ));
    }

    if !ignored.is_empty() {
        out.push_str("\nNot games, by configuration (ignore = true):\n");
    }
    for (key, (regex, pids)) in &ignored {
        let by = ignored_by(config, key, *regex);
        out.push_str(&format!("  {key:<28} pids {:<18} {by}\n", join(pids)));
    }

    if !steam_typed.is_empty() {
        out.push_str(
            "\nNot games, by Steam (an application or a tool; a game profile or \
             steam_non_games = false makes it a game):\n",
        );
    }
    for (key, (kind, uid, pids)) in &steam_typed {
        let title = user::lookup(*uid)
            .and_then(|user| scanner::steam_app_name(&user.home, key))
            .map(|title| format!(", {title}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  {key:<28} pids {:<18} Steam: {}{title}\n",
            join(pids),
            kind.as_str()
        ));
    }

    out.push_str("\nWindows programs running now (a name from here can be a key in [games]):\n");
    let exes = scanner::exe_names(procs);
    if exes.is_empty() {
        out.push_str("  (none)\n");
    }
    for (name, pids) in &exes {
        let verdict = if games.contains_key(name) {
            "game"
        } else if ignored.contains_key(name) {
            "ignored"
        } else {
            ""
        };
        out.push_str(&format!("  {name:<28} pids {:<18} {verdict}\n", join(pids)));
    }
    out
}

fn status(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    // a daemon at another socket (a dry run) keeps no status file to read
    if let Some(socket) = &options.socket {
        return Err(format!(
            "status reads what the service keeps in its runtime directory and takes no \
             --socket; to ask the daemon at {socket}: gamecore call --socket {socket} status"
        ));
    }
    let path = runtime_dir().join("status.json");
    // The daemon reports what it did; what the settings are right now is read here, so the
    // answer is true even when something else changed a setting since.
    let mut knobs = knobs::system_knobs();
    let mut status = daemon::read_status(&path, knobs::read_all(&mut knobs))?;
    // a free setting's knob follows from its name
    for (name, setting) in &mut status.settings {
        if let Some(mut knob) = free::knob(name) {
            setting.current = knob.read();
        }
    }
    let hardware = status_hardware(&status, hardware::detect_system());
    // the advice is about the user who asks, so it is counted here and not by the daemon
    let hints = advice_now(&advice::Roots::system(), None).hints();
    if options.json {
        println!("{}", status_json(&status, &hardware, hints));
        return Ok(());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    print!("{}", status_report(&status, now, &hardware));
    print!("{}", advice_line(hints));
    Ok(())
}

/// The last line of `gamecore status`: how many hints there are, never the hints.
fn advice_line(hints: usize) -> String {
    match hints {
        0 => "\nAdvice:  no hints\n".to_string(),
        1 => "\nAdvice:  1 hint, 'gamecore advice' shows it\n".to_string(),
        n => format!("\nAdvice:  {n} hints, 'gamecore advice' shows them\n"),
    }
}

/// The advice for the user who runs this, with the tips they hid. A broken file of hidden
/// tips hides nothing; that is said once on stderr.
///
/// The tip about the battery asks which profiles want the performance power profile: those of
/// the configuration named with --config, else this machine's. A configuration that cannot be
/// read leaves that tip without them; that is said on stderr.
fn advice_now(roots: &advice::Roots, config: Option<&str>) -> advice::Advice {
    let hidden = match advice::hidden_path().map(|path| advice::read_hidden(&path)) {
        Some(Ok(hidden)) => hidden,
        Some(Err(error)) => {
            eprintln!("gamecore: {error} (no tip is hidden)");
            Default::default()
        }
        None => Default::default(),
    };
    let (performance, games) =
        match Store::new(config.map(String::from), &store::state_dir()).load() {
            Ok(config) => (
                power_profiles_used(&config)
                    .remove("performance")
                    .unwrap_or_default(),
                config.games.keys().cloned().collect(),
            ),
            Err(error) => {
                eprintln!("gamecore: {error} (the battery tip does not know the profiles)");
                (Vec::new(), Vec::new())
            }
        };
    #[cfg_attr(not(feature = "measure"), allow(unused_mut))]
    let mut user = advice::User::current();
    #[cfg(feature = "measure")]
    {
        user.effective = measured_profiles(&user);
    }
    advice::check(roots, &user, &hidden, &performance, &games)
}

/// The effective profiles of the games the user measured, from the running daemon, so that
/// advice does not suggest what a profile has already. Nothing without a daemon.
#[cfg(feature = "measure")]
fn measured_profiles(user: &advice::User) -> BTreeMap<String, serde_json::Value> {
    let Ok(records) = &user.measurements else {
        return BTreeMap::new();
    };
    let keys: std::collections::BTreeSet<&str> =
        records.iter().map(|record| record.game.as_str()).collect();
    if keys.is_empty() {
        return BTreeMap::new();
    }
    let Ok(mut session) = client::Session::connect(&runtime_dir().join(SOCKET_NAME)) else {
        return BTreeMap::new();
    };
    keys.into_iter()
        .filter_map(|key| {
            let answer = session
                .call("profiles.effective", serde_json::json!({"key": key}))
                .ok()?;
            Some((key.to_string(), answer["profile"].clone()))
        })
        .collect()
}

/// `gamecore advice [--json] [--all] [--root DIR] [--config FILE]`, `gamecore advice hide|unhide ID`.
fn advice(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    match options.positional.as_slice() {
        [] => {}
        [action, id] if action == "hide" || action == "unhide" => {
            return advice_hide(id, action == "hide")
        }
        _ => return Err(
            "usage: gamecore advice [--json] [--all] [--root DIR] [--config FILE] | gamecore advice hide|unhide ID"
                .to_string(),
        ),
    }
    let roots = match &options.root {
        Some(root) => {
            let root = Path::new(root);
            if !root.join("proc").is_dir() {
                return Err(format!("{}: no proc/ below it", root.display()));
            }
            advice::Roots::under(root)
        }
        None => advice::Roots::system(),
    };
    let found = advice_now(&roots, options.config.as_deref());
    if options.json {
        println!("{}", found.to_json());
    } else {
        print!("{}", found.describe(options.all));
    }
    Ok(())
}

fn advice_hide(id: &str, hide: bool) -> Result<(), String> {
    let known: Vec<&str> = advice::CATALOGUE.iter().map(|about| about.id).collect();
    if !known.contains(&id) {
        return Err(format!("no tip '{id}'; the tips are {}", known.join(", ")));
    }
    let path = advice::hidden_path()
        .ok_or("neither XDG_CONFIG_HOME nor HOME is set, so there is no place to keep it")?;
    let mut hidden = advice::read_hidden(&path)?;
    let changed = if hide {
        hidden.insert(id.to_string())
    } else {
        hidden.remove(id)
    };
    if changed {
        advice::write_hidden(&path, &hidden)?;
    }
    match (hide, changed) {
        (true, true) => println!("{id} is hidden ({})", path.display()),
        (true, false) => println!("{id} was hidden already"),
        (false, true) => println!("{id} is shown again"),
        (false, false) => println!("{id} was not hidden"),
    }
    Ok(())
}

/// The hardware as the daemon behind `status` sees it: with the settings it forces.
fn status_hardware(status: &Status, mut hardware: hardware::Hardware) -> hardware::Hardware {
    hardware.force(&status.forced);
    hardware
}

/// What `gamecore status` prints at the unix time `now` on the machine `hardware`.
fn status_report(status: &Status, now: u64, hardware: &hardware::Hardware) -> String {
    let mut out = String::new();
    if let Some(gamemode) = &status.gamemode {
        out.push_str(&gamemode_report(gamemode, now));
        out.push('\n');
    }
    out.push_str("Games:\n");
    if status.games.is_empty() {
        out.push_str("  (none)\n");
    }
    for game in &status.games {
        let minutes = now.saturating_sub(game.since) / 60;
        out.push_str(&format!(
            "  {}  -  running for {minutes} min, pids {}\n      {}\n",
            game.name,
            join(&game.pids),
            game.profile
        ));
        if let Some(held) = &game.temporary {
            out.push_str(&format!(
                "      for a while (uid {}, at most {} more min): {} - its profile applies again \
                 when that ends\n",
                held.uid,
                held.until.saturating_sub(now).div_ceil(60),
                held.describe
            ));
        }
        // a status file written by an older daemon does not say why
        if !game.why.layers.is_empty() {
            out.push_str(&format!(
                "      profile: {}\n      {}\n",
                game.why.describe(),
                game.why.describe_fields()
            ));
        }
        for (name, setting) in &game.settings {
            out.push_str(&format!("      {}\n", describe_game_setting(name, setting)));
        }
    }
    out.push_str("\nSettings:\n");
    for (name, setting) in &status.settings {
        let support = hardware.settings.get(name);
        out.push_str(&format!(
            "  {name:<22} {}\n",
            describe_setting(name, setting, support)
        ));
        if let Some(note) = effect_note(setting, support) {
            out.push_str(&format!("  {:<22} {note}\n", ""));
        }
        for wish in &setting.waiting {
            out.push_str(&format!(
                "  {:<22} waiting: {} wants {}, set once the game that started first ends\n",
                "", wish.name, wish.value
            ));
        }
    }
    out
}

/// What `gamecore status` says first while Feral GameMode is in use: that GameCore changes
/// nothing, and what the user can do.
fn gamemode_report(gamemode: &daemon::GameModeStatus, now: u64) -> String {
    let minutes = now.saturating_sub(gamemode.since) / 60;
    let (users, pids) = (gamemode.users.join(", "), join(&gamemode.pids));
    let mut out = match gamemode.clients {
        Some(1) => format!("GameMode is in use: 1 game is registered with gamemoded of {users}"),
        Some(count) => {
            format!("GameMode is in use: {count} games are registered with gamemoded of {users}")
        }
        None => format!(
            "GameMode may be in use: gamemoded is running for {users} and cannot be asked whether \
             a game is registered"
        ),
    };
    out.push_str(&format!(" (pid {pids}), for {minutes} min\n"));
    out.push_str(&wrap(&gamemode.message, "  ", "  "));
    out.push_str("  What you can do:\n");
    for step in &gamemode.advice {
        out.push_str(&wrap(step, "    - ", "      "));
    }
    out
}

#[cfg(feature = "measure")]
/// The day of a unix time, `2026-11-30` (UTC).
fn day(unix: u64) -> String {
    // days to civil date, after Howard Hinnant's `civil_from_days`
    let days = (unix / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `text` broken into lines of at most 100 characters; the first starts with `first`, the
/// others with `rest`.
fn wrap(text: &str, first: &str, rest: &str) -> String {
    let mut out = String::new();
    let mut line = String::from(first);
    let mut empty = true;
    for word in text.split_whitespace() {
        if !empty && line.chars().count() + 1 + word.chars().count() > 100 {
            out.push_str(&line);
            out.push('\n');
            line = String::from(rest);
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(word);
        empty = false;
    }
    out.push_str(&line);
    out.push('\n');
    out
}

/// The status as JSON. `current` is always present here, null for a setting the machine lacks;
/// `support` says whether the setting fits this machine and why (as `gamecore hardware --json`).
fn status_json(status: &Status, hardware: &hardware::Hardware, hints: usize) -> String {
    let mut value = status_value(status, hardware);
    value["advice"] = serde_json::json!({ "hints": hints });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// The same as a JSON value; the socket's `status` answers with it.
fn status_value(status: &Status, hardware: &hardware::Hardware) -> serde_json::Value {
    let mut value = serde_json::to_value(status).unwrap_or_default();
    for (name, setting) in &status.settings {
        value["settings"][name]["current"] = serde_json::json!(setting.current);
        value["settings"][name]["support"] = serde_json::json!(hardware.settings.get(name));
    }
    value
}

fn describe_setting(
    name: &str,
    setting: &SettingStatus,
    support: Option<&hardware::Setting>,
) -> String {
    // a unit that does not run is as quiet as GameCore wants it
    let unit = free::Kind::of(name) == Some(free::Kind::Unit);
    if let (Some(current), Some(skipped)) = (&setting.current, &setting.skipped) {
        return format!(
            "{current:<14} (a game wants {}, which is not set: {})",
            skipped.value, skipped.reason
        );
    }
    match (&setting.current, &setting.set, &setting.restore) {
        (None, ..) => match support {
            Some(support) if support.state != hardware::State::Applicable => {
                // a setting that is to be forced but is not there at all says so
                let forcing = if support.forced {
                    " and cannot be forced (force_settings)"
                } else {
                    ""
                };
                format!("not available{forcing}: {}", support.explain())
            }
            _ => "not available here".to_string(),
        },
        (Some(current), Some(set), _) if current != set && !(unit && units::fits(current, set)) => {
            format!("{current:<14} (GameCore set {set}; something else changed it since)")
        }
        (Some(current), Some(_), Some(restore)) if current != restore => {
            format!("{current:<14} (will return to {restore})")
        }
        (Some(current), ..) => current.clone(),
    }
}

/// One line for a setting of a game's own threads: what they got and what they go back to.
fn describe_game_setting(name: &str, setting: &tasks::GameSetting) -> String {
    if let Some(skipped) = &setting.skipped {
        return format!("{name}: {} is not set: {}", skipped.value, skipped.reason);
    }
    let Some(set) = &setting.set else {
        return format!("{name}: not set");
    };
    let mut line = match (&setting.unit, setting.processes) {
        (Some(unit), Some(count)) => {
            format!("{name}: {set} on {unit}, which holds {count} process(es)")
        }
        (Some(unit), None) => format!("{name}: {set} on {unit}"),
        _ => format!("{name}: {set} for {} thread(s)", setting.threads),
    };
    let restore: Vec<&str> = setting
        .restore
        .iter()
        .map(String::as_str)
        .filter(|value| value != set)
        .collect();
    if !restore.is_empty() {
        line.push_str(&format!(", will return to {}", restore.join(" / ")));
    }
    line
}

/// A second line for a setting that has a value but does nothing on this machine.
fn effect_note(setting: &SettingStatus, support: Option<&hardware::Setting>) -> Option<String> {
    let support = support?;
    (setting.current.is_some() && support.state == hardware::State::NoEffect)
        .then(|| format!("{}: {}", support.standing(), support.explain()))
}

fn join(pids: &[u32]) -> String {
    let mut text = pids
        .iter()
        .take(4)
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    if pids.len() > 4 {
        text.push_str(&format!(",+{}", pids.len() - 4));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::GameStatus;

    #[test]
    fn a_second_daemon_is_turned_away_while_the_first_one_lives() {
        let dir = crate::testutil::TempDir::new("only");
        let first = only_daemon(dir.path()).unwrap();
        let why = only_daemon(dir.path()).unwrap_err();
        assert!(why.contains("running already"), "{why}");
        drop(first);
        only_daemon(dir.path()).unwrap();
    }

    fn setting(current: Option<&str>, set: Option<&str>, restore: Option<&str>) -> SettingStatus {
        SettingStatus {
            current: current.map(str::to_string),
            set: set.map(str::to_string),
            restore: restore.map(str::to_string),
            skipped: None,
            waiting: Vec::new(),
        }
    }

    fn fixture(name: &str) -> hardware::Hardware {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hardware")
            .join(name);
        hardware::detect(&hardware::Roots::under(&root), None)
    }

    #[test]
    fn check_notes_a_power_profile_this_machine_does_not_offer() {
        let config = Config::parse(
            r#"
            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            power_profile = "balanced"
            [games.1]
            power_profile = "power-saver"
            [games.2]
            power_profile = "keep"
            [games.3]
            performance = true
            [games.4]
            ignore = true
            power_profile = "power-saver"
            "#,
        )
        .unwrap();
        let wanted = power_profiles_used(&config);
        assert_eq!(
            wanted["performance"],
            ["the built-in default", "game \"3\""]
        );
        assert_eq!(wanted["balanced"], ["regex \"wine\""]);
        // not the game that is ignored, and "keep" asks for nothing
        assert_eq!(wanted["power-saver"], ["game \"1\""]);
        assert_eq!(wanted.len(), 3);

        // the captured machines have no power-profiles-daemon: the governor, performance only
        let notes = fixture("plain").value_notes(knobs::POWER_PROFILE, &wanted);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].starts_with("note: power_profile = \"balanced\" (set by regex \"wine\")"),
            "{}",
            notes[0]
        );
        // a [default] that sets the profile takes the built-in default's place
        let general = Config::parse("[default]\npower_profile = \"balanced\"").unwrap();
        let wanted = power_profiles_used(&general);
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted["balanced"], ["[default]"]);
    }

    #[test]
    fn check_notes_a_scheduler_scx_loader_does_not_offer_and_a_mode_it_has_not() {
        let config = Config::parse(
            r#"
            [default]
            scx_scheduler = "scx_lavd"
            scx_mode = "gaming"
            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            scx_mode = "server"
            [games.1]
            scx_scheduler = "scx_cake"
            [games.2]
            scx_scheduler = "scx_rusty"
            [games.3]
            scx_scheduler = "none"
            [games.4]
            ignore = true
            scx_scheduler = "scx_cake"
            [games.5]
            name = "inherits everything"
            "#,
        )
        .unwrap();
        let (schedulers, modes) = scx_used(&config);
        let who = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        // a scheduler by the profiles that name it themselves; none starts nothing
        assert_eq!(
            schedulers,
            [
                ("scx_cake".to_string(), who(&["game \"1\""])),
                ("scx_lavd".to_string(), who(&["[default]"])),
                ("scx_rusty".to_string(), who(&["game \"2\""])),
            ]
            .into_iter()
            .collect()
        );
        // a mode with the scheduler it goes with, by the profiles that set either
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            modes,
            [
                (pair("scx_cake", "gaming"), who(&["game \"1\""])),
                (pair("scx_lavd", "gaming"), who(&["[default]"])),
                (pair("scx_lavd", "server"), who(&["regex \"wine\""])),
                (pair("scx_rusty", "gaming"), who(&["game \"2\""])),
            ]
            .into_iter()
            .collect()
        );
        let used = settings_used(&config);
        assert_eq!(
            used[knobs::SCHED_EXT],
            ["[default]", "game \"1\"", "game \"2\"", "game \"3\""]
        );

        // a kernel without sched_ext: one note that the setting is skipped
        let notes = fixture("plain").notes(&used);
        assert!(
            notes.iter().any(|note| note.starts_with(
                "note: scx_scheduler (set by [default], game \"1\", game \"2\", game \"3\") is \
                 not applicable on this machine and is skipped here: the kernel has no sched_ext"
            )),
            "{notes:?}"
        );
        assert!(fixture("plain")
            .value_notes(knobs::SCHED_EXT, &schedulers)
            .is_empty());

        // scx_loader with three schedulers, lavd with arguments for gaming only
        let dir = crate::testutil::TempDir::new("check-scx");
        std::fs::create_dir_all(dir.path().join("sys/kernel/sched_ext")).unwrap();
        let offer = hardware::ScxOffer {
            not_installed: Vec::new(),
            schedulers: who(&["scx_bpfland", "scx_lavd", "scx_rusty"]),
            modes: [
                ("scx_lavd".to_string(), who(&["auto", "gaming"])),
                ("scx_rusty".to_string(), who(&["auto", "gaming"])),
            ]
            .into_iter()
            .collect(),
        };
        let found = hardware::detect_with(&hardware::Roots::under(dir.path()), None, Some(offer));
        let notes: Vec<String> = found
            .value_notes(knobs::SCHED_EXT, &schedulers)
            .into_iter()
            .chain(found.mode_notes(&modes))
            .collect();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].starts_with(
            "note: scx_scheduler = \"scx_cake\" (set by game \"1\") is skipped on this machine"
        ));
        assert_eq!(
            notes[1],
            "note: scx_mode = \"server\" with scx_scheduler = \"scx_lavd\" (set by regex \"wine\") \
             is not a mode of scx_lavd in scx_loader on this machine: scx_lavd runs in auto here"
        );
    }

    #[test]
    fn check_notes_name_the_profiles_that_use_a_setting_themselves() {
        let config = Config::parse(
            r#"
            [default]
            x3d_mode = "cache"
            disable_split_lock = false

            [[regex]]
            name = "wine"
            pattern = '\.exe$'
            disable_split_lock = true

            [[regex]]
            name = "launchers"
            pattern = '^battle\.net\.exe$'
            priority = 10
            ignore = true
            x3d_mode = "frequency"

            [games.1]
            x3d_mode = "frequency"
            [games.2]
            x3d_mode = "keep"
            [games.3]
            name = "inherits everything"
            [games.4]
            ignore = true
            x3d_mode = "frequency"
            "#,
        )
        .unwrap();
        let used = settings_used(&config);
        assert_eq!(used[knobs::X3D_MODE], ["[default]", "game \"1\""]);
        assert_eq!(used[knobs::SPLIT_LOCK], ["regex \"wine\""]);
        // [default] says nothing about the power profile, so GameCore's own default applies
        assert_eq!(used[knobs::POWER_PROFILE], ["the built-in default"]);

        // on a plain CPU the X3D mode is skipped and the split-lock switch does nothing
        let notes = fixture("plain").notes(&used);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].starts_with("note: disable_split_lock (set by regex \"wine\") has no effect"),
            "{}",
            notes[0]
        );
        assert_eq!(
            notes[1],
            "note: x3d_mode (set by [default], game \"1\") is not applicable on this machine and is skipped here: this is not an AMD X3D processor"
        );
        // on the X3D machine only the split-lock note is left
        assert_eq!(fixture("9950x3d").notes(&used).len(), 1);

        // an empty configuration uses everything through the built-in default
        let empty = settings_used(&Config::parse("").unwrap());
        assert_eq!(empty.len(), 3);
        assert!(empty.values().all(|who| who == &["the built-in default"]));

        // a configuration that leaves every setting alone causes no note
        let quiet = Config::parse(
            "[default]\nx3d_mode = \"keep\"\ndisable_split_lock = false\nperformance = false",
        )
        .unwrap();
        assert!(fixture("plain").notes(&settings_used(&quiet)).is_empty());
    }

    #[test]
    fn a_wanted_value_the_machine_does_not_offer_is_said_with_the_setting() {
        let mut power = setting(Some("balanced"), None, None);
        power.skipped = Some(knobs::Skipped {
            value: "performance".to_string(),
            reason: "power-profiles-daemon offers only power-saver, balanced on this machine"
                .to_string(),
        });
        assert_eq!(
            describe_setting("x", &power, None),
            "balanced       (a game wants performance, which is not set: power-profiles-daemon \
             offers only power-saver, balanced on this machine)"
        );
        let value = serde_json::to_value(&power).unwrap();
        assert_eq!(value["skipped"]["value"], "performance");
        // absent unless there is something to say, and an older status file reads as before
        let plain = serde_json::to_value(setting(Some("balanced"), None, None)).unwrap();
        assert!(plain.get("skipped").is_none());
        let old: SettingStatus = serde_json::from_str(r#"{"set":null,"restore":null}"#).unwrap();
        assert_eq!(old.skipped, None);
    }

    #[test]
    fn a_setting_is_described_by_what_it_is_now() {
        let line =
            |current, set, restore| describe_setting("x", &setting(current, set, restore), None);
        assert_eq!(line(None, None, None), "not available here");
        assert_eq!(line(Some("balanced"), None, None), "balanced");
        assert_eq!(
            line(Some("performance"), Some("performance"), Some("balanced")),
            "performance    (will return to balanced)"
        );
        // the value already fitted, so nothing will change afterwards
        assert_eq!(line(Some("cache"), Some("cache"), Some("cache")), "cache");
        assert_eq!(
            line(Some("power-saver"), Some("performance"), Some("balanced")),
            "power-saver    (GameCore set performance; something else changed it since)"
        );
    }

    #[test]
    fn a_missing_setting_says_why_it_is_missing() {
        let old_kernel = fixture("7950x3d-no-driver");
        assert_eq!(
            describe_setting(
                "x",
                &setting(None, None, None),
                old_kernel.settings.get(knobs::X3D_MODE)
            ),
            "not available: kernel 6.12.10 is older than 6.13, which brought the driver amd_x3d_vcache; use kernel 6.13 or newer"
        );
        assert_eq!(
            describe_setting(
                "x",
                &setting(None, None, None),
                fixture("plain").settings.get(knobs::X3D_MODE)
            ),
            "not available: this is not an AMD X3D processor"
        );
    }

    #[test]
    fn a_setting_without_effect_keeps_its_value_and_gets_a_note() {
        let ryzen = fixture("9950x3d");
        let split = ryzen.settings.get(knobs::SPLIT_LOCK);
        let now = setting(Some("0"), Some("0"), Some("1"));
        assert_eq!(
            describe_setting("x", &now, split),
            "0              (will return to 1)"
        );
        assert_eq!(
            effect_note(&now, split).as_deref(),
            Some("no effect on this machine: this processor reports bus-lock detection only, for which the kernel warns but never slows a program down")
        );
        // a setting that works gets no note
        assert_eq!(
            effect_note(
                &setting(Some("cache"), None, None),
                ryzen.settings.get(knobs::X3D_MODE)
            ),
            None
        );
    }

    #[test]
    fn the_status_names_the_reason_below_the_settings() {
        let mut status = Status::default();
        status
            .settings
            .insert("x3d_mode".to_string(), setting(None, None, None));
        status.settings.insert(
            "split_lock_mitigate".to_string(),
            setting(Some("0"), Some("0"), Some("1")),
        );
        let report = status_report(&status, 0, &fixture("plain"));
        let expected = "Games:
  (none)

Settings:
  split_lock_mitigate    0              (will return to 1)
                         no effect on this machine: this processor reports no split-lock detection, so the kernel never slows a program down for it
  x3d_mode               not available: this is not an AMD X3D processor
";
        assert_eq!(report, expected);
    }

    #[test]
    fn the_status_names_a_sched_ext_wish_that_waits_below_the_setting() {
        let mut status = Status::default();
        let mut sched = setting(
            Some("scx_lavd/gaming"),
            Some("scx_lavd/gaming"),
            Some("none"),
        );
        sched.waiting = vec![daemon::Waiting {
            key: "b.exe".to_string(),
            name: "Game B (b.exe)".to_string(),
            value: "scx_bpfland/auto".to_string(),
        }];
        status.settings.insert("sched_ext".to_string(), sched);
        let report = status_report(&status, 0, &fixture("plain"));
        let expected = "Games:
  (none)

Settings:
  sched_ext              scx_lavd/gaming (will return to none)
                         waiting: Game B (b.exe) wants scx_bpfland/auto, set once the game that started first ends
";
        assert_eq!(report, expected);
    }

    #[test]
    fn the_status_says_which_settings_are_forced() {
        let mut status = Status {
            forced: ["disable_split_lock", "x3d_mode"]
                .map(str::to_string)
                .into_iter()
                .collect(),
            ..Status::default()
        };
        status
            .settings
            .insert("x3d_mode".to_string(), setting(None, None, None));
        status.settings.insert(
            "split_lock_mitigate".to_string(),
            setting(Some("0"), Some("0"), Some("1")),
        );
        // `gamecore status` on a plain CPU whose daemon forces both
        let hardware = status_hardware(&status, fixture("plain"));
        let expected = "Games:
  (none)

Settings:
  split_lock_mitigate    0              (will return to 1)
                         no effect on this machine, but written anyway (force_settings): this processor reports no split-lock detection, so the kernel never slows a program down for it
  x3d_mode               not available and cannot be forced (force_settings): this is not an AMD X3D processor
";
        assert_eq!(status_report(&status, 0, &hardware), expected);

        let value: serde_json::Value =
            serde_json::from_str(&status_json(&status, &hardware, 0)).unwrap();
        assert_eq!(
            value["forced"],
            serde_json::json!(["disable_split_lock", "x3d_mode"])
        );
        let split = &value["settings"]["split_lock_mitigate"]["support"];
        assert_eq!(
            (&split["state"], &split["forced"]),
            (&"no_effect".into(), &true.into())
        );
        assert_eq!(value["settings"]["x3d_mode"]["support"]["forced"], true);

        // nothing forced: nothing said about it
        let quiet = Status::default();
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&quiet, &fixture("plain"), 0)).unwrap();
        assert!(value.get("forced").is_none(), "{value}");
    }

    #[test]
    fn status_as_json_always_names_the_current_value() {
        let mut status = Status::default();
        status
            .settings
            .insert("x3d_mode".to_string(), setting(None, None, None));
        status.settings.insert(
            "power_profile".to_string(),
            setting(Some("performance"), Some("performance"), Some("balanced")),
        );
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&status, &fixture("plain"), 0)).unwrap();
        assert!(value["settings"]["x3d_mode"]["current"].is_null());
        assert!(value["settings"]["x3d_mode"]
            .as_object()
            .unwrap()
            .contains_key("current"));
        assert_eq!(value["settings"]["power_profile"]["current"], "performance");
        assert_eq!(value["settings"]["power_profile"]["restore"], "balanced");
        // why a setting is missing is part of the answer
        let support = &value["settings"]["x3d_mode"]["support"];
        assert_eq!(support["state"], "not_applicable");
        assert_eq!(support["reason"], "this is not an AMD X3D processor");
        assert_eq!(
            value["settings"]["power_profile"]["support"]["state"],
            "applicable"
        );
    }

    const CONFIG: &str = r#"
        [default]
        performance = false

        [[regex]]
        name = "launchers"
        pattern = '^battle\.net\.exe$'
        priority = 10
        ignore = true

        [[regex]]
        name = "wine"
        pattern = '\.exe$'
        x3d_mode = "frequency"

        [games."wow.exe"]
        name = "World of Warcraft"
        x3d_mode = "cache"

        [games.431960]
        ignore = true
    "#;

    fn proc(pid: u32, parts: &[&str]) -> scanner::Proc {
        scanner::Proc {
            pid,
            uid: 1000,
            argv: parts.iter().map(|part| part.to_string()).collect(),
        }
    }

    #[test]
    fn status_refuses_a_socket_and_names_the_command_that_takes_one() {
        let error = status(&["--socket".to_string(), "/tmp/x/sock".to_string()]).unwrap_err();
        assert!(
            error.ends_with("gamecore call --socket /tmp/x/sock status"),
            "{error}"
        );
    }

    #[test]
    fn measure_is_a_command_only_with_the_feature_measure() {
        assert_eq!(
            USAGE.contains("gamecore measure"),
            cfg!(feature = "measure")
        );
        assert_eq!(USAGE.contains("'measure'"), cfg!(feature = "measure"));
    }

    #[test]
    fn the_help_names_every_kind_of_setting() {
        let head: String = USAGE.lines().take(2).collect::<Vec<_>>().join(" ");
        for kind in [
            "X3D",
            "split-lock",
            "power profile",
            "sched_ext",
            "sysfs",
            "sysctl",
            "priorities",
            "core pinning",
            "units",
        ] {
            assert!(head.contains(kind), "{kind}: {head}");
        }
        assert!(USAGE.lines().all(|line| line.chars().count() <= 100));
    }

    #[test]
    fn seen_says_what_was_started_and_what_has_no_profile_yet() {
        let answer = serde_json::json!({"limit": 500, "games": [
            {"key": "3493540", "kind": "steam", "name": "Transport Fever 3", "by": "steam",
             "regex": null, "first_seen": 1000, "last_seen": 7200, "starts": 4, "uid": 1000,
             "user": "alice", "has_profile": false, "running": true},
            {"key": "wow.exe", "kind": "program", "name": "wow.exe", "by": "regex",
             "regex": "wine-games", "first_seen": 10, "last_seen": 10, "starts": 1, "uid": 1000,
             "user": "alice", "has_profile": true, "running": false},
        ]});
        assert_eq!(
            seen_report(&answer, 7200 + 3 * 86_400),
            "Games seen starting, last started first (2 of at most 500; 1 without a profile):\n\
             \x20 Transport Fever 3 (3493540)\n\
             \x20     4 starts, last 3 days ago, by Steam, alice, running; no profile: [games.3493540]\n\
             \x20 wow.exe\n\
             \x20     1 start, last 3 days ago, by regex \"wine-games\", alice; has a profile\n"
        );
        assert!(
            seen_report(&serde_json::json!({"limit": 500, "games": []}), 0)
                .starts_with("No game seen starting yet.")
        );
        // an ignored game says so, and the head counts it
        let mut ignored = answer.clone();
        ignored["games"][1]["ignored"] = serde_json::json!(true);
        let report = seen_report(&ignored, 7200 + 3 * 86_400);
        assert!(report.starts_with(
            "Games seen starting, last started first (2 of at most 500; 1 without a profile, \
             1 ignored):\n"
        ));
        assert!(report.ends_with("alice; ignored: its game profile says ignore = true\n"));
        assert_eq!(ago(100, 100), "just now");
        assert_eq!(ago(4000, 100), "1 h ago");
        assert_eq!(ago(100_000, 0), "1 day ago");
    }

    #[test]
    fn verbose_is_an_option_of_its_own() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(!options(&args(&["--dry-run"])).unwrap().verbose);
        assert!(options(&args(&["--verbose"])).unwrap().verbose);
        let both = options(&args(&["-v", "-n", "-c", "x.toml"])).unwrap();
        assert!(both.verbose && both.dry_run);
        assert_eq!(both.config.as_deref(), Some("x.toml"));
    }

    #[test]
    fn the_daemon_counts_game_and_regex_profiles_when_it_starts_or_reloads() {
        assert_eq!(
            profile_counts(&Config::parse(CONFIG).unwrap()),
            "2 game profile(s), 2 regex profile(s)"
        );
        assert_eq!(
            profile_counts(&Config::parse("").unwrap()),
            "0 game profile(s), 0 regex profile(s)"
        );
    }

    #[test]
    fn scan_names_the_rule_behind_every_verdict() {
        let config = Config::parse(CONFIG).unwrap();
        let procs = [
            proc(10, &[r"C:\Battle.net\Battle.net.exe"]),
            proc(11, &[r"C:\WoW\Wow.exe"]),
            proc(12, &[r"C:\Hots\Hots.exe"]),
            proc(
                13,
                &["/steam/reaper", "SteamLaunch", "AppId=431960", "--", "we"],
            ),
            proc(14, &["bash"]),
        ];
        let report = scan_report(&config, &procs, &SteamApps::none());
        let expected = r#"Games running now:
  hots.exe                     pids 12                 x3d_mode=frequency, split-lock mitigation off
                               profile: [default] < regex "wine"
  wow.exe                      pids 11                 x3d_mode=cache, split-lock mitigation off
                               profile: [default] < regex "wine" < game "wow.exe"

Not games, by configuration (ignore = true):
  431960                       pids 13                 game profile "431960"
  battle.net.exe               pids 10                 regex "launchers"

Windows programs running now (a name from here can be a key in [games]):
  battle.net.exe               pids 10                 ignored
  hots.exe                     pids 12                 game
  wow.exe                      pids 11                 game
"#;
        assert_eq!(report, expected);

        let nothing = scan_report(&Config::parse("").unwrap(), &procs[..3], &SteamApps::none());
        assert!(
            nothing.starts_with("Games running now:\n  (none)\n\nWindows"),
            "{nothing}"
        );
        assert!(nothing.contains("  wow.exe                      pids 11                 \n"));
    }

    #[test]
    fn scan_all_lists_every_program_of_regular_users_by_name_only() {
        let procs = [
            proc(10, &[r"C:\Battle.net\Battle.net.exe"]),
            proc(
                11,
                &[
                    "/home/alice/games/Factorio/bin/x64/factorio",
                    "--secret=hunter2",
                ],
            ),
            proc(12, &["/usr/bin/bash"]),
            proc(13, &["bash", "-c", "mysql --password=hunter2"]),
        ];
        let mut procs = procs.to_vec();
        // what a Nix build user compiles, and a title sshd gives its process
        procs.push(scanner::Proc {
            uid: 30010,
            ..proc(
                14,
                &["/nix/store/x-rustc/bin/rustc", "--crate-name", "gamecore"],
            )
        });
        procs.push(proc(15, &["sshd-session: alice@pts/0"]));
        let report = programs_report(1000, &procs, |uid| uid != 30010);
        let expected = "Every program running now (users with uid >= 1000 who can log in; a name from here can be a key in [games]):
  bash                         pids 12,13
  battle.net.exe               pids 10
  factorio                     pids 11
  sshd-session                 pids 15
";
        assert_eq!(report, expected);
        assert!(!report.contains("hunter2"), "never a command line");
        assert!(programs_report(1000, &[], |_| true).ends_with("\n  (none)\n"));
        assert!(options(&["--all".to_string()]).unwrap().all);
    }

    /// What the wine template makes of one process: "game", "ignored by <profile>", "nothing".
    fn verdict(config: &Config, argv: &[&str]) -> String {
        let hit = scanner::classify(
            &proc(1, argv),
            &config.process_names(),
            &config.steam_ids(),
            config,
            &SteamApps::none(),
        );
        match hit {
            None => "nothing".to_string(),
            Some(hit) if hit.ignored => {
                format!("ignored by {}", ignored_by(config, &hit.key, hit.regex))
            }
            Some(hit) => format!("game {}", hit.key),
        }
    }

    #[test]
    fn templates_are_listed_and_printed() {
        let list = template_text(None).unwrap();
        assert!(list.contains("  wine "), "{list}");
        assert_eq!(
            template_text(Some("wine")).unwrap(),
            include_str!("templates/wine.toml")
        );
        let unknown = template_text(Some("proton")).unwrap_err();
        assert_eq!(unknown, "unknown template 'proton'; there is: wine");
        // every template is a valid configuration on its own
        for (name, _, text) in TEMPLATES {
            Config::parse(text).unwrap_or_else(|error| panic!("template {name}: {error}"));
        }
    }

    #[test]
    fn the_wine_template_tells_games_from_launchers_and_wine_itself() {
        let config = Config::parse(template_text(Some("wine")).unwrap().as_str()).unwrap();

        // what runs here beside a Battle.net game; the spellings are those of /proc
        let system = [
            r"C:\windows\system32\explorer.exe",
            r"C:\windows\system32\services.exe",
            r"C:\windows\system32\winedevice.exe",
            r"C:\windows\system32\svchost.exe",
            r"C:\windows\system32\rpcss.exe",
            r"C:\windows\system32\plugplay.exe",
            r"C:\windows\system32\lsass.exe",
            r"C:\windows\system32\conhost.exe",
            r"C:\windows\system32\tabtip.exe",
            "xalia.exe",
            r"C:\Games\Foo\UnityCrashHandler64.exe",
            r"C:\Games\Foo\Engine\CrashReportClient.exe",
            r"C:\Games\Foo\redist\VC_redist.x64.exe",
            r"C:\Games\Foo\unins000.exe",
        ];
        for program in system {
            assert_eq!(
                verdict(&config, &[program, "--some", "argument"]),
                "ignored by regex \"wine-system\"",
                "{program}"
            );
        }
        let launchers = [
            r"C:\Program Files (x86)\Battle.net\Battle.net.exe",
            r"C:\Program Files (x86)\Battle.net\Battle.net.15187\Battle.net Helper.exe",
            "Agent.exe",
            r"C:\windows\system32\steam.exe",
            r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
        ];
        for program in launchers {
            assert_eq!(
                verdict(&config, &[program]),
                "ignored by regex \"wine-launchers\"",
                "{program}"
            );
        }

        assert_eq!(
            verdict(
                &config,
                &[
                    r"C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe",
                    "-launcherlogin"
                ]
            ),
            "game wow.exe"
        );
        assert_eq!(
            verdict(
                &config,
                &[
                    r"C:\Program Files (x86)\Heroes of the Storm\Versions\Base94387\HeroesOfTheStorm_x64.exe"
                ]
            ),
            "game heroesofthestorm_x64.exe"
        );
        // a name that only contains a listed one is a game: the lists are anchored
        assert_eq!(
            verdict(&config, &[r"C:\Games\SteamWorld Dig\SteamWorldDig.exe"]),
            "game steamworlddig.exe"
        );
        assert_eq!(
            verdict(
                &config,
                &[r"C:\Games\Crash Bandicoot\CrashBandicootNSaneTrilogy.exe"]
            ),
            "game crashbandicootnsanetrilogy.exe"
        );
        // programs that are not Windows programs are untouched
        assert_eq!(
            verdict(&config, &["/usr/bin/bash", "-c", "ls Wow.exe"]),
            "nothing"
        );
        assert_eq!(verdict(&config, &["/usr/bin/wineserver"]), "nothing");
    }

    #[test]
    fn the_wine_template_leaves_steam_games_to_steam() {
        let config = Config::parse(template_text(Some("wine")).unwrap().as_str()).unwrap();
        // the Steam game itself is found by its reaper, whose line contains the same path
        let reaper = [
            "/home/u/.local/share/Steam/ubuntu12_32/reaper",
            "SteamLaunch",
            "AppId=1091500",
            "--",
            "/home/u/.local/share/Steam/steamapps/common/Proton/proton",
            "waitforexitandrun",
            "/mnt/games/SteamLibrary/steamapps/common/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe",
        ];
        assert_eq!(verdict(&config, &reaper), "game 1091500");
        // its Windows program must not count a second time
        assert_eq!(
            verdict(
                &config,
                &[
                    r"Z:\mnt\games\SteamLibrary\steamapps\common\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe"
                ]
            ),
            "ignored by regex \"wine-steam\""
        );
        // the same program name outside a Steam library is a game
        assert_eq!(
            verdict(
                &config,
                &[r"C:\GOG Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe"]
            ),
            "game cyberpunk2077.exe"
        );
    }

    /// The process Steam starts a non-Steam shortcut with: Battle.net, installed in a prefix
    /// outside every Steam library and run through Proton.
    const SHORTCUT_REAPER: [&str; 13] = [
        "/home/u/.local/share/Steam/ubuntu12_32/reaper",
        "SteamLaunch",
        "AppId=3053792318",
        "--",
        "/home/u/.local/share/Steam/ubuntu12_32/steam-launch-wrapper",
        "--",
        "/home/u/.local/share/Steam/steamapps/common/SteamLinuxRuntime_sniper/_v2-entry-point",
        "--verb=waitforexitandrun",
        "--",
        "/home/u/.local/share/Steam/steamapps/common/Proton - Experimental/proton",
        "waitforexitandrun",
        "/home/u/Games/battlenet/drive_c/Program Files (x86)/Battle.net/Battle.net Launcher.exe",
        "--exec=launch WoW",
    ];

    #[test]
    fn a_program_steam_starts_from_outside_a_library_counts_twice_until_one_side_is_taken_out() {
        let template = template_text(Some("wine")).unwrap();
        // what runs while World of Warcraft is played through that shortcut
        let procs = [
            proc(4100, &SHORTCUT_REAPER),
            proc(4200, &[r"C:\Program Files (x86)\Battle.net\Battle.net.exe"]),
            proc(4201, &[r"C:\windows\system32\services.exe"]),
            proc(
                4321,
                &[
                    r"C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe",
                    "-launcherlogin",
                ],
            ),
        ];
        let games = |extra: &str| {
            let config = Config::parse(&format!("{template}\n{extra}")).unwrap();
            let found = scanner::detect(
                &procs,
                &config.process_names(),
                &config.steam_ids(),
                &config,
                &SteamApps::none(),
            );
            found.keys().cloned().collect::<Vec<_>>()
        };

        // the template alone: the shortcut and the Windows program are two games
        assert_eq!(games(""), ["3053792318", "wow.exe"]);
        // the way out docs/games.md shows: the Steam side is taken out, the program counts
        assert_eq!(games("[games.3053792318]\nignore = true"), ["wow.exe"]);
        // the other way round: the program is taken out, the Steam side counts
        assert_eq!(games("[games.\"wow.exe\"]\nignore = true"), ["3053792318"]);

        // without that, the shortcut already counts while nothing but the launcher runs
        let config = Config::parse(&template).unwrap();
        let report = scan_report(&config, &procs[..3], &SteamApps::none());
        assert!(
            report.starts_with("Games running now:\n  3053792318 "),
            "{report}"
        );
        // with the Steam side taken out, only the game counts, not the open launcher
        let config =
            Config::parse(&format!("{template}\n[games.3053792318]\nignore = true")).unwrap();
        let report = scan_report(&config, &procs[..3], &SteamApps::none());
        assert!(
            report.starts_with("Games running now:\n  (none)\n"),
            "{report}"
        );
        assert!(
            report.contains("  3053792318                   pids 4100               game profile \"3053792318\"\n"),
            "{report}"
        );
    }

    #[test]
    fn with_the_wine_template_single_programs_are_still_decided_by_game_profiles() {
        let text = format!(
            "{}\n[default]\nx3d_mode = \"cache\"\n[games.\"wow.exe\"]\nx3d_mode = \"frequency\"\n\
             [games.\"agent.exe\"]\n[games.\"hots.exe\"]\nignore = true\n\
             [[regex]]\nname = \"blizzard\"\ntarget = \"cmdline\"\npattern = 'Heroes of the Storm'\n\
             priority = 50\nperformance = false\n",
            template_text(Some("wine")).unwrap()
        );
        let config = Config::parse(&text).unwrap();
        // one game differently
        let wow = config.resolve("wow.exe", config.regex.winner("wow.exe", &[]));
        assert_eq!(wow.profile.x3d_mode, config::X3dMode::Frequency);
        assert_eq!(
            wow.why.describe(),
            "[default] < regex \"wine-games\" < game \"wow.exe\""
        );
        // an ignored program made a game again, a game taken out
        assert_eq!(verdict(&config, &["Agent.exe"]), "game agent.exe");
        assert_eq!(
            verdict(&config, &[r"C:\Hots\Hots.exe"]),
            "ignored by game profile \"hots.exe\""
        );
        // a group of games: a profile of the user's between the catch-all and the exceptions
        let argv = [r"C:\Heroes of the Storm\HeroesOfTheStorm_x64.exe".to_string()];
        let rule = config
            .regex
            .winner("heroesofthestorm_x64.exe", &argv)
            .unwrap();
        assert_eq!(config.regex.get(rule).unwrap().name, "blizzard");
        assert_eq!(
            verdict(&config, &[r"C:\Heroes of the Storm\Battle.net.exe"]),
            "ignored by regex \"wine-launchers\""
        );
    }

    #[test]
    fn a_reload_follows_force_settings_while_a_game_runs() {
        use crate::testutil::{fake_proc, TempDir};
        let dir = TempDir::new("force-reload");
        let proc_root = dir.path().join("proc");
        std::fs::create_dir_all(&proc_root).unwrap();
        let split = dir.path().join("split");
        std::fs::write(&split, "1\n").unwrap();
        let value = || std::fs::read_to_string(&split).unwrap().trim().to_string();
        const GAME: &str = "min_uid = 0\n[games.\"wow.exe\"]\n";
        let forcing = || {
            Config::parse(&format!(
                "force_settings = [\"disable_split_lock\"]\n{GAME}"
            ))
            .unwrap()
        };

        // the start of `gamecore run` on a Ryzen, where the split-lock switch does nothing
        let config = forcing();
        let mut hardware = fixture("9950x3d");
        hardware.force(&config.force_settings);
        let knobs: Vec<(String, Box<dyn knobs::Knob>)> = vec![(
            knobs::SPLIT_LOCK.to_string(),
            Box::new(knobs::FileKnob::file(&split)),
        )];
        let mut tuner = Tuner::new(knobs, None, false);
        tuner.leave_alone(hardware.without_effect());
        tuner.force(&hardware.forced_settings());
        let mut daemon = Daemon::new(config, tuner, proc_root.clone(), None, false);
        fake_proc(&proc_root, 11, &[r"C:\WoW\Wow.exe"]);
        let start = Instant::now();
        let mut seconds = 0;
        let mut reload = |daemon: &mut Daemon, config: Config| {
            daemon.set_config(config);
            look_again(&mut hardware, fixture("9950x3d"), daemon);
            seconds += 3;
            daemon.tick(start + Duration::from_secs(seconds));
        };

        daemon.tick(start);
        assert_eq!(value(), "0", "forced: written although it has no effect");

        // a reload that changes nothing leaves the forced setting as it is
        reload(&mut daemon, forcing());
        assert_eq!(value(), "0");

        // force_settings is taken out while the game runs: the value goes back
        reload(&mut daemon, Config::parse(GAME).unwrap());
        assert_eq!(value(), "1");

        // and it is put in again: the running game gets the setting
        reload(&mut daemon, forcing());
        assert_eq!(value(), "0");

        daemon.shutdown();
        assert_eq!(value(), "1");
    }

    #[test]
    fn the_hardware_command_knows_what_the_configuration_forces() {
        use crate::testutil::TempDir;
        let dir = TempDir::new("hardware-config");
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let forcing = file("force.toml", "force_settings = [\"disable_split_lock\"]\n");
        let broken = file("broken.toml", "force_settings = [\"turbo\"]\n");
        let missing = dir.path().join("missing.toml");
        let ryzen = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hardware/9950x3d");
        let ask = |config: Option<&Path>, system: &Path| {
            let options = Options {
                config: config.map(|path| path.to_string_lossy().into_owned()),
                dry_run: false,
                verbose: false,
                json: false,
                root: Some(ryzen.to_string_lossy().into_owned()),
                no_hardware: false,
                socket: None,
                follow: false,
                all: false,
                positional: Vec::new(),
            };
            hardware_for(&options, system).map(|found| found.settings[knobs::SPLIT_LOCK].forced)
        };

        // a configuration given with --config applies, to a captured tree too
        assert_eq!(ask(Some(&forcing), &missing), Ok(true));
        // a captured tree is another machine: this machine's configuration says nothing about it
        assert_eq!(ask(None, &forcing), Ok(false));
        assert_eq!(ask(None, &missing), Ok(false));
        // a configuration asked for by name has to be readable
        let error = ask(Some(&broken), &missing).unwrap_err();
        assert!(error.contains("turbo"), "{error}");
        assert!(ask(Some(&missing), &missing).is_err());

        // this machine: its own configuration applies; a mistake in it does not hide the hardware
        let here = |system: &Path| {
            let options = Options {
                config: None,
                dry_run: false,
                verbose: false,
                json: false,
                root: None,
                no_hardware: false,
                socket: None,
                follow: false,
                all: false,
                positional: Vec::new(),
            };
            hardware_for(&options, system).map(|found| found.settings[knobs::SPLIT_LOCK].forced)
        };
        assert_eq!(here(&forcing), Ok(true));
        assert_eq!(here(&broken), Ok(false));
        assert_eq!(here(&missing), Ok(false));
    }

    #[test]
    fn the_force_settings_examples_in_the_documentation_are_valid() {
        let (Some(hardware), Some(example)) = (
            documentation("docs/hardware.md"),
            documentation("config.example.toml"),
        ) else {
            eprintln!("documentation not found, examples not checked");
            return;
        };
        // docs/hardware.md shows the key on a line of its own
        let line = hardware
            .lines()
            .find(|line| line.starts_with("force_settings = "))
            .expect("docs/hardware.md shows force_settings");
        let config = Config::parse(line).unwrap();
        assert_eq!(
            config.force_settings.iter().collect::<Vec<_>>(),
            ["disable_split_lock"]
        );
        // config.example.toml shows the default: nothing is forced
        assert!(example.contains("\nforce_settings = []\n"), "{example}");
        assert!(Config::parse(&example).unwrap().force_settings.is_empty());
    }

    #[test]
    fn check_lists_the_free_settings_and_notes_what_does_not_fit_this_machine() {
        let config = Config::parse(
            r#"
            [default.sysctl]
            "vm.compaction_proactiveness" = 0
            "vm.missing" = 1
            [games.1.sysfs]
            "/sys/kernel/mm/transparent_hugepage/enabled" = "sometimes"
            "/sys/kernel/mm/escape" = "x"
            [games.2.sysctl]
            "vm.compaction_proactiveness" = "keep"
            "net.core.somaxconn" = 4096
            [games.3]
            ignore = true
            sysctl = { "vm.compaction_proactiveness" = 9 }
            "#,
        )
        .unwrap();
        let report = check_report("c.toml", &config);
        assert!(
            report.contains(
                "free settings, by the profiles that set them (others can only choose among these values):\n\
                 \x20 sysfs  /sys/kernel/mm/escape = \"x\": game \"1\"\n\
                 \x20 sysfs  /sys/kernel/mm/transparent_hugepage/enabled = \"sometimes\": game \"1\"\n\
                 \x20 sysctl net.core.somaxconn = \"4096\": game \"2\"\n\
                 \x20 sysctl vm.compaction_proactiveness = \"0\": [default]\n\
                 \x20 sysctl vm.missing = \"1\": [default]\n"
            ),
            "{report}"
        );

        let dir = crate::testutil::TempDir::new("check-free");
        let roots = hardware::Roots::under(dir.path());
        let mm = roots.sys.join("kernel/mm");
        std::fs::create_dir_all(mm.join("transparent_hugepage")).unwrap();
        std::fs::create_dir_all(roots.proc.join("sys/vm")).unwrap();
        std::fs::write(
            mm.join("transparent_hugepage/enabled"),
            "always [madvise] never",
        )
        .unwrap();
        std::fs::write(roots.proc.join("sys/vm/compaction_proactiveness"), "20").unwrap();
        std::fs::write(dir.path().join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), mm.join("escape")).unwrap();
        let mut notes = free_notes(&config, &roots);
        if !free::as_root() {
            // what fits is said once to be checked for root
            assert_eq!(
                notes.pop().unwrap(),
                "note: checked without root: root can write vm.compaction_proactiveness here; \
                 whether the sandbox of the service lets it shows when the service sets it"
            );
        }
        let secret = std::fs::canonicalize(dir.path().join("secret")).unwrap();
        assert_eq!(
            notes,
            [
                format!(
                    "warning: sysfs /sys/kernel/mm/escape is skipped on this machine: refused: it \
                     leads outside /sys (to {})",
                    secret.display()
                ),
                "note: sysfs /sys/kernel/mm/transparent_hugepage/enabled = \"sometimes\" (set by \
                 game \"1\") is skipped on this machine: the file offers only always, madvise, never"
                    .to_string(),
                "note: sysctl net.core.somaxconn is skipped by the service as it is packaged: it \
                 runs with PrivateNetwork=, in a namespace of its own, where this sysctl does not \
                 reach the system"
                    .to_string(),
                "note: sysctl vm.missing is skipped on this machine: there is no such file here"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn check_and_hardware_name_a_sysctl_whose_capability_the_service_lacks() {
        let config = Config::parse(
            r#"
            [default.sysctl]
            "kernel.numa_balancing" = 0
            "vm.compaction_proactiveness" = 0
            "vm.missing" = 1
            "net.core.somaxconn" = 1024
            "#,
        )
        .unwrap();
        let dir = crate::testutil::TempDir::new("check-free-capability");
        let roots = hardware::Roots::under(dir.path());
        for (file, value) in [
            ("kernel/numa_balancing", "1"),
            ("vm/compaction_proactiveness", "20"),
            ("net/core/somaxconn", "4096"),
        ] {
            let path = roots.proc.join("sys").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, value).unwrap();
        }
        let needs = "not available here: needs CAP_SYS_ADMIN, which the service does not have";
        let notes = free_notes(&config, &roots);
        assert!(
            notes.contains(&format!(
                "note: sysctl kernel.numa_balancing is skipped by the service as it is \
                 packaged: {needs}"
            )),
            "{notes:?}"
        );
        assert_eq!(
            free_unavailable(&config, &roots),
            BTreeMap::from([
                ("kernel.numa_balancing".to_string(), needs.to_string()),
                (
                    "net.core.somaxconn".to_string(),
                    "not available here: the service runs with PrivateNetwork=, in a namespace \
                     of its own, where this sysctl does not reach the system"
                        .to_string()
                ),
                (
                    "vm.missing".to_string(),
                    "there is no such file here".to_string()
                ),
            ])
        );
        let mut found = hardware::detect_tree(&roots);
        found.free = free_unavailable(&config, &roots);
        let text = found.describe();
        assert!(
            text.contains(&format!(
                "\nFree settings of the configuration that are not used here:\n  \
                 kernel.numa_balancing\n    {needs}\n"
            )),
            "{text}"
        );
    }

    #[test]
    fn check_refuses_a_profile_that_names_one_file_twice_on_this_machine() {
        let dir = crate::testutil::TempDir::new("check-same-file");
        let sys = dir.path().join("sys");
        let queue = sys.join("devices/pci0/block/sda/queue");
        std::fs::create_dir_all(&queue).unwrap();
        std::fs::write(queue.join("scheduler"), "[mq-deadline] kyber none\n").unwrap();
        std::fs::create_dir_all(sys.join("block")).unwrap();
        std::os::unix::fs::symlink("../devices/pci0/block/sda", sys.join("block/sda")).unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            "[default.sysfs]\n\"/sys/block/sda/queue/scheduler\" = \"none\"\n\
             \"/sys/devices/pci0/block/sda/queue/scheduler\" = \"kyber\"\n",
        )
        .unwrap();
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let (config, root) = (config.to_str().unwrap(), dir.path().to_str().unwrap());
        let error = check(&args(&[config, "--root", root])).unwrap_err();
        assert_eq!(
            error,
            format!(
                "{config}: default: sysfs \"/sys/block/sda/queue/scheduler\" and \
                 \"/sys/devices/pci0/block/sda/queue/scheduler\" lead to the same file here \
                 (/sys/devices/pci0/block/sda/queue/scheduler); a profile names a file once"
            )
        );
        // without looking at the machine there is nothing to tell
        assert!(check(&args(&[config, "--no-hardware"])).is_ok());

        // in two profiles they are one setting, which a note says
        let apart = Config::parse(
            "[default.sysfs]\n\"/sys/block/sda/queue/scheduler\" = \"none\"\n\
             [games.1.sysfs]\n\"/sys/devices/pci0/block/sda/queue/scheduler\" = \"kyber\"\n",
        )
        .unwrap();
        let notes = free_notes(&apart, &hardware::Roots::under(dir.path()));
        assert!(
            notes.contains(
                &"note: /sys/block/sda/queue/scheduler and \
                  /sys/devices/pci0/block/sda/queue/scheduler lead to the same file here \
                  (/sys/devices/pci0/block/sda/queue/scheduler): one setting, the game that \
                  started first keeps it"
                    .to_string()
            ),
            "{notes:?}"
        );
    }

    #[test]
    fn check_by_a_user_names_a_wrong_value_and_what_root_could_not_write() {
        use std::os::unix::fs::PermissionsExt;
        let config = Config::parse(
            r#"
            [default.sysfs]
            "/sys/block/nvme0n1/queue/scheduler" = "bfq-turbo"
            "/sys/kernel/mm/transparent_hugepage/enabled" = "never"
            [default.sysctl]
            "vm.compaction_proactiveness" = 0
            "#,
        )
        .unwrap();
        let dir = crate::testutil::TempDir::new("check-free-user");
        let roots = hardware::Roots::under(dir.path());
        let queue = roots.sys.join("block/nvme0n1/queue");
        let thp = roots.sys.join("kernel/mm/transparent_hugepage");
        for dir in [&queue, &thp, &roots.proc.join("sys/vm")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        // as sysfs and procfs show them to a user: readable, written by root alone
        std::fs::write(queue.join("scheduler"), "[none] mq-deadline kyber\n").unwrap();
        mode(&queue.join("scheduler"), 0o464);
        std::fs::write(roots.proc.join("sys/vm/compaction_proactiveness"), "20").unwrap();
        mode(&roots.proc.join("sys/vm/compaction_proactiveness"), 0o464);
        // a file not even root may write
        std::fs::write(thp.join("enabled"), "always [madvise] never").unwrap();
        mode(&thp.join("enabled"), 0o444);
        let mut notes = free_notes(&config, &roots);
        if free::as_root() {
            return;
        }
        assert_eq!(
            notes.pop().unwrap(),
            "note: checked without root: root can write vm.compaction_proactiveness here; \
             whether the sandbox of the service lets it shows when the service sets it"
        );
        assert_eq!(
            notes,
            [
                "note: sysfs /sys/block/nvme0n1/queue/scheduler = \"bfq-turbo\" (set by \
                 [default]) is skipped on this machine: the file offers only none, \
                 mq-deadline, kyber",
                "note: sysfs /sys/kernel/mm/transparent_hugepage/enabled is skipped on this \
                 machine: not available here: the file cannot be written at all",
            ]
        );
    }

    #[test]
    fn the_settings_line_says_missing_as_the_games_line_does() {
        let line = settings_line([
            ("x3d_mode".to_string(), None),
            ("split_lock_mitigate".to_string(), Some("1".to_string())),
        ]);
        assert_eq!(line, "x3d_mode: not available here, split_lock_mitigate=1");
    }

    #[test]
    fn check_lists_the_forced_settings() {
        let config =
            Config::parse("force_settings = [\"x3d_mode\", \"disable_split_lock\"]").unwrap();
        assert_eq!(
            check_report("c.toml", &config),
            "c.toml: ok (format version 1), 0 game profile(s), 0 regex profile(s); default: \
             x3d_mode=cache, split-lock mitigation off, performance profile\n\
             forced, written even where the detection sees no effect: disable_split_lock, x3d_mode\n"
        );
    }

    #[test]
    fn check_lists_the_regex_profiles_in_the_order_they_are_tried() {
        let config = Config::parse(CONFIG).unwrap();
        assert_eq!(
            check_report("c.toml", &config),
            r#"c.toml: ok (format version 1), 2 game profile(s), 2 regex profile(s); default: x3d_mode=cache, split-lock mitigation off
regex profiles, the first that matches applies:
  priority 10    launchers          name     ignore: ^battle\.net\.exe$
  priority 0     wine               name     \.exe$
"#
        );
        assert_eq!(
            check_report("c.toml", &Config::parse("").unwrap()),
            "c.toml: ok (format version 1), 0 game profile(s), 0 regex profile(s); default: \
             x3d_mode=cache, split-lock mitigation off, performance profile\n"
        );
        // a long pattern written over several lines stays on one line
        let long = format!(
            "[[regex]]\nname = \"long\"\npattern = \'\'\'(?x) ^(\n  {}\n)$\'\'\'",
            "wow | hots |\n  ".repeat(30)
        );
        let report = check_report("l.toml", &Config::parse(&long).unwrap());
        assert_eq!(report.lines().count(), 3, "{report}");
        assert!(report.ends_with("| wow | hots | …\n"), "{report}");
        let longest = report
            .lines()
            .skip(1)
            .map(|line| line.chars().count())
            .max();
        assert!(longest < Some(120), "{report}");
    }

    /// The ```toml blocks of a Markdown text, also those in a quote (a box of steps).
    fn toml_blocks(markdown: &str) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut current: Option<String> = None;
        for line in markdown.lines() {
            let line = line.trim_start().strip_prefix('>').unwrap_or(line);
            match (&mut current, line.trim()) {
                (None, "```toml") => current = Some(String::new()),
                (Some(_), "```") => blocks.extend(current.take()),
                (Some(block), _) => {
                    block.push_str(line);
                    block.push('\n');
                }
                (None, _) => {}
            }
        }
        blocks
    }

    /// README.md, docs/ and config.example.toml are not part of the packaged source; where
    /// they are missing there is nothing to check.
    fn documentation(file: &str) -> Option<String> {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).ok()
    }

    /// The ```toml blocks of README.md and of every page in docs/ (docs/design.md is private
    /// and not documentation), by file, in the order of the file names.
    fn documentation_blocks() -> Option<Vec<(String, Vec<String>)>> {
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        let mut files = vec!["README.md".to_string()];
        let mut pages: Vec<String> = std::fs::read_dir(&docs)
            .ok()?
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".md") && name != "design.md")
            .map(|name| format!("docs/{name}"))
            .collect();
        pages.sort();
        files.extend(pages);
        files
            .into_iter()
            .map(|file| documentation(&file).map(|text| (file, toml_blocks(&text))))
            .collect()
    }

    #[test]
    fn the_examples_in_the_documentation_do_what_the_text_says() {
        let (Some(pages), Some(example)) =
            (documentation_blocks(), documentation("config.example.toml"))
        else {
            eprintln!("documentation not found, examples not checked");
            return;
        };

        let example = Config::parse(&example).expect("config.example.toml");
        assert_eq!((example.regex.len(), example.games.len()), (2, 3));
        assert_eq!(
            verdict(&example, &[r"C:\Battle.net\Agent.exe"]),
            "ignored by regex \"launchers\""
        );
        assert_eq!(verdict(&example, &[r"C:\WoW\Wow.exe"]), "game wow.exe");

        let page = |file: &str| -> &[String] {
            &pages
                .iter()
                .find(|(name, _)| name == file)
                .unwrap_or_else(|| panic!("{file} not found"))
                .1
        };
        let counts: Vec<(&str, usize)> = pages
            .iter()
            .filter(|(_, blocks)| !blocks.is_empty())
            .map(|(file, blocks)| (file.as_str(), blocks.len()))
            .collect();
        // every example is checked: a new one has to be counted here, and said what it does below
        assert_eq!(
            counts,
            [
                ("README.md", 1),
                ("docs/configuration.md", 1),
                ("docs/free-settings.md", 2),
                ("docs/games.md", 7),
                ("docs/hardware.md", 1),
                ("docs/measuring.md", 1),
                ("docs/priorities.md", 1),
                ("docs/quiet.md", 2),
                ("docs/sched-ext.md", 1),
            ],
            "{pages:#?}"
        );
        let blocks: Vec<&String> = pages.iter().flat_map(|(_, blocks)| blocks).collect();
        // every block is a valid configuration on its own ...
        for block in &blocks {
            Config::parse(block).unwrap_or_else(|error| panic!("{block}\n{error}"));
        }

        // ... the one in the README gives the two games what its comments say ...
        let config = Config::parse(&page("README.md")[0]).unwrap();
        let wow = config.resolve("wow.exe", None);
        assert_eq!(
            wow.profile.describe(),
            "x3d_mode=cache, split-lock mitigation off, balanced profile"
        );
        let factorio = config.resolve("427520", None);
        assert_eq!(factorio.profile.x3d_mode, config::X3dMode::Frequency);

        // ... the first one of docs/configuration.md is the example the precedence rule is
        // explained with
        let config = Config::parse(&page("docs/configuration.md")[0]).unwrap();
        let wow = config.resolve("wow.exe", config.regex.winner("wow.exe", &[]));
        assert_eq!(
            wow.profile.describe(),
            "x3d_mode=frequency, split-lock mitigation off, balanced profile"
        );
        assert_eq!(
            wow.why.describe(),
            "[default] < regex \"blizzard\" < game \"wow.exe\""
        );
        assert_eq!(
            wow.why.describe_fields(),
            "x3d_mode: regex \"blizzard\", disable_split_lock: [default], power_profile: game \
             \"wow.exe\", scx_scheduler: built-in, scx_mode: built-in, inhibit_idle: built-in, nice: built-in, cpu_weight: built-in, io_priority: built-in, pin_cores: built-in, start: built-in, stop: built-in"
        );

        // ... one shows free settings ...
        let free = blocks
            .iter()
            .find(|block| block.contains(".sysfs]"))
            .map(|block| Config::parse(block).unwrap())
            .expect("the free settings example");
        let thp = "/sys/kernel/mm/transparent_hugepage/enabled";
        let factorio = free.resolve("427520", None).profile;
        assert_eq!(factorio.free.keys().collect::<Vec<_>>(), [thp]);
        let wine = free.resolve("hots.exe", free.regex.winner("hots.exe", &[]));
        assert_eq!(
            wine.profile.free,
            [
                (thp, "madvise"),
                ("vm.compaction_proactiveness", "0"),
                ("vm.max_map_count", "2147483642"),
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .into()
        );
        assert!(!free.free_names().is_empty() && free.state.free_names().is_empty());
        // ... the sched_ext example does what its comments say
        let scx = blocks
            .iter()
            .find(|block| block.contains("scx_scheduler"))
            .map(|block| Config::parse(block).unwrap())
            .expect("the sched_ext example");
        let of = |key: &str| scx.resolve(key, None).profile.scx_wish();
        assert_eq!(of("cyberpunk2077.exe").as_deref(), Some("scx_lavd/gaming"));
        assert_eq!(of("factorio.exe").as_deref(), Some("none"));

        // ... the steps to pause units end in a scrub frozen and a oneshot job stopped ...
        let steps = Config::parse(&page("docs/quiet.md")[0]).unwrap();
        assert_eq!(
            steps.resolve("any.exe", None).profile.free,
            [
                ("btrfs-scrub@-.service", "frozen"),
                ("fstrim.service", "stopped"),
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .into()
        );
        // ... one pauses units: the scrub for every game, the builds for one ...
        let quiet = Config::parse(&page("docs/quiet.md")[1]).unwrap();
        let units = |key: &str| quiet.resolve(key, None).profile.free;
        assert_eq!(
            units("cyberpunk2077.exe"),
            [
                ("btrfs-scrub@-.service", "frozen"),
                ("nix-daemon.service", "frozen"),
                ("nix-gc.service", "stopped"),
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .into()
        );
        assert_eq!(units("other.exe").len(), 2);
        // ... the priorities example pins one game and sets the others' priorities ...
        let threads = blocks
            .iter()
            .find(|block| block.contains("pin_cores"))
            .map(|block| Config::parse(block).unwrap())
            .expect("the priorities example");
        let wishes = |key: &str| threads.resolve(key, None).profile.thread_wishes();
        assert_eq!(wishes("cyberpunk2077.exe")["pin_cores"], "cache");
        assert_eq!(wishes("cyberpunk2077.exe")["nice"], "-5");
        assert_eq!(wishes("other.exe").get("pin_cores"), None);
        assert_eq!(wishes("other.exe")["io_priority"], "best-effort/0");

        // ... one describes a free setting in words of its own ...
        let described = blocks
            .iter()
            .find(|block| block.contains("[descriptions]"))
            .map(|block| Config::parse(block).unwrap())
            .expect("the descriptions example");
        assert!(described.descriptions["vm.compaction_proactiveness"].starts_with("Off while"));

        // ... and those of docs/games.md adjust the wine template the way the text around them
        // says
        let adjusted = format!(
            "{}\n{}",
            template_text(Some("wine")).unwrap(),
            page("docs/games.md").concat()
        );
        let config = Config::parse(&adjusted).unwrap();
        // the first makes Wallpaper Engine a game although Steam calls it an application
        let home = testutil::TempDir::new("steam");
        let cache = home.path().join(".local/share/Steam/appcache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("appinfo.vdf"),
            steamapps::fixture::single(41, &[(431960, Some("Application"))]),
        )
        .unwrap();
        let dir = home.path().to_path_buf();
        let steam = SteamApps::with_homes(move |_| Some(dir.clone()));
        let wallpaper = proc(1, &["reaper", "SteamLaunch", "AppId=431960", "--", "x"]);
        let classify = |config: &Config| {
            let hit = scanner::classify(
                &wallpaper,
                &config.process_names(),
                &config.steam_ids(),
                config,
                &steam,
            )
            .unwrap();
            (hit.ignored, hit.steam_type)
        };
        assert_eq!(
            classify(&Config::parse("").unwrap()),
            (true, Some(AppType::Application))
        );
        assert_eq!(classify(&config), (false, None));
        assert_eq!(
            classify(&Config::parse("steam_non_games = false").unwrap()),
            (false, None)
        );
        // the last block takes out the Steam side of a non-Steam shortcut
        assert_eq!(
            verdict(&config, &SHORTCUT_REAPER),
            "ignored by game profile \"3053792318\""
        );
        assert_eq!(
            verdict(&config, &[r"C:\Foo\FooLauncher.exe"]),
            "ignored by game profile \"foolauncher.exe\""
        );
        assert_eq!(
            verdict(&config, &[r"C:\Foo\Foo Crash Reporter.exe"]),
            "ignored by regex \"my-launchers\""
        );
        assert_eq!(verdict(&config, &["Agent.exe"]), "game agent.exe");
        let argv = [
            r"C:\Program Files (x86)\Heroes of the Storm\Versions\Base1\HeroesOfTheStorm_x64.exe"
                .to_string(),
        ];
        let rule = config.regex.winner("heroesofthestorm_x64.exe", &argv);
        let hots = config.resolve("heroesofthestorm_x64.exe", rule);
        assert_eq!(hots.profile.power_profile, profile::PowerProfile::Keep);
        assert_eq!(hots.why.describe(), "[default] < regex \"blizzard\"");
        // the launcher in the same directory tree stays a launcher: 100 beats 50
        assert_eq!(
            verdict(
                &config,
                &[r"C:\Program Files (x86)\Heroes of the Storm\Battle.net.exe"]
            ),
            "ignored by regex \"wine-launchers\""
        );
        let argv = [r"C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe".to_string()];
        let wow = config.resolve("wow.exe", config.regex.winner("wow.exe", &argv));
        assert_eq!(wow.profile.x3d_mode, config::X3dMode::Frequency);
        assert_eq!(
            wow.why.describe(),
            "[default] < regex \"blizzard\" < game \"wow.exe\""
        );
        // ... and the result of a measurement, kept in the game's profile, is what it says
        let config = Config::parse(&page("docs/measuring.md")[0]).unwrap();
        let wow = config.resolve("wow.exe", None);
        assert_eq!(wow.profile.x3d_mode, config::X3dMode::Frequency);
        assert_eq!(
            wow.why.fields.x3d_mode,
            profile::Origin::Game {
                key: "wow.exe".to_string()
            }
        );
    }

    #[test]
    fn status_says_first_that_gamemode_is_in_use_and_what_to_do() {
        let mut status = Status {
            gamemode: Some(daemon::GameModeStatus {
                users: vec!["alice".to_string()],
                pids: vec![900],
                clients: Some(1),
                since: 1000,
                message: daemon::GAMEMODE_MESSAGE.to_string(),
                advice: daemon::GAMEMODE_ADVICE
                    .iter()
                    .map(|step| step.to_string())
                    .collect(),
            }),
            ..Status::default()
        };
        let report = status_report(&status, 1000 + 185, &fixture("plain"));
        let expected = r#"GameMode is in use: 1 game is registered with gamemoded of alice (pid 900), for 3 min
  GameCore changes no setting while a game is registered with GameMode - for no game, also not for
  one started without GameMode. Start and stop commands still run.
  What you can do:
    - To keep using GameMode: nothing to do, it looks after its games. GameCore's own settings (the
      X3D mode, for one) apply again as soon as no game is registered with GameMode.
    - To let GameCore do it instead: start your games without GameMode.
    - Steam: remove 'gamemoderun' from the game's launch options.
    - Lutris: switch off "Enable Feral GameMode" (system options, section CPU); it is on by default
      where GameMode is installed.
    - Heroic: switch off "Use GameMode". Bottles: switch off "Feral GameMode" (settings of the
      bottle, Performance).
    - Your own scripts and shortcuts: remove 'gamemoderun', and libgamemodeauto from LD_PRELOAD.
    - A game with built-in GameMode support asks for GameMode by itself; GameMode's README lists the
      known ones.
    - Where GameCore cannot ask GameMode (the warning says so), a running gamemoded counts as
      GameMode in use. It keeps running after the last game; stop it as the user it runs for:
      systemctl --user stop gamemoded.service

Games:
  (none)

Settings:
"#;
        assert_eq!(report, expected);
        assert!(report.lines().all(|line| line.chars().count() <= 100));

        // as JSON the same statement, for the UI
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&status, &fixture("plain"), 0)).unwrap();
        assert_eq!(value["gamemode"]["users"][0], "alice");
        assert_eq!(value["gamemode"]["advice"].as_array().unwrap().len(), 8);

        assert_eq!(value["gamemode"]["clients"], 1);

        // it could not be asked: said as what it is
        status.gamemode.as_mut().unwrap().clients = None;
        let report = status_report(&status, 1000, &fixture("plain"));
        assert!(
            report.starts_with(
                "GameMode may be in use: gamemoded is running for alice and cannot be asked \
                 whether a game is registered (pid 900), for 0 min\n"
            ),
            "{report}"
        );
        status.gamemode.as_mut().unwrap().clients = Some(3);
        let report = status_report(&status, 1000, &fixture("plain"));
        assert!(
            report.starts_with(
                "GameMode is in use: 3 games are registered with gamemoded of alice (pid 900)"
            ),
            "{report}"
        );

        // not in use: nothing is said about it, and the JSON says null
        status.gamemode = None;
        assert!(status_report(&status, 0, &fixture("plain")).starts_with("Games:\n"));
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&status, &fixture("plain"), 0)).unwrap();
        assert!(value["gamemode"].is_null());
        assert!(value.as_object().unwrap().contains_key("gamemode"));
    }

    #[test]
    fn long_text_is_wrapped_at_word_boundaries() {
        assert_eq!(wrap("one two", "- ", "  "), "- one two\n");
        let long = "word ".repeat(30);
        let wrapped = wrap(&long, "    - ", "      ");
        assert_eq!(wrapped.lines().count(), 2);
        assert!(wrapped.lines().all(|line| line.chars().count() <= 100));
        assert!(wrapped.lines().nth(1).unwrap().starts_with("      word"));
        // a word longer than a line is not cut
        let url = "x".repeat(120);
        assert_eq!(wrap(&url, "  ", "  "), format!("  {url}\n"));
    }

    #[cfg(feature = "measure")]
    #[test]
    fn a_unix_time_is_a_day() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_764_460_800), "2025-11-30");
        assert_eq!(day(1_709_164_800), "2024-02-29");
        assert_eq!(day(1_796_000_000 + 86_399), "2026-12-01");
    }

    #[test]
    fn status_shows_why_a_game_has_its_profile() {
        let config = Config::parse(CONFIG).unwrap();
        let resolved = config.resolve("wow.exe", Some(1));
        let mut status = Status::default();
        status.games.push(GameStatus {
            key: "wow.exe".to_string(),
            name: "World of Warcraft (wow.exe)".to_string(),
            pids: vec![11],
            since: 1000,
            profile: resolved.profile.describe(),
            why: resolved.why,
            temporary: None,
            settings: BTreeMap::new(),
        });
        let report = status_report(&status, 1000 + 125, &fixture("plain"));
        let expected = r#"Games:
  World of Warcraft (wow.exe)  -  running for 2 min, pids 11
      x3d_mode=cache, split-lock mitigation off
      profile: [default] < regex "wine" < game "wow.exe"
      x3d_mode: game "wow.exe", disable_split_lock: built-in, power_profile: [default], scx_scheduler: built-in, scx_mode: built-in, inhibit_idle: built-in, nice: built-in, cpu_weight: built-in, io_priority: built-in, pin_cores: built-in, start: built-in, stop: built-in

Settings:
"#;
        assert_eq!(report, expected);

        // a status file of a daemon from before this field existed still reads
        let old = r#"{"games":[{"key":"1","name":"One","pids":[5],"since":0,"profile":"no changes"}],"settings":{}}"#;
        let status: Status = serde_json::from_str(old).unwrap();
        assert_eq!(
            status_report(&status, 0, &fixture("plain")),
            "Games:\n  One  -  running for 0 min, pids 5\n      no changes\n\nSettings:\n"
        );
    }

    #[test]
    fn status_says_when_a_game_is_overridden_for_a_while() {
        let mut status = Status::default();
        status.games.push(GameStatus {
            key: "wow.exe".to_string(),
            name: "World of Warcraft (wow.exe)".to_string(),
            pids: vec![11],
            since: 1000,
            profile: "x3d_mode=cache".to_string(),
            why: Default::default(),
            settings: BTreeMap::new(),
            temporary: Some(daemon::OverrideStatus {
                settings: serde_json::json!({"x3d_mode": "frequency"}),
                describe: "x3d_mode=frequency".to_string(),
                uid: 1000,
                since: 1100,
                until: 1100 + 100,
            }),
        });
        let report = status_report(&status, 1125, &fixture("plain"));
        assert!(
            report.contains(
                "      for a while (uid 1000, at most 2 more min): x3d_mode=frequency - its \
                 profile applies again when that ends\n"
            ),
            "{report}"
        );
        // and it comes back from the status file as it went in
        let text = serde_json::to_string(&status).unwrap();
        assert!(text.contains("\"override\":{"), "{text}");
        let read: Status = serde_json::from_str(&text).unwrap();
        assert_eq!(read.games, status.games);
    }

    #[test]
    fn status_says_how_many_hints_there_are_and_nothing_more() {
        assert_eq!(advice_line(0), "\nAdvice:  no hints\n");
        assert_eq!(
            advice_line(1),
            "\nAdvice:  1 hint, 'gamecore advice' shows it\n"
        );
        assert_eq!(
            advice_line(3),
            "\nAdvice:  3 hints, 'gamecore advice' shows them\n"
        );
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&Status::default(), &fixture("plain"), 2)).unwrap();
        assert_eq!(value["advice"], serde_json::json!({ "hints": 2 }));
    }

    #[test]
    fn advice_reads_a_tree_and_knows_its_tips() {
        let tree = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/advice/fedora-old-kernel"
        );
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(advice(&args(&["--root", tree, "--json"])).is_ok());
        assert!(advice(&args(&["--root", "/nonexistent"]))
            .unwrap_err()
            .contains("no proc/"));
        assert!(advice_hide("thp", true)
            .unwrap_err()
            .contains("the tips are ntsync, fd-limit"));
        assert!(advice(&args(&["hide"])).unwrap_err().starts_with("usage:"));
    }

    #[test]
    fn check_notes_priorities_without_effect_and_cores_the_machine_lacks() {
        let config = Config::parse(
            "[default]\nio_priority = \"best-effort/0\"\nnice = -5\n\
             [games.\"a.exe\"]\npin_cores = \"cache\"\n[games.\"b.exe\"]\npin_cores = \"0-3\"\n",
        )
        .unwrap();
        let used = settings_used(&config);
        assert_eq!(used[tasks::NICE], ["[default]"]);
        assert_eq!(used[tasks::PIN_CORES], ["game \"a.exe\"", "game \"b.exe\""]);
        let hw = fixture("9950x3d");
        let notes = hw.notes(&used);
        assert!(
            notes.iter().any(|note| note
                .starts_with("note: io_priority (set by [default]) has no effect on this machine")),
            "{notes:?}"
        );
        // nice works here, and the X3D processor has cores with the larger cache
        assert!(!notes.iter().any(|note| note.contains("nice")), "{notes:?}");
        assert!(hw.pin_notes(&pin_used(&config)).is_empty());
        let plain = fixture("plain").pin_notes(&pin_used(&config));
        assert_eq!(plain.len(), 1, "{plain:?}");
        assert!(plain[0].contains("pin_cores = \"cache\" (set by game \"a.exe\")"));
    }

    #[test]
    fn status_names_what_a_game_s_threads_got() {
        let mut status = Status::default();
        let set = |value: &str, restore: &[&str], threads: usize| tasks::GameSetting {
            set: Some(value.to_string()),
            restore: restore.iter().map(|r| r.to_string()).collect(),
            threads,
            skipped: None,
            ..Default::default()
        };
        status.games.push(GameStatus {
            key: "a.exe".to_string(),
            name: "a.exe".to_string(),
            pids: vec![11],
            since: 1000,
            profile: "nice -5, pinned to the cores with the larger L3 cache".to_string(),
            why: Default::default(),
            temporary: None,
            settings: BTreeMap::from([
                (tasks::NICE.to_string(), set("-5", &["0", "2"], 42)),
                (
                    tasks::PIN_CORES.to_string(),
                    set("0-7,16-23", &["0-31"], 42),
                ),
                (
                    tasks::IO_PRIORITY.to_string(),
                    tasks::GameSetting {
                        skipped: Some(knobs::Skipped {
                            value: "realtime/4".to_string(),
                            reason: "why not".to_string(),
                        }),
                        ..Default::default()
                    },
                ),
            ]),
        });
        let report = status_report(&status, 1060, &fixture("9950x3d"));
        assert!(
            report.contains(
                "      io_priority: realtime/4 is not set: why not\n      \
                 nice: -5 for 42 thread(s), will return to 0 / 2\n      \
                 pin_cores: 0-7,16-23 for 42 thread(s), will return to 0-31\n"
            ),
            "{report}"
        );
    }

    #[test]
    fn hardware_and_advice_read_the_captured_5800x3d() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let root = fixtures.join("hardware/5800x3d");
        let options = options(&args(&["--root", root.to_str().unwrap()])).unwrap();
        // a tree is another machine: this machine's configuration does not apply
        let found = hardware_for(&options, Path::new(DEFAULT_CONFIG)).unwrap();
        let text = found.describe();
        assert!(text.contains("AMD Ryzen 7 5800X3D"), "{text}");
        assert!(text.contains("every core"), "{text}");
        assert!(hardware(&args(&["--root", root.to_str().unwrap(), "--json"])).is_ok());
        let tree = fixtures.join("advice/nixos-amd-gpu");
        assert!(advice(&args(&["--root", tree.to_str().unwrap(), "--json"])).is_ok());
    }

    #[test]
    fn hardware_and_check_read_the_captured_intel_laptop() {
        let tree = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/hardware/i5-8350u-laptop"
        );
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(hardware(&args(&["--root", tree, "--json"])).is_ok());
        let options = options(&args(&["--root", tree])).unwrap();
        let found = hardware_for(&options, Path::new("/nonexistent")).unwrap();
        assert_eq!(found.cpu.vendor, "GenuineIntel");
        // the tree cannot say whether power-profiles-daemon or scx_loader run on the laptop,
        // and the services of this machine are not asked: not "is not running"
        let power = &found.settings[knobs::POWER_PROFILE];
        assert_eq!(
            power.reason,
            "power-profiles-daemon is not asked for a captured tree; without it the CPU governor \
             is switched, and that can only do \"performance\""
        );
        assert_eq!(
            found.settings[knobs::SCHED_EXT].reason,
            "scx_loader is not asked for a captured tree"
        );
        // the built-in default asks for the large cache and no split-lock mitigation: on this
        // laptop the one is not there and the other does nothing, and `check` says so once
        let notes = found.notes(&settings_used(&Config::parse("").unwrap()));
        assert_eq!(
            notes,
            [
                "note: the built-in defaults disable_split_lock and x3d_mode do nothing on this \
              machine and are not written here; 'gamecore hardware' says why"
            ]
        );
        // a profile that asks for one of them itself gets the whole note
        let notes = found.notes(&settings_used(
            &Config::parse("[games.1]\nx3d_mode = \"cache\"").unwrap(),
        ));
        assert_eq!(
            notes,
            [
                "note: x3d_mode (set by the built-in default, game \"1\") is not applicable on \
                 this machine and is skipped here: this is not an AMD X3D processor",
                "note: the built-in default disable_split_lock does nothing on this machine and \
                 is not written here; 'gamecore hardware' says why",
            ]
        );
    }

    #[test]
    fn check_notes_the_game_profiles_ananicy_cpp_has_a_rule_for() {
        let tree = crate::testutil::TempDir::new("check-ananicy");
        let write = |path: &str, text: &str| {
            let path = tree.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("proc/812/comm", "ananicy-cpp\n");
        write(
            "etc/ananicy.d/g.rules",
            "{\"name\": \"Wow.exe\", \"type\": \"Game\"}\n",
        );
        write(
            "etc/ananicy.d/t.types",
            "{\"type\": \"Game\", \"nice\": -2, \"ioclass\": \"best-effort\"}\n",
        );
        let config = Config::parse(
            "[games.\"wow.exe\"]\nnice = -5\npin_cores = \"0-3\"\n[games.\"other.exe\"]\nnice = -5\n",
        )
        .unwrap();
        let roots = hardware::Roots::under(tree.path());
        let notes = ananicy_notes(&config, &roots);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with(
                "note: games.wow.exe: ananicy-cpp is running and has a rule for Wow.exe: GameCore \
                 leaves nice of it to ananicy-cpp (ananicy-cpp sets this for Wow.exe (rule in "
            ),
            "{}",
            notes[0]
        );
        // a profile that asks for none of what the rule sets gets no note
        let quiet = Config::parse("[games.\"wow.exe\"]\npin_cores = \"0-3\"\n").unwrap();
        assert!(ananicy_notes(&quiet, &roots).is_empty());
        // a profile with a scheduler its rules get in the way of: noted, with the way out
        let scx =
            Config::parse("[games.\"other.exe\"]\nscx_scheduler = \"scx_bpfland\"\n").unwrap();
        let notes = ananicy_notes(&scx, &roots);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with(
                "note: games.other.exe: scx_bpfland is not started while ananicy-cpp runs: \
                 ananicy-cpp sets nice for Wow.exe (rule in "
            ),
            "{}",
            notes[0]
        );
    }

    #[test]
    fn check_notes_what_a_profile_gets_from_another_that_its_scheduler_decides_itself() {
        let config = Config::parse(
            "[default]\nnice = -2\nx3d_mode = \"keep\"\n\
             [[regex]]\nname = \"wine\"\npattern = 'exe$'\nscx_scheduler = \"scx_lavd\"\n\
             [games.\"a.exe\"]\nscx_scheduler = \"scx_cosmos\"\nio_priority = \"best-effort/0\"\n\
             [games.\"b.exe\"]\nnice = -5\n\
             [games.\"c.exe\"]\nscx_scheduler = \"scx_p2dq\"\n",
        )
        .unwrap();
        let notes = sched_notes(&config);
        assert_eq!(
            notes,
            [
                "note: regex \"wine\": nice is not applied: not with \
                 scx_lavd: it decides this itself (it reads the nice value as a task's weight)",
                "note: games.a.exe: nice is not applied: not with \
                 scx_cosmos: it decides this itself (it reads the nice value as a task's weight)",
                // with the regex profile that matches its name: its scheduler counts
                "note: games.b.exe: nice is not applied: not with \
                 scx_lavd: it decides this itself (it reads the nice value as a task's weight)",
                "note: games.c.exe: nice is not applied: not with \
                 scx_p2dq: it decides this itself (it reads the nice value as a task's weight)",
            ]
        );
        assert!(check_report("x.toml", &config).contains(&notes[1]));
    }
}

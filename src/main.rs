//! GameCore: per-game system tuning. See README.md.

mod advice;
mod api;
mod client;
mod config;
mod daemon;
mod free;
mod hardware;
mod knobs;
mod log;
mod notify;
mod profile;
#[cfg(test)]
mod proptests;
mod scanner;
mod script;
mod socket;
mod store;
#[cfg(test)]
#[path = "templates/tests.rs"]
mod template_tests;
#[cfg(test)]
mod testutil;
mod user;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use config::Config;
use daemon::{Daemon, SettingStatus, Status};
use knobs::Tuner;

use store::{Store, DEFAULT_CONFIG};

const DEFAULT_RUNTIME_DIR: &str = "/run/gamecore";

/// Ready-made configuration parts: name, what it is for, the TOML text.
const TEMPLATES: &[(&str, &str, &str)] = &[(
    "wine",
    "Wine and Proton games that Steam does not start (Battle.net, Lutris, Heroic ...)",
    include_str!("templates/wine.toml"),
)];

const USAGE: &str = "\
GameCore - per-game system tuning (X3D cache mode, split-lock mitigation, power profile)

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
  gamecore advice [--json] [--all] [--root DIR]
                                             what else could be set up for games here
  gamecore advice hide|unhide ID             do not show a tip, or show it again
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
'call' sends one request (PARAMS is a JSON object) and prints the result; docs/protocol.md
lists the methods, e.g. 'gamecore call profiles.list'. '--follow' then prints every event.";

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

fn runtime_dir() -> PathBuf {
    // systemd sets this for RuntimeDirectory=; it may list several, colon-separated
    std::env::var("RUNTIME_DIRECTORY")
        .ok()
        .and_then(|dirs| dirs.split(':').next().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_RUNTIME_DIR))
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
            "configuration: {} and {}, scanning every {:?}, a game counts as ended after {:?}",
            store.config_path(),
            store.state_path().display(),
            config.poll_interval,
            config.grace
        )
    });

    // SAFETY: geteuid has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    if !root && !options.dry_run {
        log::warn("not running as root: games are recognised, but settings cannot be changed (use --dry-run to only watch)");
    }

    let runtime = runtime_dir();
    let writable = !options.dry_run && std::fs::create_dir_all(&runtime).is_ok() && root;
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

    let mut daemon = Daemon::new(
        config,
        tuner,
        PathBuf::from("/proc"),
        writable.then(|| runtime.join("status.json")),
        options.dry_run,
    );
    if writable {
        // games a previous run of the daemon was looking after (restart of the service)
        daemon.resume(runtime.join("games.json"), Instant::now());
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
    let mut started = false;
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
            } else {
                // Before the first scan the bus has not been asked yet and is not asked now
                // (see `ask_the_bus`); the whole look follows that scan. What the new
                // configuration forces applies at once.
                hardware.force(&daemon.config().force_settings);
                daemon.leave_alone(hardware.without_effect());
                daemon.force(&hardware.forced_settings());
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
            // why a setting is missing or does nothing here, once at start
            hardware = ask_the_bus();
            hardware.force(&daemon.config().force_settings);
            log_remarks(hardware.remarks());
            daemon.leave_alone(hardware.without_effect());
            daemon.force(&hardware.forced_settings());
            log::info(format!("settings now: {}", settings_now(&mut daemon)));
        }
        if let Some(server) = &mut server {
            service.after_scan(&mut daemon, server);
        }

        let wake = Instant::now() + daemon.config().poll_interval;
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
            let Some(server) = &mut server else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let mut context = api::Context {
                daemon: &mut daemon,
                store: &mut store,
                hardware: &hardware,
            };
            server.serve(Duration::from_millis(100), &mut |peer, method, params| {
                service.handle(&mut context, peer, method, params)
            });
            // a request changed the profiles: scan now, so the settings follow at once
            if service.take_rescan() {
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
    knobs::read_all(&mut knobs::system_knobs())
        .into_iter()
        .chain(daemon.read_free())
        .map(|(name, value)| match value {
            Some(value) => format!("{name}={value}"),
            None => format!("{name}: not available"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// On reload the hardware is looked at again, not on every scan: a driver may have been loaded
/// since the start, and what a setting can do decides whether the daemon writes it. So does
/// `force_settings` of the configuration the daemon has now, hence after loading that.
fn look_again(known: &mut hardware::Hardware, mut found: hardware::Hardware, daemon: &mut Daemon) {
    found.force(&daemon.config().force_settings);
    for change in found.changes_since(known) {
        log::info(change);
    }
    daemon.leave_alone(found.without_effect());
    daemon.force(&found.forced_settings());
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
    let config = Config::load(path)?;
    print!("{}", check_report(path, &config));
    // A profile that uses a setting this machine cannot apply gets a note, not an error: one
    // configuration is shared between machines, so what does not fit here may be exactly right
    // on the next one.
    if !options.no_hardware {
        let mut found = match &options.root {
            Some(root) => hardware::detect(&hardware::Roots::under(Path::new(root)), None),
            None => hardware::detect_system(),
        };
        found.force(&config.force_settings);
        let power = found.value_notes(knobs::POWER_PROFILE, &power_profiles_used(&config));
        let (schedulers, modes) = scx_used(&config);
        let schedulers = found.value_notes(knobs::SCHED_EXT, &schedulers);
        let roots = match &options.root {
            Some(root) => hardware::Roots::under(Path::new(root)),
            None => hardware::Roots::system(),
        };
        let free = free_notes(&config, &roots);
        for note in found
            .notes(&settings_used(&config))
            .into_iter()
            .chain(power)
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
    for (name, values) in free_used(config) {
        let Some(mut knob) = free::knob_under(&name, roots) else {
            continue;
        };
        let kind = free::Kind::of(&name).map_or("", free::Kind::table);
        // `check` runs outside the service and cannot see its namespaces
        if let Some(option) = free::namespaced(&name) {
            notes.push(format!(
                "note: {kind} {name} is skipped by the service as it is packaged: it runs with \
                 {option}, in a namespace of its own, where this sysctl does not reach the system"
            ));
            continue;
        }
        if let Some(trouble) = knob.trouble() {
            let level = if trouble.starts_with("refused") {
                "warning"
            } else {
                "note"
            };
            notes.push(format!(
                "{level}: {kind} {name} is skipped on this machine: {trouble}"
            ));
            continue;
        }
        for (value, who) in values {
            if let Err(reason) = knobs::Knob::offers(&mut knob, &value) {
                notes.push(format!(
                    "note: {kind} {name} = \"{value}\" (set by {}) is skipped on this machine: {reason}",
                    who.join(", ")
                ));
            }
        }
    }
    notes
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
    add("the built-in default".to_string(), &builtin);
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
            "the built-in default".to_string(),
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
            hardware::detect(&hardware::Roots::under(root), None)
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
    }
    Ok(found)
}

fn scan(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let config = Store::new(options.config.clone(), &store::state_dir()).load()?;
    let procs = scanner::read_procs(Path::new("/proc"), config.min_uid);
    print!("{}", scan_report(&config, &procs));
    if options.all {
        print!("\n{}", programs_report(config.min_uid, &procs));
    }
    Ok(())
}

/// What `gamecore scan --all` adds: every program of a regular user by the name a game profile
/// would use. Only the name: a command line can hold what is nobody's business, a password
/// among it.
fn programs_report(min_uid: u32, procs: &[scanner::Proc]) -> String {
    let mut names: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for proc in procs {
        names
            .entry(scanner::process_name(&proc.argv))
            .or_default()
            .push(proc.pid);
    }
    let mut out = format!(
        "Every program running now (users with uid >= {min_uid}; a name from here can be a key \
         in [games]):\n"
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
fn scan_report(config: &Config, procs: &[scanner::Proc]) -> String {
    let names = config.process_names();
    let steam_ids = config.steam_ids();

    // unlike the daemon, also keep what the configuration says is no game
    let mut games: BTreeMap<String, (Option<usize>, Vec<u32>)> = BTreeMap::new();
    let mut ignored: BTreeMap<String, (Option<usize>, Vec<u32>)> = BTreeMap::new();
    for proc in procs {
        if let Some(hit) = scanner::classify(proc, &names, &steam_ids, config) {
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
    let hints = advice_now(&advice::Roots::system()).hints();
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
fn advice_now(roots: &advice::Roots) -> advice::Advice {
    let hidden = match advice::hidden_path().map(|path| advice::read_hidden(&path)) {
        Some(Ok(hidden)) => hidden,
        Some(Err(error)) => {
            eprintln!("gamecore: {error} (no tip is hidden)");
            Default::default()
        }
        None => Default::default(),
    };
    advice::check(roots, &advice::User::current(), &hidden)
}

/// `gamecore advice [--json] [--all] [--root DIR]`, `gamecore advice hide|unhide ID`.
fn advice(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    match options.positional.as_slice() {
        [] => {}
        [action, id] if action == "hide" || action == "unhide" => {
            return advice_hide(id, action == "hide")
        }
        _ => return Err(
            "usage: gamecore advice [--json] [--all] [--root DIR] | gamecore advice hide|unhide ID"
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
    let found = advice_now(&roots);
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
        // a status file written by an older daemon does not say why
        if !game.why.layers.is_empty() {
            out.push_str(&format!(
                "      profile: {}\n      {}\n",
                game.why.describe(),
                game.why.describe_fields()
            ));
        }
    }
    out.push_str("\nSettings:\n");
    for (name, setting) in &status.settings {
        let support = hardware.settings.get(name);
        out.push_str(&format!(
            "  {name:<22} {}\n",
            describe_setting(setting, support)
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

fn describe_setting(setting: &SettingStatus, support: Option<&hardware::Setting>) -> String {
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
        (Some(current), Some(set), _) if current != set => {
            format!("{current:<14} (GameCore set {set}; something else changed it since)")
        }
        (Some(current), Some(_), Some(restore)) if current != restore => {
            format!("{current:<14} (will return to {restore})")
        }
        (Some(current), ..) => current.clone(),
    }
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
    fn check_notes_a_scheduler_scx_loader_does_not_offer_and_a_mode_without_arguments() {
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
        assert!(notes[1].starts_with(
            "note: scx_mode = \"server\" with scx_scheduler = \"scx_lavd\" (set by regex \"wine\") is set"
        ));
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
            describe_setting(&power, None),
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
        let line = |current, set, restore| describe_setting(&setting(current, set, restore), None);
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
                &setting(None, None, None),
                old_kernel.settings.get(knobs::X3D_MODE)
            ),
            "not available: kernel 6.12.10 is older than 6.13, which brought the driver amd_x3d_vcache; use kernel 6.13 or newer"
        );
        assert_eq!(
            describe_setting(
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
            describe_setting(&now, split),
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
        let report = scan_report(&config, &procs);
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

        let nothing = scan_report(&Config::parse("").unwrap(), &procs[..3]);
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
        let report = programs_report(1000, &procs);
        let expected = "Every program running now (users with uid >= 1000; a name from here can be a key in [games]):
  bash                         pids 12,13
  battle.net.exe               pids 10
  factorio                     pids 11
";
        assert_eq!(report, expected);
        assert!(!report.contains("hunter2"), "never a command line");
        assert!(programs_report(1000, &[]).ends_with("\n  (none)\n"));
        assert!(options(&["--all".to_string()]).unwrap().all);
    }

    /// What the wine template makes of one process: "game", "ignored by <profile>", "nothing".
    fn verdict(config: &Config, argv: &[&str]) -> String {
        let hit = scanner::classify(
            &proc(1, argv),
            &config.process_names(),
            &config.steam_ids(),
            config,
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
            );
            found.keys().cloned().collect::<Vec<_>>()
        };

        // the template alone: the shortcut and the Windows program are two games
        assert_eq!(games(""), ["3053792318", "wow.exe"]);
        // the README's way out: the Steam side is taken out, the program counts
        assert_eq!(games("[games.3053792318]\nignore = true"), ["wow.exe"]);
        // the other way round: the program is taken out, the Steam side counts
        assert_eq!(games("[games.\"wow.exe\"]\nignore = true"), ["3053792318"]);

        // without that, the shortcut already counts while nothing but the launcher runs
        let config = Config::parse(&template).unwrap();
        let report = scan_report(&config, &procs[..3]);
        assert!(
            report.starts_with("Games running now:\n  3053792318 "),
            "{report}"
        );
        // with the Steam side taken out, only the game counts, not the open launcher
        let config =
            Config::parse(&format!("{template}\n[games.3053792318]\nignore = true")).unwrap();
        let report = scan_report(&config, &procs[..3]);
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
        let (Some(readme), Some(example)) = (
            documentation("README.md"),
            documentation("config.example.toml"),
        ) else {
            eprintln!("documentation not found, examples not checked");
            return;
        };
        // the README shows the key on a line of its own (not as a toml block: those are the
        // profile examples, which are checked together)
        let line = readme
            .lines()
            .find(|line| line.starts_with("force_settings = "))
            .expect("README.md shows force_settings");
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
        let notes = free_notes(&config, &roots);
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

    /// The ```toml blocks of a Markdown text.
    fn toml_blocks(markdown: &str) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut current: Option<String> = None;
        for line in markdown.lines() {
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

    /// README.md and config.example.toml are not part of the packaged source; where they are
    /// missing there is nothing to check.
    fn documentation(file: &str) -> Option<String> {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).ok()
    }

    #[test]
    fn the_examples_in_the_documentation_do_what_the_text_says() {
        let (Some(readme), Some(example)) = (
            documentation("README.md"),
            documentation("config.example.toml"),
        ) else {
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

        let blocks = toml_blocks(&readme);
        assert_eq!(blocks.len(), 10, "{blocks:#?}");
        // every block is a valid configuration on its own ...
        for block in &blocks {
            Config::parse(block).unwrap_or_else(|error| panic!("{block}\n{error}"));
        }

        // ... the first one is the example the precedence rule is explained with
        let config = Config::parse(&blocks[0]).unwrap();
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
             \"wow.exe\", scx_scheduler: built-in, scx_mode: built-in, start: built-in, stop: built-in"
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

        // ... one describes a free setting in words of its own ...
        let described = blocks
            .iter()
            .find(|block| block.contains("[descriptions]"))
            .map(|block| Config::parse(block).unwrap())
            .expect("the descriptions example");
        assert!(described.descriptions["vm.compaction_proactiveness"].starts_with("Off while"));

        // ... and the others adjust the wine template the way the text around them says
        let adjusted = format!(
            "{}\n{}",
            template_text(Some("wine")).unwrap(),
            blocks[1..]
                .iter()
                .filter(|block| {
                    !["scx_scheduler", ".sysfs]", "[descriptions]"]
                        .iter()
                        .any(|example| block.contains(example))
                })
                .cloned()
                .collect::<String>()
        );
        let config = Config::parse(&adjusted).unwrap();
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
        });
        let report = status_report(&status, 1000 + 125, &fixture("plain"));
        let expected = r#"Games:
  World of Warcraft (wow.exe)  -  running for 2 min, pids 11
      x3d_mode=cache, split-lock mitigation off
      profile: [default] < regex "wine" < game "wow.exe"
      x3d_mode: game "wow.exe", disable_split_lock: built-in, power_profile: [default], scx_scheduler: built-in, scx_mode: built-in, start: built-in, stop: built-in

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
}

//! The methods of the socket protocol. docs/protocol.md is the specification: what a method
//! takes and returns is written there, and this file follows it.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::config::{self, is_appid, Config, Entry, EntryError, GameProfile, ProfileSet, VERSION};
#[cfg(feature = "measure")]
use crate::daemon::OverrideRefused;
use crate::daemon::{Daemon, Event, GameModeStatus, Waiting};
use crate::hardware::{Hardware, ScxFresh};
use crate::knobs::{self, Knob};
use crate::profile::{self, Layer, Origin, Profile, RegexProfile, Source, Target, Why};
use crate::scanner::{self, Proc};
use crate::socket::{ErrorKind, Peer, RpcError, Server};
use crate::store::Store;
use crate::{free, log, user};

/// Version of the protocol, as `hello` reports it.
pub const PROTOCOL: u32 = 2;

/// The settings and the processes are read for requests at most this often.
const FRESH: Duration = Duration::from_secs(1);

/// How old the values of the settings may be in an answer. Reading them starts `systemctl` and
/// `busctl` several times, and a window asks every two seconds; what GameCore itself changes
/// is read again at once ([`Service::after_scan`]).
const VALUES_FRESH: Duration = Duration::from_secs(5);

/// `regex.test`: longest pattern, and how long matching may take.
const MAX_PATTERN: usize = 4096;
const MATCH_TIME: Duration = Duration::from_millis(100);
/// `regex.test`: how much of a command line is looked at.
const MAX_TESTED: usize = 32 * 1024;
/// A command line in an answer is cut after this many characters.
const SHOWN_CMDLINE: usize = 1024;
/// `processes.list` stops adding processes when the answer has about this many bytes.
const MAX_ANSWER: usize = 1024 * 1024;

fn error<T>(kind: ErrorKind, message: impl Into<String>) -> Result<T, RpcError> {
    Err(RpcError::new(kind, message))
}

/// The parameters of a request. Each getter takes its key out; `done` complains about what
/// is left, so a misspelled parameter is an error and not silently ignored.
struct Params(Map<String, Value>);

impl Params {
    fn take(&mut self, key: &str) -> Option<Value> {
        self.0.remove(key).filter(|value| !value.is_null())
    }

    fn string(&mut self, key: &str) -> Result<Option<String>, RpcError> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => error(
                ErrorKind::InvalidParams,
                format!("'{key}' must be a string"),
            ),
        }
    }

    fn bool(&mut self, key: &str) -> Result<bool, RpcError> {
        match self.take(key) {
            None => Ok(false),
            Some(Value::Bool(on)) => Ok(on),
            Some(_) => error(
                ErrorKind::InvalidParams,
                format!("'{key}' must be true or false"),
            ),
        }
    }

    fn number(&mut self, key: &str, min: u64, max: u64) -> Result<Option<u64>, RpcError> {
        match self.take(key) {
            None => Ok(None),
            Some(value) => match value.as_u64() {
                Some(number) if (min..=max).contains(&number) => Ok(Some(number)),
                _ => error(
                    ErrorKind::InvalidParams,
                    format!("'{key}' must be a whole number from {min} to {max}"),
                ),
            },
        }
    }

    fn object(&mut self, key: &str) -> Result<Option<Map<String, Value>>, RpcError> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Object(object)) => Ok(Some(object)),
            Some(_) => error(
                ErrorKind::InvalidParams,
                format!("'{key}' must be an object"),
            ),
        }
    }

    fn done(self) -> Result<(), RpcError> {
        match self.0.keys().next() {
            Some(key) => error(
                ErrorKind::InvalidParams,
                format!("unknown parameter '{key}'"),
            ),
            None => Ok(()),
        }
    }
}

#[cfg(feature = "measure")]
/// How long an override holds when the request does not say, and at most.
const DEFAULT_OVERRIDE: Duration = Duration::from_secs(300);
#[cfg(feature = "measure")]
const MAX_OVERRIDE: Duration = Duration::from_secs(3600);

#[cfg(feature = "measure")]
/// The settings of an override: the keys of a profile that are settings, checked as a
/// general profile is. Commands, a name and `ignore` have no place in it, and it must set
/// something.
fn override_layer(mut settings: Map<String, Value>, game: &str) -> Result<Layer, RpcError> {
    if settings.contains_key("inhibit_idle") {
        return error(
            ErrorKind::InvalidProfile,
            crate::measure::run::NOT_MEASURED_IDLE,
        );
    }
    for key in ["start", "stop", "name", "ignore", "kind", "key", "pattern"] {
        if settings.contains_key(key) {
            return error(
                ErrorKind::InvalidProfile,
                format!("an override sets settings only, not '{key}'"),
            );
        }
    }
    // read as the game's own profile: an override is for one game, so it may pin it to cores
    settings.insert("kind".to_string(), json!("game"));
    settings.insert("key".to_string(), json!(game));
    let layer = match Entry::from_json(settings) {
        Ok(Entry::Game(_, profile)) => profile.layer,
        Ok(_) => return error(ErrorKind::InternalError, "an override is read as a layer"),
        Err(EntryError::Profile(why) | EntryError::Pattern(why)) => {
            let prefix = format!("game profile \"{game}\": ");
            let why = why.strip_prefix(&prefix).unwrap_or(&why);
            return error(ErrorKind::InvalidProfile, format!("override: {why}"));
        }
    };
    if layer.settings().is_empty() {
        return error(ErrorKind::InvalidProfile, "an override must set a setting");
    }
    Ok(layer)
}

/// Names one profile: the form `why.layers` uses for it.
#[derive(Debug, Clone, PartialEq)]
enum Reference {
    General,
    Regex(String),
    Game(String),
}

impl Reference {
    /// From `{"kind": …, "name" or "key": …}`; further keys do not matter, so a whole
    /// profile is a reference to itself.
    fn from_json(object: &Map<String, Value>) -> Result<Reference, RpcError> {
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
        };
        match (text("kind"), text("name"), text("key")) {
            (Some("general"), _, _) => Ok(Reference::General),
            (Some("regex"), Some(name), _) => Ok(Reference::Regex(name.to_string())),
            (Some("game"), _, Some(key)) => Ok(Reference::Game(key.to_lowercase())),
            _ => error(
                ErrorKind::InvalidParams,
                "a profile is named by {\"kind\":\"general\"}, {\"kind\":\"regex\",\"name\":…} \
                 or {\"kind\":\"game\",\"key\":…}",
            ),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Reference::General => json!({"kind": "general"}),
            Reference::Regex(name) => json!({"kind": "regex", "name": name}),
            Reference::Game(key) => json!({"kind": "game", "key": key}),
        }
    }

    fn describe(&self) -> String {
        match self {
            Reference::General => "the general profile".to_string(),
            Reference::Regex(name) => format!("regex profile \"{name}\""),
            Reference::Game(key) => format!("game profile \"{key}\""),
        }
    }

    /// Does `set` hold this profile?
    fn is_in(&self, set: &ProfileSet) -> bool {
        match self {
            Reference::General => set.general.is_some(),
            Reference::Regex(name) => set.regex.iter().any(|rule| rule.name == *name),
            Reference::Game(key) => set.games.contains_key(key),
        }
    }
}

fn settings_json(layer: &Layer, object: &mut Map<String, Value>) {
    if let Some(mode) = layer.x3d_mode {
        object.insert("x3d_mode".to_string(), json!(mode));
    }
    if let Some(on) = layer.disable_split_lock {
        object.insert("disable_split_lock".to_string(), json!(on));
    }
    if let Some(profile) = layer.power_profile {
        object.insert("power_profile".to_string(), json!(profile));
    }
    if let Some(scheduler) = &layer.scx_scheduler {
        object.insert("scx_scheduler".to_string(), json!(scheduler));
    }
    if let Some(mode) = layer.scx_mode {
        object.insert("scx_mode".to_string(), json!(mode));
    }
    if let Some(on) = layer.inhibit_idle {
        object.insert("inhibit_idle".to_string(), json!(on));
    }
    if let Some(nice) = layer.nice {
        object.insert("nice".to_string(), json!(nice));
    }
    if let Some(weight) = layer.cpu_weight {
        object.insert("cpu_weight".to_string(), json!(weight));
    }
    if let Some(priority) = layer.io_priority {
        object.insert("io_priority".to_string(), json!(priority));
    }
    if let Some(cores) = &layer.pin_cores {
        object.insert("pin_cores".to_string(), json!(cores));
    }
    if let Some(start) = &layer.start {
        object.insert("start".to_string(), json!(start));
    }
    if let Some(stop) = &layer.stop {
        object.insert("stop".to_string(), json!(stop));
    }
    // outside the declarative file a choice among its values (`config::unchosen`)
    object.extend(free::by_kind(&layer.free, |value| {
        json!(value.as_deref().unwrap_or(free::KEEP))
    }));
}

fn general_json(layer: &Layer, source: Source, shadowed: bool) -> Value {
    let mut object = Map::new();
    object.insert("kind".to_string(), json!("general"));
    object.insert("source".to_string(), json!(source));
    object.insert("shadowed".to_string(), json!(shadowed));
    settings_json(layer, &mut object);
    Value::Object(object)
}

fn regex_json(rule: &RegexProfile, source: Source, shadowed: bool, order: Option<usize>) -> Value {
    let mut object = Map::new();
    object.insert("kind".to_string(), json!("regex"));
    object.insert("name".to_string(), json!(rule.name));
    object.insert("source".to_string(), json!(source));
    object.insert("shadowed".to_string(), json!(shadowed));
    object.insert("order".to_string(), json!(order));
    object.insert("pattern".to_string(), json!(rule.pattern));
    object.insert("target".to_string(), json!(rule.target));
    object.insert("priority".to_string(), json!(rule.priority));
    object.insert("ignore".to_string(), json!(rule.ignore));
    if let Some(template) = template_of(rule) {
        object.insert("template".to_string(), json!(template));
    }
    settings_json(&rule.layer, &mut object);
    Value::Object(object)
}

/// The regex profiles of each built-in template.
fn templates() -> &'static [(&'static str, Vec<RegexProfile>)] {
    static TEMPLATES: OnceLock<Vec<(&'static str, Vec<RegexProfile>)>> = OnceLock::new();
    TEMPLATES.get_or_init(|| {
        crate::TEMPLATES
            .iter()
            .map(|(name, _, text)| {
                let config = Config::parse(text).expect("a built-in template is valid");
                (*name, config.declared.regex)
            })
            .collect()
    })
}

/// The built-in templates by name, each with the names of its regex profiles.
fn templates_json() -> Value {
    templates()
        .iter()
        .map(|(name, rules)| {
            let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
            (name.to_string(), json!(names))
        })
        .collect::<Map<String, Value>>()
        .into()
}

/// The built-in template a regex profile was taken from unchanged: the same name, and it
/// matches the same programs the same way (pattern, target, ignore). Priority and settings may
/// differ - they change what a match gets, not what matches.
fn template_of(rule: &RegexProfile) -> Option<&'static str> {
    templates().iter().find_map(|(name, rules)| {
        rules
            .iter()
            .any(|known| {
                known.name == rule.name
                    && known.pattern == rule.pattern
                    && known.target == rule.target
                    && known.ignore == rule.ignore
            })
            .then_some(*name)
    })
}

fn game_json(key: &str, game: &GameProfile, source: Source, shadowed: bool) -> Value {
    let mut object = Map::new();
    object.insert("kind".to_string(), json!("game"));
    object.insert("key".to_string(), json!(key));
    object.insert("source".to_string(), json!(source));
    object.insert("shadowed".to_string(), json!(shadowed));
    if game.named {
        object.insert("name".to_string(), json!(game.name));
    }
    object.insert("ignore".to_string(), json!(game.ignore));
    settings_json(&game.layer, &mut object);
    Value::Object(object)
}

/// The names of the regex profiles in effect, in the order they are tried.
fn regex_order(config: &Config) -> Vec<&str> {
    config
        .regex
        .in_order()
        .map(|rule| rule.name.as_str())
        .collect()
}

/// The place of a regex profile in that order, counted from 1.
fn place(config: &Config, name: &str) -> Option<usize> {
    regex_order(config)
        .iter()
        .position(|other| *other == name)
        .map(|index| index + 1)
}

/// A profile of the second layer of `config`, as a listing shows it.
fn state_entry_json(config: &Config, reference: &Reference) -> Value {
    match reference {
        Reference::General => config
            .state
            .general
            .as_ref()
            .map(|layer| general_json(layer, Source::State, false)),
        Reference::Regex(name) => config
            .state
            .regex
            .iter()
            .find(|rule| rule.name == *name)
            .map(|rule| regex_json(rule, Source::State, false, place(config, name))),
        Reference::Game(key) => config
            .state
            .games
            .get(key)
            .map(|game| game_json(key, game, Source::State, false)),
    }
    .unwrap_or(Value::Null)
}

fn profile_json(profile: &Profile) -> Value {
    let mut value = json!({
        "x3d_mode": profile.x3d_mode,
        "disable_split_lock": profile.disable_split_lock,
        "power_profile": profile.power_profile,
        "scx_scheduler": profile.scx_scheduler,
        "scx_mode": profile.scx_mode,
        "inhibit_idle": profile.inhibit_idle,
        "nice": profile.nice,
        "cpu_weight": profile.cpu_weight,
        "io_priority": profile.io_priority,
        "pin_cores": profile.pin_cores,
        "start": profile.start,
        "stop": profile.stop,
    });
    if let Some(object) = value.as_object_mut() {
        object.extend(free::by_kind(&profile.free, |value| json!(value)));
    }
    value
}

/// Per free setting of the declarative file: its kind, the values a profile of the second
/// layer may choose besides "keep", what GameCore says about it, the configuration's own
/// description, and why it cannot be used here (`unavailable`, from [`Daemon::free_unavailable`]).
fn free_json(config: &Config, unavailable: &BTreeMap<String, String>) -> Value {
    config
        .declared
        .free_choices()
        .into_iter()
        .map(|(name, values)| {
            let explained = free::explain(&name);
            let kind = free::Kind::of(&name).map_or("", free::Kind::table);
            let entry = json!({
                "kind": kind,
                "values": values,
                "about": explained.about,
                "sources": explained.sources,
                "docs": explained.docs,
                "description": config.descriptions.get(&name),
                "unavailable": unavailable.get(&name),
            });
            (name, entry)
        })
        .collect::<Map<String, Value>>()
        .into()
}

/// The answer of `profiles.effective`.
fn effective_json(profile: &Profile, why: &Why, recognised: bool, running: bool) -> Value {
    let regex = why.layers.iter().find_map(|origin| match origin {
        Origin::Regex { name } => Some(name.as_str()),
        _ => None,
    });
    json!({
        "key": profile.key,
        "name": profile.name,
        "recognised": recognised,
        "ignore": profile.ignore,
        "running": running,
        "regex": regex,
        "profile": profile_json(profile),
        "describe": profile.describe(),
        "why": why,
    })
}

/// The value of every setting, None where the machine lacks it (`knobs::read_all`).
type Values = Vec<(String, Option<String>)>;
/// Per setting what GameCore wrote, what it will restore, and a wanted value it passed over.
type Held = BTreeMap<
    String,
    (
        Option<String>,
        Option<String>,
        Option<knobs::Skipped>,
        Vec<Waiting>,
    ),
>;

/// Why a profile table that names a scheduler and its mode cannot be saved: scx_loader has
/// not that mode for the scheduler here. A table the scheduler is inherited for, and the
/// declarative file, which is shared between machines, are taken as they are: there the
/// daemon runs the scheduler in auto and says so.
fn scx_unfit(layer: &Layer, hardware: &Hardware) -> Option<String> {
    let (Some(profile::ScxScheduler::Named(name)), Some(mode)) =
        (&layer.scx_scheduler, layer.scx_mode)
    else {
        return None;
    };
    hardware.scx_mode_unfit(name, mode)
}

/// What the methods work on: the daemon, its files and the machine as it sees it.
pub struct Context<'a> {
    pub daemon: &'a mut Daemon,
    pub store: &'a mut Store,
    /// The machine as the daemon last looked; the sched_ext offer is read again through
    /// `scx` before it is used (`fresh`).
    pub hardware: &'a mut Hardware,
    pub scx: &'a mut ScxFresh,
}

/// The machine with what scx_loader offers now, read again where the offer at hand is a few
/// seconds old; a change goes to the log.
fn fresh<'h>(scx: &mut ScxFresh, hardware: &'h mut Hardware) -> &'h Hardware {
    for change in scx.refresh(hardware, Instant::now()) {
        log::info(change);
    }
    hardware
}

/// What stays between two requests.
pub struct Service {
    started: u64,
    dry_run: bool,
    /// The user the daemon runs as.
    daemon_uid: u32,
    /// How the id of the group that may write (`write_group` of the configuration) is looked
    /// up; a test says what groups there are.
    group_gid: fn(&str) -> Option<u32>,
    revision: u64,
    knobs: Vec<(String, Box<dyn Knob>)>,
    /// The values of the settings and when they were read.
    current: Option<(Instant, Values)>,
    /// The processes and when they were read.
    procs: Option<(Instant, Vec<Proc>)>,
    /// Events that wait for the next scan to be sent.
    pending: Vec<(&'static str, Value)>,
    /// A request changed the configuration: the daemon is to scan at once.
    rescan: bool,
    /// What the last scan left of each setting (`set`, `restore`), and of GameMode.
    settings: Option<Held>,
    gamemode: Option<GameModeStatus>,
}

impl Service {
    pub fn new(knobs: Vec<(String, Box<dyn Knob>)>, dry_run: bool) -> Service {
        Service {
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            dry_run,
            // SAFETY: geteuid has no preconditions.
            daemon_uid: unsafe { libc::geteuid() },
            group_gid: user::group_gid,
            revision: 1,
            knobs,
            current: None,
            procs: None,
            pending: Vec::new(),
            rescan: false,
            settings: None,
            gamemode: None,
        }
    }

    /// Did a request since the last call change the configuration?
    pub fn take_rescan(&mut self) -> bool {
        std::mem::take(&mut self.rescan)
    }

    /// The daemon adopted a configuration: count it and tell who follows.
    pub fn config_changed(&mut self, cause: &'static str) {
        self.revision += 1;
        let data = json!({"revision": self.revision, "cause": cause});
        self.pending.push(("config_changed", data));
        self.current = None;
    }

    /// Root, the daemon's own user, and members of the group the configuration names. The
    /// group is looked up by name for every request: it may be created, and the
    /// configuration reloaded, while the daemon runs.
    fn may_write(&self, cx: &Context, peer: &Peer) -> bool {
        let gid = (self.group_gid)(&cx.daemon.config().write_group);
        peer.may_write(self.daemon_uid, gid)
    }

    /// Answer one request.
    pub fn handle(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        method: &str,
        params: Map<String, Value>,
    ) -> Result<Value, RpcError> {
        let params = Params(params);
        match method {
            "hello" => {
                params.done()?;
                Ok(self.hello(cx, peer))
            }
            "status" => {
                params.done()?;
                Ok(self.status(cx))
            }
            "hardware" => {
                params.done()?;
                cx.hardware.free = cx.daemon.free_unavailable();
                // whether ananicy-cpp runs now, and which game profiles its rules name, for the
                // profiles of now
                let ananicy = crate::ananicy::find(
                    std::path::Path::new("/proc"),
                    std::path::Path::new("/etc"),
                );
                let keys: Vec<String> = cx.daemon.config().games.keys().cloned().collect();
                cx.hardware.ananicy = ananicy.as_ref().map(crate::hardware::AnanicyInfo::of);
                cx.hardware.ananicy_games(ananicy.as_ref(), &keys);
                Ok(serde_json::to_value(fresh(cx.scx, cx.hardware)).unwrap_or_default())
            }
            "profiles.list" => {
                params.done()?;
                Ok(self.list(cx))
            }
            "profiles.effective" => self.effective(cx, peer, params),
            "profiles.check" => self.set(cx, peer, params, false),
            "profiles.set" => self.set(cx, peer, params, true),
            "profiles.delete" => self.delete(cx, peer, params),
            "profiles.export" => self.export(cx, params),
            "profiles.import" => self.import(cx, peer, params),
            "processes.list" => self.processes(cx, peer, params),
            "games.seen" => {
                params.done()?;
                Ok(self.seen(cx))
            }
            "games.forget" => self.forget(cx, peer, params),
            "regex.test" => self.regex_test(cx, peer, params),
            #[cfg(feature = "measure")]
            "overrides.set" => self.override_set(cx, peer, params),
            #[cfg(feature = "measure")]
            "overrides.clear" => self.override_clear(cx, peer, params),
            other => error(
                ErrorKind::MethodNotFound,
                format!("unknown method '{other}'"),
            ),
        }
    }

    fn hello(&self, cx: &Context, peer: &Peer) -> Value {
        json!({
            "protocol": PROTOCOL,
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "started": self.started,
            "dry_run": self.dry_run,
            "write": self.may_write(cx, peer),
            "write_group": cx.daemon.config().write_group,
            "revision": self.revision,
        })
    }

    /// The same object as `gamecore status --json`, from the daemon itself.
    fn status(&mut self, cx: &mut Context) -> Value {
        let stale = self
            .current
            .as_ref()
            .is_none_or(|(read, _)| read.elapsed() >= VALUES_FRESH);
        if stale {
            let mut values = knobs::read_all(&mut self.knobs);
            // the free settings come and go with the configuration
            values.extend(cx.daemon.read_free());
            self.current = Some((Instant::now(), values));
        }
        let mut status = cx.daemon.status();
        for (name, value) in self.current.iter().flat_map(|(_, values)| values) {
            status.settings.entry(name.clone()).or_default().current = value.clone();
        }
        let mut value = crate::status_value(&status, fresh(cx.scx, cx.hardware));
        if value.get("forced").is_none() {
            value["forced"] = json!([]);
        }
        value
    }

    fn list(&self, cx: &mut Context) -> Value {
        let unavailable = cx.daemon.free_unavailable();
        let config = cx.daemon.config();
        let (declared, state) = (&config.declared, &config.state);
        let mut profiles = Vec::new();
        if let Some(layer) = &declared.general {
            profiles.push(general_json(layer, Source::Config, state.general.is_some()));
        }
        if let Some(layer) = &state.general {
            profiles.push(general_json(layer, Source::State, false));
        }
        for rule in &declared.regex {
            let shadowed = Reference::Regex(rule.name.clone()).is_in(state);
            let order = place(config, &rule.name).filter(|_| !shadowed);
            profiles.push(regex_json(rule, Source::Config, shadowed, order));
        }
        for rule in &state.regex {
            let order = place(config, &rule.name);
            profiles.push(regex_json(rule, Source::State, false, order));
        }
        for (key, game) in &declared.games {
            let shadowed = state.games.contains_key(key);
            profiles.push(game_json(key, game, Source::Config, shadowed));
        }
        for (key, game) in &state.games {
            profiles.push(game_json(key, game, Source::State, false));
        }
        let builtin = profile::resolve("", "", false, &[]).profile;
        json!({
            "revision": self.revision,
            "version": VERSION,
            "sources": {
                "config": {
                    "path": cx.store.config_path(),
                    "present": cx.store.config_present(),
                },
                "state": {
                    "path": cx.store.state_path(),
                    "present": cx.store.state_present(),
                    "error": cx.store.state_error(),
                },
            },
            "builtin": profile_json(&builtin),
            "profiles": profiles,
            "regex_order": regex_order(config),
            "templates": templates_json(),
            "free": free_json(config, &unavailable),
        })
    }

    fn effective(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let key = params.string("key")?;
        let pid = params.number("pid", 1, u64::from(u32::MAX))?;
        let argv = match params.take("argv") {
            None => None,
            Some(value) => match serde_json::from_value::<Vec<String>>(value) {
                Ok(argv) if !argv.is_empty() => Some(argv),
                _ => {
                    return error(
                        ErrorKind::InvalidParams,
                        "'argv' must be an array of strings that is not empty",
                    )
                }
            },
        };
        params.done()?;
        let config = cx.daemon.config();
        match (key, pid) {
            (Some(key), None) if !key.is_empty() => {
                let key = key.to_lowercase();
                if let (None, Some((profile, why))) = (&argv, cx.daemon.active(&key)) {
                    return Ok(effective_json(profile, why, true, true));
                }
                // the process the regex profiles would see for this game
                let (name, argv) = match argv {
                    Some(argv) => (scanner::process_name(&argv), argv),
                    None if is_appid(&key) => {
                        let reaper = ["reaper", "SteamLaunch", &format!("AppId={key}")];
                        ("reaper".to_string(), reaper.map(String::from).to_vec())
                    }
                    None => (key.clone(), vec![key.clone()]),
                };
                let regex = config.regex.winner(&name, &argv);
                let listed = config.games.contains_key(&key);
                let recognised = if is_appid(&key) {
                    config.detect_steam || listed
                } else {
                    regex.is_some() || listed
                };
                let resolved = config.resolve(&key, regex);
                Ok(effective_json(
                    &resolved.profile,
                    &resolved.why,
                    recognised,
                    false,
                ))
            }
            (None, Some(pid)) if argv.is_none() => {
                let all = self.may_write(cx, peer);
                let proc = scanner::read_proc(cx.daemon.proc_root(), pid as u32, config.min_uid)
                    .filter(|proc| all || proc.uid == peer.uid);
                let Some(proc) = proc else {
                    return error(ErrorKind::NotFound, format!("no process {pid}"));
                };
                let (names, steam_ids) = (config.process_names(), config.steam_ids());
                match scanner::classify(&proc, &names, &steam_ids, config, cx.daemon.steam_apps()) {
                    Some(hit) => {
                        let resolved = config.resolve(&hit.key, hit.regex);
                        let running = cx.daemon.active(&hit.key).is_some();
                        Ok(effective_json(
                            &resolved.profile,
                            &resolved.why,
                            true,
                            running,
                        ))
                    }
                    None => {
                        // no game: what it would get under its own name
                        let name = scanner::process_name(&proc.argv);
                        let key = scanner::steam_appid(&proc.argv).unwrap_or(&name);
                        let resolved = config.resolve(key, None);
                        Ok(effective_json(
                            &resolved.profile,
                            &resolved.why,
                            false,
                            false,
                        ))
                    }
                }
            }
            _ => error(
                ErrorKind::InvalidParams,
                "exactly one of 'key' and 'pid' is needed; 'argv' goes with 'key'",
            ),
        }
    }

    /// The processes this peer may see, and how old the list is.
    fn visible_procs(&mut self, cx: &Context, peer: &Peer) -> (Vec<Proc>, u128) {
        let stale = self
            .procs
            .as_ref()
            .is_none_or(|(read, _)| read.elapsed() >= FRESH);
        if stale {
            let min_uid = cx.daemon.config().min_uid;
            let procs = scanner::read_procs(cx.daemon.proc_root(), min_uid);
            self.procs = Some((Instant::now(), procs));
        }
        // Who may not write sees the processes of their own user only. A command line can
        // hold what is nobody else's business, and where /proc is mounted with hidepid the
        // daemon must not undo that.
        let all = self.may_write(cx, peer);
        let Some((read, procs)) = &self.procs else {
            return (Vec::new(), 0);
        };
        let visible = procs
            .iter()
            .filter(|proc| all || proc.uid == peer.uid)
            .cloned()
            .collect();
        (visible, read.elapsed().as_millis())
    }

    /// `games.seen`: the games seen starting, newest first, whether a game profile is in
    /// effect for each, and whether that profile ignores the game.
    fn seen(&self, cx: &Context) -> Value {
        let config = cx.daemon.config();
        let mut users: BTreeMap<u32, String> = BTreeMap::new();
        let games: Vec<Value> = cx
            .daemon
            .seen()
            .iter()
            .map(|game| {
                let user = users
                    .entry(game.uid)
                    .or_insert_with(|| {
                        user::lookup(game.uid)
                            .map_or_else(|| format!("uid {}", game.uid), |user| user.name)
                    })
                    .clone();
                json!({
                    "key": game.key,
                    "kind": game.kind,
                    "name": game.name,
                    "by": game.by,
                    "regex": game.regex,
                    "first_seen": game.first_seen,
                    "last_seen": game.last_seen,
                    "starts": game.starts,
                    "uid": game.uid,
                    "user": user,
                    "has_profile": config.games.contains_key(&game.key),
                    "ignored": config.games.get(&game.key).is_some_and(|profile| profile.ignore),
                    "running": cx.daemon.active(&game.key).is_some(),
                })
            })
            .collect();
        json!({"limit": crate::seen::LIMIT, "games": games})
    }

    /// `games.forget`: drop games from the list of games seen starting.
    fn forget(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let keys = params.take("keys");
        params.done()?;
        if !self.may_write(cx, peer) {
            let group = &cx.daemon.config().write_group;
            return error(
                ErrorKind::PermissionDenied,
                format!("only root and members of the group {group} may forget games"),
            );
        }
        let keys: Vec<String> = match keys {
            Some(Value::Array(keys)) if !keys.is_empty() && keys.len() <= crate::seen::LIMIT => {
                let strings: Option<Vec<String>> = keys
                    .into_iter()
                    .map(|key| match key {
                        Value::String(key) if !key.is_empty() => Some(key.to_lowercase()),
                        _ => None,
                    })
                    .collect();
                match strings {
                    Some(strings) => strings,
                    None => {
                        return error(
                            ErrorKind::InvalidParams,
                            "'keys' must hold game keys, each a non-empty string",
                        )
                    }
                }
            }
            Some(Value::Array(keys)) if !keys.is_empty() => {
                return error(
                    ErrorKind::InvalidParams,
                    format!("'keys' may hold at most {} keys", crate::seen::LIMIT),
                )
            }
            None => return error(ErrorKind::InvalidParams, "'keys' is missing"),
            Some(_) => {
                return error(
                    ErrorKind::InvalidParams,
                    "'keys' must be a non-empty list of game keys",
                )
            }
        };
        let forgotten = cx.daemon.forget_seen(&keys);
        if !forgotten.is_empty() {
            log::info(format!("games seen forgotten: {}", forgotten.join(", ")));
        }
        Ok(json!({"forgotten": forgotten}))
    }

    fn processes(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let games_only = params.bool("games_only")?;
        let limit = params.number("limit", 1, 2000)?.unwrap_or(500) as usize;
        params.done()?;
        let (procs, age) = self.visible_procs(cx, peer);
        let mut describe = Describer::new(cx.daemon);
        let mut found = Vec::new();
        let (mut total, mut size) = (0, 0);
        for proc in &procs {
            let (process, game) = describe.process(proc);
            if games_only && !game {
                continue;
            }
            total += 1;
            if found.len() < limit && size < MAX_ANSWER {
                size += process.to_string().len();
                found.push(process);
            }
        }
        Ok(json!({
            "truncated": found.len() < total,
            "processes": found,
            "total": total,
            "age_ms": age,
        }))
    }

    fn regex_test(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let Some(pattern) = params.string("pattern")? else {
            return error(ErrorKind::InvalidParams, "'pattern' is missing");
        };
        let target = match params.string("target")?.as_deref() {
            None | Some("name") => Target::Name,
            Some("cmdline") => Target::Cmdline,
            Some(_) => {
                return error(
                    ErrorKind::InvalidParams,
                    "'target' must be \"name\" or \"cmdline\"",
                )
            }
        };
        let limit = params.number("limit", 1, 500)?.unwrap_or(50) as usize;
        params.done()?;
        if pattern.len() > MAX_PATTERN {
            return error(
                ErrorKind::InvalidPattern,
                format!("the pattern is longer than {MAX_PATTERN} bytes"),
            );
        }
        // compiled like the pattern of a profile, with the same limits and messages
        let rule = RegexProfile::new(String::new(), pattern, target, 0, false, Layer::default())
            .map_err(|message| {
                let message = message.strip_prefix("regex \"\": ").unwrap_or(&message);
                RpcError::new(ErrorKind::InvalidPattern, message)
            })?;

        let (procs, age) = self.visible_procs(cx, peer);
        let mut describe = Describer::new(cx.daemon);
        let deadline = Instant::now() + MATCH_TIME;
        let mut matches = Vec::new();
        let (mut total, mut scanned, mut stopped) = (0, 0, false);
        for proc in &procs {
            if Instant::now() >= deadline {
                stopped = true;
                break;
            }
            scanned += 1;
            let name = scanner::process_name(&proc.argv);
            let cmdline = match target {
                Target::Name => String::new(),
                Target::Cmdline => start_of(proc.argv.join(" ")),
            };
            if rule.matches(&name, &cmdline) {
                total += 1;
                if matches.len() < limit {
                    matches.push(describe.process(proc).0);
                }
            }
        }
        Ok(json!({
            "truncated": stopped || matches.len() < total,
            "matches": matches,
            "total": total,
            "scanned": scanned,
            "age_ms": age,
        }))
    }
}

/// As much of a command line as `regex.test` looks at: matching one process cannot be
/// interrupted, and a command line may be megabytes long.
fn start_of(mut cmdline: String) -> String {
    let mut end = cmdline.len().min(MAX_TESTED);
    while !cmdline.is_char_boundary(end) {
        end -= 1;
    }
    cmdline.truncate(end);
    cmdline
}

/// Turns processes into their JSON form under the configuration in effect.
struct Describer<'a> {
    daemon: &'a Daemon,
    names: std::collections::BTreeSet<String>,
    steam_ids: std::collections::BTreeSet<String>,
    /// User names by uid; looking one up can mean asking a name service.
    users: BTreeMap<u32, String>,
}

impl<'a> Describer<'a> {
    fn new(daemon: &'a Daemon) -> Describer<'a> {
        Describer {
            daemon,
            names: daemon.config().process_names(),
            steam_ids: daemon.config().steam_ids(),
            users: BTreeMap::new(),
        }
    }

    /// The process as JSON, and whether it is a game candidate.
    fn process(&mut self, proc: &Proc) -> (Value, bool) {
        let config = self.daemon.config();
        let name = scanner::process_name(&proc.argv);
        let user = self.users.entry(proc.uid).or_insert_with(|| {
            user::lookup(proc.uid).map_or_else(|| format!("uid {}", proc.uid), |user| user.name)
        });
        let cmdline = proc.argv.join(" ");
        let shown: String = cmdline.chars().take(SHOWN_CMDLINE).collect();
        let steam = self.daemon.steam_apps();
        let game =
            scanner::classify(proc, &self.names, &self.steam_ids, config, steam).map(|hit| {
                let by = if scanner::steam_appid(&proc.argv).is_some() {
                    "steam"
                } else if config.games.contains_key(&hit.key) {
                    "profile"
                } else {
                    "regex"
                };
                let rule = hit.regex.and_then(|index| config.regex.get(index));
                // the title of an app taken out by its Steam type, for the window to show
                let title = hit.steam_type.and_then(|_| {
                    user::lookup(proc.uid)
                        .and_then(|user| scanner::steam_app_name(&user.home, &hit.key))
                });
                json!({
                    "key": hit.key,
                    "by": by,
                    "regex": rule.map(|rule| rule.name.as_str()),
                    "ignored": hit.ignored,
                    "steam_type": hit.steam_type.map(|kind| kind.as_str()),
                    "title": title,
                    "running": !hit.ignored && self.daemon.active(&hit.key).is_some(),
                    "layers": config.resolve(&hit.key, hit.regex).why.layers,
                })
            });
        let process = json!({
            "pid": proc.pid,
            "uid": proc.uid,
            "user": user,
            "name": name,
            "cmdline_truncated": shown.len() < cmdline.len(),
            "cmdline": shown,
            "game": game,
        });
        (process, game.is_some())
    }
}

/// Put `entry` into `state`, in the place of `replaces` if that is given. Returns the name of
/// the entry and whether it is new in `state`.
fn put(
    state: &mut ProfileSet,
    entry: Entry,
    replaces: Option<&Reference>,
) -> Result<(Reference, bool), RpcError> {
    let taken = |what: String| {
        error(
            ErrorKind::InvalidProfile,
            format!(
                "{what} already exists in the daemon's file; delete it first or pick another name"
            ),
        )
    };
    match (entry, replaces) {
        (Entry::General(layer), None | Some(Reference::General)) => {
            let created = state.general.replace(layer).is_none();
            Ok((Reference::General, created))
        }
        (Entry::Regex(rule), None) => {
            let reference = Reference::Regex(rule.name.clone());
            match state.regex.iter_mut().find(|old| old.name == rule.name) {
                Some(old) => {
                    *old = rule;
                    Ok((reference, false))
                }
                None => {
                    state.regex.push(rule);
                    Ok((reference, true))
                }
            }
        }
        (Entry::Regex(rule), Some(Reference::Regex(old))) => {
            let reference = Reference::Regex(rule.name.clone());
            if rule.name != *old && reference.is_in(state) {
                return taken(reference.describe());
            }
            // it keeps the place in the file, and with it its turn among equal priorities
            match state.regex.iter_mut().find(|rule| rule.name == *old) {
                Some(place) => *place = rule,
                None => return error(ErrorKind::NotFound, not_in_state(replaces)),
            }
            Ok((reference, false))
        }
        (Entry::Game(key, game), None) => {
            let created = state.games.insert(key.clone(), game).is_none();
            Ok((Reference::Game(key), created))
        }
        (Entry::Game(key, game), Some(Reference::Game(old))) => {
            let reference = Reference::Game(key.clone());
            if key != *old && reference.is_in(state) {
                return taken(reference.describe());
            }
            if state.games.remove(old).is_none() {
                return error(ErrorKind::NotFound, not_in_state(replaces));
            }
            state.games.insert(key, game);
            Ok((reference, false))
        }
        _ => error(
            ErrorKind::InvalidParams,
            "'replaces' must name a profile of the same kind",
        ),
    }
}

fn not_in_state(reference: Option<&Reference>) -> String {
    let what = reference.map_or_else(|| "the profile".to_string(), Reference::describe);
    format!("{what} is not in the daemon's file")
}

fn remove(state: &mut ProfileSet, reference: &Reference) {
    match reference {
        Reference::General => state.general = None,
        Reference::Regex(name) => state.regex.retain(|rule| rule.name != *name),
        Reference::Game(key) => {
            state.games.remove(key);
        }
    }
}

/// Every profile `set` holds, by name.
fn references(set: &ProfileSet) -> Vec<Reference> {
    let general = set.general.iter().map(|_| Reference::General);
    let regex = set
        .regex
        .iter()
        .map(|rule| Reference::Regex(rule.name.clone()));
    let games = set.games.keys().map(|key| Reference::Game(key.clone()));
    general.chain(regex).chain(games).collect()
}

fn refs_json(references: &[Reference]) -> Value {
    Value::Array(references.iter().map(Reference::to_json).collect())
}

impl Service {
    /// What every method that changes something checks first. `broken_is_fine`: the method
    /// replaces the whole file, so it works although the file on disk cannot be read.
    fn guard(
        &self,
        cx: &Context,
        peer: &Peer,
        if_revision: Option<u64>,
        broken_is_fine: bool,
    ) -> Result<(), RpcError> {
        if !self.may_write(cx, peer) {
            let group = &cx.daemon.config().write_group;
            return error(
                ErrorKind::PermissionDenied,
                format!("only root and members of the group {group} may change profiles"),
            );
        }
        self.unchanged_since(if_revision)?;
        match cx.store.state_error() {
            Some(reason) if !broken_is_fine => error(
                ErrorKind::StateInvalid,
                format!(
                    "{reason}; repair or remove the file, or replace it as a whole \
                     (profiles.import with mode \"replace\")"
                ),
            ),
            _ => Ok(()),
        }
    }

    fn unchanged_since(&self, if_revision: Option<u64>) -> Result<(), RpcError> {
        match if_revision {
            Some(expected) if expected != self.revision => error(
                ErrorKind::Conflict,
                format!(
                    "the configuration is at revision {}, not {expected}: it was changed meanwhile",
                    self.revision
                ),
            ),
            _ => Ok(()),
        }
    }

    /// Write `state` and make the daemon use it. The settings follow with the scan the
    /// caller starts right away; no start or stop command runs for the change, as for a reload.
    fn adopt(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        state: &ProfileSet,
        what: &str,
    ) -> Result<(), RpcError> {
        let written = cx
            .store
            .save(state)
            .map_err(|reason| RpcError::new(ErrorKind::StorageFailed, reason))?;
        log::info(format!("{what} (through the socket, by uid {})", peer.uid));
        let config = cx.daemon.config().with_state(written);
        cx.daemon.set_config(config);
        self.config_changed("socket");
        self.rescan = true;
        Ok(())
    }

    /// `profiles.set`, and with `save` false `profiles.check`.
    fn set(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
        save: bool,
    ) -> Result<Value, RpcError> {
        let profile = params.object("profile")?;
        let replaces = params.object("replaces")?;
        let if_revision = params.number("if_revision", 0, u64::MAX)?;
        params.done()?;
        if save {
            self.guard(cx, peer, if_revision, false)?;
        }
        let Some(profile) = profile else {
            return error(ErrorKind::InvalidParams, "'profile' is missing");
        };
        let entry = Entry::from_json(profile).map_err(|reason| match reason {
            EntryError::Profile(reason) => RpcError::new(ErrorKind::InvalidProfile, reason),
            EntryError::Pattern(reason) => RpcError::new(ErrorKind::InvalidPattern, reason),
        })?;
        let replaces = replaces.as_ref().map(Reference::from_json).transpose()?;

        let config = cx.daemon.config();
        // free settings: a choice among what the declarative file offers, nothing else
        let choices = config.declared.free_choices();
        let layer = match &entry {
            Entry::General(layer) => layer,
            Entry::Regex(rule) => &rule.layer,
            Entry::Game(_, game) => &game.layer,
        };
        if let Some(why) = config::unchosen(layer, &choices).into_iter().next() {
            return error(ErrorKind::InvalidProfile, why);
        }
        let file = |name: &str| Some(cx.daemon.free_file(name));
        if let Some((_, why)) = config::same_files(layer, &file).into_iter().next() {
            return error(ErrorKind::InvalidProfile, why);
        }
        if let Some(why) = scx_unfit(layer, fresh(cx.scx, cx.hardware)) {
            return error(ErrorKind::InvalidProfile, why);
        }
        let mut state = config.state.clone();
        let (reference, created) = put(&mut state, entry, replaces.as_ref())?;
        let state = config.with_set_aside(state);
        let overrides = reference.is_in(&config.declared);
        let next = config.with_state(state.clone());
        let mut result = json!({
            "profile": state_entry_json(&next, &reference),
            "created": created,
            "overrides": overrides,
            "regex_order": regex_order(&next),
        });
        if save {
            let what = format!(
                "{} {}",
                reference.describe(),
                if created { "added" } else { "changed" }
            );
            self.adopt(cx, peer, &state, &what)?;
            result["revision"] = json!(self.revision);
        } else {
            let affected: Vec<Value> = cx
                .daemon
                .preview(&next)
                .into_iter()
                .map(|game| {
                    json!({
                        "key": game.key,
                        "name": game.name,
                        "before": game.before,
                        "after": game.after.unwrap_or_else(|| "no game any more".to_string()),
                    })
                })
                .collect();
            result["affected"] = json!(affected);
        }
        Ok(result)
    }

    fn delete(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let profile = params.object("profile")?;
        let if_revision = params.number("if_revision", 0, u64::MAX)?;
        params.done()?;
        self.guard(cx, peer, if_revision, false)?;
        let Some(profile) = profile else {
            return error(ErrorKind::InvalidParams, "'profile' is missing");
        };
        let reference = Reference::from_json(&profile)?;
        let config = cx.daemon.config();
        let uncovered = reference.is_in(&config.declared);
        if !reference.is_in(&config.state) {
            // A declarative entry cannot be deleted here, only overridden.
            return if uncovered {
                error(
                    ErrorKind::ReadOnly,
                    format!(
                        "{} is declarative ({}); it can be overridden, not deleted",
                        reference.describe(),
                        cx.store.config_path()
                    ),
                )
            } else {
                error(
                    ErrorKind::NotFound,
                    format!("there is no {}", reference.describe()),
                )
            };
        }
        let mut state = config.state.clone();
        remove(&mut state, &reference);
        let state = config.with_set_aside(state);
        self.adopt(
            cx,
            peer,
            &state,
            &format!("{} deleted", reference.describe()),
        )?;
        Ok(json!({
            "uncovered": uncovered,
            "regex_order": regex_order(cx.daemon.config()),
            "revision": self.revision,
        }))
    }

    fn export(&mut self, cx: &mut Context, mut params: Params) -> Result<Value, RpcError> {
        let source = params.string("source")?;
        let wanted = match params.take("profiles") {
            None => None,
            Some(Value::Array(list)) => Some(
                list.iter()
                    .map(|entry| match entry {
                        Value::Object(object) => Reference::from_json(object),
                        _ => error(
                            ErrorKind::InvalidParams,
                            "'profiles' holds profile references",
                        ),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(_) => return error(ErrorKind::InvalidParams, "'profiles' must be an array"),
        };
        params.done()?;
        let config = cx.daemon.config();
        let mut set = match source.as_deref() {
            None | Some("state") => config.state.clone(),
            Some("config") => config.declared.clone(),
            Some("effective") => ProfileSet {
                general: config.general_source().map(|_| config.general.clone()),
                regex: config.regex.in_order().cloned().collect(),
                games: config.games.clone(),
            },
            Some(_) => {
                return error(
                    ErrorKind::InvalidParams,
                    "'source' must be \"state\", \"config\" or \"effective\"",
                )
            }
        };
        if let Some(wanted) = wanted {
            if let Some(missing) = wanted.iter().find(|reference| !reference.is_in(&set)) {
                return error(
                    ErrorKind::NotFound,
                    format!("there is no {}", missing.describe()),
                );
            }
            for reference in references(&set) {
                if !wanted.contains(&reference) {
                    remove(&mut set, &reference);
                }
            }
        }
        Ok(json!({
            "format": "toml",
            "version": VERSION,
            "count": references(&set).len(),
            "text": set.to_toml(),
        }))
    }

    fn import(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let text = params.string("text")?;
        let replace = match params.string("mode")?.as_deref() {
            None | Some("merge") => false,
            Some("replace") => true,
            Some(_) => {
                return error(
                    ErrorKind::InvalidParams,
                    "'mode' must be \"merge\" or \"replace\"",
                )
            }
        };
        let dry_run = params.bool("dry_run")?;
        let if_revision = params.number("if_revision", 0, u64::MAX)?;
        params.done()?;
        if dry_run {
            self.unchanged_since(if_revision)?;
        } else {
            self.guard(cx, peer, if_revision, replace)?;
        }
        let Some(text) = text else {
            return error(ErrorKind::InvalidParams, "'text' is missing");
        };
        let document = crate::config::Document::parse_import(&text)
            .map_err(|reason| RpcError::new(ErrorKind::InvalidProfile, reason))?;
        let imported = document.profiles;
        imported
            .only_choices(&cx.daemon.config().declared.free_choices())
            .map_err(|reason| RpcError::new(ErrorKind::InvalidProfile, reason))?;
        for (place, layer) in imported.tables() {
            let file = |name: &str| Some(cx.daemon.free_file(name));
            if let Some((_, why)) = config::same_files(layer, &file).into_iter().next() {
                return error(ErrorKind::InvalidProfile, format!("{place}: {why}"));
            }
            if let Some(why) = scx_unfit(layer, fresh(cx.scx, cx.hardware)) {
                return error(ErrorKind::InvalidProfile, format!("{place}: {why}"));
            }
        }

        let before = &cx.daemon.config().state;
        let (mut added, mut replaced) = (Vec::new(), Vec::new());
        for reference in references(&imported) {
            if reference.is_in(before) {
                replaced.push(reference);
            } else {
                added.push(reference);
            }
        }
        let mut removed = Vec::new();
        let state = if replace {
            removed = references(before)
                .into_iter()
                .filter(|reference| !reference.is_in(&imported))
                .collect();
            imported
        } else {
            let mut state = cx.daemon.config().with_set_aside(before.clone());
            if let Some(layer) = imported.general {
                put(&mut state, Entry::General(layer), None)?;
            }
            for rule in imported.regex {
                put(&mut state, Entry::Regex(rule), None)?;
            }
            for (key, game) in imported.games {
                put(&mut state, Entry::Game(key, game), None)?;
            }
            state
        };
        let next = cx.daemon.config().with_state(state.clone());
        let order: Vec<String> = regex_order(&next).into_iter().map(String::from).collect();
        if !dry_run {
            let what = format!(
                "profiles imported: {} added, {} replaced, {} removed",
                added.len(),
                replaced.len(),
                removed.len()
            );
            self.adopt(cx, peer, &state, &what)?;
        }
        Ok(json!({
            "added": refs_json(&added),
            "replaced": refs_json(&replaced),
            "removed": refs_json(&removed),
            "ignored": document.other_keys,
            "regex_order": order,
            "revision": self.revision,
        }))
    }

    #[cfg(feature = "measure")]
    /// Connections that closed: the overrides they held end, and the next scan puts the
    /// settings back to what the profiles ask for.
    pub fn closed(&mut self, cx: &mut Context, connections: Vec<u64>) {
        for connection in connections {
            if cx.daemon.connection_closed(connection) {
                self.rescan = true;
            }
        }
    }

    #[cfg(feature = "measure")]
    /// Only who may change profiles may change settings for a while.
    fn may_override(&self, cx: &Context, peer: &Peer) -> Result<(), RpcError> {
        if self.may_write(cx, peer) {
            return Ok(());
        }
        let group = &cx.daemon.config().write_group;
        error(
            ErrorKind::PermissionDenied,
            format!("only root and members of the group {group} may change settings"),
        )
    }

    #[cfg(feature = "measure")]
    /// `overrides.set`: lay settings over the profile of a running game for a while.
    fn override_set(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let game = params.string("game")?;
        let settings = params.object("settings")?;
        let ttl = params.number("ttl", 1, MAX_OVERRIDE.as_secs())?;
        params.done()?;
        self.may_override(cx, peer)?;
        let Some(game) = game else {
            return error(ErrorKind::InvalidParams, "'game' is missing");
        };
        let Some(settings) = settings else {
            return error(ErrorKind::InvalidParams, "'settings' is missing");
        };
        let key = game.to_lowercase();
        let layer = override_layer(settings, &key)?;
        if let Some(why) = config::unchosen(&layer, &cx.daemon.config().declared.free_choices())
            .into_iter()
            .next()
        {
            return error(ErrorKind::InvalidProfile, why);
        }
        let mut canonical = Map::new();
        settings_json(&layer, &mut canonical);
        let ttl = ttl.map_or(DEFAULT_OVERRIDE, Duration::from_secs);
        let (name, wants) = cx
            .daemon
            .set_override(
                &key,
                layer,
                Value::Object(canonical.clone()),
                peer.connection,
                peer.uid,
                ttl,
                Instant::now(),
            )
            .map_err(|refused| match refused {
                OverrideRefused::NotRunning => RpcError::new(
                    ErrorKind::NotFound,
                    format!("no running game has the key \"{key}\" (see 'gamecore status')"),
                ),
                OverrideRefused::Busy(why) => RpcError::new(ErrorKind::Busy, why),
                OverrideRefused::NotWritten(settings) => {
                    let why: Vec<String> = settings
                        .iter()
                        .map(|(name, why)| format!("{name}: {why}"))
                        .collect();
                    RpcError::new(ErrorKind::NotWritten, why.join("; "))
                }
            })?;
        self.rescan = true;
        let until = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            + ttl.as_secs();
        Ok(json!({
            "game": key,
            "name": name,
            "settings": canonical,
            "wants": wants,
            "until": until,
        }))
    }

    #[cfg(feature = "measure")]
    /// `overrides.clear`: end the override of a game, or those of this connection.
    fn override_clear(
        &mut self,
        cx: &mut Context,
        peer: &Peer,
        mut params: Params,
    ) -> Result<Value, RpcError> {
        let game = params.string("game")?;
        params.done()?;
        self.may_override(cx, peer)?;
        let key = game.map(|game| game.to_lowercase());
        let cleared = cx.daemon.clear_override(key.as_deref(), peer.connection);
        if !cleared.is_empty() {
            self.rescan = true;
        }
        Ok(json!({"cleared": cleared}))
    }

    /// After a scan: tell the subscribers what it changed. Called after every scan, whether
    /// anyone listens or not, so that nobody who subscribes later is told old news.
    pub fn after_scan(&mut self, daemon: &mut Daemon, server: &mut Server) {
        for (event, data) in self.pending.drain(..) {
            server.publish(event, data);
        }
        for event in daemon.take_events() {
            match event {
                Event::Started(game) => server.publish("game_started", json!(game)),
                Event::Changed(game) => server.publish("game_changed", json!(game)),
                Event::Ended {
                    key,
                    name,
                    by_configuration,
                } => {
                    let reason = if by_configuration {
                        "configuration"
                    } else {
                        "ended"
                    };
                    let data = json!({"key": key, "name": name, "reason": reason});
                    server.publish("game_ended", data);
                }
            }
        }
        let status = daemon.status();
        let now: Held = status
            .settings
            .iter()
            .map(|(name, setting)| {
                let held = (
                    setting.set.clone(),
                    setting.restore.clone(),
                    setting.skipped.clone(),
                    setting.waiting.clone(),
                );
                (name.clone(), held)
            })
            .collect();
        if let Some(before) = &self.settings {
            for (name, held) in &now {
                if before.get(name) != Some(held) {
                    let (set, restore, skipped, waiting) = held;
                    let mut data = json!({"name": name, "set": set, "restore": restore});
                    if let Some(skipped) = skipped {
                        data["skipped"] = json!(skipped);
                    }
                    if !waiting.is_empty() {
                        data["waiting"] = json!(waiting);
                    }
                    server.publish("setting_changed", data);
                }
            }
        }
        if self.settings.as_ref() != Some(&now) {
            self.current = None;
        }
        self.settings = Some(now);
        if status.gamemode != self.gamemode {
            server.publish("gamemode_changed", json!({"gamemode": status.gamemode}));
            self.gamemode = status.gamemode;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{self, Roots};
    use crate::knobs::{FileKnob, Tuner};
    use crate::testutil::{fake_proc, TempDir};
    use std::fs;
    use std::path::Path;

    const WHEEL: u32 = 10;
    const DECLARED: &str = r#"
        grace = 0
        min_uid = 0
        [default]
        x3d_mode = "cache"
        disable_split_lock = false
        performance = false
        [[regex]]
        name = "launchers"
        pattern = '^agent\.exe$'
        priority = 100
        ignore = true
        [[regex]]
        name = "wine"
        pattern = '\.exe$'
        [games."Wow.exe"]
        name = "World of Warcraft"
        [games.427520]
        name = "Factorio"
        x3d_mode = "frequency"
    "#;

    struct Fixture {
        dir: TempDir,
        daemon: Daemon,
        store: Store,
        hardware: Hardware,
        /// How the sched_ext offer is read again; by default never.
        scx: hardware::ScxFresh,
        service: Service,
        /// A member of wheel, and someone who is not: both whoever runs the tests - or uid 1
        /// where that is root, who would be privileged whatever the groups. And a stranger,
        /// who is neither of them nor root.
        admin: Peer,
        user: Peer,
        stranger: Peer,
        /// Whoever the sham processes belong to: the one who runs the tests. Not in wheel.
        /// As an ordinary user that is `user`, and what the tests show with it is what an
        /// unprivileged user sees of their own processes. As root it is root, who sees
        /// everything anyway; that only the owner sees them is then shown by `stranger` alone.
        owner: Peer,
    }

    impl Fixture {
        fn new(declared: &str) -> Fixture {
            let dir = TempDir::new("api");
            let sys = dir.path().join("sys");
            fs::create_dir_all(dir.path().join("proc")).unwrap();
            fs::create_dir_all(&sys).unwrap();
            fs::write(sys.join("x3d"), "frequency\n").unwrap();
            fs::write(sys.join("power"), "balanced").unwrap();
            fs::write(sys.join("sched"), "none").unwrap();
            let config = dir.path().join("config.toml");
            fs::write(&config, declared).unwrap();
            let mut store = Store::new(Some(config.to_str().unwrap().to_string()), dir.path());
            let knob = || -> Vec<(String, Box<dyn Knob>)> {
                let file = FileKnob::file(sys.join("x3d"));
                // a power-profiles-daemon that has no performance profile
                let power = knobs::Only::new(
                    Box::new(FileKnob::file(sys.join("power"))),
                    &["balanced", "power-saver"],
                    "only balanced and power-saver here",
                );
                vec![
                    (knobs::X3D_MODE.to_string(), Box::new(file)),
                    (knobs::POWER_PROFILE.to_string(), Box::new(power)),
                    (
                        knobs::SCHED_EXT.to_string(),
                        Box::new(FileKnob::file(sys.join("sched"))),
                    ),
                ]
            };
            // free settings below `free/`, never this machine's
            let free = dir.path().join("free");
            fs::create_dir_all(free.join("sys/kernel/mm/transparent_hugepage")).unwrap();
            fs::create_dir_all(free.join("proc/sys/vm")).unwrap();
            let thp = free.join("sys/kernel/mm/transparent_hugepage/enabled");
            fs::write(thp, "always [madvise] never\n").unwrap();
            fs::write(free.join("proc/sys/vm/compaction_proactiveness"), "20\n").unwrap();
            let tuner = Tuner::new(knob(), None, false).with_free_knobs(Box::new(move |name| {
                let knob = crate::free::knob_under(name, &Roots::under(&free))?;
                Some(Box::new(knob) as Box<dyn Knob>)
            }));
            let mut daemon = Daemon::new(
                store.load().unwrap(),
                tuner,
                dir.path().join("proc"),
                None,
                false,
            );
            daemon.record_events();
            let fixture =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hardware/9950x3d");
            let mut service = Service::new(knob(), false);
            // the daemon is root's, and wheel has this id
            service.daemon_uid = 0;
            service.group_gid = |name| (name == "wheel").then_some(WHEEL);
            // SAFETY: getuid has no preconditions.
            let uid = unsafe { libc::getuid() }.max(1);
            let peer = |uid, groups: &[u32]| Peer {
                uid,
                gid: 100,
                groups: groups.to_vec(),
                connection: 1,
            };
            Fixture {
                daemon,
                store,
                hardware: hardware::detect(&Roots::under(&fixture), None),
                scx: hardware::ScxFresh::never(),
                service,
                admin: peer(uid, &[100, WHEEL]),
                user: peer(uid, &[100]),
                stranger: peer(uid + 1, &[100]),
                owner: peer(
                    std::os::unix::fs::MetadataExt::uid(
                        &fs::metadata(dir.path().join("proc")).unwrap(),
                    ),
                    &[100],
                ),
                dir,
            }
        }

        fn call(&mut self, peer: &Peer, method: &str, params: Value) -> Result<Value, RpcError> {
            let Value::Object(params) = params else {
                panic!("parameters are an object")
            };
            let mut context = Context {
                daemon: &mut self.daemon,
                store: &mut self.store,
                hardware: &mut self.hardware,
                scx: &mut self.scx,
            };
            self.service.handle(&mut context, peer, method, params)
        }

        fn ok(&mut self, peer: &Peer, method: &str, params: Value) -> Value {
            self.call(&peer.clone(), method, params)
                .unwrap_or_else(|error| panic!("{method}: {error:?}"))
        }

        fn fails(&mut self, peer: &Peer, method: &str, params: Value) -> ErrorKind {
            self.call(&peer.clone(), method, params)
                .expect_err(method)
                .kind
        }

        fn file(&self) -> String {
            fs::read_to_string(self.dir.path().join("profiles.toml")).unwrap_or_default()
        }

        fn x3d(&self) -> String {
            let text = fs::read_to_string(self.dir.path().join("sys/x3d")).unwrap();
            text.trim().to_string()
        }

        fn game(&self, pid: u32, argv: &[&str]) {
            fake_proc(&self.dir.path().join("proc"), pid, argv);
        }
    }

    fn names(profiles: &Value) -> Vec<String> {
        let list = profiles.as_array().unwrap();
        list.iter()
            .map(|p| {
                let id = p
                    .get("name")
                    .filter(|_| p["kind"] == "regex")
                    .or(p.get("key"));
                format!(
                    "{}:{}:{}{}",
                    p["kind"].as_str().unwrap(),
                    id.and_then(Value::as_str).unwrap_or("-"),
                    p["source"].as_str().unwrap(),
                    if p["shadowed"] == true {
                        ":shadowed"
                    } else {
                        ""
                    }
                )
            })
            .collect()
    }

    #[test]
    fn the_configuration_names_the_group_that_may_write() {
        let mut f = Fixture::new(&format!("write_group = \"sudo\"\n{DECLARED}"));
        // here both groups exist: sudo is 27, wheel is WHEEL
        f.service.group_gid = |name| match name {
            "sudo" => Some(27),
            "wheel" => Some(WHEEL),
            _ => None,
        };
        let wheel = f.admin.clone();
        let mut sudo = f.user.clone();
        sudo.groups = vec![100, 27];

        let hello = f.ok(&sudo, "hello", json!({}));
        assert_eq!(hello["write_group"], "sudo");
        assert_eq!(hello["write"], true);
        let hello = f.ok(&wheel, "hello", json!({}));
        assert_eq!(hello["write_group"], "sudo");
        assert_eq!(hello["write"], false, "wheel is not the configured group");

        let profile = json!({"profile": {"kind": "game", "key": "new.exe", "ignore": true}});
        let refused = f
            .call(&wheel, "profiles.set", profile.clone())
            .expect_err("wheel must not write");
        assert_eq!(refused.kind, ErrorKind::PermissionDenied);
        assert_eq!(
            refused.message,
            "only root and members of the group sudo may change profiles"
        );
        assert_eq!(f.ok(&sudo, "profiles.set", profile)["created"], true);
    }

    #[test]
    fn hello_tells_version_and_whether_the_connection_may_write() {
        let mut f = Fixture::new(DECLARED);
        let (admin, user) = (f.admin.clone(), f.user.clone());
        let hello = f.ok(&admin, "hello", json!({}));
        assert_eq!(hello["protocol"], 2);
        assert_eq!(hello["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(hello["write"], true);
        assert_eq!(hello["write_group"], "wheel");
        assert_eq!(hello["revision"], 1);
        assert_eq!(f.ok(&user, "hello", json!({}))["write"], false);
        let root = Peer {
            uid: 0,
            gid: 0,
            groups: Vec::new(),
            connection: 2,
        };
        assert_eq!(f.ok(&root, "hello", json!({}))["write"], true);
        assert_eq!(
            f.fails(&admin, "hello", json!({"x": 1})),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            f.fails(&admin, "nope", json!({})),
            ErrorKind::MethodNotFound
        );
    }

    #[test]
    fn everyone_reads_and_only_the_privileged_write() {
        let mut f = Fixture::new(DECLARED);
        let (admin, user, stranger) = (f.admin.clone(), f.user.clone(), f.stranger.clone());
        let profile = json!({"profile": {"kind": "game", "key": "New.exe", "x3d_mode": "keep"}});
        for peer in [&user, &stranger] {
            for method in [
                "status",
                "hardware",
                "profiles.list",
                "profiles.export",
                "processes.list",
                "games.seen",
            ] {
                f.ok(peer, method, json!({}));
            }
            assert_eq!(
                f.fails(peer, "games.forget", json!({"keys": ["wow.exe"]})),
                ErrorKind::PermissionDenied
            );
            f.ok(peer, "profiles.check", profile.clone());
            f.ok(peer, "regex.test", json!({"pattern": "a"}));
            f.ok(peer, "profiles.effective", json!({"key": "wow.exe"}));
            let text = json!({"text": "[games.1]", "dry_run": true});
            f.ok(peer, "profiles.import", text);
            // and may change nothing, whatever the request looks like otherwise
            assert_eq!(
                f.fails(peer, "profiles.set", profile.clone()),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                f.fails(peer, "profiles.set", json!({})),
                ErrorKind::PermissionDenied
            );
            let reference = json!({"profile": {"kind": "general"}});
            assert_eq!(
                f.fails(peer, "profiles.delete", reference),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                f.fails(peer, "profiles.import", json!({"text": "[games.1]"})),
                ErrorKind::PermissionDenied
            );
        }
        assert_eq!(f.file(), "", "nothing was written");
        assert!(!f.service.take_rescan());
        let set = f.ok(&admin, "profiles.set", profile);
        assert_eq!(set["created"], true);
        assert!(f.file().contains("[games.\"new.exe\"]"), "{}", f.file());
        // without the group on this system only root is left
        f.service.group_gid = |_| None;
        assert_eq!(
            f.fails(
                &admin,
                "profiles.delete",
                json!({"profile": {"kind": "game", "key": "new.exe"}})
            ),
            ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn status_and_hardware_have_the_forms_of_the_command_line() {
        let mut f = Fixture::new("min_uid = 0\nforce_settings = [\"x3d_mode\"]");
        let user = f.user.clone();
        f.game(10, &["reaper", "SteamLaunch", "AppId=427520", "--", "game"]);
        f.daemon.tick(Instant::now());
        let status = f.ok(&user, "status", json!({}));
        assert_eq!(status["games"][0]["key"], "427520");
        assert_eq!(
            status["games"][0]["why"]["layers"],
            json!([{"kind": "general"}])
        );
        let x3d = &status["settings"]["x3d_mode"];
        assert_eq!(
            (&x3d["current"], &x3d["set"], &x3d["restore"]),
            (&json!("cache"), &json!("cache"), &json!("frequency"))
        );
        assert_eq!(x3d["support"]["profile_key"], "x3d_mode");
        assert_eq!(
            x3d["support"]["forced"], false,
            "the fixture's hardware is not forced here"
        );
        assert_eq!(status["forced"], json!(["x3d_mode"]));
        assert_eq!(status["gamemode"], Value::Null);
        // nothing forced: the key is there all the same
        let mut plain = Fixture::new("");
        assert_eq!(plain.ok(&user, "status", json!({}))["forced"], json!([]));

        let hardware = f.ok(&user, "hardware", json!({}));
        assert_eq!(hardware["cpu"]["x3d"], "some_cores");
        assert_eq!(hardware["settings"]["x3d_mode"]["state"], "applicable");
        assert_eq!(hardware, serde_json::to_value(&f.hardware).unwrap());
    }

    #[test]
    fn regex_profiles_taken_unchanged_from_a_template_are_marked_with_its_name() {
        let wine = include_str!("templates/wine.toml");
        let mut f = Fixture::new(&format!(
            "{wine}\n[[regex]]\nname = \"mine\"\npattern = 'x'\n"
        ));
        let admin = f.admin.clone();
        let template = |list: &Value, name: &str, source: &str| {
            list["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name && p["source"] == source)
                .map(|p| p.get("template").cloned())
                .unwrap()
        };
        let list = f.ok(&admin, "profiles.list", json!({}));
        for name in [
            "wine-steam",
            "wine-system",
            "wine-launchers",
            "wine-launcher-dirs",
            "wine-games",
        ] {
            assert_eq!(
                template(&list, name, "config"),
                Some(json!("wine")),
                "{name}"
            );
        }
        assert_eq!(template(&list, "mine", "config"), None);
        assert_eq!(
            list["templates"],
            json!({"wine": ["wine-steam", "wine-system", "wine-launchers",
                            "wine-launcher-dirs", "wine-games"]})
        );

        // another priority or other settings: still what the template matches
        let games = json!({"kind": "regex", "name": "wine-games", "pattern": "\\.exe$",
                           "priority": 5, "x3d_mode": "frequency"});
        let set = f.ok(&admin, "profiles.set", json!({ "profile": games }));
        assert_eq!(set["profile"]["template"], "wine");
        // a pattern of one's own: no longer the template's list
        let launchers = json!({"kind": "regex", "name": "wine-launchers",
                               "pattern": "^(battle\\.net)\\.exe$", "ignore": true, "priority": 100});
        f.ok(&admin, "profiles.set", json!({ "profile": launchers }));
        // nor with the right pattern under another target, or without ignore
        let steam = json!({"kind": "regex", "name": "wine-steam",
                           "pattern": "^[a-z]:\\\\(.*\\\\)?steamapps\\\\common\\\\", "priority": 100,
                           "ignore": true});
        f.ok(&admin, "profiles.set", json!({ "profile": steam }));
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(template(&list, "wine-games", "state"), Some(json!("wine")));
        assert_eq!(template(&list, "wine-launchers", "state"), None);
        assert_eq!(
            template(&list, "wine-steam", "state"),
            None,
            "target name, not cmdline"
        );
        // the declarative entries keep the mark even where they are overridden
        assert_eq!(
            template(&list, "wine-launchers", "config"),
            Some(json!("wine"))
        );
    }

    #[test]
    fn the_list_shows_both_layers_their_source_and_the_order_of_the_regex_profiles() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(
            names(&list["profiles"]),
            [
                "general:-:config",
                "regex:launchers:config",
                "regex:wine:config",
                "game:427520:config",
                "game:wow.exe:config"
            ]
        );
        assert_eq!(list["regex_order"], json!(["launchers", "wine"]));
        assert_eq!(list["sources"]["state"]["present"], false);
        assert_eq!(list["sources"]["state"]["error"], Value::Null);
        assert_eq!(list["sources"]["config"]["present"], true);
        assert_eq!(list["builtin"]["x3d_mode"], "cache");
        assert_eq!(list["version"], 1);

        for profile in [
            json!({"kind": "regex", "name": "wine", "pattern": "^w", "priority": 100}),
            json!({"kind": "regex", "name": "mine", "pattern": "x", "target": "cmdline"}),
            json!({"kind": "game", "key": "WOW.exe", "ignore": true}),
            json!({"kind": "general", "performance": true}),
        ] {
            f.ok(&admin, "profiles.set", json!({ "profile": profile }));
        }
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(
            names(&list["profiles"]),
            [
                "general:-:config:shadowed",
                "general:-:state",
                "regex:launchers:config",
                "regex:wine:config:shadowed",
                "regex:wine:state",
                "regex:mine:state",
                "game:427520:config",
                "game:wow.exe:config:shadowed",
                "game:wow.exe:state"
            ]
        );
        // priority 100 twice: the daemon's own file before the declarative one
        assert_eq!(list["regex_order"], json!(["wine", "launchers", "mine"]));
        let orders: Vec<&Value> = list["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["kind"] == "regex")
            .map(|p| &p["order"])
            .collect();
        assert_eq!(orders, [&json!(2), &Value::Null, &json!(1), &json!(3)]);
        assert_eq!(list["revision"], 5);
        assert_eq!(list["sources"]["state"]["present"], true);
        // an entry from the list can be sent back as it is
        let mine = list["profiles"][5].clone();
        let again = f.ok(&admin, "profiles.set", json!({ "profile": mine }));
        assert_eq!(again["created"], false);
        assert_eq!(again["profile"], list["profiles"][5]);
    }

    #[test]
    fn the_sched_ext_scheduler_and_its_mode_go_through_the_interface() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(list["builtin"]["scx_scheduler"], "keep");
        assert_eq!(list["builtin"]["scx_mode"], "auto");
        // the window tells from it that this daemon knows the idle inhibitor
        assert_eq!(list["builtin"]["inhibit_idle"], false);
        // a profile that does not set them does not list them
        assert_eq!(list["profiles"][0].get("scx_scheduler"), None);

        let own = json!({"kind": "game", "key": "a.exe"});
        for (scheduler, mode) in [("scx_lavd", "gaming"), ("none", "auto"), ("keep", "server")] {
            let profile = json!({"kind": "game", "key": "a.exe", "scx_scheduler": scheduler, "scx_mode": mode});
            let set = f.ok(&admin, "profiles.set", json!({ "profile": profile }));
            assert_eq!(set["profile"]["scx_scheduler"], scheduler);
            assert_eq!(set["profile"]["scx_mode"], mode);
            let effective = f.ok(&admin, "profiles.effective", json!({"key": "a.exe"}));
            assert_eq!(effective["profile"]["scx_scheduler"], scheduler);
            assert_eq!(effective["profile"]["scx_mode"], mode);
            assert_eq!(effective["why"]["fields"]["scx_scheduler"], own);
            assert_eq!(effective["why"]["fields"]["scx_mode"], own);
        }
        assert!(
            f.file().contains("scx_scheduler = \"keep\""),
            "{}",
            f.file()
        );
        assert!(f.file().contains("scx_mode = \"server\""), "{}", f.file());

        let revision = f.ok(&admin, "hello", json!({}))["revision"].clone();
        for profile in [
            json!({"kind": "game", "key": "c.exe", "scx_scheduler": "scx lavd"}),
            json!({"kind": "game", "key": "c.exe", "scx_scheduler": ""}),
            json!({"kind": "game", "key": "c.exe", "scx_scheduler": 1}),
            json!({"kind": "game", "key": "c.exe", "scx_mode": "turbo"}),
            json!({"kind": "general", "scx_mode": "Gaming"}),
        ] {
            for method in ["profiles.check", "profiles.set"] {
                let error = f
                    .call(&admin, method, json!({ "profile": profile }))
                    .expect_err(method);
                assert_eq!(error.kind, ErrorKind::InvalidProfile, "{profile}");
            }
        }
        assert_eq!(f.ok(&admin, "hello", json!({}))["revision"], revision);
    }

    #[cfg(feature = "measure")]
    #[test]
    fn an_override_may_pin_its_game_and_reads_the_keys_of_a_game_profile() {
        let layer = override_layer(
            json!({"pin_cores": "0-3", "nice": -5, "cpu_weight": 500, "io_priority": "idle"})
                .as_object()
                .unwrap()
                .clone(),
            "wow.exe",
        )
        .unwrap();
        assert_eq!(
            layer.words(),
            "nice=-5, cpu_weight=500, io_priority=idle, pin_cores=0-3"
        );
        let error = override_layer(json!({"nice": -30}).as_object().unwrap().clone(), "wow.exe")
            .unwrap_err();
        assert!(
            error.message.contains("is no nice value"),
            "{}",
            error.message
        );
    }

    #[test]
    fn priorities_and_cores_go_through_the_interface_and_only_games_are_pinned() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(list["builtin"]["nice"], "keep");
        assert_eq!(list["builtin"]["io_priority"], "keep");
        assert_eq!(list["builtin"]["pin_cores"], "keep");
        assert_eq!(list["profiles"][0].get("nice"), None);

        let profile = json!({"kind": "game", "key": "a.exe", "nice": -5, "io_priority": "best-effort/0", "pin_cores": "cache"});
        let set = f.ok(&admin, "profiles.set", json!({ "profile": profile }));
        assert_eq!(set["profile"]["nice"], -5);
        assert_eq!(set["profile"]["io_priority"], "best-effort/0");
        assert_eq!(set["profile"]["pin_cores"], "cache");
        let effective = f.ok(&admin, "profiles.effective", json!({"key": "a.exe"}));
        assert_eq!(effective["profile"]["nice"], -5);
        assert_eq!(
            effective["why"]["fields"]["pin_cores"],
            json!({"kind": "game", "key": "a.exe"})
        );
        assert!(f.file().contains("nice = -5"), "{}", f.file());
        assert!(f.file().contains("pin_cores = \"cache\""), "{}", f.file());
        // a CPU list comes back as the kernel writes it
        let profile = json!({"kind": "game", "key": "a.exe", "pin_cores": "3,0-2", "nice": "keep"});
        let set = f.ok(&admin, "profiles.set", json!({ "profile": profile }));
        assert_eq!(set["profile"]["pin_cores"], "0-3");
        assert_eq!(set["profile"]["nice"], "keep");
        // the general profile may set priorities
        let general = json!({"kind": "general", "nice": 2, "io_priority": "idle"});
        f.ok(&admin, "profiles.set", json!({ "profile": general }));

        let revision = f.ok(&admin, "hello", json!({}))["revision"].clone();
        for profile in [
            json!({"kind": "general", "pin_cores": "cache"}),
            json!({"kind": "regex", "name": "w", "pattern": "x", "pin_cores": "0-1"}),
            json!({"kind": "game", "key": "c.exe", "nice": -21}),
            json!({"kind": "game", "key": "c.exe", "nice": "-5"}),
            json!({"kind": "game", "key": "c.exe", "io_priority": "realtime/9"}),
            json!({"kind": "game", "key": "c.exe", "pin_cores": "x"}),
        ] {
            for method in ["profiles.check", "profiles.set"] {
                let error = f
                    .call(&admin, method, json!({ "profile": profile }))
                    .expect_err(method);
                assert_eq!(error.kind, ErrorKind::InvalidProfile, "{profile}");
            }
        }
        assert_eq!(f.ok(&admin, "hello", json!({}))["revision"], revision);
    }

    #[test]
    fn a_mode_the_named_scheduler_does_not_have_is_refused() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        // scx_loader has gaming for scx_lavd, and nothing but auto for scx_pandemonium
        let setting = f.hardware.settings.get_mut(knobs::SCHED_EXT).unwrap();
        setting.state = hardware::State::Applicable;
        setting.values = Some(vec!["scx_lavd".to_string(), "scx_pandemonium".to_string()]);
        setting.modes = Some(BTreeMap::from([
            (
                "scx_lavd".to_string(),
                vec!["auto".to_string(), "gaming".to_string()],
            ),
            ("scx_pandemonium".to_string(), vec!["auto".to_string()]),
        ]));
        let revision = f.ok(&admin, "hello", json!({}))["revision"].clone();
        for (profile, said) in [
            (
                json!({"kind": "game", "key": "a.exe", "scx_scheduler": "scx_pandemonium", "scx_mode": "gaming"}),
                "scx_mode = \"gaming\" is not a mode of scx_pandemonium: scx_loader has only \
                 auto for it on this machine",
            ),
            (
                json!({"kind": "general", "scx_scheduler": "scx_lavd", "scx_mode": "server"}),
                "scx_mode = \"server\" is not a mode of scx_lavd: scx_loader has only auto, \
                 gaming for it on this machine",
            ),
        ] {
            for method in ["profiles.check", "profiles.set"] {
                let error = f
                    .call(&admin, method, json!({ "profile": profile }))
                    .expect_err(method);
                assert_eq!(error.kind, ErrorKind::InvalidProfile, "{profile}");
                assert_eq!(error.message, said);
            }
        }
        let text =
            "[games.\"a.exe\"]\nscx_scheduler = \"scx_pandemonium\"\nscx_mode = \"server\"\n";
        let error = f
            .call(&admin, "profiles.import", json!({ "text": text }))
            .expect_err("import");
        assert_eq!(error.kind, ErrorKind::InvalidProfile);
        assert!(
            error
                .message
                .starts_with("games.a.exe: scx_mode = \"server\" is not a mode"),
            "{}",
            error.message
        );
        assert_eq!(f.ok(&admin, "hello", json!({}))["revision"], revision);
        assert_eq!(f.file(), "", "nothing was saved");

        // a mode it has, auto, and a mode left to the profiles below are fine
        for profile in [
            json!({"kind": "game", "key": "a.exe", "scx_scheduler": "scx_lavd", "scx_mode": "gaming"}),
            json!({"kind": "game", "key": "b.exe", "scx_scheduler": "scx_pandemonium", "scx_mode": "auto"}),
            json!({"kind": "game", "key": "c.exe", "scx_scheduler": "scx_pandemonium"}),
            // the scheduler comes from below: it runs in auto, which the daemon says
            json!({"kind": "game", "key": "d.exe", "scx_mode": "server"}),
            // a scheduler scx_loader does not offer here is skipped anyway
            json!({"kind": "game", "key": "e.exe", "scx_scheduler": "scx_cake", "scx_mode": "gaming"}),
        ] {
            f.ok(&admin, "profiles.set", json!({ "profile": profile }));
        }
    }

    #[test]
    fn the_values_of_the_settings_stand_for_a_few_seconds_unless_gamecore_changed_one() {
        let mut f = Fixture::new(FREE);
        let user = f.user.clone();
        let file = f
            .dir
            .path()
            .join("free/proc/sys/vm/compaction_proactiveness");
        let now = |f: &mut Fixture| {
            f.ok(&user, "status", json!({}))["settings"]["vm.compaction_proactiveness"]["current"]
                .clone()
        };
        assert_eq!(now(&mut f), json!("20"));
        fs::write(&file, "30\n").unwrap();
        assert_eq!(now(&mut f), json!("20"), "read a moment ago");
        // a reload, like every change GameCore makes itself, reads them again
        f.service.config_changed("reload");
        assert_eq!(now(&mut f), json!("30"));
    }

    #[test]
    fn what_scx_loader_offers_is_read_again_when_asked() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let sys = f.dir.path().join("scx-sys");
        fs::create_dir_all(sys.join("kernel/sched_ext")).unwrap();
        let offer = |modes: &[&str]| hardware::ScxOffer {
            schedulers: vec!["scx_pandemonium".to_string()],
            modes: BTreeMap::from([(
                "scx_pandemonium".to_string(),
                modes.iter().map(|m| m.to_string()).collect(),
            )]),
            not_installed: Vec::new(),
        };
        let now = Rc::new(RefCell::new(offer(&["auto"])));
        let look = {
            let now = now.clone();
            Box::new(move || Some(now.borrow().clone()).into())
        };
        let roots = Roots {
            sys,
            proc: f.dir.path().join("proc"),
        };
        f.scx = hardware::ScxFresh::with(look, roots);
        let modes = |f: &mut Fixture, method: &str| {
            let answer = f.ok(&f.user.clone(), method, json!({}));
            let setting = match method {
                "hardware" => answer["settings"]["sched_ext"].clone(),
                _ => answer["settings"]["sched_ext"]["support"].clone(),
            };
            setting["modes"]["scx_pandemonium"].clone()
        };
        assert_eq!(modes(&mut f, "hardware"), json!(["auto"]));
        let gaming = json!({"kind": "game", "key": "a.exe", "scx_scheduler": "scx_pandemonium", "scx_mode": "gaming"});
        let error = f
            .call(&admin, "profiles.check", json!({ "profile": gaming }))
            .expect_err("no gaming mode");
        assert_eq!(error.kind, ErrorKind::InvalidProfile);
        // scx_loader restarted with gaming arguments for it: a few seconds later it is known
        *now.borrow_mut() = offer(&["auto", "gaming"]);
        assert_eq!(
            modes(&mut f, "status"),
            json!(["auto"]),
            "a few seconds old is fresh"
        );
        f.scx.expire();
        assert_eq!(modes(&mut f, "status"), json!(["auto", "gaming"]));
        assert_eq!(modes(&mut f, "hardware"), json!(["auto", "gaming"]));
        f.ok(&admin, "profiles.set", json!({ "profile": gaming }));
    }

    #[test]
    fn a_waiting_sched_ext_wish_is_in_the_status_and_told_to_subscribers() {
        use std::io::{BufRead, BufReader, Write};
        let config = "min_uid = 0\ngrace = 0\n[default]\nx3d_mode = \"keep\"\npower_profile = \"keep\"\n\
                      [games.\"first.exe\"]\nscx_scheduler = \"scx_lavd\"\n\
                      [games.\"second.exe\"]\nscx_scheduler = \"scx_bpfland\"\nscx_mode = \"gaming\"\n";
        let mut f = Fixture::new(config);
        let user = f.user.clone();
        let path = f.dir.path().join("gamecore.sock");
        let mut server = Server::bind(&path).unwrap();
        let mut client = std::os::unix::net::UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(30)))
            .unwrap();
        client
            .write_all(b"{\"id\":1,\"method\":\"subscribe\"}\n")
            .unwrap();
        let mut nobody = |_: &Peer, _: &str, _: Map<String, Value>| Ok(Value::Null);
        for _ in 0..5 {
            server.serve(Duration::from_millis(5), &[], &mut nobody);
        }
        let settings_told = |client: &std::os::unix::net::UnixStream| -> Vec<Value> {
            let mut found = Vec::new();
            let mut reader = BufReader::new(client);
            let mut line = String::new();
            while matches!(reader.read_line(&mut line), Ok(count) if count > 0) {
                let message: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let params = &message["params"];
                if message["method"] == "event" && params["event"] == "setting_changed" {
                    found.push(params["data"].clone());
                }
            }
            found
        };
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);

        f.game(10, &[r"C:\first.exe"]);
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        assert_eq!(
            settings_told(&client),
            [json!({"name": "sched_ext", "set": "scx_lavd/auto", "restore": "none"})]
        );
        // only the waiting wish is new: that alone is worth an event
        f.game(11, &[r"C:\second.exe"]);
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        let waiting =
            json!([{"key": "second.exe", "name": "second.exe", "value": "scx_bpfland/gaming"}]);
        assert_eq!(
            settings_told(&client),
            [
                json!({"name": "sched_ext", "set": "scx_lavd/auto", "restore": "none", "waiting": waiting})
            ]
        );
        let status = f.ok(&user, "status", json!({}));
        assert_eq!(status["settings"]["sched_ext"]["waiting"], waiting);
        assert_eq!(status["settings"]["sched_ext"]["current"], "scx_lavd/auto");
        assert_eq!(status["settings"]["x3d_mode"].get("waiting"), None);
    }

    #[test]
    fn the_power_profile_goes_through_the_interface_and_performance_is_only_read() {
        // DECLARED says `performance = false` in [default]
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(list["builtin"]["power_profile"], "performance");
        assert_eq!(list["builtin"].get("performance"), None);
        let general = &list["profiles"][0];
        assert_eq!(general["kind"], "general");
        assert_eq!(general["power_profile"], "keep");
        assert_eq!(general.get("performance"), None);

        let own = json!({"kind": "game", "key": "a.exe"});
        for value in ["performance", "balanced", "power-saver", "keep"] {
            let profile = json!({"kind": "game", "key": "a.exe", "power_profile": value});
            let set = f.ok(&admin, "profiles.set", json!({ "profile": profile }));
            assert_eq!(set["profile"]["power_profile"], value);
            let effective = f.ok(&admin, "profiles.effective", json!({"key": "a.exe"}));
            assert_eq!(effective["profile"]["power_profile"], value);
            assert_eq!(effective["profile"].get("performance"), None);
            assert_eq!(effective["why"]["fields"]["power_profile"], own);
            assert_eq!(effective["why"]["fields"].get("performance"), None);
        }

        // the older spelling in a request: read, answered in the new one
        let old = json!({"kind": "regex", "name": "old", "pattern": "^old", "performance": true});
        let set = f.ok(&admin, "profiles.set", json!({ "profile": old }));
        assert_eq!(set["profile"]["power_profile"], "performance");
        assert_eq!(set["profile"].get("performance"), None);
        let off = json!({"kind": "game", "key": "b.exe", "performance": false});
        let check = f.ok(&admin, "profiles.check", json!({ "profile": off }));
        assert_eq!(check["profile"]["power_profile"], "keep");

        // both at once, and what is no profile of power-profiles-daemon
        let revision = f.ok(&admin, "hello", json!({}))["revision"].clone();
        for profile in [
            json!({"kind": "general", "performance": true, "power_profile": "performance"}),
            json!({"kind": "regex", "name": "r", "pattern": "r", "performance": false, "power_profile": "balanced"}),
            json!({"kind": "game", "key": "c.exe", "performance": true, "power_profile": "keep"}),
            json!({"kind": "game", "key": "c.exe", "power_profile": "turbo"}),
            json!({"kind": "game", "key": "c.exe", "power_profile": true}),
            json!({"kind": "game", "key": "c.exe", "performance": "performance"}),
        ] {
            for method in ["profiles.check", "profiles.set"] {
                let error = f
                    .call(&admin, method, json!({ "profile": profile }))
                    .expect_err(method);
                assert_eq!(error.kind, ErrorKind::InvalidProfile, "{profile}");
            }
        }
        let both = json!({"kind": "general", "performance": true, "power_profile": "keep"});
        let error = f
            .call(&admin, "profiles.set", json!({ "profile": both }))
            .unwrap_err();
        assert!(
            error.message.contains("are the same setting"),
            "{}",
            error.message
        );
        assert_eq!(f.ok(&admin, "hello", json!({}))["revision"], revision);

        // the daemon's file and the export know the new name only
        let file = f.file();
        assert!(!file.contains("performance ="), "{file}");
        assert!(file.contains("power_profile = \"keep\""), "{file}");
        let export = f.ok(&admin, "profiles.export", json!({"source": "effective"}));
        let text = export["text"].as_str().unwrap();
        assert!(!text.contains("performance ="), "{text}");
        // [default] of the declarative file, a.exe and the regex profile
        assert_eq!(
            text.matches("power_profile = \"keep\"").count(),
            2,
            "{text}"
        );
        assert_eq!(
            text.matches("power_profile = \"performance\"").count(),
            1,
            "{text}"
        );

        // a file in the older spelling is imported, one with both is not
        let import = f.ok(
            &admin,
            "profiles.import",
            json!({"text": "[games.\"d.exe\"]\nperformance = true\n[games.\"e.exe\"]\nperformance = false"}),
        );
        assert_eq!(
            import["revision"].as_u64(),
            revision.as_u64().map(|r| r + 1)
        );
        let list = f.ok(&admin, "profiles.list", json!({}));
        let of = |key: &str| {
            let profiles = list["profiles"].as_array().unwrap();
            profiles.iter().find(|p| p["key"] == key).unwrap().clone()
        };
        assert_eq!(of("d.exe")["power_profile"], "performance");
        assert_eq!(of("e.exe")["power_profile"], "keep");
        assert_eq!(
            f.fails(
                &admin,
                "profiles.import",
                json!({"text": "[default]\nperformance = true\npower_profile = \"balanced\""})
            ),
            ErrorKind::InvalidProfile
        );
    }

    #[test]
    fn a_change_is_saved_survives_a_restart_and_deleting_it_brings_the_declared_entry_back() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let wow = json!({"kind": "game", "key": "wow.exe"});
        let before = f.ok(&admin, "profiles.effective", json!({"key": "wow.exe"}));
        assert_eq!(before["name"], "World of Warcraft");
        assert_eq!(before["recognised"], true);
        assert_eq!(before["regex"], "wine");

        let set = f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "wow.exe", "name": "WoW", "x3d_mode": "frequency"}}),
        );
        assert_eq!(
            (&set["created"], &set["overrides"], &set["revision"]),
            (&json!(true), &json!(true), &json!(2))
        );
        let after = f.ok(&admin, "profiles.effective", json!({"key": "wow.exe"}));
        assert_eq!(after["name"], "WoW");
        assert_eq!(after["profile"]["x3d_mode"], "frequency");
        assert_eq!(after["why"]["fields"]["x3d_mode"], wow);

        // a daemon that starts now reads the same from the two files
        let config = f.store.load().unwrap();
        assert_eq!(config.resolve("wow.exe", None).profile.name, "WoW");

        // a declarative entry cannot be deleted, one that is nowhere is not found
        let factorio = json!({"profile": {"kind": "game", "key": "427520"}});
        assert_eq!(
            f.fails(&admin, "profiles.delete", factorio),
            ErrorKind::ReadOnly
        );
        let nothing = json!({"profile": {"kind": "game", "key": "nothing.exe"}});
        assert_eq!(
            f.fails(&admin, "profiles.delete", nothing),
            ErrorKind::NotFound
        );

        let deleted = f.ok(&admin, "profiles.delete", json!({ "profile": wow }));
        assert_eq!(deleted["uncovered"], true);
        let back = f.ok(&admin, "profiles.effective", json!({"key": "wow.exe"}));
        assert_eq!(back["name"], "World of Warcraft");
        assert!(!f.file().contains("wow.exe"), "{}", f.file());
        assert_eq!(
            f.fails(&admin, "profiles.delete", json!({ "profile": wow })),
            ErrorKind::ReadOnly
        );
    }

    #[test]
    fn a_running_game_gets_the_change_at_once_and_without_start_or_stop_command() {
        let mut f = Fixture::new(DECLARED);
        let dir_for_marks = f.dir.path().to_path_buf();
        let admin = f.admin.clone();
        let mark = |name: &str| format!("echo x >> {}", dir_for_marks.join(name).display());
        let lines = |name: &str| {
            fs::read_to_string(dir_for_marks.join(name)).map_or(0, |text| text.lines().count())
        };
        let wait = |name: &str, count: usize| {
            let end = Instant::now() + Duration::from_secs(5);
            while lines(name) < count && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "wow.exe", "start": mark("started"), "stop": mark("stopped")}}),
        );
        assert!(f.service.take_rescan());
        f.game(10, &[r"C:\Games\Wow.exe"]);
        f.daemon.tick(Instant::now());
        wait("started", 1);
        assert_eq!((f.x3d().as_str(), lines("started")), ("cache", 1));
        assert!(matches!(
            f.daemon.take_events().as_slice(),
            [Event::Started(_)]
        ));

        // what the change would do, before it is made
        let other = json!({"kind": "game", "key": "wow.exe", "x3d_mode": "frequency",
                           "start": mark("started-again"), "stop": mark("stopped")});
        let check = f.ok(&admin, "profiles.check", json!({ "profile": other }));
        assert_eq!(check["created"], false);
        assert_eq!(check["affected"][0]["key"], "wow.exe");
        assert_eq!(check["affected"][0]["before"], "x3d_mode=cache");
        assert_eq!(check["affected"][0]["after"], "x3d_mode=frequency");
        assert!(!f.service.take_rescan(), "a check changes nothing");
        assert_eq!(f.x3d(), "cache");

        f.ok(&admin, "profiles.set", json!({ "profile": other }));
        assert!(
            f.service.take_rescan(),
            "the daemon is told to scan at once"
        );
        f.daemon.tick(Instant::now());
        assert_eq!(f.x3d(), "frequency", "only what changed is written");
        assert!(matches!(
            f.daemon.take_events().as_slice(),
            [Event::Changed(_)]
        ));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            (lines("started"), lines("started-again"), lines("stopped")),
            (1, 0, 0)
        );

        // an override that makes it no game: dropped without its stop command
        let ignore =
            json!({"kind": "game", "key": "wow.exe", "ignore": true, "stop": mark("stopped")});
        let check = f.ok(&admin, "profiles.check", json!({ "profile": ignore }));
        assert_eq!(check["affected"][0]["after"], "no game any more");
        f.ok(&admin, "profiles.set", json!({ "profile": ignore }));
        f.daemon.tick(Instant::now());
        assert_eq!(
            f.x3d(),
            "frequency",
            "back to the value from before the game"
        );
        let ended = f.daemon.take_events();
        assert!(
            matches!(
                ended.as_slice(),
                [Event::Ended {
                    by_configuration: true,
                    ..
                }]
            ),
            "{ended:?}"
        );
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(lines("stopped"), 0);
    }

    #[test]
    fn what_is_not_a_valid_profile_is_refused_and_changes_nothing() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let long = "x".repeat(100_000);
        for (profile, kind) in [
            (
                json!({"kind": "regex", "name": "a", "pattern": "("}),
                ErrorKind::InvalidPattern,
            ),
            (
                json!({"kind": "regex", "name": "a", "pattern": ""}),
                ErrorKind::InvalidPattern,
            ),
            (
                json!({"kind": "regex", "name": "a", "pattern": "\\w{4000}"}),
                ErrorKind::InvalidPattern,
            ),
            (
                json!({"kind": "regex", "name": "a", "pattern": "(?!x)"}),
                ErrorKind::InvalidPattern,
            ),
            (
                json!({"kind": "regex", "name": "", "pattern": "a"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "regex", "pattern": "a"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "regex", "name": "a"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "regex", "name": "a", "pattern": "a", "priority": 1.5}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "regex", "name": "a", "pattern": "a", "priority": 9_999_999_999u64}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "regex", "name": "a", "pattern": "a", "target": "path"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "game", "key": "", "x3d_mode": "keep"}),
                ErrorKind::InvalidProfile,
            ),
            (json!({"kind": "game"}), ErrorKind::InvalidProfile),
            (json!({"kind": "game", "key": 5}), ErrorKind::InvalidProfile),
            (
                json!({"kind": "game", "key": "a", "x3d_mode": "turbo"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "game", "key": "a", "performance": "yes"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "game", "key": "a", "bogus": 1}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "game", "key": "a", "pattern": "x"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "general", "name": "x"}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "general", "ignore": true}),
                ErrorKind::InvalidProfile,
            ),
            (
                json!({"kind": "general", "force_settings": []}),
                ErrorKind::InvalidProfile,
            ),
            (json!({"kind": "builtin"}), ErrorKind::InvalidProfile),
            (json!({"x3d_mode": "keep"}), ErrorKind::InvalidProfile),
            (json!({}), ErrorKind::InvalidProfile),
        ] {
            for method in ["profiles.set", "profiles.check"] {
                let kind_found = f.fails(&admin, method, json!({ "profile": profile }));
                assert_eq!(kind_found, kind, "{method} {profile}");
            }
        }
        for (params, kind) in [
            (json!({}), ErrorKind::InvalidParams),
            (json!({"profile": "text"}), ErrorKind::InvalidParams),
            (json!({"profile": [1]}), ErrorKind::InvalidParams),
            (
                json!({"profile": {"kind": "general"}, "extra": 1}),
                ErrorKind::InvalidParams,
            ),
            (
                json!({"profile": {"kind": "general"}, "if_revision": -1}),
                ErrorKind::InvalidParams,
            ),
            (
                json!({"profile": {"kind": "general"}, "if_revision": "1"}),
                ErrorKind::InvalidParams,
            ),
            (
                json!({"profile": {"kind": "general"}, "replaces": {"kind": "game", "key": "a"}}),
                ErrorKind::InvalidParams,
            ),
            (
                json!({"profile": {"kind": "general"}, "replaces": {"kind": "nope"}}),
                ErrorKind::InvalidParams,
            ),
            (
                json!({"profile": {"kind": "game", "key": "b"}, "replaces": {"kind": "game", "key": "a"}}),
                ErrorKind::NotFound,
            ),
        ] {
            assert_eq!(
                f.fails(&admin, "profiles.set", params.clone()),
                kind,
                "{params}"
            );
        }
        // huge values are data like any other: stored, or refused, never a crash
        let big = json!({"profile": {"kind": "game", "key": long, "start": long}});
        f.ok(&admin, "profiles.check", big);
        assert_eq!(f.file(), "", "nothing was written by any of this");
        assert_eq!(f.ok(&admin, "hello", json!({}))["revision"], 1);
        assert!(f.daemon.config().state.is_empty());
    }

    #[test]
    fn a_profile_is_renamed_in_place_and_not_onto_another_one() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        for name in ["one", "two", "three"] {
            let profile = json!({"kind": "regex", "name": name, "pattern": name});
            f.ok(&admin, "profiles.set", json!({ "profile": profile }));
        }
        let renamed = f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "regex", "name": "zwei", "pattern": "2"},
                   "replaces": {"kind": "regex", "name": "two"}}),
        );
        assert_eq!(renamed["created"], false);
        // priority 0 everywhere: the daemon's file first, in its order; the new name is
        // where the old one was
        assert_eq!(
            renamed["regex_order"],
            json!(["launchers", "one", "zwei", "three", "wine"])
        );
        let onto = json!({"profile": {"kind": "regex", "name": "one", "pattern": "2"},
                          "replaces": {"kind": "regex", "name": "zwei"}});
        assert_eq!(
            f.fails(&admin, "profiles.set", onto),
            ErrorKind::InvalidProfile
        );

        f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "a.exe", "name": "A"}}),
        );
        let moved = f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "B.exe", "name": "A"},
                   "replaces": {"kind": "game", "key": "A.EXE"}}),
        );
        assert_eq!(moved["profile"]["key"], "b.exe");
        let state = &f.daemon.config().state;
        assert!(state.games.contains_key("b.exe") && !state.games.contains_key("a.exe"));
    }

    #[test]
    fn a_stale_revision_is_a_conflict() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let profile = json!({"kind": "general", "performance": true});
        let first = f.ok(
            &admin,
            "profiles.set",
            json!({"profile": profile, "if_revision": 1}),
        );
        assert_eq!(first["revision"], 2);
        let stale = json!({"profile": profile, "if_revision": 1});
        assert_eq!(f.fails(&admin, "profiles.set", stale), ErrorKind::Conflict);
        let stale = json!({"profile": {"kind": "general"}, "if_revision": 1});
        assert_eq!(
            f.fails(&admin, "profiles.delete", stale),
            ErrorKind::Conflict
        );
        let stale = json!({"text": "", "dry_run": true, "if_revision": 1});
        assert_eq!(
            f.fails(&admin, "profiles.import", stale),
            ErrorKind::Conflict
        );
        // a reload counts as well
        f.service.config_changed("reload");
        let current = json!({"profile": {"kind": "general"}, "if_revision": 3});
        assert_eq!(f.ok(&admin, "profiles.delete", current)["revision"], 4);
    }

    #[test]
    fn export_and_import_carry_profiles_between_daemons() {
        let mut f = Fixture::new(DECLARED);
        let (admin, user) = (f.admin.clone(), f.user.clone());
        f.ok(&admin, "profiles.set", json!({"profile": {"kind": "regex", "name": "mine", "pattern": "^m", "stop": "echo \"bye\""}}));
        f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "wow.exe", "name": "WoW"}}),
        );

        let state = f.ok(&user, "profiles.export", json!({}));
        assert_eq!(
            (&state["format"], &state["count"], &state["version"]),
            (&json!("toml"), &json!(2), &json!(1))
        );
        let declared = f.ok(&user, "profiles.export", json!({"source": "config"}));
        assert_eq!(declared["count"], 5);
        let effective = f.ok(&user, "profiles.export", json!({"source": "effective"}));
        assert_eq!(effective["count"], 6);
        let text = effective["text"].as_str().unwrap();
        // in the order of evaluation, and without what is not a profile
        let order: Vec<usize> = ["launchers", "mine", "wine"]
            .iter()
            .map(|name| text.find(&format!("name = \"{name}\"")).unwrap())
            .collect();
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
        assert!(
            !text.contains("grace") && !text.contains("min_uid"),
            "{text}"
        );
        let one = f.ok(
            &user,
            "profiles.export",
            json!({"profiles": [{"kind": "game", "key": "WOW.exe"}]}),
        );
        assert_eq!(one["count"], 1);
        assert!(one["text"].as_str().unwrap().contains("name = \"WoW\""));
        let missing = json!({"profiles": [{"kind": "game", "key": "nope"}]});
        assert_eq!(
            f.fails(&user, "profiles.export", missing),
            ErrorKind::NotFound
        );
        assert_eq!(
            f.fails(&user, "profiles.export", json!({"source": "x"})),
            ErrorKind::InvalidParams
        );

        // into a daemon with another declarative file
        let mut other = Fixture::new("min_uid = 0\n[games.\"old.exe\"]");
        other.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "keep.exe"}}),
        );
        other.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "wow.exe"}}),
        );
        let dry = other.ok(
            &user,
            "profiles.import",
            json!({"text": state["text"], "dry_run": true}),
        );
        assert_eq!(dry["added"], json!([{"kind": "regex", "name": "mine"}]));
        assert_eq!(dry["replaced"], json!([{"kind": "game", "key": "wow.exe"}]));
        assert_eq!(dry["removed"], json!([]));
        assert_eq!(dry["revision"], 3);
        assert!(!other.file().contains("mine"), "a dry run saves nothing");

        let merged = other.ok(&admin, "profiles.import", json!({"text": state["text"]}));
        assert_eq!(merged["revision"], 4);
        assert_eq!(merged["regex_order"], json!(["mine"]));
        let config = other.daemon.config();
        assert!(config.state.games.contains_key("keep.exe"));
        assert_eq!(config.state.games["wow.exe"].name, "WoW");
        assert_eq!(
            config.state.regex[0].layer.stop.as_deref(),
            Some("echo \"bye\"")
        );

        // replace: exactly what is imported; keys that are no profiles are named and left out
        let whole = "poll_interval = 1\nforce_settings = [\"x3d_mode\"]\n[default]\nx3d_mode = \"keep\"\n[games.9]";
        let replaced = other.ok(
            &admin,
            "profiles.import",
            json!({"text": whole, "mode": "replace"}),
        );
        assert_eq!(
            replaced["ignored"],
            json!(["poll_interval", "force_settings"])
        );
        assert_eq!(
            replaced["added"],
            json!([{"kind": "general"}, {"kind": "game", "key": "9"}])
        );
        assert_eq!(replaced["removed"].as_array().unwrap().len(), 3);
        let config = other.daemon.config();
        assert_eq!(
            references(&config.state),
            [Reference::General, Reference::Game("9".to_string())]
        );
        assert!(config.force_settings.is_empty(), "stays declarative");
        assert_eq!(config.poll_interval, Duration::from_secs(3));

        for (text, kind) in [
            (json!("[games.1\n"), ErrorKind::InvalidProfile),
            (json!("version = 99"), ErrorKind::InvalidProfile),
            (
                json!("[[regex]]\nname = \"a\"\npattern = '('"),
                ErrorKind::InvalidProfile,
            ),
            (json!("[games.1]\nbogus = 1"), ErrorKind::InvalidProfile),
            (json!("\u{0}\u{1}\u{2}"), ErrorKind::InvalidProfile),
            (json!(7), ErrorKind::InvalidParams),
            (Value::Null, ErrorKind::InvalidParams),
        ] {
            let params = json!({"text": text, "mode": "replace"});
            assert_eq!(
                other.fails(&admin, "profiles.import", params.clone()),
                kind,
                "{params}"
            );
        }
        assert_eq!(
            other.fails(
                &admin,
                "profiles.import",
                json!({"text": "", "mode": "both"})
            ),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            references(&other.daemon.config().state).len(),
            2,
            "all or nothing"
        );
    }

    #[test]
    fn a_broken_file_of_the_daemon_is_only_ever_replaced_as_a_whole() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let path = f.dir.path().join("profiles.toml");
        fs::write(&path, "[games.1\nbroken").unwrap();
        let config = f.store.load().unwrap();
        f.daemon.set_config(config);
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert!(list["sources"]["state"]["error"]
            .as_str()
            .unwrap()
            .contains("profiles.toml"));
        assert_eq!(list["sources"]["state"]["present"], true);

        let profile = json!({"profile": {"kind": "general"}});
        assert_eq!(
            f.fails(&admin, "profiles.set", profile.clone()),
            ErrorKind::StateInvalid
        );
        assert_eq!(
            f.fails(&admin, "profiles.delete", profile.clone()),
            ErrorKind::StateInvalid
        );
        assert_eq!(
            f.fails(&admin, "profiles.import", json!({"text": "[games.1]"})),
            ErrorKind::StateInvalid
        );
        assert_eq!(f.file(), "[games.1\nbroken", "left as it is");
        f.ok(&admin, "profiles.check", profile.clone());

        f.ok(
            &admin,
            "profiles.import",
            json!({"text": "[games.1]", "mode": "replace"}),
        );
        assert!(f.file().contains("[games.1]"));
        let list = f.ok(&admin, "profiles.list", json!({}));
        assert_eq!(list["sources"]["state"]["error"], Value::Null);
        f.ok(&admin, "profiles.set", profile);
    }

    #[test]
    fn a_file_that_cannot_be_written_fails_the_request_and_changes_nothing() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        f.store = Store::new(
            Some(
                f.dir
                    .path()
                    .join("config.toml")
                    .to_str()
                    .unwrap()
                    .to_string(),
            ),
            &f.dir.path().join("no-such-directory"),
        );
        let profile = json!({"profile": {"kind": "general", "performance": true}});
        assert_eq!(
            f.fails(&admin, "profiles.set", profile),
            ErrorKind::StorageFailed
        );
        assert!(f.daemon.config().state.is_empty());
        assert_eq!(f.ok(&admin, "hello", json!({}))["revision"], 1);
        assert!(!f.service.take_rescan());
    }

    #[test]
    fn an_app_steam_calls_an_application_is_listed_with_that_reason() {
        let mut f = Fixture::new(DECLARED);
        let user = f.owner.clone();
        let home = f.dir.path().join("home");
        let cache = home.join(".local/share/Steam/appcache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(
            cache.join("appinfo.vdf"),
            crate::steamapps::fixture::single(40, &[(431960, Some("Application"))]),
        )
        .unwrap();
        f.daemon
            .set_steam_apps(crate::steamapps::SteamApps::with_homes(move |_| {
                Some(home.clone())
            }));
        f.game(
            20,
            &[
                "reaper",
                "SteamLaunch",
                "AppId=431960",
                "--",
                "/x/wallpaper",
            ],
        );
        f.daemon.tick(Instant::now());
        let all = f.ok(&user, "processes.list", json!({"games_only": true}));
        let game = &all["processes"][0]["game"];
        assert_eq!(
            (
                &game["key"],
                &game["by"],
                &game["ignored"],
                &game["steam_type"],
                &game["running"]
            ),
            (
                &json!("431960"),
                &json!("steam"),
                &json!(true),
                &json!("Application"),
                &json!(false)
            )
        );
        assert!(f.daemon.active_keys().is_empty());
    }

    #[test]
    fn the_games_seen_starting_are_listed_and_can_be_forgotten() {
        let mut f = Fixture::new(DECLARED);
        let (admin, user) = (f.admin.clone(), f.owner.clone());
        assert_eq!(f.ok(&user, "games.seen", json!({}))["games"], json!([]));
        // a game with a profile, one only a regex profile names, and one that is ignored
        f.game(10, &[r"C:\Games\Wow.exe", "-launcherlogin"]);
        f.game(14, &[r"C:\Other\Hots.exe"]);
        f.game(12, &[r"C:\Battle.net\Agent.exe"]);
        f.game(
            11,
            &[
                "reaper",
                "SteamLaunch",
                "AppId=427520",
                "--",
                "/games/factorio",
            ],
        );
        // and the install scripts of a Steam game
        f.game(
            15,
            &["reaper", "SteamLaunch", "AppId=9", "Install=1", "--", "x"],
        );
        f.daemon.tick(Instant::now());
        let seen = f.ok(&user, "games.seen", json!({}));
        assert_eq!(seen["limit"], 500);
        let games = seen["games"].as_array().unwrap();
        let keys: BTreeMap<&str, &Value> = games
            .iter()
            .map(|game| (game["key"].as_str().unwrap(), game))
            .collect();
        assert_eq!(
            keys.keys().copied().collect::<Vec<_>>(),
            ["427520", "hots.exe", "wow.exe"]
        );
        let wow = keys["wow.exe"];
        assert_eq!(
            (
                &wow["kind"],
                &wow["by"],
                &wow["regex"],
                &wow["has_profile"],
                &wow["running"]
            ),
            (
                &json!("program"),
                &json!("profile"),
                &json!("wine"),
                &json!(true),
                &json!(true)
            )
        );
        assert_eq!((&wow["starts"], &wow["uid"]), (&json!(1), &json!(user.uid)));
        assert_eq!(wow["first_seen"], wow["last_seen"]);
        let hots = keys["hots.exe"];
        assert_eq!(
            (
                &hots["by"],
                &hots["regex"],
                &hots["has_profile"],
                &hots["name"]
            ),
            (
                &json!("regex"),
                &json!("wine"),
                &json!(false),
                &json!("hots.exe")
            )
        );
        let factorio = keys["427520"];
        assert_eq!(
            (&factorio["kind"], &factorio["by"], &factorio["name"]),
            (&json!("steam"), &json!("steam"), &json!("Factorio"))
        );
        assert_eq!(
            (&wow["ignored"], &hots["ignored"], &factorio["ignored"]),
            (&json!(false), &json!(false), &json!(false))
        );
        // "Ignore" in the window: a game profile with ignore = true. The game stays on the
        // list, has a profile now and says that it is ignored
        f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "hots.exe", "ignore": true}}),
        );
        let seen = f.ok(&user, "games.seen", json!({}));
        let hots = seen["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["key"] == "hots.exe")
            .unwrap();
        assert_eq!(
            (&hots["has_profile"], &hots["ignored"]),
            (&json!(true), &json!(true))
        );
        // forgetting takes the privilege, and a request that makes sense
        for bad in [
            json!({}),
            json!({"keys": []}),
            json!({"keys": "wow.exe"}),
            json!({"keys": [1]}),
            json!({"keys": [""]}),
            json!({"keys": ["a"], "x": 1}),
        ] {
            assert_eq!(
                f.fails(&admin, "games.forget", bad),
                ErrorKind::InvalidParams
            );
        }
        let forgotten = f.ok(
            &admin,
            "games.forget",
            json!({"keys": ["Hots.exe", "nothing"]}),
        );
        assert_eq!(forgotten, json!({"forgotten": ["hots.exe"]}));
        let keys: Vec<Value> = f.ok(&user, "games.seen", json!({}))["games"]
            .as_array()
            .unwrap()
            .iter()
            .map(|game| game["key"].clone())
            .collect();
        assert_eq!(keys.len(), 2);
        assert!(!keys.contains(&json!("hots.exe")));
    }

    #[test]
    fn processes_are_listed_with_the_profile_that_decides() {
        let mut f = Fixture::new(DECLARED);
        // `user` here is the owner of the processes, see `Fixture::owner`
        let (admin, user, stranger) = (f.admin.clone(), f.owner.clone(), f.stranger.clone());
        assert_ne!(stranger.uid, user.uid);
        f.game(10, &[r"C:\Games\Wow.exe", "-launcherlogin"]);
        f.game(
            11,
            &[
                "reaper",
                "SteamLaunch",
                "AppId=427520",
                "--",
                "/games/factorio",
            ],
        );
        f.game(12, &[r"C:\Battle.net\Agent.exe"]);
        f.game(13, &["/usr/bin/bash", "-l"]);
        f.game(14, &[r"C:\Other\Hots.exe"]);
        let long = "a".repeat(5000);
        f.game(15, &["/usr/bin/long", &long]);
        f.daemon.tick(Instant::now());

        let all = f.ok(&user, "processes.list", json!({}));
        assert_eq!(
            (&all["total"], &all["truncated"]),
            (&json!(6), &json!(false))
        );
        let by_pid = |list: &Value, pid: u64| -> Value {
            let processes = list["processes"].as_array().unwrap();
            processes.iter().find(|p| p["pid"] == pid).unwrap().clone()
        };
        let wow = by_pid(&all, 10);
        assert_eq!(wow["name"], "wow.exe");
        assert_eq!(wow["cmdline"], r"C:\Games\Wow.exe -launcherlogin");
        assert_eq!(
            wow["game"],
            json!({"key": "wow.exe", "by": "profile", "regex": "wine", "ignored": false,
                   "steam_type": null, "title": null, "running": true,
                   "layers": [{"kind": "general"}, {"kind": "regex", "name": "wine"}, {"kind": "game", "key": "wow.exe"}]})
        );
        let steam = by_pid(&all, 11);
        assert_eq!(
            (
                &steam["game"]["by"],
                &steam["game"]["key"],
                &steam["game"]["regex"]
            ),
            (&json!("steam"), &json!("427520"), &Value::Null)
        );
        let agent = by_pid(&all, 12);
        assert_eq!(
            (
                &agent["game"]["by"],
                &agent["game"]["ignored"],
                &agent["game"]["running"]
            ),
            (&json!("regex"), &json!(true), &json!(false))
        );
        assert_eq!(agent["game"]["regex"], "launchers");
        assert_eq!(by_pid(&all, 13)["game"], Value::Null);
        assert_eq!(by_pid(&all, 14)["game"]["by"], "regex");
        let cut = by_pid(&all, 15);
        assert_eq!(cut["cmdline_truncated"], true);
        assert_eq!(
            cut["cmdline"].as_str().unwrap().chars().count(),
            SHOWN_CMDLINE
        );

        let games = f.ok(
            &user,
            "processes.list",
            json!({"games_only": true, "limit": 2}),
        );
        assert_eq!(
            (&games["total"], &games["truncated"]),
            (&json!(4), &json!(true))
        );
        assert_eq!(games["processes"].as_array().unwrap().len(), 2);
        for bad in [
            json!({"limit": 0}),
            json!({"limit": 2001}),
            json!({"limit": "2"}),
            json!({"games_only": 1}),
        ] {
            assert_eq!(
                f.fails(&user, "processes.list", bad),
                ErrorKind::InvalidParams
            );
        }

        // someone else's processes: only for who may write
        assert_eq!(f.ok(&stranger, "processes.list", json!({}))["total"], 0);
        assert_eq!(
            f.ok(&stranger, "regex.test", json!({"pattern": "."}))["total"],
            0
        );
        assert_eq!(
            f.fails(&stranger, "profiles.effective", json!({"pid": 10})),
            ErrorKind::NotFound
        );
        let mut wheel = stranger.clone();
        wheel.groups.push(WHEEL);
        assert_eq!(f.ok(&wheel, "processes.list", json!({}))["total"], 6);
        assert_eq!(
            f.ok(&admin, "profiles.effective", json!({"pid": 10}))["running"],
            true
        );
        assert_eq!(
            f.fails(&admin, "profiles.effective", json!({"pid": 999})),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn a_pattern_is_tried_against_the_running_processes_within_limits() {
        let mut f = Fixture::new(DECLARED);
        // the owner of the processes, see `Fixture::owner`
        let user = f.owner.clone();
        f.game(10, &[r"C:\Games\Wow.exe", "-launcherlogin"]);
        f.game(11, &[r"C:\Games\WowClassic.exe"]);
        f.game(12, &["/usr/bin/bash", "-c", "echo wow"]);

        let found = f.ok(&user, "regex.test", json!({"pattern": "^WOW"}));
        assert_eq!(
            (&found["total"], &found["scanned"], &found["truncated"]),
            (&json!(2), &json!(3), &json!(false))
        );
        assert_eq!(found["matches"][0]["pid"], 10);
        assert_eq!(found["matches"][0]["game"]["key"], "wow.exe");
        // the command line is another target
        let line = f.ok(
            &user,
            "regex.test",
            json!({"pattern": "echo wow$", "target": "cmdline"}),
        );
        assert_eq!(line["matches"][0]["pid"], 12);
        assert_eq!(line["total"], 1);
        let limited = f.ok(&user, "regex.test", json!({"pattern": ".", "limit": 1}));
        assert_eq!(
            (&limited["total"], &limited["truncated"]),
            (&json!(3), &json!(true))
        );
        assert_eq!(limited["matches"].as_array().unwrap().len(), 1);
        assert_eq!(
            f.ok(&user, "regex.test", json!({"pattern": "^nothing$"}))["total"],
            0
        );

        let error = f
            .call(&user, "regex.test", json!({"pattern": "(wow"}))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidPattern);
        assert!(
            error.message.starts_with("invalid pattern"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("unclosed group"),
            "{}",
            error.message
        );
        let long = "a".repeat(MAX_PATTERN + 1);
        for (params, kind) in [
            (json!({"pattern": long}), ErrorKind::InvalidPattern),
            (json!({"pattern": "\\w{4000}"}), ErrorKind::InvalidPattern),
            (json!({"pattern": ""}), ErrorKind::InvalidPattern),
            (json!({"pattern": "(a*)*\\1"}), ErrorKind::InvalidPattern),
            (json!({}), ErrorKind::InvalidParams),
            (json!({"pattern": 1}), ErrorKind::InvalidParams),
            (
                json!({"pattern": "a", "target": "path"}),
                ErrorKind::InvalidParams,
            ),
            (
                json!({"pattern": "a", "limit": 501}),
                ErrorKind::InvalidParams,
            ),
        ] {
            assert_eq!(
                f.fails(&user, "regex.test", params.clone()),
                kind,
                "{params}"
            );
        }
        // a pattern that is slow with a backtracking engine is not slow here, and a pattern at
        // the limit against a long command line ends in time
        let args: Vec<String> = (0..200).map(|_| "a".repeat(1000)).collect();
        let argv: Vec<&str> = std::iter::once("/bin/x")
            .chain(args.iter().map(String::as_str))
            .collect();
        f.game(13, &argv);
        f.service.procs = None;
        let began = Instant::now();
        let evil = f.ok(
            &user,
            "regex.test",
            json!({"pattern": "(a+)+(a|aa)+$", "target": "cmdline"}),
        );
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(evil["total"], 1);
    }

    const FREE: &str = r#"
        grace = 0
        min_uid = 0
        [default.sysctl]
        "vm.compaction_proactiveness" = 0
        [games."Wow.exe"]
        name = "World of Warcraft"
        [games."Wow.exe".sysfs]
        "/sys/kernel/mm/transparent_hugepage/enabled" = "always"
    "#;
    const THP: &str = "/sys/kernel/mm/transparent_hugepage/enabled";

    #[test]
    fn free_settings_are_shown_with_their_choices_and_what_they_are_for() {
        let declared = format!(
            "{FREE}\n[descriptions]\n\"vm.compaction_proactiveness\" = \"Off while playing\"\n\
             [games.\"other.exe\".sysctl]\n\"vm.compaction_proactiveness\" = 10"
        );
        let mut f = Fixture::new(&declared);
        let user = f.user.clone();
        let list = f.ok(&user, "profiles.list", json!({}));
        let profiles = list["profiles"].as_array().unwrap();
        assert_eq!(
            profiles[0]["sysctl"],
            json!({"vm.compaction_proactiveness": "0"})
        );
        let wow = profiles.iter().find(|p| p["key"] == "wow.exe").unwrap();
        assert_eq!(wow["sysfs"], json!({THP: "always"}));
        assert!(profiles[0].get("sysfs").is_none());
        let compaction = &list["free"]["vm.compaction_proactiveness"];
        assert_eq!(compaction["kind"], "sysctl");
        assert_eq!(compaction["values"], json!(["0", "10"]));
        assert_eq!(compaction["description"], "Off while playing");
        assert!(compaction["about"]
            .as_str()
            .unwrap()
            .starts_with("How eagerly"));
        assert_eq!(
            compaction["docs"],
            "https://docs.kernel.org/admin-guide/sysctl/vm.html#compaction-proactiveness"
        );
        let thp = &list["free"][THP];
        assert_eq!(
            (
                &thp["kind"],
                &thp["values"],
                &thp["docs"],
                &thp["description"]
            ),
            (
                &json!("sysfs"),
                &json!(["always"]),
                &Value::Null,
                &Value::Null
            )
        );
        assert_eq!(
            thp["sources"][0]["url"],
            "https://docs.kernel.org/admin-guide/mm/transhuge.html#global-thp-controls"
        );
    }

    #[test]
    fn what_cannot_be_used_here_is_said_before_a_game_wants_it() {
        let declared = format!("{FREE}\n[games.\"other.exe\".sysctl]\n\"vm.not_here\" = 1");
        let mut f = Fixture::new(&declared);
        let user = f.user.clone();
        let list = f.ok(&user, "profiles.list", json!({}));
        assert_eq!(
            list["free"]["vm.not_here"]["unavailable"],
            "there is no such file here"
        );
        assert_eq!(list["free"][THP]["unavailable"], Value::Null);
        let hardware = f.ok(&user, "hardware", json!({}));
        assert_eq!(
            hardware["free"],
            json!({"vm.not_here": "there is no such file here"})
        );
    }

    #[test]
    fn through_the_socket_a_profile_names_a_file_once() {
        let declared = r#"
            [games."first.exe".sysfs]
            "/sys/block/sda/queue/scheduler" = "none"
            [games."second.exe".sysfs]
            "/sys/class/block/sda/queue/scheduler" = "kyber"
        "#;
        let mut f = Fixture::new(declared);
        let sys = f.dir.path().join("free/sys");
        let queue = sys.join("devices/pci0/block/sda/queue");
        fs::create_dir_all(&queue).unwrap();
        fs::write(queue.join("scheduler"), "[mq-deadline] kyber none\n").unwrap();
        fs::create_dir_all(sys.join("block")).unwrap();
        fs::create_dir_all(sys.join("class/block")).unwrap();
        std::os::unix::fs::symlink("../devices/pci0/block/sda", sys.join("block/sda")).unwrap();
        std::os::unix::fs::symlink("../../devices/pci0/block/sda", sys.join("class/block/sda"))
            .unwrap();
        let config = f.store.load().unwrap();
        f.daemon.set_config(config);
        let admin = f.admin.clone();
        let both = json!({"kind": "game", "key": "wow.exe", "sysfs": {
            "/sys/block/sda/queue/scheduler": "none",
            "/sys/class/block/sda/queue/scheduler": "kyber",
        }});
        let wanted = "lead to the same file here (/sys/devices/pci0/block/sda/queue/scheduler); \
                      a profile names a file once";
        for method in ["profiles.set", "profiles.check"] {
            let error = f
                .call(&admin, method, json!({"profile": both}))
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidProfile, "{method}");
            assert!(error.message.contains(wanted), "{}", error.message);
        }
        let text = "[games.\"wow.exe\".sysfs]\n\"/sys/block/sda/queue/scheduler\" = \"none\"\n\
                    \"/sys/class/block/sda/queue/scheduler\" = \"kyber\"";
        for params in [
            json!({"text": text}),
            json!({"text": text, "dry_run": true}),
        ] {
            let error = f.call(&admin, "profiles.import", params).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidProfile);
            assert!(
                error.message.starts_with("games.wow.exe: sysfs"),
                "{}",
                error.message
            );
            assert!(error.message.contains(wanted), "{}", error.message);
        }
        assert_eq!(f.file(), "", "nothing was saved");
        // either way alone is fine
        let one = json!({"kind": "game", "key": "wow.exe",
            "sysfs": {"/sys/class/block/sda/queue/scheduler": "kyber"}});
        f.ok(&admin, "profiles.set", json!({"profile": one}));
    }

    #[test]
    fn a_free_setting_not_offered_for_a_while_stays_in_the_file() {
        let mut f = Fixture::new(FREE);
        let admin = f.admin.clone();
        let config = f.dir.path().join("config.toml");
        let wow = json!({"kind": "game", "key": "wow.exe",
            "sysctl": {"vm.compaction_proactiveness": "0"}});
        let reload = |f: &mut Fixture, text: &str| {
            fs::write(&config, text).unwrap();
            let loaded = f.store.load().unwrap();
            f.daemon.set_config(loaded);
        };
        let chosen = |f: &Fixture| f.daemon.config().state.games["wow.exe"].layer.free.len();
        f.ok(&admin, "profiles.set", json!({"profile": wow}));
        assert_eq!(chosen(&f), 1);
        reload(&mut f, "");
        assert_eq!(chosen(&f), 0, "not in use");
        // another profile, this one, and one that comes and goes: each writes the file
        for profile in [
            json!({"kind": "game", "key": "other.exe"}),
            json!({"kind": "game", "key": "wow.exe", "name": "WoW"}),
        ] {
            f.ok(&admin, "profiles.set", json!({"profile": profile}));
            assert!(f.file().contains("compaction_proactiveness"));
        }
        let text = json!({"text": "[games.third]"});
        f.ok(&admin, "profiles.import", text);
        let third = json!({"profile": {"kind": "game", "key": "third"}});
        f.ok(&admin, "profiles.delete", third);
        assert_eq!(chosen(&f), 0, "still not in use");
        reload(&mut f, FREE);
        assert_eq!(chosen(&f), 1);
        // what is replaced or deleted is gone for good
        reload(&mut f, "");
        let text = json!({"text": "[games.\"wow.exe\"]", "mode": "replace"});
        f.ok(&admin, "profiles.import", text);
        assert!(!f.file().contains("compaction_proactiveness"));
    }

    #[test]
    fn an_import_that_would_hold_up_the_daemon_is_refused() {
        let mut f = Fixture::new(DECLARED);
        let user = f.user.clone();
        let rules = |count: usize, pattern: &str| -> String {
            (0..count)
                .map(|n| format!("[[regex]]\nname = \"r{n}\"\npattern = '{pattern}'\n"))
                .collect()
        };
        let began = Instant::now();
        for text in [rules(1000, r"\w{9}"), rules(500, r"\w{35}\w{35}")] {
            let params = json!({"text": text, "dry_run": true});
            let error = f.call(&user, "profiles.import", params).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidProfile, "{}", error.message);
        }
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        let params = json!({"text": rules(200, "^a$"), "dry_run": true});
        f.ok(&user, "profiles.import", params);
    }

    #[test]
    fn a_test_of_a_pattern_looks_at_the_start_of_a_command_line() {
        assert_eq!(start_of("abc".to_string()), "abc");
        let long = "ä".repeat(MAX_TESTED);
        assert_eq!(start_of(format!("a{long}")).len(), MAX_TESTED - 1);
    }

    #[test]
    fn through_the_socket_a_free_setting_is_a_choice_among_the_declared_values() {
        let mut f = Fixture::new(FREE);
        let admin = f.admin.clone();
        let refused = |f: &mut Fixture, method: &str, params: Value, wanted: &str| {
            let error = f.call(&admin, method, params.clone()).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidProfile, "{method} {params}");
            assert!(error.message.contains(wanted), "{}", error.message);
            assert!(
                error.message.contains(config::CHOICES_ONLY),
                "{}",
                error.message
            );
        };
        // a setting the declarative file does not name: never, not even "keep"
        for profile in [
            json!({"kind": "game", "key": "wow.exe", "sysctl": {"vm.swappiness": "10"}}),
            json!({"kind": "game", "key": "wow.exe", "sysctl": {"vm.swappiness": "keep"}}),
            json!({"kind": "general", "sysfs": {"/sys/kernel/mm/ksm/run": "1"}}),
        ] {
            for method in ["profiles.set", "profiles.check"] {
                refused(
                    &mut f,
                    method,
                    json!({"profile": profile}),
                    "does not name this setting",
                );
            }
        }
        // a value it does not give that setting
        for profile in [
            json!({"kind": "game", "key": "wow.exe", "sysfs": {THP: "never"}}),
            json!({"kind": "regex", "name": "w", "pattern": "x", "sysctl": {"vm.compaction_proactiveness": "5"}}),
        ] {
            for method in ["profiles.set", "profiles.check"] {
                refused(&mut f, method, json!({"profile": profile}), "offers");
            }
        }
        for text in [
            "[games.1.sysctl]\n\"vm.swappiness\" = 1",
            "[default]\nsysfs = { \"/sys/kernel/mm/transparent_hugepage/enabled\" = \"never\" }",
        ] {
            for params in [
                json!({"text": text}),
                json!({"text": text, "dry_run": true}),
                json!({"text": text, "mode": "replace"}),
            ] {
                refused(&mut f, "profiles.import", params, "");
            }
        }
        assert_eq!(f.file(), "", "nothing was saved");

        // a declared value, "keep" and leaving it out are fine, and they are saved
        f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "wow.exe", "name": "WoW",
                               "sysfs": {THP: "keep"}, "sysctl": {"vm.compaction_proactiveness": "0"}}}),
        );
        f.ok(
            &admin,
            "profiles.import",
            json!({"text": "[games.\"new.exe\".sysfs]\n\"/sys/kernel/mm/transparent_hugepage/enabled\" = \"always\""}),
        );
        let file = f.file();
        assert!(file.contains("vm.compaction_proactiveness"), "{file}");
        assert!(
            file.contains(r#""/sys/kernel/mm/transparent_hugepage/enabled" = "keep""#),
            "{file}"
        );
        let wow = f.ok(&admin, "profiles.effective", json!({"key": "wow.exe"}));
        // the override replaces the declarative entry as a whole: "keep" stands, not "always"
        assert!(wow["profile"].get("sysfs").is_none(), "{wow}");
        assert_eq!(
            wow["profile"]["sysctl"],
            json!({"vm.compaction_proactiveness": "0"})
        );
        let new = f.ok(&admin, "profiles.effective", json!({"key": "new.exe"}));
        assert_eq!(new["profile"]["sysfs"], json!({THP: "always"}));
        // and an export carries them to a daemon whose declarative file offers the same
        let export = f.ok(&admin, "profiles.export", json!({}));
        let text = export["text"].as_str().unwrap();
        assert!(text.contains("sysfs"), "{text}");
        let mut other = Fixture::new(FREE);
        other.ok(
            &admin,
            "profiles.import",
            json!({"text": text, "mode": "replace"}),
        );
        assert_eq!(
            other.daemon.config().state.games,
            f.daemon.config().state.games
        );
        // ... and not to one that does not
        let mut bare = Fixture::new("min_uid = 0");
        let error = bare
            .call(&admin, "profiles.import", json!({"text": text}))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidProfile);
    }

    #[cfg(not(feature = "measure"))]
    #[test]
    fn without_the_feature_measure_there_are_no_overrides() {
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        f.game(10, &[r"C:\Games\Wow.exe"]);
        f.daemon.tick(Instant::now());
        for method in ["overrides.set", "overrides.clear"] {
            let params = json!({"game": "wow.exe", "settings": {"x3d_mode": "frequency"}});
            assert_eq!(f.fails(&admin, method, params), ErrorKind::MethodNotFound);
        }
        let status = f.ok(&admin, "status", json!({}));
        assert!(status["games"][0].get("override").is_none(), "{status}");
    }

    #[cfg(feature = "measure")]
    #[test]
    fn an_override_is_for_writers_holds_for_its_connection_and_shows_in_the_status() {
        let mut f = Fixture::new(FREE);
        let (admin, user) = (f.admin.clone(), f.user.clone());
        let other = Peer {
            connection: 99,
            ..admin.clone()
        };
        let set = |game: &str, settings: Value| json!({"game": game, "settings": settings});
        // only who may change profiles; that is checked before anything else
        assert_eq!(
            f.fails(&user, "overrides.set", set("nothing", json!({"x": 1}))),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            f.fails(&user, "overrides.clear", json!({})),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            f.fails(
                &admin,
                "overrides.set",
                set("wow.exe", json!({"x3d_mode": "cache"}))
            ),
            ErrorKind::NotFound
        );
        f.game(10, &[r"C:\Games\Wow.exe"]);
        f.daemon.tick(Instant::now());
        f.daemon.take_events();
        assert_eq!(f.x3d(), "cache");

        // settings only, at least one, and free ones among the declared values
        for (settings, kind) in [
            (json!({}), ErrorKind::InvalidProfile),
            (json!({"start": "true"}), ErrorKind::InvalidProfile),
            (json!({"ignore": true}), ErrorKind::InvalidProfile),
            (json!({"inhibit_idle": true}), ErrorKind::InvalidProfile),
            (json!({"x3d_mode": "fast"}), ErrorKind::InvalidProfile),
            (json!({"bogus": 1}), ErrorKind::InvalidProfile),
            (json!({"sysfs": {THP: "never"}}), ErrorKind::InvalidProfile),
            (
                json!({"sysfs": {"/sys/kernel/other": "1"}}),
                ErrorKind::InvalidProfile,
            ),
        ] {
            assert_eq!(
                f.fails(&admin, "overrides.set", set("wow.exe", settings.clone())),
                kind,
                "{settings}"
            );
        }
        assert_eq!(
            f.fails(
                &admin,
                "overrides.set",
                json!({"game": "wow.exe", "settings": {"x3d_mode": "cache"}, "ttl": 0})
            ),
            ErrorKind::InvalidParams
        );
        // the machine has no split-lock setting here
        assert_eq!(
            f.fails(
                &admin,
                "overrides.set",
                set("Wow.exe", json!({"disable_split_lock": true}))
            ),
            ErrorKind::NotWritten
        );

        let answer = f.ok(
            &admin,
            "overrides.set",
            json!({"game": "Wow.exe", "settings": {"x3d_mode": "frequency", "sysfs": {THP: "keep"}}, "ttl": 60}),
        );
        assert_eq!(answer["game"], "wow.exe");
        assert_eq!(answer["name"], "World of Warcraft (wow.exe)");
        assert_eq!(answer["wants"], json!({"x3d_mode": "frequency", THP: null}));
        assert_eq!(
            answer["settings"],
            json!({"x3d_mode": "frequency", "sysfs": {THP: "keep"}})
        );
        assert!(f.service.take_rescan());
        f.daemon.tick(Instant::now());
        assert_eq!(f.x3d(), "frequency");
        assert!(matches!(
            f.daemon.take_events().as_slice(),
            [Event::Changed(game)] if game.temporary.is_some()
        ));
        let status = f.ok(&user, "status", json!({}));
        let held = &status["games"][0]["override"];
        assert_eq!(held["describe"], format!("x3d_mode=frequency, {THP}=keep"));
        assert_eq!(held["settings"]["x3d_mode"], "frequency");
        assert_eq!(status["settings"][THP]["current"], "madvise");

        // another connection waits; the same one switches
        assert_eq!(
            f.fails(
                &other,
                "overrides.set",
                set("wow.exe", json!({"x3d_mode": "cache"}))
            ),
            ErrorKind::Busy
        );
        f.ok(
            &admin,
            "overrides.set",
            set("wow.exe", json!({"x3d_mode": "cache"})),
        );
        f.daemon.tick(Instant::now());
        assert_eq!(f.x3d(), "cache");
        f.ok(
            &admin,
            "overrides.set",
            set("wow.exe", json!({"x3d_mode": "frequency"})),
        );
        f.daemon.tick(Instant::now());
        assert_eq!(f.x3d(), "frequency");

        // the connection of another client closes: nothing happens
        f.service.take_rescan();
        let mut context = Context {
            daemon: &mut f.daemon,
            store: &mut f.store,
            hardware: &mut f.hardware,
            scx: &mut f.scx,
        };
        f.service.closed(&mut context, vec![99]);
        assert!(!f.service.take_rescan());
        // its own closes: the profile applies again with the next scan
        let mut context = Context {
            daemon: &mut f.daemon,
            store: &mut f.store,
            hardware: &mut f.hardware,
            scx: &mut f.scx,
        };
        f.service.closed(&mut context, vec![admin.connection]);
        assert!(f.service.take_rescan());
        f.daemon.tick(Instant::now());
        assert_eq!(f.x3d(), "cache");
        assert!(f.ok(&user, "status", json!({}))["games"][0]
            .get("override")
            .is_none());

        // clear: this connection's, or one game's
        f.ok(
            &admin,
            "overrides.set",
            set("wow.exe", json!({"x3d_mode": "frequency"})),
        );
        assert_eq!(
            f.ok(&other, "overrides.clear", json!({}))["cleared"],
            json!([])
        );
        assert_eq!(
            f.ok(&other, "overrides.clear", json!({"game": "WOW.EXE"}))["cleared"],
            json!(["wow.exe"])
        );
        f.daemon.tick(Instant::now());
        assert_eq!(f.x3d(), "cache");
        // nothing of it went into the configuration
        assert_eq!(f.file(), "");
        assert_eq!(f.ok(&user, "hello", json!({}))["revision"], 1);
    }

    #[test]
    fn the_status_shows_free_settings_with_their_current_value() {
        let mut f = Fixture::new(FREE);
        let user = f.user.clone();
        f.daemon.tick(Instant::now());
        let status = f.ok(&user, "status", json!({}));
        assert_eq!(status["settings"][THP]["current"], "madvise");
        assert_eq!(
            status["settings"]["vm.compaction_proactiveness"]["current"],
            "20"
        );
        assert_eq!(status["settings"][THP]["support"], Value::Null);

        f.game(800, &[r"C:\Wow.exe"]);
        f.daemon.tick(Instant::now());
        f.service.current = None;
        let status = f.ok(&user, "status", json!({}));
        let thp = &status["settings"][THP];
        assert_eq!(
            (&thp["current"], &thp["set"], &thp["restore"]),
            (&json!("always"), &json!("always"), &json!("madvise"))
        );
        assert!(
            status["games"][0]["profile"]
                .as_str()
                .unwrap()
                .contains("vm.compaction_proactiveness=0"),
            "{status}"
        );
    }

    #[test]
    fn the_effective_profile_is_answered_for_keys_and_command_lines() {
        let mut f = Fixture::new(DECLARED);
        let user = f.user.clone();
        // a Steam game that is not running: regex profiles see its reaper
        let factorio = f.ok(&user, "profiles.effective", json!({"key": "427520"}));
        assert_eq!(
            (
                &factorio["recognised"],
                &factorio["running"],
                &factorio["regex"]
            ),
            (&json!(true), &json!(false), &Value::Null)
        );
        assert_eq!(
            factorio["profile"],
            json!({"x3d_mode": "frequency", "disable_split_lock": false, "power_profile": "keep", "scx_scheduler": "keep", "scx_mode": "auto", "inhibit_idle": false, "nice": "keep", "cpu_weight": "keep", "io_priority": "keep", "pin_cores": "keep", "start": "", "stop": ""})
        );
        assert_eq!(factorio["describe"], "x3d_mode=frequency");
        // a program nothing knows: what it would get
        let unknown = f.ok(&user, "profiles.effective", json!({"key": "native-game"}));
        assert_eq!(
            (&unknown["recognised"], &unknown["ignore"]),
            (&json!(false), &json!(false))
        );
        assert_eq!(unknown["why"]["layers"], json!([{"kind": "general"}]));
        // a launcher: a regex profile says it is none
        let agent = f.ok(&user, "profiles.effective", json!({"key": "Agent.exe"}));
        assert_eq!(
            (&agent["recognised"], &agent["ignore"], &agent["regex"]),
            (&json!(true), &json!(true), &json!("launchers"))
        );
        // by command line
        let by_line = f.ok(
            &user,
            "profiles.effective",
            json!({"key": "hots.exe", "argv": ["wine", "C:\\Hots.exe"]}),
        );
        assert_eq!(by_line["regex"], "wine");
        for bad in [
            json!({}),
            json!({"key": "a", "pid": 1}),
            json!({"key": ""}),
            json!({"pid": 1, "argv": ["a"]}),
            json!({"key": "a", "argv": []}),
            json!({"key": "a", "argv": [1]}),
            json!({"pid": 0}),
            json!({"pid": -1}),
            json!({"pid": 99_999_999_999u64}),
        ] {
            assert_eq!(
                f.fails(&user, "profiles.effective", bad.clone()),
                ErrorKind::InvalidParams,
                "{bad}"
            );
        }
    }

    /// A stream of numbers that is the same in every run.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            // xorshift64
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % sides as u64) as usize
        }

        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.roll(from.len())]
        }

        /// A profile that is mostly right: now and then a value or a key is not.
        fn profile(&mut self) -> Value {
            let mut profile = Map::new();
            let kind = self.pick(&["general", "regex", "game"]);
            profile.insert("kind".to_string(), json!(kind));
            if kind == "regex" {
                let name = self.pick(&["a", "b", "wine", "launchers"]);
                profile.insert("name".to_string(), json!(name));
                let pattern = self.pick(&["a", "^w", "\\.exe$", "(", "^agent"]);
                profile.insert("pattern".to_string(), json!(pattern));
                if self.roll(2) == 0 {
                    profile.insert("priority".to_string(), json!(self.roll(200) as i64 - 50));
                }
                if self.roll(3) == 0 {
                    let target = self.pick(&["name", "cmdline", "path"]);
                    profile.insert("target".to_string(), json!(target));
                }
            }
            if kind == "game" {
                let key = self.pick(&["wow.exe", "427520", "New.EXE", "ü.exe"]);
                profile.insert("key".to_string(), json!(key));
                if self.roll(2) == 0 {
                    let name = self.pick(&["WoW", "Größe \"x\"", "a\nb"]);
                    profile.insert("name".to_string(), json!(name));
                }
                if self.roll(3) == 0 {
                    profile.insert("ignore".to_string(), json!(self.roll(2) == 0));
                }
            }
            if self.roll(2) == 0 {
                let mode = self.pick(&["cache", "frequency", "keep", "turbo"]);
                profile.insert("x3d_mode".to_string(), json!(mode));
            }
            if self.roll(2) == 0 {
                profile.insert("performance".to_string(), json!(self.roll(2) == 0));
            }
            if self.roll(3) == 0 {
                let start = self.pick(&["echo 'a' \"b\"", "", "a\nb\\c"]);
                profile.insert("start".to_string(), json!(start));
            }
            Value::Object(profile)
        }

        /// A value as a client might send it: the words of the protocol, numbers, nesting.
        fn value(&mut self, depth: usize) -> Value {
            const WORDS: [&str; 22] = [
                "general",
                "regex",
                "game",
                "cache",
                "frequency",
                "keep",
                "name",
                "cmdline",
                "state",
                "config",
                "effective",
                "merge",
                "replace",
                "wow.exe",
                "427520",
                "\\.exe$",
                "(",
                "",
                "[games.1]\nname = \"One\"",
                "[[regex]]\nname = \"r\"\npattern = 'a'",
                "version = 9",
                "\u{0}\u{ffff}",
            ];
            const KEYS: [&str; 28] = [
                "kind",
                "name",
                "key",
                "pattern",
                "target",
                "priority",
                "ignore",
                "x3d_mode",
                "disable_split_lock",
                "performance",
                "start",
                "stop",
                "source",
                "shadowed",
                "order",
                "profile",
                "replaces",
                "if_revision",
                "text",
                "mode",
                "dry_run",
                "pid",
                "argv",
                "limit",
                "games_only",
                "profiles",
                "bogus",
                "",
            ];
            match self.roll(if depth == 0 { 6 } else { 9 }) {
                0 => Value::Null,
                1 => json!(self.roll(2) == 0),
                2 => json!(self.roll(5000) as i64 - 10),
                3 => json!(u64::MAX - self.roll(3) as u64),
                4 | 5 => json!(self.pick(&WORDS)),
                6 => (0..self.roll(4)).map(|_| self.value(depth - 1)).collect(),
                _ => {
                    let entries = (0..self.roll(6))
                        .map(|_| (self.pick(&KEYS).to_string(), self.value(depth - 1)));
                    Value::Object(entries.collect())
                }
            }
        }
    }

    #[test]
    fn no_request_makes_the_daemon_panic_or_leaves_a_file_it_cannot_read() {
        const METHODS: [&str; 17] = [
            "hello",
            "status",
            "hardware",
            "profiles.list",
            "profiles.effective",
            "profiles.check",
            "profiles.set",
            "profiles.delete",
            "profiles.export",
            "profiles.import",
            "processes.list",
            "regex.test",
            "overrides.set",
            "overrides.clear",
            "games.seen",
            "games.forget",
            "nothing",
        ];
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        f.game(10, &[r"C:\Games\Wow.exe"]);
        f.daemon.tick(Instant::now());
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
        let (mut accepted, mut refused) = (0, 0);
        // as many rounds per method as before games.seen and games.forget joined the list
        for round in 0..4600 {
            let method = dice.pick(&METHODS);
            let mut params = Map::new();
            for _ in 0..dice.roll(4) {
                let key = match method {
                    "profiles.set" | "profiles.check" | "profiles.delete" => "profile",
                    "profiles.import" => dice.pick(&["text", "mode", "dry_run"]),
                    "regex.test" => dice.pick(&["pattern", "target", "limit"]),
                    "profiles.effective" => dice.pick(&["key", "pid", "argv"]),
                    "overrides.set" | "overrides.clear" => dice.pick(&["game", "settings", "ttl"]),
                    "games.forget" => dice.pick(&["keys", "x"]),
                    _ => dice.pick(&["source", "profiles", "limit", "games_only", "x"]),
                };
                params.insert(key.to_string(), dice.value(3));
            }
            // two times out of three something that could be meant seriously
            if dice.roll(3) > 0 {
                match method {
                    "profiles.set" | "profiles.check" | "profiles.delete" => {
                        params.insert("profile".to_string(), dice.profile());
                    }
                    "profiles.import" => {
                        let text = dice.pick(&[
                            "[games.9]\nname = \"Nine\"",
                            "[default]\nperformance = false\n[[regex]]\nname = \"i\"\npattern = 'i'",
                            "grace = 1\n[games.\"Wow.exe\"]\nignore = true",
                            "",
                        ]);
                        params.insert("text".to_string(), json!(text));
                        let mode = dice.pick(&["merge", "replace"]);
                        params.insert("mode".to_string(), json!(mode));
                        params.insert("dry_run".to_string(), json!(dice.roll(4) == 0));
                    }
                    "overrides.set" => {
                        let mut settings = dice.profile();
                        if let Some(object) = settings.as_object_mut() {
                            object.remove("kind");
                        }
                        params.insert("game".to_string(), json!("wow.exe"));
                        params.insert("settings".to_string(), settings);
                    }
                    _ => {}
                }
            }
            let mut context = Context {
                daemon: &mut f.daemon,
                store: &mut f.store,
                hardware: &mut f.hardware,
                scx: &mut f.scx,
            };
            match f.service.handle(&mut context, &admin, method, params) {
                Ok(_) => accepted += 1,
                Err(error) => {
                    assert_ne!(error.kind, ErrorKind::InternalError, "{}", error.message);
                    assert_ne!(error.kind, ErrorKind::StorageFailed, "{}", error.message);
                    refused += 1;
                }
            }
            if f.service.take_rescan() || round % 500 == 0 {
                f.daemon.tick(Instant::now());
                // what was written is what a daemon that starts now reads
                let text = f.file();
                let on_disk = ProfileSet::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
                assert_eq!(on_disk.to_toml(), f.daemon.config().state.to_toml());
            }
        }
        // the dice hit both: requests that work and requests that are refused
        assert!(
            accepted > 400 && refused > 400,
            "{accepted} accepted, {refused} refused"
        );
        let changes = f.ok(&admin, "hello", json!({}))["revision"]
            .as_u64()
            .unwrap();
        assert!(changes > 300, "only {changes} changes went through");
    }

    #[test]
    fn scans_and_changes_are_told_to_subscribers_in_order() {
        use std::io::{BufRead, BufReader, Write};
        let mut f = Fixture::new(DECLARED);
        let admin = f.admin.clone();
        let path = f.dir.path().join("gamecore.sock");
        let mut server = Server::bind(&path).unwrap();
        let mut client = std::os::unix::net::UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(30)))
            .unwrap();
        client
            .write_all(b"{\"id\":1,\"method\":\"subscribe\"}\n")
            .unwrap();
        let mut nobody = |_: &Peer, _: &str, _: Map<String, Value>| Ok(Value::Null);
        for _ in 0..5 {
            server.serve(Duration::from_millis(5), &[], &mut nobody);
        }
        let events = |client: &std::os::unix::net::UnixStream| -> Vec<(String, Value)> {
            let mut found = Vec::new();
            let mut reader = BufReader::new(client);
            let mut line = String::new();
            while matches!(reader.read_line(&mut line), Ok(count) if count > 0) {
                let message: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                if message["method"] == "event" {
                    let params = &message["params"];
                    found.push((
                        params["event"].as_str().unwrap().to_string(),
                        params["data"].clone(),
                    ));
                }
            }
            found
        };

        // the first scan sets the baseline: nothing to tell
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        assert!(events(&client).is_empty());

        f.game(10, &[r"C:\Games\Wow.exe"]);
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        let told = events(&client);
        let kinds: Vec<&str> = told.iter().map(|(event, _)| event.as_str()).collect();
        assert_eq!(kinds, ["game_started", "setting_changed"]);
        assert_eq!(told[0].1["key"], "wow.exe");
        assert_eq!(told[0].1["profile"], "x3d_mode=cache");
        assert_eq!(
            told[1].1,
            json!({"name": "x3d_mode", "set": "cache", "restore": "frequency"})
        );

        // a change through the socket: config_changed first, then what follows from it
        f.ok(
            &admin,
            "profiles.set",
            json!({"profile": {"kind": "game", "key": "wow.exe", "x3d_mode": "keep"}}),
        );
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        let told = events(&client);
        let kinds: Vec<&str> = told.iter().map(|(event, _)| event.as_str()).collect();
        assert_eq!(kinds, ["config_changed", "game_changed", "setting_changed"]);
        assert_eq!(told[0].1, json!({"revision": 2, "cause": "socket"}));
        assert_eq!(told[1].1["profile"], "no changes");
        assert_eq!(
            told[2].1,
            json!({"name": "x3d_mode", "set": null, "restore": null})
        );

        f.service.config_changed("reload");
        crate::testutil::end_proc(&f.dir.path().join("proc"), 10);
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        let told = events(&client);
        assert_eq!(
            told[0],
            (
                "config_changed".to_string(),
                json!({"revision": 3, "cause": "reload"})
            )
        );
        assert_eq!(told[1].0, "game_ended");
        assert_eq!(told[1].1["reason"], "ended");
        assert_eq!(told.len(), 2);
        // nothing happened: nothing is told
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        assert!(events(&client).is_empty());

        // a game that wants a power profile this machine does not offer: told as a remark
        let fast = json!({"kind": "game", "key": "fast.exe", "x3d_mode": "keep", "power_profile": "performance"});
        f.ok(&admin, "profiles.set", json!({ "profile": fast }));
        f.game(11, &[r"C:\Games\fast.exe"]);
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        let told = events(&client);
        let kinds: Vec<&str> = told.iter().map(|(event, _)| event.as_str()).collect();
        assert_eq!(kinds, ["config_changed", "game_started", "setting_changed"]);
        assert_eq!(told[1].1["profile"], "performance profile");
        let remark =
            json!({"value": "performance", "reason": "only balanced and power-saver here"});
        assert_eq!(
            told[2].1,
            json!({"name": "power_profile", "set": null, "restore": null, "skipped": remark})
        );
        let status = f.ok(&admin, "status", json!({}));
        let power = &status["settings"]["power_profile"];
        assert_eq!(power["skipped"], remark);
        assert_eq!(
            (&power["set"], &power["current"]),
            (&Value::Null, &json!("balanced"))
        );
        assert!(status["settings"]["x3d_mode"].get("skipped").is_none());

        // a profile that is there: set, and the remark is gone
        let slow = json!({"kind": "game", "key": "fast.exe", "x3d_mode": "keep", "power_profile": "power-saver"});
        f.ok(&admin, "profiles.set", json!({ "profile": slow }));
        f.daemon.tick(Instant::now());
        f.service.after_scan(&mut f.daemon, &mut server);
        let told = events(&client);
        let kinds: Vec<&str> = told.iter().map(|(event, _)| event.as_str()).collect();
        assert_eq!(kinds, ["config_changed", "game_changed", "setting_changed"]);
        assert_eq!(told[1].1["profile"], "power-saver profile");
        assert_eq!(
            told[2].1,
            json!({"name": "power_profile", "set": "power-saver", "restore": "balanced"})
        );
    }
}

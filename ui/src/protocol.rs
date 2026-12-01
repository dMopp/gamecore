//! The daemon's socket, as docs/protocol.md (version 1) describes it: JSON-RPC 2.0, one
//! message per line, over a Unix stream socket.
//!
//! Every call here has a deadline. Nothing in this file may be called from the UI thread.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{CpuWeight, Layer, Nice, PowerProfile, ScxMode, Target, X3dMode};
use crate::model::{Origin, Why};

pub const DEFAULT_SOCKET: &str = "/run/gamecore/gamecore.sock";

/// The versions of the protocol this program follows. Version 1 writes the power profile as
/// `performance` (on or off), version 2 as `power_profile` (one of the profiles by name).
pub const PROTOCOLS: std::ops::RangeInclusive<u64> = 1..=2;

/// An answer line longer than this is not one.
const LINE_LIMIT: usize = 16 << 20;

/// Why a call did not return a result.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// There is no socket, or nobody listens on it: the daemon is not running.
    NotRunning,
    /// The daemon answered, with an error.
    Refused(Refusal),
    /// No answer within the time limit.
    Timeout,
    /// The connection broke, or what came back is not an answer.
    Broken(String),
}

/// An error answer of the daemon.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Refusal {
    pub code: i64,
    /// English text for people.
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub data: Value,
}

impl Refusal {
    /// The error as a word (`permission_denied`, `invalid_profile`, …); empty if the daemon
    /// did not say.
    pub fn name(&self) -> &str {
        self.data.get("name").and_then(Value::as_str).unwrap_or("")
    }
}

impl CallError {
    /// The error as the daemon names it, if it is one of the daemon's.
    pub fn name(&self) -> &str {
        match self {
            CallError::Refused(refusal) => refusal.name(),
            _ => "",
        }
    }

    /// In words, for showing it.
    pub fn text(&self) -> String {
        match self {
            CallError::NotRunning => "GameCore is not running.".to_string(),
            CallError::Timeout => "GameCore did not answer in time.".to_string(),
            CallError::Broken(error) => format!("The connection to GameCore broke: {error}"),
            CallError::Refused(refusal) => match refusal.name() {
                "permission_denied" => "You may not change profiles: only root and members of \
                                        the group that may write can. After being added to the \
                                        group, log in again."
                    .to_string(),
                "conflict" => "Someone else changed the configuration in the meantime. Save \
                               again to apply your version on top of it."
                    .to_string(),
                "read_only" => "This profile is declarative: it can be overridden, not changed \
                                or deleted."
                    .to_string(),
                "storage_failed" => {
                    format!(
                        "GameCore could not save its file; nothing was changed. {}",
                        refusal.message
                    )
                }
                "state_invalid" => format!(
                    "GameCore's own profile file is broken, so it saves nothing. Importing with \
                     \u{201c}replace\u{201d} writes it anew. {}",
                    refusal.message
                ),
                _ => refusal.message.clone(),
            },
        }
    }
}

/// An event the daemon sent after `subscribe`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Event {
    pub event: String,
    #[serde(default)]
    pub data: Value,
}

/// One connection to the daemon.
pub struct Client {
    stream: UnixStream,
    /// Bytes received that are not a whole line yet.
    pending: Vec<u8>,
    next_id: u64,
    timeout: Duration,
    /// Events that arrived while an answer was awaited.
    pub events: VecDeque<Event>,
}

/// Connect without ever waiting: a Unix socket either takes the connection at once or it
/// does not (no file, nobody listening, or the daemon's queue is full).
fn connect(path: &Path) -> Result<UnixStream, CallError> {
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: an all-zero sockaddr_un is a valid value to fill in.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
        return Err(CallError::Broken(format!(
            "{}: not a usable socket path",
            path.display()
        )));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (target, byte) in address.sun_path.iter_mut().zip(bytes) {
        *target = *byte as libc::c_char;
    }
    // SAFETY: plain socket(2); the result is checked.
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        )
    };
    if fd < 0 {
        return Err(CallError::Broken(
            std::io::Error::last_os_error().to_string(),
        ));
    }
    // SAFETY: fd is a socket we just created and own from here on; it is closed when dropped.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    // SAFETY: address is a properly filled sockaddr_un and the length is its size.
    let result = unsafe {
        libc::connect(
            fd,
            std::ptr::addr_of!(address).cast(),
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        )
    };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(libc::ENOENT) | Some(libc::ECONNREFUSED) => CallError::NotRunning,
            // the daemon's queue of waiting connections is full
            Some(libc::EAGAIN) => CallError::Timeout,
            _ => CallError::Broken(format!("{}: {error}", path.display())),
        });
    }
    stream
        .set_nonblocking(false)
        .map_err(|error| CallError::Broken(error.to_string()))?;
    Ok(stream)
}

impl Client {
    pub fn connect(path: &Path, timeout: Duration) -> Result<Client, CallError> {
        Ok(Client {
            stream: connect(path)?,
            pending: Vec::new(),
            next_id: 1,
            timeout,
            events: VecDeque::new(),
        })
    }

    /// One line from the daemon, or None when `deadline` passes first.
    fn read_line(&mut self, deadline: Instant) -> Result<Option<Vec<u8>>, CallError> {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=end).collect();
                line.pop();
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return Ok(Some(line));
            }
            if self.pending.len() > LINE_LIMIT {
                return Err(CallError::Broken("an answer without end".to_string()));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            self.stream
                .set_read_timeout(Some(remaining))
                .map_err(|error| CallError::Broken(error.to_string()))?;
            let mut chunk = [0u8; 16 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(CallError::Broken(
                        "GameCore closed the connection".to_string(),
                    ))
                }
                Ok(count) => self.pending.extend_from_slice(&chunk[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(CallError::Broken(error.to_string())),
            }
        }
    }

    /// Send a request and wait for its answer. Events that arrive meanwhile are kept in
    /// `events`.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        let deadline = Instant::now() + self.timeout;
        let id = self.next_id;
        self.next_id += 1;
        let mut request = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if !params.is_null() {
            request["params"] = params;
        }
        let mut line = request.to_string();
        line.push('\n');
        self.stream
            .set_write_timeout(Some(self.timeout))
            .map_err(|error| CallError::Broken(error.to_string()))?;
        self.stream
            .write_all(line.as_bytes())
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => CallError::Timeout,
                _ => CallError::Broken(error.to_string()),
            })?;
        loop {
            let Some(line) = self.read_line(deadline)? else {
                return Err(CallError::Timeout);
            };
            let message: Value = serde_json::from_slice(&line)
                .map_err(|error| CallError::Broken(format!("not JSON: {error}")))?;
            if message.get("method").and_then(Value::as_str) == Some("event") {
                if let Ok(event) = serde_json::from_value(message["params"].clone()) {
                    self.events.push_back(event);
                }
                continue;
            }
            let ours = message.get("id").and_then(Value::as_u64) == Some(id);
            // an error without id is about the connection itself (too many connections, …)
            let about_connection = message.get("id").is_some_and(Value::is_null);
            if !ours && !about_connection {
                continue;
            }
            if let Some(error) = message.get("error") {
                let refusal = serde_json::from_value(error.clone()).unwrap_or_else(|_| Refusal {
                    message: error.to_string(),
                    ..Refusal::default()
                });
                return Err(CallError::Refused(refusal));
            }
            if ours {
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    /// `call`, with the result read into its type.
    pub fn ask<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<T, CallError> {
        let result = self.call(method, params)?;
        serde_json::from_value(result)
            .map_err(|error| CallError::Broken(format!("unexpected answer to '{method}': {error}")))
    }

    /// The next event, waiting up to `wait` for one. None: nothing came.
    pub fn next_event(&mut self, wait: Duration) -> Result<Option<Event>, CallError> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        let deadline = Instant::now() + wait;
        while let Some(line) = self.read_line(deadline)? {
            let message: Value = serde_json::from_slice(&line)
                .map_err(|error| CallError::Broken(format!("not JSON: {error}")))?;
            if message.get("method").and_then(Value::as_str) == Some("event") {
                if let Ok(event) = serde_json::from_value(message["params"].clone()) {
                    return Ok(Some(event));
                }
            }
        }
        Ok(None)
    }
}

/// `hello`: who the daemon is and what this connection may do.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Hello {
    pub protocol: u64,
    pub version: String,
    pub pid: u32,
    pub started: u64,
    pub dry_run: bool,
    /// May this connection call the methods that change something?
    pub write: bool,
    pub write_group: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    General,
    Regex,
    Game,
}

/// Which file a profile is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The declarative file; read-only.
    #[default]
    Config,
    /// The daemon's own file, changed through the socket.
    State,
}

/// How a daemon writes the power profile of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerForm {
    /// `power_profile`: one of the profiles by name, or `keep`.
    Named,
    /// `performance` (true or false): daemons from before the profile could be chosen. They
    /// can only switch to the performance profile or leave the profile alone.
    Switch,
}

/// A profile as the protocol writes it: the keys of the TOML tables.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub kind: Kind,
    /// Regex profile: its identity. Game profile: the display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Game profile: its identity (Steam AppId or program name).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing)]
    pub source: Source,
    /// A `state` entry of the same identity replaces this `config` entry.
    #[serde(skip_serializing)]
    pub shadowed: bool,
    /// Regex profile: its place in the order of evaluation, from 1; None when shadowed.
    #[serde(skip_serializing)]
    pub order: Option<u32>,
    /// Regex profile: the built-in template it was taken from unchanged (`"wine"`). Results
    /// only; daemons from before the key never send it.
    #[serde(skip_serializing)]
    pub template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x3d_mode: Option<X3dMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_split_lock: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_profile: Option<PowerProfile>,
    /// The power profile as daemons wrote it before it could be chosen by name. Read it
    /// through `layer()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performance: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scx_scheduler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scx_mode: Option<ScxMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inhibit_idle: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nice: Option<Nice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_weight: Option<CpuWeight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io_priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin_cores: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// Free settings. Outside the declarative file a choice among what it offers
    /// (`ProfileList::free`); the daemon refuses anything else.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sysfs: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sysctl: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub units: BTreeMap<String, String>,
}

impl Profile {
    /// The reference that names this profile everywhere in the protocol.
    pub fn reference(&self) -> Origin {
        match self.kind {
            Kind::General => Origin::General,
            Kind::Regex => Origin::Regex {
                name: self.name.clone().unwrap_or_default(),
            },
            Kind::Game => Origin::Game {
                key: self.key.clone().unwrap_or_default(),
            },
        }
    }

    /// The settings the profile sets itself.
    pub fn layer(&self) -> Layer {
        Layer {
            x3d_mode: self.x3d_mode,
            disable_split_lock: self.disable_split_lock,
            power_profile: self
                .power_profile
                .or(self.performance.map(PowerProfile::from_switch)),
            scx_scheduler: self.scx_scheduler.clone(),
            scx_mode: self.scx_mode,
            inhibit_idle: self.inhibit_idle,
            nice: self.nice,
            cpu_weight: self.cpu_weight,
            io_priority: self.io_priority.clone(),
            pin_cores: self.pin_cores.clone(),
            start: self.start.clone(),
            stop: self.stop.clone(),
            free: self
                .sysfs
                .iter()
                .chain(&self.sysctl)
                .chain(&self.units)
                .map(|(n, v)| (n.clone(), v.clone()))
                .collect(),
        }
    }

    pub fn set_layer(&mut self, layer: Layer) {
        self.x3d_mode = layer.x3d_mode;
        self.disable_split_lock = layer.disable_split_lock;
        self.power_profile = layer.power_profile;
        self.performance = None;
        self.scx_scheduler = layer.scx_scheduler;
        self.scx_mode = layer.scx_mode;
        self.inhibit_idle = layer.inhibit_idle;
        self.nice = layer.nice;
        self.cpu_weight = layer.cpu_weight;
        self.io_priority = layer.io_priority;
        self.pin_cores = layer.pin_cores;
        self.start = layer.start;
        self.stop = layer.stop;
        self.sysfs.clear();
        self.sysctl.clear();
        self.units.clear();
        for (name, value) in layer.free {
            self.free_table(&name).insert(name, value);
        }
    }

    /// The table of the profile a free setting of this name is written in.
    pub fn free_table(&mut self, name: &str) -> &mut BTreeMap<String, String> {
        match crate::config::free_kind(name) {
            "sysfs" => &mut self.sysfs,
            "units" => &mut self.units,
            _ => &mut self.sysctl,
        }
    }

    /// The profile as a daemon that writes the power profile in `form` takes it.
    pub fn written_as(mut self, form: PowerForm) -> Profile {
        let power_profile = self.layer().power_profile;
        self.power_profile = power_profile;
        self.performance = None;
        if form == PowerForm::Switch {
            // What the old key cannot say stays under the new one, for the daemon to refuse.
            if let Some(switch) = power_profile.and_then(PowerProfile::as_switch) {
                self.power_profile = None;
                self.performance = Some(switch);
            }
        }
        self
    }

    pub fn ignored(&self) -> bool {
        self.ignore.unwrap_or(false)
    }
}

/// The profiles of a configuration file, as one layer.
pub fn profiles_of(config: &crate::config::Config, source: Source) -> Vec<Profile> {
    let mut profiles = Vec::new();
    if !config.general.is_empty() {
        let mut general = Profile {
            kind: Kind::General,
            source,
            ..Profile::default()
        };
        general.set_layer(config.general.clone());
        profiles.push(general);
    }
    for regex in &config.regex {
        let mut profile = Profile {
            kind: Kind::Regex,
            name: Some(regex.name.clone()),
            source,
            pattern: Some(regex.pattern.clone()),
            target: Some(regex.target),
            priority: Some(regex.priority),
            ignore: Some(regex.ignore),
            ..Profile::default()
        };
        profile.set_layer(regex.layer.clone());
        profiles.push(profile);
    }
    for (key, game) in &config.games {
        let mut profile = Profile {
            kind: Kind::Game,
            key: Some(key.to_lowercase()),
            name: game.name.clone(),
            source,
            ignore: Some(game.ignore),
            ..Profile::default()
        };
        profile.set_layer(game.layer.clone());
        profiles.push(profile);
    }
    profiles
}

/// A profile reference as the protocol writes it.
pub fn reference_json(reference: &Origin) -> Value {
    match reference {
        Origin::Builtin => json!({"kind": "builtin"}),
        Origin::General => json!({"kind": "general"}),
        Origin::Regex { name } => json!({"kind": "regex", "name": name}),
        Origin::Game { key } => json!({"kind": "game", "key": key}),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SourceFile {
    pub path: String,
    pub present: bool,
    /// Why the layer is not in use; None: it is.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Sources {
    pub config: SourceFile,
    pub state: SourceFile,
}

/// `profiles.list`: every profile of both layers.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProfileList {
    pub revision: u64,
    pub version: i64,
    pub sources: Sources,
    /// What a game gets where no profile sets a field, written like a profile.
    pub builtin: Option<Profile>,
    pub profiles: Vec<Profile>,
    /// The names of the regex profiles in effect, in the order they are tried.
    pub regex_order: Vec<String>,
    /// The templates the daemon has built in, each with the names of its regex profiles.
    /// None: the daemon is from before it said so, and which profiles come from a template
    /// cannot be told.
    pub templates: Option<BTreeMap<String, Vec<String>>>,
    /// The free settings of the declarative file, with what may be chosen for each and what
    /// it is for. Daemons from before free settings do not send it.
    pub free: BTreeMap<String, crate::free::FreeInfo>,
}

/// The templates of `gamecore template` as this program was built with them: the same files
/// the daemon has built in.
pub const TEMPLATES: &[(&str, &str)] = &[("wine", include_str!("../../src/templates/wine.toml"))];

impl ProfileList {
    /// The list with every regex profile that is a template's marked, as the daemon marks it:
    /// same name, pattern, target and ignore. A daemon that says so itself is believed - its
    /// templates may be of another version than this program's; for one that does not, this
    /// program compares with its own.
    pub fn with_templates(mut self) -> ProfileList {
        if self.templates.is_some() {
            return self;
        }
        let mut templates = BTreeMap::new();
        for (name, text) in TEMPLATES {
            let Ok(config) = crate::config::Config::parse(text) else {
                continue;
            };
            for profile in self.profiles.iter_mut().filter(|p| p.kind == Kind::Regex) {
                let same = config.regex.iter().any(|known| {
                    profile.name.as_deref() == Some(known.name.as_str())
                        && profile.pattern.as_deref() == Some(known.pattern.as_str())
                        && profile.target.unwrap_or_default() == known.target
                        && profile.ignored() == known.ignore
                });
                if same {
                    profile.template = Some(name.to_string());
                }
            }
            templates.insert(
                name.to_string(),
                config.regex.into_iter().map(|rule| rule.name).collect(),
            );
        }
        self.templates = Some(templates);
        self
    }

    /// Does this daemon know the sched_ext scheduler (`scx_scheduler`, `scx_mode`)? Its own
    /// built-in values show it; a daemon from before refuses the keys as unknown.
    pub fn knows_scx(&self) -> bool {
        self.builtin
            .as_ref()
            .is_some_and(|builtin| builtin.scx_scheduler.is_some())
    }

    /// Does this daemon know the idle inhibitor (`inhibit_idle`)? As for [`knows_scx`]: its
    /// built-in values show it.
    ///
    /// [`knows_scx`]: ProfileList::knows_scx
    pub fn knows_idle(&self) -> bool {
        self.builtin
            .as_ref()
            .is_some_and(|builtin| builtin.inhibit_idle.is_some())
    }
    /// Does this daemon know the priorities and cores of a game's threads (`nice`,
    /// `io_priority`, `pin_cores`)? As with the scheduler, its built-in values show it.
    pub fn knows_threads(&self) -> bool {
        self.builtin
            .as_ref()
            .is_some_and(|builtin| builtin.nice.is_some())
    }

    /// Does this daemon know the CPU weight of a game's unit (`cpu_weight`)?
    pub fn knows_weight(&self) -> bool {
        self.builtin
            .as_ref()
            .is_some_and(|builtin| builtin.cpu_weight.is_some())
    }

    /// How this daemon writes the power profile: version 1 of the protocol as `performance`,
    /// version 2 as `power_profile`. Its own built-in values show which it is.
    pub fn power_form(&self) -> PowerForm {
        match &self.builtin {
            Some(builtin) if builtin.power_profile.is_none() && builtin.performance.is_some() => {
                PowerForm::Switch
            }
            _ => PowerForm::Named,
        }
    }

    /// The profile in effect for a reference: the `state` entry if there is one.
    pub fn in_effect(&self, reference: &Origin) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|profile| !profile.shadowed && &profile.reference() == reference)
    }

    /// The declarative entry of a reference, in effect or not.
    pub fn declared(&self, reference: &Origin) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|profile| profile.source == Source::Config && &profile.reference() == reference)
    }
}

/// `games.seen`: a game GameCore recognised once by a real start.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SeenGame {
    pub key: String,
    /// "steam" (the key is an AppId) or "program".
    pub kind: String,
    /// Always a text: the profile's name, Steam's title, "Steam app <AppId>", or the key.
    pub name: String,
    /// What made it a game: "steam", "profile" (a game profile), "regex" (then `regex` names
    /// the regex profile that won).
    pub by: String,
    pub regex: Option<String>,
    /// Unix time of the first and the last start it was recognised by.
    pub first_seen: u64,
    pub last_seen: u64,
    /// How often it was started.
    pub starts: u64,
    /// Who started it last, as processes.list names users.
    pub user: String,
    /// A game profile applies to its key now.
    pub has_profile: bool,
    /// It runs right now.
    pub running: bool,
}

/// The answer to `games.seen`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SeenList {
    /// The most games the daemon keeps.
    pub limit: u64,
    /// The last seen first.
    pub games: Vec<SeenGame>,
}

/// `profiles.effective`: what a game gets after merging.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Effective {
    pub key: String,
    pub name: String,
    pub recognised: bool,
    pub ignore: bool,
    pub running: bool,
    /// The regex profile that applies, if one does.
    pub regex: Option<String>,
    pub profile: Layer,
    pub describe: String,
    pub why: Why,
}

/// What the configuration makes of a process.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProcessGame {
    pub key: String,
    /// "steam", "profile" or "regex"
    pub by: String,
    pub regex: Option<String>,
    pub ignored: bool,
    /// "Application" or "Tool" when that is why it is no game: Steam calls the app so.
    pub steam_type: Option<String>,
    /// The app's title from its manifest, with `steam_type`.
    pub title: Option<String>,
    pub running: bool,
    pub layers: Vec<Origin>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Process {
    pub pid: u32,
    pub uid: u32,
    pub user: String,
    /// The program name as profiles see it.
    pub name: String,
    pub cmdline: String,
    pub cmdline_truncated: bool,
    pub game: Option<ProcessGame>,
}

/// `regex.test`: the processes a pattern matches right now.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct RegexTest {
    pub matches: Vec<Process>,
    pub total: u64,
    pub scanned: u64,
    pub truncated: bool,
    pub age_ms: u64,
}

/// `processes.list`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProcessList {
    pub processes: Vec<Process>,
    pub total: u64,
    pub truncated: bool,
    pub age_ms: u64,
}

/// A running game whose profile a change would alter.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Affected {
    pub key: String,
    pub name: String,
    pub before: String,
    pub after: String,
}

/// `profiles.check` and `profiles.set`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Checked {
    /// The entry as it is (or would be) stored.
    pub profile: Profile,
    /// There was no `state` entry of that identity.
    pub created: bool,
    /// A `config` entry of the same identity is replaced by this one.
    pub overrides: bool,
    pub regex_order: Vec<String>,
    /// Only from `profiles.check`.
    pub affected: Vec<Affected>,
    /// Only from `profiles.set`.
    pub revision: Option<u64>,
}

/// `profiles.delete`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Deleted {
    /// A `config` entry of the same identity applies again.
    pub uncovered: bool,
    pub regex_order: Vec<String>,
    pub revision: u64,
}

/// `profiles.export`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Exported {
    pub format: String,
    pub version: i64,
    pub count: u64,
    pub text: String,
}

/// `profiles.import`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Imported {
    pub added: Vec<Origin>,
    pub replaced: Vec<Origin>,
    pub removed: Vec<Origin>,
    /// Top-level keys of the text that are not profiles and were left out.
    pub ignored: Vec<String>,
    pub regex_order: Vec<String>,
    pub revision: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The answer to `profiles.list` from docs/protocol.md.
    pub const LIST: &str = include_str!("../tests/fixtures/profiles-list.json");

    #[test]
    fn the_idle_inhibitor_and_units_are_known_from_the_daemons_answer() {
        // the fixture is from a daemon before the idle inhibitor
        let old: ProfileList = serde_json::from_str(LIST).unwrap();
        assert!(!old.knows_idle());
        let new = LIST.replace(
            r#""start":"","stop":""},"#,
            r#""inhibit_idle":false,"start":"","stop":""},"#,
        );
        let new: ProfileList = serde_json::from_str(&new).unwrap();
        assert!(new.knows_idle());
        // a unit goes into the table `units`, and back out of it
        let mut profile: Profile = serde_json::from_value(serde_json::json!({
            "kind": "game", "key": "wow.exe", "source": "state", "shadowed": false,
            "inhibit_idle": true,
            "units": {"nix-daemon.service": "stopped"},
            "sysctl": {"vm.swappiness": "10"}
        }))
        .unwrap();
        let layer = profile.layer();
        assert_eq!(layer.inhibit_idle, Some(true));
        assert_eq!(layer.free["nix-daemon.service"], "stopped");
        profile.set_layer(layer);
        let sent = serde_json::to_value(&profile).unwrap();
        assert_eq!(
            sent["units"],
            serde_json::json!({"nix-daemon.service": "stopped"})
        );
        assert_eq!(sent["sysctl"], serde_json::json!({"vm.swappiness": "10"}));
        assert_eq!(sent["inhibit_idle"], true);
    }

    #[test]
    fn the_profile_list_of_the_protocol_document_is_read() {
        let list: ProfileList = serde_json::from_str(LIST).unwrap();
        assert_eq!(list.revision, 3);
        assert_eq!(list.profiles.len(), 6);
        assert_eq!(list.regex_order, ["launchers", "wine-games"]);
        assert_eq!(
            list.builtin.as_ref().unwrap().x3d_mode,
            Some(X3dMode::Cache)
        );
        let wine = Origin::Regex {
            name: "wine-games".into(),
        };
        let in_effect = list.in_effect(&wine).unwrap();
        assert_eq!(
            (in_effect.source, in_effect.order),
            (Source::State, Some(2))
        );
        assert_eq!(in_effect.x3d_mode, Some(X3dMode::Frequency));
        let declared = list.declared(&wine).unwrap();
        assert!(declared.shadowed);
        let wow = list
            .in_effect(&Origin::Game {
                key: "wow.exe".into(),
            })
            .unwrap();
        assert_eq!(wow.name.as_deref(), Some("World of Warcraft"));
        assert_eq!(wow.layer().start.as_deref(), Some("notify-send hi"));
    }

    #[test]
    fn a_profile_is_sent_without_what_only_results_carry_and_without_unset_fields() {
        let profile = Profile {
            kind: Kind::Game,
            key: Some("wow.exe".into()),
            source: Source::State,
            shadowed: true,
            order: Some(3),
            x3d_mode: Some(X3dMode::Keep),
            start: Some(String::new()),
            ..Profile::default()
        };
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            json!({"kind": "game", "key": "wow.exe", "x3d_mode": "keep", "start": ""})
        );
    }

    #[test]
    fn an_error_answer_is_named_and_put_into_words() {
        let refusal: Refusal = serde_json::from_value(json!({
            "code": 1,
            "message": "only root and members of the group wheel may change profiles",
            "data": {"name": "permission_denied"}
        }))
        .unwrap();
        let error = CallError::Refused(refusal);
        assert_eq!(error.name(), "permission_denied");
        assert!(error.text().starts_with("You may not change profiles"));
        let invalid = CallError::Refused(Refusal {
            code: 3,
            message: "regex \"x\": invalid pattern".into(),
            data: json!({"name": "invalid_pattern"}),
        });
        assert_eq!(invalid.text(), "regex \"x\": invalid pattern");
    }

    #[test]
    fn no_socket_means_the_daemon_is_not_running() {
        let missing = Path::new("/nonexistent/gamecore.sock");
        assert!(matches!(
            Client::connect(missing, Duration::from_millis(100)),
            Err(CallError::NotRunning)
        ));
    }

    #[test]
    fn a_socket_file_nobody_listens_on_means_not_running_too() {
        let dir = std::env::temp_dir().join(format!("gamecore-ui-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gamecore.sock");
        stale_socket(&path);
        assert!(matches!(
            Client::connect(&path, Duration::from_millis(100)),
            Err(CallError::NotRunning)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A socket file nobody listens on, as a daemon that died leaves it: bound, never
    /// listening, closed. Not a `UnixListener` that is dropped: other tests start programs at
    /// the same time, and a child forked before the drop holds a copy of the listening socket
    /// until it execs (close-on-exec), so for that moment a connection is accepted.
    fn stale_socket(path: &Path) {
        // SAFETY: an all-zero sockaddr_un is a valid value to fill in.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let bytes = path.as_os_str().as_bytes();
        assert!(bytes.len() < address.sun_path.len(), "{}", path.display());
        for (target, byte) in address.sun_path.iter_mut().zip(bytes) {
            *target = *byte as libc::c_char;
        }
        // SAFETY: plain socket(2), bind(2) and close(2) on a descriptor owned here.
        unsafe {
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
            assert!(fd >= 0, "{}", std::io::Error::last_os_error());
            let bound = libc::bind(
                fd,
                std::ptr::addr_of!(address).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            );
            let error = std::io::Error::last_os_error();
            libc::close(fd);
            assert_eq!(bound, 0, "{error}");
        }
    }

    #[test]
    fn a_daemon_that_accepts_and_says_nothing_costs_only_the_time_limit() {
        let dir = std::env::temp_dir().join(format!("gamecore-ui-mute-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gamecore.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let started = Instant::now();
        let mut client = Client::connect(&path, Duration::from_millis(300)).unwrap();
        assert_eq!(client.call("hello", Value::Null), Err(CallError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

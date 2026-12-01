//! A stand-in for the daemon's socket: it speaks docs/protocol.md (version 1) and keeps its
//! profiles in memory. The tests and `examples/mock-daemon.rs` use it until the daemon has the
//! socket itself. Where the document leaves a detail open, this file is not the reference.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use gamecore_ui::config::{self, is_appid, Config, Layer, Target};
use gamecore_ui::model::Origin;
use gamecore_ui::protocol::{Kind, PowerForm, Profile, Source};
use regex::RegexBuilder;
use serde_json::{json, Map, Value};

/// How the stand-in behaves when asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Takes the request and never answers.
    Mute,
    /// Answers with something that is not JSON.
    Garbage,
}

pub struct State {
    /// The declarative layer.
    pub config: Vec<Profile>,
    /// The layer the socket changes.
    pub custom: Vec<Profile>,
    pub revision: u64,
    pub write: bool,
    pub status: Value,
    pub hardware: Value,
    /// Processes as the protocol writes them, without `game`.
    pub processes: Vec<Value>,
    pub mode: Mode,
    pub storage_fails: bool,
    /// How this daemon writes the power profile: by name (`power_profile`, the default), or
    /// as the daemons before that with `performance = true|false`, which know no other key.
    pub power: PowerForm,
    /// Says which regex profiles come from a template (`template`, `templates`); false as
    /// the daemons before that.
    pub templates: bool,
    /// Knows the sched_ext scheduler (`scx_scheduler`, `scx_mode`); false as the daemons
    /// before that, which refuse the keys.
    pub scx: bool,
    /// Knows the priorities and cores of a game's threads (`nice`, `io_priority`,
    /// `pin_cores`); false as the daemons before that, which refuse the keys.
    pub threads: bool,
    /// The games GameCore recognised once by a real start (`games.seen`); None: a daemon
    /// from before that, which does not know the method.
    pub seen: Option<Vec<Value>>,
    /// Every request that came in: method and params.
    pub calls: Vec<(String, Value)>,
    subscribers: Vec<UnixStream>,
    /// Every connection, so that stopping the stand-in closes them as a daemon's exit does.
    connections: Vec<UnixStream>,
}

pub struct Mock {
    pub path: PathBuf,
    pub state: Arc<Mutex<State>>,
}

type Answer = Result<Value, (i64, &'static str, String)>;

fn refuse<T>(
    code: i64,
    name: &'static str,
    message: impl Into<String>,
) -> Result<T, (i64, &'static str, String)> {
    Err((code, name, message.into()))
}

pub use gamecore_ui::protocol::profiles_of;

/// The regex profiles of the template "wine" that the daemon has built in.
fn wine_template() -> Vec<Profile> {
    let text = include_str!("../../../src/templates/wine.toml");
    profiles_of(&Config::parse(text).unwrap(), Source::Config)
        .into_iter()
        .filter(|profile| profile.kind == Kind::Regex)
        .collect()
}

fn compiled(pattern: &str) -> Result<regex::Regex, String> {
    if pattern.is_empty() {
        return Err("the pattern is empty, it would match every program".to_string());
    }
    if pattern.len() > 4096 {
        return Err("the pattern is longer than 4096 bytes".to_string());
    }
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()
        .map_err(|error| format!("invalid pattern: {error}"))
}

impl State {
    fn in_effect(&self) -> Vec<&Profile> {
        let overridden = |profile: &Profile| {
            self.custom
                .iter()
                .any(|own| own.reference() == profile.reference())
        };
        self.config
            .iter()
            .filter(|profile| !overridden(profile))
            .chain(self.custom.iter())
            .collect()
    }

    /// The regex profiles in effect, in the order they are tried.
    fn regex_in_order(&self) -> Vec<&Profile> {
        let mut regex: Vec<&Profile> = self
            .custom
            .iter()
            .chain(self.config.iter().filter(|profile| {
                !self
                    .custom
                    .iter()
                    .any(|own| own.reference() == profile.reference())
            }))
            .filter(|profile| profile.kind == Kind::Regex)
            .collect();
        // stable: `state` stays before `config`, each in the order of its file
        regex.sort_by_key(|profile| std::cmp::Reverse(profile.priority.unwrap_or(0)));
        regex
    }

    fn regex_order(&self) -> Vec<String> {
        self.regex_in_order()
            .iter()
            .filter_map(|profile| profile.name.clone())
            .collect()
    }

    fn as_result(&self, profile: &Profile, source: Source) -> Value {
        let mut value = serde_json::to_value(profile.clone().written_as(self.power)).unwrap();
        let shadowed = source == Source::Config
            && self
                .custom
                .iter()
                .any(|own| own.reference() == profile.reference());
        value["source"] = json!(source);
        value["shadowed"] = json!(shadowed);
        match profile.kind {
            Kind::General => {}
            Kind::Regex => {
                let place = self
                    .regex_order()
                    .iter()
                    .position(|name| Some(name) == profile.name.as_ref());
                value["order"] = if shadowed {
                    Value::Null
                } else {
                    json!(place.map(|place| place + 1))
                };
                value["target"] = json!(profile.target.unwrap_or_default());
                value["priority"] = json!(profile.priority.unwrap_or(0));
                value["ignore"] = json!(profile.ignored());
                // taken over unchanged from the wine template: it matches what that matches
                let unchanged = |known: &Profile| {
                    known.name == profile.name
                        && known.pattern == profile.pattern
                        && known.target.unwrap_or_default() == profile.target.unwrap_or_default()
                        && known.ignored() == profile.ignored()
                };
                if self.templates && wine_template().iter().any(unchanged) {
                    value["template"] = json!("wine");
                }
            }
            Kind::Game => value["ignore"] = json!(profile.ignored()),
        }
        value
    }

    /// `object` with the power profile under the key this daemon uses: `named` as
    /// `power_profile`, or `switch` as `performance`.
    fn with_power(&self, mut object: Value, named: Value, switch: Value) -> Value {
        match self.power {
            PowerForm::Named => object["power_profile"] = named,
            PowerForm::Switch => object["performance"] = switch,
        }
        object
    }

    fn list(&self) -> Value {
        let mut profiles = Vec::new();
        for kind in [Kind::General, Kind::Regex, Kind::Game] {
            for (layer, source) in [
                (&self.config, Source::Config),
                (&self.custom, Source::State),
            ] {
                let mut of_kind: Vec<&Profile> = layer.iter().filter(|p| p.kind == kind).collect();
                if kind == Kind::Game {
                    of_kind.sort_by_key(|profile| profile.key.clone());
                }
                profiles.extend(
                    of_kind
                        .into_iter()
                        .map(|profile| self.as_result(profile, source)),
                );
            }
        }
        let mut list = json!({
            "revision": self.revision,
            "version": 1,
            "sources": {
                "config": {"path": "/etc/gamecore/config.toml", "present": true},
                "state": {"path": "/var/lib/gamecore/profiles.toml", "present": !self.custom.is_empty(), "error": null}
            },
            "builtin": self.with_power(
                json!({"x3d_mode": "cache", "disable_split_lock": true, "start": "", "stop": ""}),
                json!("performance"),
                json!(true),
            ),
            "profiles": profiles,
            "regex_order": self.regex_order(),
        });
        if self.scx {
            list["builtin"]["scx_scheduler"] = json!("keep");
            list["builtin"]["scx_mode"] = json!("auto");
        }
        if self.threads {
            for key in ["nice", "cpu_weight", "io_priority", "pin_cores"] {
                list["builtin"][key] = json!("keep");
            }
        }
        if self.templates {
            let names: Vec<Option<String>> = wine_template()
                .into_iter()
                .map(|profile| profile.name)
                .collect();
            list["templates"] = json!({ "wine": names });
        }
        list
    }

    /// The regex profile that wins for a program.
    fn winning_regex(&self, name: &str, cmdline: Option<&str>) -> Option<&Profile> {
        self.regex_in_order().into_iter().find(|profile| {
            let Ok(regex) = compiled(profile.pattern.as_deref().unwrap_or_default()) else {
                return false;
            };
            match profile.target.unwrap_or_default() {
                Target::Name => regex.is_match(name),
                Target::Cmdline => cmdline.is_some_and(|cmdline| regex.is_match(cmdline)),
            }
        })
    }

    fn effective(&self, key: &str, cmdline: Option<&str>) -> Value {
        let key = key.to_lowercase();
        let in_effect = self.in_effect();
        let general = in_effect
            .iter()
            .find(|profile| profile.kind == Kind::General);
        let game = in_effect
            .iter()
            .find(|profile| profile.reference() == Origin::Game { key: key.clone() });
        let program = if is_appid(&key) {
            "reaper"
        } else {
            key.as_str()
        };
        let regex = self.winning_regex(program, cmdline);
        let general_layer = general.map(|profile| profile.layer()).unwrap_or_default();
        let regex_layer = regex.map(|profile| profile.layer());
        let game_layer = game.map(|profile| profile.layer());
        let mut layers: Vec<(Origin, &Layer)> = vec![(Origin::General, &general_layer)];
        if let (Some(profile), Some(layer)) = (regex, &regex_layer) {
            layers.push((profile.reference(), layer));
        }
        if let (Some(profile), Some(layer)) = (game, &game_layer) {
            layers.push((profile.reference(), layer));
        }
        let effective = config::resolve(&layers);
        let origin = |origin: &Origin| gamecore_ui::protocol::reference_json(origin);
        let mut words = Vec::new();
        if effective.x3d_mode.value != config::X3dMode::Keep {
            words.push(format!("x3d_mode={}", effective.x3d_mode.value));
        }
        if effective.disable_split_lock.value {
            words.push("split-lock mitigation off".to_string());
        }
        let power = effective.power_profile.value;
        match self.power {
            PowerForm::Named if power != config::PowerProfile::Keep => {
                words.push(format!("power_profile={power}"))
            }
            PowerForm::Switch if power == config::PowerProfile::Performance => {
                words.push("performance profile".to_string())
            }
            _ => {}
        }
        let running = self.status["games"]
            .as_array()
            .is_some_and(|games| games.iter().any(|game| game["key"] == json!(key)));
        let mut answer = json!({
            "key": key,
            "name": game.and_then(|profile| profile.name.clone()).unwrap_or_else(|| key.clone()),
            "recognised": game.is_some() || regex.is_some() || is_appid(&key),
            "ignore": match game {
                Some(game) => game.ignored(),
                None => regex.is_some_and(|profile| profile.ignored()),
            },
            "running": running,
            "regex": regex.and_then(|profile| profile.name.clone()),
            "profile": self.with_power(
                json!({
                    "x3d_mode": effective.x3d_mode.value,
                    "disable_split_lock": effective.disable_split_lock.value,
                    "start": effective.start.value,
                    "stop": effective.stop.value,
                }),
                json!(power),
                json!(power == config::PowerProfile::Performance),
            ),
            "describe": if words.is_empty() { "no changes".to_string() } else { words.join(", ") },
            "why": {
                "layers": layers.iter().map(|(reference, _)| origin(reference)).collect::<Vec<_>>(),
                "fields": self.with_power(
                    json!({
                        "x3d_mode": origin(&effective.x3d_mode.origin),
                        "disable_split_lock": origin(&effective.disable_split_lock.origin),
                        "start": origin(&effective.start.origin),
                        "stop": origin(&effective.stop.origin),
                    }),
                    origin(&effective.power_profile.origin),
                    origin(&effective.power_profile.origin),
                )
            }
        });
        if self.scx {
            answer["profile"]["scx_scheduler"] = json!(effective.scx_scheduler.value);
            answer["profile"]["scx_mode"] = json!(effective.scx_mode.value);
            answer["why"]["fields"]["scx_scheduler"] = origin(&effective.scx_scheduler.origin);
            answer["why"]["fields"]["scx_mode"] = origin(&effective.scx_mode.origin);
        }
        answer
    }

    /// A process with what the configuration makes of it. A process with a field `steam`
    /// (`key`, `steam_type`, `title`) is an app Steam started that Steam calls so: no game,
    /// unless a game profile names its AppId.
    fn process(&self, process: &Value) -> Value {
        if let Some(steam) = process.get("steam") {
            let key = steam["key"].as_str().unwrap_or_default();
            let has_profile = self.in_effect().iter().any(|profile| {
                profile.reference()
                    == Origin::Game {
                        key: key.to_string(),
                    }
            });
            let mut process = process.clone();
            process["cmdline_truncated"] = json!(false);
            process["game"] = json!({
                "key": key,
                "by": "steam",
                "regex": null,
                "ignored": !has_profile,
                "steam_type": if has_profile { Value::Null } else { steam["steam_type"].clone() },
                "title": if has_profile { Value::Null } else { steam["title"].clone() },
                "running": has_profile,
                "layers": [],
            });
            return process;
        }
        let name = process["name"].as_str().unwrap_or_default();
        let cmdline = process["cmdline"].as_str();
        let regex = self.winning_regex(name, cmdline);
        let has_profile = self.in_effect().iter().any(|profile| {
            profile.reference()
                == Origin::Game {
                    key: name.to_string(),
                }
        });
        let mut process = process.clone();
        process["cmdline_truncated"] = json!(false);
        process["game"] = if has_profile || regex.is_some() {
            let effective = self.effective(name, cmdline);
            json!({
                "key": name,
                "by": if has_profile { "profile" } else { "regex" },
                "regex": regex.and_then(|profile| profile.name.clone()),
                "ignored": effective["ignore"],
                "running": effective["running"],
                "layers": effective["why"]["layers"],
            })
        } else {
            Value::Null
        };
        process
    }

    /// Read and check the profile of a `profiles.set` or `profiles.check`.
    fn checked_profile(&self, params: &Value) -> Result<Profile, (i64, &'static str, String)> {
        let Some(object) = params.get("profile").and_then(Value::as_object) else {
            return refuse(-32602, "invalid_params", "'profile' is missing");
        };
        const KNOWN: [&str; 14] = [
            "kind",
            "name",
            "key",
            "source",
            "shadowed",
            "order",
            "pattern",
            "target",
            "priority",
            "ignore",
            "x3d_mode",
            "disable_split_lock",
            "performance",
            "start",
        ];
        // `performance` is still taken by a daemon that writes `power_profile`; the other way
        // round the key does not exist yet
        let known = |key: &str| {
            KNOWN.contains(&key)
                || key == "stop"
                || (key == "power_profile" && self.power == PowerForm::Named)
                || (matches!(key, "scx_scheduler" | "scx_mode") && self.scx)
                || (matches!(key, "nice" | "cpu_weight" | "io_priority" | "pin_cores")
                    && self.threads)
                // the free settings and the screen blanking, as today's daemon knows them
                || (matches!(key, "sysfs" | "sysctl" | "units" | "inhibit_idle") && self.threads)
        };
        if let Some(unknown) = object.keys().find(|key| !known(key)) {
            return refuse(2, "invalid_profile", format!("unknown key '{unknown}'"));
        }
        let profile: Profile = serde_json::from_value(Value::Object(object.clone()))
            .map_err(|error| (2, "invalid_profile", error.to_string()))?;
        let mut profile = profile.written_as(PowerForm::Named);
        profile.source = Source::State;
        profile.shadowed = false;
        profile.order = None;
        match profile.kind {
            Kind::General => {
                if profile.name.is_some() || profile.ignore.is_some() {
                    return refuse(
                        2,
                        "invalid_profile",
                        "default: 'name' and 'ignore' only make sense for a single game",
                    );
                }
            }
            Kind::Regex => {
                let name = profile.name.clone().unwrap_or_default();
                if name.is_empty() {
                    return refuse(2, "invalid_profile", "regex: 'name' is empty");
                }
                let Some(pattern) = &profile.pattern else {
                    return refuse(
                        2,
                        "invalid_profile",
                        format!("regex \"{name}\": 'pattern' is missing"),
                    );
                };
                if let Err(error) = compiled(pattern) {
                    return refuse(3, "invalid_pattern", format!("regex \"{name}\": {error}"));
                }
                profile.target = Some(profile.target.unwrap_or_default());
                profile.priority = Some(profile.priority.unwrap_or(0));
                profile.ignore = Some(profile.ignored());
            }
            Kind::Game => {
                let key = profile.key.clone().unwrap_or_default().to_lowercase();
                if key.is_empty() {
                    return refuse(2, "invalid_profile", "games: empty key");
                }
                profile.key = Some(key);
                profile.ignore = Some(profile.ignored());
            }
        }
        Ok(profile)
    }

    fn check_revision(&self, params: &Value) -> Result<(), (i64, &'static str, String)> {
        match params.get("if_revision").and_then(Value::as_u64) {
            Some(expected) if expected != self.revision => refuse(
                6,
                "conflict",
                format!(
                    "the configuration is at revision {}, not {expected}",
                    self.revision
                ),
            ),
            _ => Ok(()),
        }
    }

    fn may_write(&self) -> Result<(), (i64, &'static str, String)> {
        if !self.write {
            return refuse(
                1,
                "permission_denied",
                "only root and members of the group wheel may change profiles",
            );
        }
        if self.storage_fails {
            return refuse(
                7,
                "storage_failed",
                "/var/lib/gamecore/profiles.toml: No space left on device",
            );
        }
        Ok(())
    }

    /// `profiles.set` (and, with `save` false, `profiles.check`).
    fn set(&mut self, params: &Value, save: bool) -> Answer {
        // who is asking comes first, whatever else is wrong with the request
        if save && !self.write {
            self.may_write()?;
        }
        let profile = self.checked_profile(params)?;
        let replaces: Option<Origin> = match params.get("replaces") {
            Some(reference) => Some(
                serde_json::from_value(reference.clone())
                    .map_err(|error| (-32602, "invalid_params", error.to_string()))?,
            ),
            None => None,
        };
        if save {
            self.may_write()?;
            self.check_revision(params)?;
        }
        let place = match &replaces {
            Some(reference) => match self
                .custom
                .iter()
                .position(|own| &own.reference() == reference)
            {
                Some(place) => Some(place),
                None => {
                    return refuse(
                        4,
                        "not_found",
                        "'replaces' names no profile of the daemon's own file",
                    )
                }
            },
            None => self
                .custom
                .iter()
                .position(|own| own.reference() == profile.reference()),
        };
        if let Some(replaced) = &replaces {
            // renaming onto a name another entry has: nothing is merged or lost
            if replaced != &profile.reference()
                && self
                    .custom
                    .iter()
                    .any(|own| own.reference() == profile.reference())
            {
                return refuse(
                    2,
                    "invalid_profile",
                    "another profile of the daemon's own file already has this name",
                );
            }
        }
        let created = !self
            .custom
            .iter()
            .any(|own| own.reference() == profile.reference());
        let overrides = self
            .config
            .iter()
            .any(|declared| declared.reference() == profile.reference());
        let running: Vec<(String, String, String)> = self.status["games"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|game| {
                let key = game["key"].as_str().unwrap_or_default().to_string();
                let before = self.effective(&key, None)["describe"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                (
                    key,
                    game["name"].as_str().unwrap_or_default().to_string(),
                    before,
                )
            })
            .collect();
        let before = self.custom.clone();
        match place {
            Some(place) => self.custom[place] = profile.clone(),
            None => self.custom.push(profile.clone()),
        }
        let affected: Vec<Value> = running
            .iter()
            .filter_map(|(key, name, before)| {
                let now = self.effective(key, None);
                let after = if now["ignore"] == json!(true) {
                    "no game any more".to_string()
                } else {
                    now["describe"].as_str().unwrap_or_default().to_string()
                };
                (before != &after)
                    .then(|| json!({"key": key, "name": name, "before": before, "after": after}))
            })
            .collect();
        let mut result = json!({
            "profile": self.as_result(&profile, Source::State),
            "created": created,
            "overrides": overrides,
            "regex_order": self.regex_order(),
        });
        if save {
            self.revision += 1;
            result["revision"] = json!(self.revision);
        } else {
            self.custom = before;
            result["affected"] = json!(affected);
        }
        Ok(result)
    }

    fn delete(&mut self, params: &Value) -> Answer {
        let Some(reference) = params.get("profile") else {
            return refuse(-32602, "invalid_params", "'profile' is missing");
        };
        let reference: Origin = serde_json::from_value(reference.clone())
            .map_err(|error| (-32602, "invalid_params", error.to_string()))?;
        self.may_write()?;
        self.check_revision(params)?;
        let declared = self
            .config
            .iter()
            .any(|profile| profile.reference() == reference);
        let Some(place) = self
            .custom
            .iter()
            .position(|own| own.reference() == reference)
        else {
            return if declared {
                refuse(
                    5,
                    "read_only",
                    "the profile is declarative; it can be overridden, not deleted",
                )
            } else {
                refuse(4, "not_found", "there is no such profile")
            };
        };
        self.custom.remove(place);
        self.revision += 1;
        Ok(
            json!({"uncovered": declared, "regex_order": self.regex_order(), "revision": self.revision}),
        )
    }

    fn export(&self, params: &Value) -> Answer {
        let profiles: Vec<Profile> = match params
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("state")
        {
            "state" => self.custom.clone(),
            "config" => self.config.clone(),
            "effective" => {
                let mut all: Vec<Profile> = self
                    .in_effect()
                    .into_iter()
                    .filter(|p| p.kind != Kind::Regex)
                    .cloned()
                    .collect();
                all.extend(self.regex_in_order().into_iter().cloned());
                all
            }
            other => {
                return refuse(
                    -32602,
                    "invalid_params",
                    format!("unknown source '{other}'"),
                )
            }
        };
        let wanted: Option<Vec<Origin>> = match params.get("profiles") {
            Some(list) => Some(
                serde_json::from_value(list.clone())
                    .map_err(|error| (-32602, "invalid_params", error.to_string()))?,
            ),
            None => None,
        };
        if let Some(missing) = wanted.iter().flatten().find(|reference| {
            !profiles
                .iter()
                .any(|profile| &&profile.reference() == reference)
        }) {
            return refuse(4, "not_found", format!("there is no {missing}"));
        }
        let chosen: Vec<&Profile> = profiles
            .iter()
            .filter(|profile| {
                wanted
                    .as_ref()
                    .is_none_or(|wanted| wanted.contains(&profile.reference()))
            })
            .collect();
        let quoted = |text: &str| toml::Value::String(text.to_string()).to_string();
        let settings = |profile: &Profile| {
            let mut lines = String::new();
            if let Some(mode) = profile.x3d_mode {
                lines.push_str(&format!("x3d_mode = \"{mode}\"\n"));
            }
            if let Some(value) = profile.disable_split_lock {
                lines.push_str(&format!("disable_split_lock = {value}\n"));
            }
            match (profile.layer().power_profile, self.power) {
                (Some(power), PowerForm::Named) => {
                    lines.push_str(&format!("power_profile = \"{power}\"\n"))
                }
                (Some(power), PowerForm::Switch) => lines.push_str(&format!(
                    "performance = {}\n",
                    power == config::PowerProfile::Performance
                )),
                (None, _) => {}
            }
            if let Some(value) = &profile.start {
                lines.push_str(&format!("start = {}\n", quoted(value)));
            }
            if let Some(value) = &profile.stop {
                lines.push_str(&format!("stop = {}\n", quoted(value)));
            }
            lines
        };
        let mut text = String::from("version = 1\n");
        for kind in [Kind::General, Kind::Regex, Kind::Game] {
            for profile in chosen.iter().filter(|profile| profile.kind == kind) {
                match kind {
                    Kind::General => text.push_str("\n[default]\n"),
                    Kind::Regex => {
                        text.push_str(&format!(
                            "\n[[regex]]\nname = {}\npattern = {}\n",
                            quoted(profile.name.as_deref().unwrap_or_default()),
                            quoted(profile.pattern.as_deref().unwrap_or_default())
                        ));
                        if profile.target == Some(Target::Cmdline) {
                            text.push_str("target = \"cmdline\"\n");
                        }
                        if let Some(priority) = profile.priority.filter(|priority| *priority != 0) {
                            text.push_str(&format!("priority = {priority}\n"));
                        }
                        if profile.ignored() {
                            text.push_str("ignore = true\n");
                        }
                    }
                    Kind::Game => {
                        text.push_str(&format!(
                            "\n[games.{}]\n",
                            quoted(profile.key.as_deref().unwrap_or_default())
                        ));
                        if let Some(name) = &profile.name {
                            text.push_str(&format!("name = {}\n", quoted(name)));
                        }
                        if profile.ignored() {
                            text.push_str("ignore = true\n");
                        }
                    }
                }
                text.push_str(&settings(profile));
            }
        }
        Ok(json!({"format": "toml", "version": 1, "count": chosen.len(), "text": text}))
    }

    fn import(&mut self, params: &Value) -> Answer {
        let Some(text) = params.get("text").and_then(Value::as_str) else {
            return refuse(-32602, "invalid_params", "'text' is missing");
        };
        let replace = match params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("merge")
        {
            "merge" => false,
            "replace" => true,
            other => return refuse(-32602, "invalid_params", format!("unknown mode '{other}'")),
        };
        let dry_run = params
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // who is asking comes first
        if !dry_run && !self.write {
            self.may_write()?;
        }
        let table: toml::Table =
            toml::from_str(text).map_err(|error| (2, "invalid_profile", error.to_string()))?;
        let parsed = Config::parse(text).map_err(|error| (2, "invalid_profile", error))?;
        let imported = profiles_of(&parsed, Source::State);
        for profile in imported
            .iter()
            .filter(|profile| profile.kind == Kind::Regex)
        {
            if let Err(error) = compiled(profile.pattern.as_deref().unwrap_or_default()) {
                // an import reports an invalid pattern as part of an invalid text
                return refuse(
                    2,
                    "invalid_profile",
                    format!(
                        "regex \"{}\": {error}",
                        profile.name.clone().unwrap_or_default()
                    ),
                );
            }
        }
        if !dry_run {
            self.may_write()?;
            self.check_revision(params)?;
        }
        let references = |profiles: &[&Profile]| -> Vec<Value> {
            profiles
                .iter()
                .map(|profile| gamecore_ui::protocol::reference_json(&profile.reference()))
                .collect()
        };
        let known = |profile: &&Profile| {
            self.custom
                .iter()
                .any(|own| own.reference() == profile.reference())
        };
        let added: Vec<&Profile> = imported.iter().filter(|profile| !known(profile)).collect();
        let replaced: Vec<&Profile> = imported.iter().filter(known).collect();
        let removed: Vec<&Profile> = if replace {
            self.custom
                .iter()
                .filter(|own| {
                    !imported
                        .iter()
                        .any(|profile| profile.reference() == own.reference())
                })
                .collect()
        } else {
            Vec::new()
        };
        let ignored: Vec<&String> = table
            .keys()
            .filter(|key| !["version", "default", "regex", "games"].contains(&key.as_str()))
            .collect();
        let mut result = json!({
            "added": references(&added),
            "replaced": references(&replaced),
            "removed": references(&removed),
            "ignored": ignored,
        });
        if !dry_run {
            let mut custom = if replace {
                Vec::new()
            } else {
                self.custom.clone()
            };
            for profile in imported {
                match custom
                    .iter()
                    .position(|own| own.reference() == profile.reference())
                {
                    Some(place) => custom[place] = profile,
                    None => custom.push(profile),
                }
            }
            self.custom = custom;
            self.revision += 1;
        }
        result["regex_order"] = json!(self.regex_order());
        result["revision"] = json!(self.revision);
        Ok(result)
    }

    fn regex_test(&self, params: &Value) -> Answer {
        let Some(pattern) = params.get("pattern").and_then(Value::as_str) else {
            return refuse(-32602, "invalid_params", "'pattern' is missing");
        };
        let regex = compiled(pattern).map_err(|error| (3, "invalid_pattern", error))?;
        let cmdline = params.get("target").and_then(Value::as_str) == Some("cmdline");
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
        let matches: Vec<Value> = self
            .processes
            .iter()
            .filter(|process| {
                regex.is_match(
                    process[if cmdline { "cmdline" } else { "name" }]
                        .as_str()
                        .unwrap_or_default(),
                )
            })
            .map(|process| self.process(process))
            .collect();
        Ok(json!({
            "total": matches.len(),
            "truncated": matches.len() > limit,
            "matches": matches.into_iter().take(limit).collect::<Vec<_>>(),
            "scanned": self.processes.len(),
            "age_ms": 0,
        }))
    }

    fn handle(&mut self, method: &str, params: &Value, stream: &UnixStream) -> Answer {
        match method {
            "hello" => Ok(json!({
                "protocol": match self.power {
                    PowerForm::Switch => 1,
                    PowerForm::Named => 2,
                },
                "version": "0.1.0", "pid": std::process::id(), "started": 1764412800u64,
                "dry_run": false, "write": self.write, "write_group": "wheel", "revision": self.revision,
            })),
            "status" => Ok(self.status.clone()),
            "hardware" => Ok(self.hardware.clone()),
            "profiles.list" => Ok(self.list()),
            "profiles.effective" => {
                match (params.get("key").and_then(Value::as_str), params.get("pid")) {
                    (Some(key), None) => Ok(self.effective(key, None)),
                    (None, Some(pid)) => {
                        match self.processes.iter().find(|process| &process["pid"] == pid) {
                            Some(process) => Ok(self.effective(
                                process["name"].as_str().unwrap_or_default(),
                                process["cmdline"].as_str(),
                            )),
                            None => refuse(4, "not_found", format!("there is no process {pid}")),
                        }
                    }
                    _ => refuse(
                        -32602,
                        "invalid_params",
                        "exactly one of 'key' and 'pid' is needed",
                    ),
                }
            }
            "profiles.check" => self.set(params, false),
            "profiles.set" => self.set(params, true),
            "profiles.delete" => self.delete(params),
            "profiles.export" => self.export(params),
            "profiles.import" => self.import(params),
            "processes.list" => {
                let games_only = params
                    .get("games_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let processes: Vec<Value> = self
                    .processes
                    .iter()
                    .map(|process| self.process(process))
                    .filter(|process| !games_only || !process["game"].is_null())
                    .collect();
                Ok(
                    json!({"total": processes.len(), "processes": processes, "truncated": false, "age_ms": 0}),
                )
            }
            "regex.test" => self.regex_test(params),
            "games.seen" => match &self.seen {
                Some(games) => Ok(json!({ "limit": 500, "games": games })),
                None => refuse(-32601, "method_not_found", "no method games.seen"),
            },
            "games.forget" => {
                let keys: Vec<String> = params
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|keys| {
                        keys.iter()
                            .filter_map(|key| key.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if self.seen.is_none() {
                    return refuse(-32601, "method_not_found", "no method games.forget");
                }
                if keys.is_empty() {
                    return refuse(-32602, "invalid_params", "'keys' is missing or empty");
                }
                if !self.write {
                    return refuse(
                        3,
                        "permission_denied",
                        "forgetting needs the right to profiles",
                    );
                }
                // an unknown key is simply not among the forgotten
                let games = self.seen.as_mut().expect("checked above");
                let forgotten: Vec<String> = keys
                    .into_iter()
                    .filter(|key| games.iter().any(|game| game["key"] == key.as_str()))
                    .collect();
                games.retain(|game| !forgotten.iter().any(|key| game["key"] == key.as_str()));
                self.emit("profiles_changed", json!({}));
                Ok(json!({ "forgotten": forgotten }))
            }
            "subscribe" => {
                if let Ok(stream) = stream.try_clone() {
                    self.subscribers.push(stream);
                }
                Ok(
                    json!({"subscribed": ["game_started", "game_changed", "game_ended", "setting_changed", "gamemode_changed", "config_changed"]}),
                )
            }
            "unsubscribe" => Ok(json!({"subscribed": []})),
            other => refuse(
                -32601,
                "method_not_found",
                format!("unknown method '{other}'"),
            ),
        }
    }

    /// Send an event to everyone who subscribed.
    pub fn emit(&mut self, event: &str, data: Value) {
        let line = format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "method": "event", "params": {"event": event, "data": data}})
        );
        self.subscribers
            .retain_mut(|stream| stream.write_all(line.as_bytes()).is_ok());
    }
}

fn serve(stream: UnixStream, state: Arc<Mutex<State>>) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut stream = stream;
    for line in BufReader::new(read_half).lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        let answer = {
            let mut state = state.lock().unwrap();
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                let _ = stream.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"not JSON\",\"data\":{\"name\":\"parse_error\"}}}\n");
                continue;
            };
            let method = request["method"].as_str().unwrap_or_default().to_string();
            let params = request
                .get("params")
                .cloned()
                .unwrap_or(Value::Object(Map::new()));
            state.calls.push((method.clone(), params.clone()));
            match state.mode {
                Mode::Mute => continue,
                Mode::Garbage => "this is not JSON\n".to_string(),
                Mode::Normal => {
                    let before = state.revision;
                    let answer = match state.handle(&method, &params, &stream) {
                        Ok(result) => {
                            json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
                        }
                        Err((code, name, message)) => json!({
                            "jsonrpc": "2.0", "id": request["id"],
                            "error": {"code": code, "message": message, "data": {"name": name}}
                        }),
                    };
                    if state.revision != before {
                        let revision = state.revision;
                        state.emit(
                            "config_changed",
                            json!({"revision": revision, "cause": "socket"}),
                        );
                    }
                    format!("{answer}\n")
                }
            }
        };
        if stream.write_all(answer.as_bytes()).is_err() {
            return;
        }
    }
}

impl Mock {
    /// Listen on `path`. The stand-in starts with an idle status, no hardware and no profiles.
    pub fn start(path: &Path) -> Mock {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).expect("cannot listen on the socket");
        let state = Arc::new(Mutex::new(State {
            config: Vec::new(),
            custom: Vec::new(),
            revision: 1,
            write: true,
            status: json!({"games": [], "settings": {}, "gamemode": null}),
            hardware: json!({"cpu": {}, "settings": {}}),
            processes: Vec::new(),
            mode: Mode::Normal,
            storage_fails: false,
            power: PowerForm::Named,
            templates: true,
            scx: false,
            threads: false,
            seen: None,
            calls: Vec::new(),
            subscribers: Vec::new(),
            connections: Vec::new(),
        }));
        let shared = state.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = shared.clone();
                if let Ok(kept) = stream.try_clone() {
                    state.lock().unwrap().connections.push(kept);
                }
                thread::spawn(move || serve(stream, state));
            }
        });
        Mock {
            path: path.to_path_buf(),
            state,
        }
    }

    /// Change the stand-in's state; `config_changed` is the caller's to send if it matters.
    pub fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.state.lock().unwrap())
    }

    /// The requests of one method that came in so far.
    pub fn calls(&self, method: &str) -> Vec<Value> {
        self.with(|state| {
            state
                .calls
                .iter()
                .filter(|(name, _)| name == method)
                .map(|(_, params)| params.clone())
                .collect()
        })
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        for connection in self.state.lock().unwrap().connections.drain(..) {
            let _ = connection.shutdown(std::net::Shutdown::Both);
        }
    }
}

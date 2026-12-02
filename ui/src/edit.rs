//! Changing profiles: what the editor works on, what is wrong with it before the daemon is
//! even asked, and what is sent to the daemon. No widgets here.

use serde_json::{json, Value};

use crate::config::{
    CpuWeight, Layer, Nice, PowerProfile, ScxMode, SCX_KEEP, SCX_NONE, THREADS_KEEP,
};
use crate::model::{Game, Origin, State};
use crate::protocol::{reference_json, Imported, Kind, PowerForm, Profile, ProfileList, Source};
use crate::view::{
    cores_text, game_title, io_text, nice_text, power_name, running_layer, scheduler_text,
    scx_mode_name, weight_text, Field, Machine,
};

/// How the editor was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    New,
    /// One of the user's own profiles is changed.
    Edit,
    /// A declarative profile gets a version of the user's that replaces it.
    Override,
    Duplicate,
}

/// The profile the editor is working on.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub profile: Profile,
    /// The user's own entry the editor was opened from. Saving takes its place, also when the
    /// name or key was changed.
    pub replaces: Option<Origin>,
    /// The revision of the configuration the draft was made from.
    pub revision: u64,
    pub intent: Intent,
}

/// The input a remark is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Name,
    Key,
    Pattern,
    /// The own list of CPUs of "Pin to cores".
    Cores,
}

/// Something to tell the user about a draft before it is saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Remark {
    pub input: Input,
    pub message: String,
    /// The draft cannot be saved like this.
    pub blocks: bool,
}

impl Draft {
    pub fn new(kind: Kind, revision: u64) -> Draft {
        Draft {
            profile: Profile {
                kind,
                source: Source::State,
                ..Profile::default()
            },
            replaces: None,
            revision,
            intent: Intent::New,
        }
    }

    /// Change a profile: the user's own in place, a declarative one by overriding it.
    pub fn edit(profile: &Profile, revision: u64) -> Draft {
        let own = profile.source == Source::State;
        Draft {
            // the power profile by name, however this daemon wrote it
            profile: Profile {
                source: Source::State,
                shadowed: false,
                order: None,
                ..profile.clone().written_as(PowerForm::Named)
            },
            replaces: own.then(|| profile.reference()),
            revision,
            intent: if own { Intent::Edit } else { Intent::Override },
        }
    }

    /// A copy under a name that is still free. A game profile's copy needs a key of its own,
    /// which only the user knows.
    pub fn duplicate(profile: &Profile, list: &ProfileList) -> Draft {
        let mut copy = Draft::edit(profile, list.revision);
        copy.replaces = None;
        copy.intent = Intent::Duplicate;
        match profile.kind {
            Kind::General => {}
            Kind::Regex => {
                let base = profile.name.clone().unwrap_or_default();
                let taken = |name: &str| {
                    list.profiles.iter().any(|other| {
                        other.kind == Kind::Regex && other.name.as_deref() == Some(name)
                    })
                };
                let mut name = format!("{base} copy");
                let mut number = 2;
                while taken(&name) {
                    name = format!("{base} copy {number}");
                    number += 1;
                }
                copy.profile.name = Some(name);
            }
            Kind::Game => copy.profile.key = None,
        }
        copy
    }

    /// The title of the editor.
    pub fn title(&self) -> String {
        let what = match self.profile.kind {
            Kind::General => "general profile",
            Kind::Regex => "regex profile",
            Kind::Game => "game profile",
        };
        match (self.intent, self.profile.kind) {
            (Intent::Override, _) => format!("Override {what}"),
            (Intent::New, Kind::General) | (Intent::Edit, _) => format!("Edit {what}"),
            (Intent::New, _) => format!("New {what}"),
            (Intent::Duplicate, _) => format!("Duplicate {what}"),
        }
    }

    /// The reference the draft would be saved under; a game's key in lower case, as the
    /// daemon stores it.
    pub fn reference(&self) -> Origin {
        match self.profile.reference() {
            Origin::Game { key } => Origin::Game {
                key: key.trim().to_lowercase(),
            },
            Origin::Regex { name } => Origin::Regex {
                name: name.trim().to_string(),
            },
            other => other,
        }
    }

    /// What can be said about the draft without asking the daemon.
    pub fn remarks(&self, list: &ProfileList) -> Vec<Remark> {
        let mut remarks = Vec::new();
        let blocks = |input, message: &str| Remark {
            input,
            message: message.to_string(),
            blocks: true,
        };
        // an own list of CPUs that is none is said before the daemon is asked, and not saved
        if let Some(cores) = self.profile.pin_cores.as_deref() {
            if !["cache", "p-cores", THREADS_KEEP].contains(&cores) {
                if let Some(problem) = cpu_list_problem(cores) {
                    remarks.push(blocks(Input::Cores, &format!("Pin to cores: {problem}")));
                }
            }
        }
        let (input, identity) = match self.profile.kind {
            Kind::General => return remarks,
            Kind::Regex => {
                let name = self.profile.name.clone().unwrap_or_default();
                if name.trim().is_empty() {
                    remarks.push(blocks(Input::Name, "Give the profile a name."));
                }
                if self
                    .profile
                    .pattern
                    .as_deref()
                    .unwrap_or_default()
                    .is_empty()
                {
                    remarks.push(blocks(
                        Input::Pattern,
                        "Enter a pattern. An empty one would match every program.",
                    ));
                }
                (Input::Name, name)
            }
            Kind::Game => {
                let key = self.profile.key.clone().unwrap_or_default();
                if key.trim().is_empty() {
                    remarks.push(blocks(
                        Input::Key,
                        "Enter the Steam AppId or the program name of the game.",
                    ));
                } else if key.trim() != key.trim().to_lowercase() {
                    remarks.push(Remark {
                        input: Input::Key,
                        message: format!("Is stored in lower case: {}", key.trim().to_lowercase()),
                        blocks: false,
                    });
                }
                (Input::Key, key)
            }
        };
        if identity.trim().is_empty() {
            return remarks;
        }
        // Another profile under the same name? Saving would take its place.
        let reference = self.reference();
        if self.replaces.as_ref() == Some(&reference) {
            return remarks;
        }
        let existing = |source| {
            list.profiles
                .iter()
                .any(|other| other.source == source && other.reference() == reference)
        };
        if existing(Source::State) && self.replaces.is_some() {
            // renaming onto another entry: the daemon refuses, nothing is merged or lost
            remarks.push(Remark {
                input,
                message: "Another of your profiles already has this name.".to_string(),
                blocks: true,
            });
        } else if existing(Source::State) {
            remarks.push(Remark {
                input,
                message: "You already have a profile under this name. Saving replaces it."
                    .to_string(),
                blocks: false,
            });
        } else if existing(Source::Config) && self.intent != Intent::Override {
            remarks.push(Remark {
                input,
                message: "A declarative profile has this name. Saving replaces it with yours."
                    .to_string(),
                blocks: false,
            });
        }
        remarks
    }

    /// Can the draft be sent to the daemon at all?
    pub fn complete(&self, list: &ProfileList) -> bool {
        !self.remarks(list).iter().any(|remark| remark.blocks)
    }

    /// The parameters of `profiles.check` and, with `save`, of `profiles.set`, for a daemon
    /// that writes the power profile in `form`.
    pub fn params(&self, save: bool, form: PowerForm) -> Value {
        let mut profile = self.profile.clone().written_as(form);
        match profile.kind {
            Kind::General => {}
            Kind::Regex => profile.name = profile.name.map(|name| name.trim().to_string()),
            Kind::Game => {
                profile.key = profile.key.map(|key| key.trim().to_string());
                // an empty display name is none
                profile.name = profile.name.filter(|name| !name.trim().is_empty());
            }
        }
        let mut params = json!({ "profile": profile });
        if let Some(replaces) = &self.replaces {
            // only needed when the entry moves to another name
            if replaces != &self.reference() {
                params["replaces"] = reference_json(replaces);
            }
        }
        if save {
            params["if_revision"] = json!(self.revision);
        }
        params
    }
}

/// What the card of a running game offers for keeping the settings the game has now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromGame {
    /// There is no game profile for it: a new one, filled in.
    New,
    /// A declarative game profile applies: a version of the user's replaces it, filled in.
    Override,
    /// The user's own game profile applies: it is changed in place.
    Edit,
}

impl FromGame {
    pub fn of(key: &str, list: &ProfileList) -> FromGame {
        let reference = Origin::Game {
            key: key.to_string(),
        };
        match list.in_effect(&reference) {
            None => FromGame::New,
            Some(profile) if profile.source == Source::Config => FromGame::Override,
            Some(_) => FromGame::Edit,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FromGame::New => "Save as game profile",
            FromGame::Override => "Override",
            FromGame::Edit => "Edit",
        }
    }
}

/// A game profile for a running game, with the settings it has right now written into it, so
/// that it keeps them whatever later happens to the general or a regex profile. A setting that
/// does nothing on this machine is left to be inherited: written down, it would claim an
/// effect it does not have here. The user's own game profile is opened as it is.
pub fn from_game(game: &Game, list: &ProfileList, machine: &Machine) -> Draft {
    let reference = Origin::Game {
        key: game.key.clone(),
    };
    let mut draft = match list.in_effect(&reference) {
        Some(own) if own.source == Source::State => return Draft::edit(own, list.revision),
        // what the declarative profile says itself stays as it is
        Some(declared) => Draft::edit(declared, list.revision),
        None => {
            let mut draft = Draft::new(Kind::Game, list.revision);
            draft.profile.key = Some(game.key.clone());
            draft.profile.name = game_title(game);
            draft
        }
    };
    let running = effective_here(running_layer(game, list), machine);
    let mut layer = draft.profile.layer();
    layer.x3d_mode = layer.x3d_mode.or(running.x3d_mode);
    layer.disable_split_lock = layer.disable_split_lock.or(running.disable_split_lock);
    // only when it is on: off is the built-in value, and a daemon from before the setting
    // would refuse the key
    layer.inhibit_idle = layer.inhibit_idle.or(running.inhibit_idle.filter(|on| *on));
    layer.power_profile = layer.power_profile.or(running.power_profile);
    // a daemon from before the sched_ext scheduler would refuse its keys
    let scx = list.knows_scx();
    layer.scx_scheduler = layer
        .scx_scheduler
        .or(running.scx_scheduler.filter(|_| scx));
    // a mode only means something with a scheduler by name
    let named = layer
        .scx_scheduler
        .as_deref()
        .is_some_and(|scheduler| scheduler != SCX_NONE && scheduler != SCX_KEEP);
    layer.scx_mode = layer.scx_mode.or(running.scx_mode.filter(|_| named));
    // the same for the priorities and cores
    let threads = list.knows_threads();
    layer.nice = layer.nice.or(running.nice.filter(|_| threads));
    let weight = list.knows_weight();
    layer.cpu_weight = layer.cpu_weight.or(running.cpu_weight.filter(|_| weight));
    layer.io_priority = layer
        .io_priority
        .or(running.io_priority.filter(|_| threads));
    layer.pin_cores = layer.pin_cores.or(running.pin_cores.filter(|_| threads));
    layer.start = layer.start.or(running.start);
    layer.stop = layer.stop.or(running.stop);
    draft.profile.set_layer(layer);
    draft
}

/// The settings of `layer` that do something on this machine; the others unset.
fn effective_here(mut layer: Layer, machine: &Machine) -> Layer {
    let works = |field| {
        machine
            .support(field)
            .is_none_or(|support| match support.state {
                State::Applicable => true,
                State::NoEffect => support.forced,
                State::NotApplicable => false,
            })
    };
    if !works(Field::X3dMode) {
        layer.x3d_mode = None;
    }
    if !works(Field::DisableSplitLock) {
        layer.disable_split_lock = None;
    }
    if !works(Field::InhibitIdle) {
        layer.inhibit_idle = None;
    }
    let offered = layer
        .power_profile
        .is_some_and(|profile| machine.offers(profile));
    if !works(Field::PowerProfile) || !offered {
        layer.power_profile = None;
    }
    let offered = layer
        .scx_scheduler
        .as_deref()
        .is_some_and(|scheduler| machine.offers_scheduler(scheduler));
    if !works(Field::ScxScheduler) || !offered {
        // the mode is of no use without its scheduler
        layer.scx_scheduler = None;
        layer.scx_mode = None;
    }
    if !works(Field::Nice) {
        layer.nice = None;
    }
    if !works(Field::CpuWeight) {
        layer.cpu_weight = None;
    }
    if !works(Field::IoPriority) {
        layer.io_priority = None;
    }
    let offered = layer
        .pin_cores
        .as_deref()
        .is_some_and(|cores| machine.offers_cores(cores));
    if !works(Field::PinCores) || !offered {
        layer.pin_cores = None;
    }
    layer
}

/// What the editor offers for the CPU priority: saying nothing (`inherit`), every nice value
/// from the highest priority to the lowest, and leaving the priority alone, as (label, value).
pub fn nice_choices(inherit: &str) -> Vec<(String, Option<Nice>)> {
    std::iter::once((inherit.to_string(), None))
        .chain((Nice::MIN..=Nice::MAX).map(|value| {
            let nice = Nice::Value(value);
            (nice_text(nice), Some(nice))
        }))
        .chain(std::iter::once((nice_text(Nice::Keep), Some(Nice::Keep))))
        .collect()
}

/// What the editor offers for the CPU weight: saying nothing (`inherit`), a range of weights
/// around systemd's default of 100, and leaving the weight alone; a weight that is chosen
/// (`current`) and none of these stays in the list.
pub fn weight_choices(
    inherit: &str,
    current: Option<CpuWeight>,
) -> Vec<(String, Option<CpuWeight>)> {
    let mut values: Vec<u32> = vec![10, 25, 50, 100, 200, 500, 1000, 2000, 5000, 10000];
    if let Some(CpuWeight::Value(value)) = current {
        if !values.contains(&value) {
            values.push(value);
            values.sort_unstable();
        }
    }
    std::iter::once((inherit.to_string(), None))
        .chain(values.into_iter().map(|value| {
            let weight = CpuWeight::Value(value);
            (weight_text(weight), Some(weight))
        }))
        .chain(std::iter::once((
            weight_text(CpuWeight::Keep),
            Some(CpuWeight::Keep),
        )))
        .collect()
}

/// What the editor offers for the I/O priority: saying nothing (`inherit`), best effort and
/// realtime with their levels, idle, and leaving the priority alone; a value that is chosen
/// (`current`) and none of these stays in the list.
pub fn io_choices(inherit: &str, current: Option<&str>) -> Vec<(String, Option<String>)> {
    let mut values: Vec<String> = (0..8).map(|level| format!("best-effort/{level}")).collect();
    values.extend((0..8).map(|level| format!("realtime/{level}")));
    values.push("idle".to_string());
    if let Some(current) = current.filter(|c| *c != THREADS_KEEP && !values.iter().any(|v| v == c))
    {
        values.push(current.to_string());
    }
    values.push(THREADS_KEEP.to_string());
    std::iter::once((inherit.to_string(), None))
        .chain(
            values
                .into_iter()
                .map(|value| (io_text(&value), Some(value))),
        )
        .collect()
}

/// One choice of the row that pins a game to cores.
#[derive(Debug, Clone, PartialEq)]
pub struct CoresChoice {
    pub label: String,
    /// None: the profile says nothing. Else `cache`, `p-cores`, `keep`, or for the choice
    /// "Own list" the list as it is chosen (empty while none is).
    pub value: Option<String>,
    /// The choice that takes a list of CPUs.
    pub list: bool,
    /// The machine lacks this named choice; it is listed only because it is chosen.
    pub missing: bool,
}

/// What the editor offers for `pin_cores` in a game profile: saying nothing (`inherit`), the
/// named choices this machine has (with their CPUs), a list of CPUs, and leaving the cores
/// alone. A named choice that is chosen (`current`) although the machine lacks it stays,
/// marked.
pub fn cores_choices(inherit: &str, current: Option<&str>, machine: &Machine) -> Vec<CoresChoice> {
    let mut choices = vec![CoresChoice {
        label: inherit.to_string(),
        value: None,
        list: false,
        missing: false,
    }];
    for name in ["cache", "p-cores"] {
        let offered = machine.offers_cores(name);
        if offered || current == Some(name) {
            // short, so that the dropdown shows it whole; the CPUs are said below the row
            let label = if offered {
                cores_text(name)
            } else {
                format!("{} (not here)", cores_text(name))
            };
            choices.push(CoresChoice {
                label,
                value: Some(name.to_string()),
                list: false,
                missing: !offered,
            });
        }
    }
    let list = current.filter(|value| !["cache", "p-cores", THREADS_KEEP].contains(value));
    choices.push(CoresChoice {
        label: "Own list".to_string(),
        value: Some(list.unwrap_or_default().to_string()),
        list: true,
        missing: false,
    });
    choices.push(CoresChoice {
        label: cores_text(THREADS_KEEP),
        value: Some(THREADS_KEEP.to_string()),
        list: false,
        missing: false,
    });
    choices
}

/// The longest a choice of a dropdown may be: longer, it is cut off beside the row's text.
pub const LONGEST_CHOICE: usize = 22;

/// The fixed choices of the editor, after its first one ("Inherit" or "Built-in default").
pub const X3D_CHOICES: [&str; 3] = ["Cache", "Frequency", "Leave alone"];
pub const SPLIT_LOCK_CHOICES: [&str; 2] = ["Off", "Leave alone"];
pub const IDLE_CHOICES: [&str; 2] = ["Keep the screen on", "Leave alone"];

/// What is wrong with a list of CPUs as typed for "Own list", if anything: numbers and ranges
/// as lscpu shows them, separated by commas (`0-7,16-23`). None: it is a list.
pub fn cpu_list_problem(text: &str) -> Option<&'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Some("Enter the CPUs, such as 0-7,16-23");
    }
    let number = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    let fine = text
        .split(',')
        .all(|part| match part.trim().split_once('-') {
            Some((from, to)) => {
                number(from) && number(to) && from.parse::<u32>().ok() <= to.parse::<u32>().ok()
            }
            None => number(part.trim()),
        });
    (!fine).then_some("Not a CPU list; write it as 0-7,16-23")
}

/// The profiles a draft lies over, weakest first, as far as they are known: what its fields
/// come to where it says nothing. [default] lies over GameCore's built-in values only, a regex
/// profile over [default], a game profile over [default] and the regex profile that matches the
/// game. None for a game profile whose regex profile is not known (a key nobody asked the
/// daemon about yet): what it inherits is not shown then rather than guessed.
pub fn layers_below(
    draft: &Draft,
    list: &ProfileList,
    effective: &std::collections::BTreeMap<String, crate::protocol::Effective>,
) -> Option<Vec<(Origin, crate::config::Layer)>> {
    let general = || {
        list.in_effect(&Origin::General)
            .map(|general| (Origin::General, general.layer()))
    };
    match draft.profile.kind {
        Kind::General => Some(Vec::new()),
        Kind::Regex => Some(general().into_iter().collect()),
        Kind::Game => {
            let key = draft.reference();
            let Origin::Game { key } = key else {
                return None;
            };
            let known = effective.get(&key)?;
            let regex = known.regex.as_ref().and_then(|name| {
                let reference = Origin::Regex { name: name.clone() };
                list.in_effect(&reference)
                    .map(|profile| (reference, profile.layer()))
            });
            Some(general().into_iter().chain(regex).collect())
        }
    }
}

/// One choice of the row that sets the power profile.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerChoice {
    pub label: String,
    /// None: the profile says nothing, the value is inherited.
    pub value: Option<PowerProfile>,
    /// The machine does not have this profile; it is listed only because it is chosen.
    pub missing: bool,
}

/// What the editor offers for the power profile: saying nothing (`inherit`), the profiles this
/// machine has and this daemon can be told, and leaving the profile alone. A profile that is
/// chosen (`current`) although the machine lacks it stays in the list, marked.
pub fn power_choices(
    inherit: &str,
    current: Option<PowerProfile>,
    form: PowerForm,
    machine: &Machine,
) -> Vec<PowerChoice> {
    let choice = |label: &str, value| PowerChoice {
        label: label.to_string(),
        value,
        missing: false,
    };
    let mut choices = vec![choice(inherit, None)];
    for profile in PowerProfile::NAMED {
        let tellable = form == PowerForm::Named || profile.as_switch().is_some();
        if tellable && machine.offers(profile) {
            choices.push(choice(power_name(profile), Some(profile)));
        } else if current == Some(profile) {
            choices.push(PowerChoice {
                label: format!("{} (not here)", power_name(profile)),
                value: Some(profile),
                missing: true,
            });
        }
    }
    choices.push(choice("Leave alone", Some(PowerProfile::Keep)));
    choices
}

/// One choice of the row that sets the sched_ext scheduler.
#[derive(Debug, Clone, PartialEq)]
pub struct SchedulerChoice {
    pub label: String,
    /// None: the profile says nothing, the value is inherited. Else a scheduler by name,
    /// `none` or `keep`.
    pub value: Option<String>,
    /// scx_loader does not offer this scheduler here; it is listed only because it is chosen.
    pub missing: bool,
    /// GameCore does not start it while ananicy-cpp runs, and why (its rules set what the
    /// scheduler reads).
    pub blocked: Option<String>,
}

/// The settings a sched_ext scheduler decides itself, in the order of the editor: while a
/// profile ends up with one, they are locked (the daemon's `schedlock`, docs/sched-ext.md). The
/// X3D mode is none: it is set before the scheduler starts.
pub const SCX_LOCKED: [Field; 3] = [Field::Nice, Field::CpuWeight, Field::PinCores];

/// Why `field` is locked while the profile ends up with `scheduler` (`scx_lavd`, `none`,
/// `keep`): "Not with scx_lavd: it decides this itself". A profile that keeps the scheduler
/// is locked as well while one runs that GameCore did not start (`running`). None: not locked.
pub fn scx_lock(scheduler: &str, field: Field, running: Option<&str>) -> Option<String> {
    if !SCX_LOCKED.contains(&field) || scheduler == SCX_NONE {
        return None;
    }
    if scheduler == SCX_KEEP {
        let running = running?;
        return Some(format!(
            "{running} is running (not started by GameCore) and decides this itself"
        ));
    }
    Some(format!("Not with {scheduler}: it decides this itself"))
}

/// What choosing `scheduler` locks, as the scheduler row says it. None: nothing.
pub fn scx_locks_text(scheduler: &str) -> Option<String> {
    scx_lock(scheduler, Field::Nice, None)?;
    Some(format!(
        "{scheduler} decides nice, the CPU weight and the cores; the X3D mode is set before it \
         starts"
    ))
}

/// What the editor offers for the sched_ext scheduler: saying nothing (`inherit`), the
/// schedulers scx_loader offers here, no scheduler, and leaving the scheduler alone. A
/// scheduler that is chosen (`current`) although it is not offered stays in the list, marked.
/// Where nothing is known about the machine only the chosen one is listed by name.
pub fn scheduler_choices(
    inherit: &str,
    current: Option<&str>,
    machine: &Machine,
) -> Vec<SchedulerChoice> {
    let choice = |label: String, value: Option<&str>, missing| SchedulerChoice {
        label,
        value: value.map(str::to_string),
        missing,
        blocked: None,
    };
    let mut choices = vec![choice(inherit.to_string(), None, false)];
    let offered = machine.schedulers.clone().unwrap_or_default();
    for name in &offered {
        // one ananicy-cpp would get in the way of stays, marked with why
        match machine.ananicy_schedulers.get(name) {
            Some(why) => choices.push(SchedulerChoice {
                blocked: Some(why.clone()),
                ..choice(format!("{name} (blocked)"), Some(name), false)
            }),
            None => choices.push(choice(name.clone(), Some(name), false)),
        }
    }
    if let Some(name) = current.filter(|name| {
        *name != SCX_NONE && *name != SCX_KEEP && !offered.iter().any(|other| other == name)
    }) {
        if machine.offers_scheduler(name) {
            choices.push(choice(name.to_string(), Some(name), false));
        } else {
            choices.push(choice(format!("{name} (not here)"), Some(name), true));
        }
    }
    choices.push(choice(scheduler_text(SCX_NONE), Some(SCX_NONE), false));
    choices.push(choice(scheduler_text(SCX_KEEP), Some(SCX_KEEP), false));
    choices
}

/// One choice of the row that sets the scheduler mode.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeChoice {
    pub label: String,
    /// None: the profile says nothing, the mode is inherited.
    pub value: Option<ScxMode>,
    /// Not a mode of the scheduler; listed only because it is chosen.
    pub stale: bool,
}

/// What the editor offers for the mode of `scheduler`, the scheduler the profile ends up with:
/// saying nothing (`inherit`) and the modes scx_loader has for it. A chosen mode (`chosen`)
/// that is not one of them stays in the list, marked, so that it does not vanish unseen.
/// Where nothing is known about the scheduler's modes - no scheduler, or one scx_loader does
/// not offer here - all five are offered. The second value: is there anything to choose? Not
/// for a scheduler that has no mode but auto, unless a mode that is none of its is chosen.
pub fn mode_choices(
    inherit: &str,
    scheduler: &str,
    chosen: Option<ScxMode>,
    machine: &Machine,
) -> (Vec<ModeChoice>, bool) {
    let choice = |label: String, value, stale| ModeChoice {
        label,
        value,
        stale,
    };
    let known = machine.modes_of(scheduler);
    let mut choices = vec![choice(inherit.to_string(), None, false)];
    for mode in ScxMode::ALL {
        if known.is_none_or(|modes| modes.contains(&mode)) {
            choices.push(choice(scx_mode_name(mode).to_string(), Some(mode), false));
        }
    }
    let stale = chosen.filter(|mode| known.is_some_and(|modes| !modes.contains(mode)));
    if let Some(mode) = stale {
        choices.push(choice(
            // short; the row's note says that it runs as Auto with this scheduler
            format!("{} (not here)", scx_mode_name(mode)),
            Some(mode),
            true,
        ));
    }
    let open = known.is_none_or(|modes| modes.len() > 1) || stale.is_some();
    (choices, open)
}

/// What the mode row says with `scheduler`, the scheduler the profile ends up with, and the
/// mode chosen (`mode`; None: `inherited` is in effect): that a mode is of no use without a
/// scheduler, that the scheduler has no modes, or that the mode is none of its and the
/// scheduler runs as in auto.
pub fn mode_note(
    scheduler: &str,
    mode: Option<ScxMode>,
    inherited: ScxMode,
    machine: &Machine,
) -> Option<String> {
    if scheduler == SCX_NONE || scheduler == SCX_KEEP {
        return mode.map(|_| "Only used with a scheduler".to_string());
    }
    let modes = machine.modes_of(scheduler)?;
    let unfit = |mode: ScxMode| !modes.contains(&mode);
    match mode {
        Some(mode) if unfit(mode) => Some(format!(
            "{scheduler} has no {} mode in scx_loader: it would run as Auto. Choose a mode it \
             has to save the profile.",
            scx_mode_name(mode)
        )),
        _ if modes.len() <= 1 => Some(format!(
            "{scheduler} has no modes in scx_loader; it always runs with its own defaults"
        )),
        None if unfit(inherited) => Some(format!(
            "Inherits {}, which is not a mode of {scheduler} in scx_loader: it runs as Auto",
            scx_mode_name(inherited)
        )),
        _ => None,
    }
}

/// What deleting a profile does, as the question to the user.
pub fn delete_question(profile: &Profile, list: &ProfileList) -> (String, String) {
    let what = match profile.kind {
        Kind::General => "your general profile".to_string(),
        Kind::Regex => format!(
            "the regex profile \u{201c}{}\u{201d}",
            profile.name.clone().unwrap_or_default()
        ),
        Kind::Game => format!(
            "the game profile \u{201c}{}\u{201d}",
            profile
                .name
                .clone()
                .or(profile.key.clone())
                .unwrap_or_default()
        ),
    };
    let uncovers = list.declared(&profile.reference()).is_some();
    let consequence = match (profile.kind, uncovers) {
        (_, true) => "The declarative profile of the same name applies again.",
        (Kind::General, false) => "Games get GameCore's built-in values again.",
        (Kind::Regex, false) => "Programs it matched are no longer games through it.",
        (Kind::Game, false) => {
            "The game falls back to the regex profile that matches it and the general profile."
        }
    };
    (
        format!("Delete {what}?"),
        format!("{consequence} A running game gets its new profile at once."),
    )
}

fn count(references: &[Origin], what: &str) -> Option<String> {
    match references.len() {
        0 => None,
        1 => Some(format!("1 profile {what}")),
        number => Some(format!("{number} profiles {what}")),
    }
}

/// The parameters of `profiles.set` that ignore a game seen starting: a game profile of its
/// own with `ignore = true` and nothing else, so that GameCore leaves it alone.
pub fn ignore_params(key: &str, name: &str, revision: u64) -> Value {
    let key = key.trim();
    let name = name.trim();
    let profile = Profile {
        kind: Kind::Game,
        key: Some(key.to_string()),
        // the name only when it says more than the key
        name: (!name.is_empty() && !name.eq_ignore_ascii_case(key)).then(|| name.to_string()),
        ignore: Some(true),
        ..Profile::default()
    };
    json!({ "profile": profile, "if_revision": revision })
}

/// What "Stop ignoring" does to a game profile that ignores its game.
#[derive(Debug, Clone, PartialEq)]
pub enum StopIgnoring {
    /// `profiles.delete`: the profile is the user's own, replaces no declarative one and sets
    /// nothing but `ignore`, as "Ignore" made it. The game gets the general profile again.
    Delete(Value),
    /// `profiles.set`: the profile holds more (settings of its own, or it is declarative or
    /// replaces a declarative one), so only `ignore` is switched off and the rest is kept; a
    /// declarative profile is replaced by a version of the user's.
    Unset(Value),
}

pub fn stop_ignoring(profile: &Profile, list: &ProfileList) -> StopIgnoring {
    let reference = profile.reference();
    let only_ignore = profile.source == Source::State
        && list.declared(&reference).is_none()
        && profile.layer().is_empty();
    if only_ignore {
        return StopIgnoring::Delete(json!({
            "profile": reference_json(&reference),
            "if_revision": list.revision,
        }));
    }
    let mut kept = profile.clone().written_as(list.power_form());
    kept.ignore = Some(false);
    StopIgnoring::Unset(json!({ "profile": kept, "if_revision": list.revision }))
}

/// What an import would do, in one or two sentences.
pub fn import_summary(imported: &Imported) -> String {
    let parts: Vec<String> = [
        count(&imported.added, "added"),
        count(&imported.replaced, "replaced"),
        count(&imported.removed, "removed"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut summary = if parts.is_empty() {
        "The file holds no profiles.".to_string()
    } else {
        format!("{}.", parts.join(", "))
    };
    if !imported.ignored.is_empty() {
        summary.push_str(&format!(
            " Not imported, because these stay declarative: {}.",
            imported.ignored.join(", ")
        ));
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::X3dMode;

    fn list() -> ProfileList {
        serde_json::from_str(include_str!("../tests/fixtures/profiles-list.json")).unwrap()
    }

    #[test]
    fn ignore_writes_a_game_profile_that_ignores_and_sets_nothing_else() {
        assert_eq!(
            ignore_params(" 1942280 ", "Brotato", 7),
            json!({"profile": {"kind": "game", "key": "1942280", "name": "Brotato",
                               "ignore": true}, "if_revision": 7})
        );
        // a name that is only the key is no name
        assert_eq!(
            ignore_params("hots.exe", "HoTs.exe", 2)["profile"],
            json!({"kind": "game", "key": "hots.exe", "ignore": true})
        );
    }

    #[test]
    fn stop_ignoring_deletes_only_what_ignore_made_and_keeps_anything_more() {
        let mut list = list();
        list.revision = 9;
        let game = |key: &str, source: Source, value: Value| {
            let mut profile: Profile = serde_json::from_value(value).unwrap();
            profile.kind = Kind::Game;
            profile.key = Some(key.to_string());
            profile.source = source;
            profile
        };
        // as "Ignore" made it: deleted
        let made = game(
            "1942280",
            Source::State,
            json!({"name": "Brotato", "ignore": true}),
        );
        assert_eq!(
            stop_ignoring(&made, &list),
            StopIgnoring::Delete(json!({"profile": {"kind": "game", "key": "1942280"},
                                        "if_revision": 9}))
        );
        // filled in by the user: only ignore switched off, every value kept
        let filled = game(
            "launcher.exe",
            Source::State,
            json!({"ignore": true, "nice": -5, "start": "notify-send hi"}),
        );
        assert_eq!(
            stop_ignoring(&filled, &list),
            StopIgnoring::Unset(json!({"profile": {"kind": "game", "key": "launcher.exe",
                                                   "ignore": false, "nice": -5,
                                                   "start": "notify-send hi"},
                                       "if_revision": 9}))
        );
        // declarative: a version of the user's without ignore replaces it
        let declared = game(
            "427520",
            Source::Config,
            json!({"name": "Factorio", "ignore": true, "x3d_mode": "frequency"}),
        );
        let StopIgnoring::Unset(params) = stop_ignoring(&declared, &list) else {
            panic!("a declarative profile cannot be deleted");
        };
        assert_eq!(params["profile"]["ignore"], false);
        assert_eq!(params["profile"]["x3d_mode"], "frequency");
        // the user's own that replaces a declarative one: deleting would bring that one back
        let replacing = game("427520", Source::State, json!({"ignore": true}));
        assert!(matches!(
            stop_ignoring(&replacing, &list),
            StopIgnoring::Unset(_)
        ));
    }

    fn regex(name: &str) -> Origin {
        Origin::Regex { name: name.into() }
    }

    fn game(key: &str) -> Origin {
        Origin::Game { key: key.into() }
    }

    #[test]
    fn free_settings_are_sent_as_they_were_chosen() {
        let declared: Profile = serde_json::from_value(json!({
            "kind": "game", "key": "wow.exe", "source": "config", "x3d_mode": "keep",
            "sysfs": {"/sys/kernel/mm/transparent_hugepage/enabled": "always"},
            "sysctl": {"vm.compaction_proactiveness": "keep"}
        }))
        .unwrap();
        assert_eq!(declared.layer().free.len(), 2);
        // overriding starts from what the declarative profile says
        let mut draft = Draft::edit(&declared, 3);
        let sent = draft.params(true, PowerForm::Named);
        assert_eq!(
            sent["profile"]["sysfs"],
            json!({"/sys/kernel/mm/transparent_hugepage/enabled": "always"})
        );
        assert_eq!(
            sent["profile"]["sysctl"],
            json!({"vm.compaction_proactiveness": "keep"})
        );
        // inherited: not sent at all
        draft.profile.sysfs.clear();
        draft.profile.sysctl.clear();
        let sent = draft.params(true, PowerForm::Named);
        assert!(sent["profile"].get("sysfs").is_none(), "{sent}");
        assert!(sent["profile"].get("sysctl").is_none(), "{sent}");
    }

    #[test]
    fn a_new_game_profile_needs_its_key_before_it_can_be_saved() {
        let mut draft = Draft::new(Kind::Game, 3);
        assert_eq!(draft.title(), "New game profile");
        let remarks = draft.remarks(&list());
        assert_eq!(remarks.len(), 1);
        assert!(remarks[0].blocks && remarks[0].input == Input::Key);
        assert!(!draft.complete(&list()));

        draft.profile.key = Some("Doom.exe ".into());
        draft.profile.name = Some("  ".into());
        draft.profile.x3d_mode = Some(X3dMode::Frequency);
        let remarks = draft.remarks(&list());
        assert_eq!(remarks[0].message, "Is stored in lower case: doom.exe");
        assert!(draft.complete(&list()));
        assert_eq!(
            draft.params(true, PowerForm::Named),
            json!({"profile": {"kind": "game", "key": "Doom.exe", "x3d_mode": "frequency"}, "if_revision": 3})
        );
        assert_eq!(
            draft.params(false, PowerForm::Named).get("if_revision"),
            None
        );
    }

    #[test]
    fn a_new_regex_profile_needs_a_name_and_a_pattern() {
        let mut draft = Draft::new(Kind::Regex, 3);
        let inputs: Vec<Input> = draft.remarks(&list()).iter().map(|r| r.input).collect();
        assert_eq!(inputs, [Input::Name, Input::Pattern]);
        draft.profile.name = Some("mine".into());
        draft.profile.pattern = Some("^x".into());
        assert!(draft.remarks(&list()).is_empty());
    }

    #[test]
    fn taking_the_name_of_another_profile_is_pointed_out() {
        let mut draft = Draft::new(Kind::Regex, 3);
        draft.profile.pattern = Some("x".into());
        draft.profile.name = Some("wine-games".into());
        let remarks = draft.remarks(&list());
        assert!(remarks[0]
            .message
            .starts_with("You already have a profile under this name"));
        assert!(!remarks[0].blocks);
        draft.profile.name = Some("launchers".into());
        assert!(draft.remarks(&list())[0]
            .message
            .starts_with("A declarative profile has this name"));
    }

    #[test]
    fn editing_an_own_profile_replaces_it_and_renaming_keeps_its_place() {
        let list = list();
        let own = list.in_effect(&regex("wine-games")).unwrap();
        let mut draft = Draft::edit(own, list.revision);
        assert_eq!(
            (draft.intent, draft.title().as_str()),
            (Intent::Edit, "Edit regex profile")
        );
        assert_eq!(draft.replaces, Some(regex("wine-games")));
        assert!(draft.remarks(&list).is_empty());
        // unchanged name: nothing to replace
        assert_eq!(draft.params(true, PowerForm::Named).get("replaces"), None);
        // what only results carry is not sent back
        assert_eq!(
            draft.params(true, PowerForm::Named)["profile"].get("order"),
            None
        );

        // onto the name of another own profile: refused, as the daemon would
        let mut clash = list.clone();
        clash.profiles.push(Profile {
            kind: Kind::Regex,
            name: Some("taken".into()),
            source: Source::State,
            ..Profile::default()
        });
        draft.profile.name = Some("taken".into());
        let remarks = draft.remarks(&clash);
        assert!(remarks[0].blocks);
        assert_eq!(
            remarks[0].message,
            "Another of your profiles already has this name."
        );

        draft.profile.name = Some("windows-games".into());
        assert_eq!(
            draft.params(true, PowerForm::Named)["replaces"],
            json!({"kind": "regex", "name": "wine-games"})
        );
    }

    #[test]
    fn editing_a_declarative_profile_overrides_it() {
        let list = list();
        let declared = list.in_effect(&game("427520")).unwrap();
        let draft = Draft::edit(declared, list.revision);
        assert_eq!(draft.intent, Intent::Override);
        assert_eq!(draft.title(), "Override game profile");
        assert_eq!(draft.replaces, None);
        // overriding is the point, so it is not a remark
        assert!(draft.remarks(&list).is_empty());
        assert_eq!(
            draft.params(true, PowerForm::Named)["profile"]["name"],
            "Factorio"
        );
    }

    #[test]
    fn a_duplicate_gets_a_free_name_and_a_game_copy_asks_for_its_key() {
        let list = list();
        let copy = Draft::duplicate(list.in_effect(&regex("launchers")).unwrap(), &list);
        assert_eq!(copy.profile.name.as_deref(), Some("launchers copy"));
        assert_eq!(
            (copy.replaces.clone(), copy.intent),
            (None, Intent::Duplicate)
        );
        assert_eq!(
            copy.profile.pattern.as_deref(),
            Some("^(battle\\.net|agent)\\.exe$")
        );
        assert!(copy.complete(&list));

        let copy = Draft::duplicate(list.in_effect(&game("wow.exe")).unwrap(), &list);
        assert_eq!(copy.profile.key, None);
        assert_eq!(copy.profile.start.as_deref(), Some("notify-send hi"));
        assert!(!copy.complete(&list));
    }

    #[test]
    fn the_general_profile_is_edited_or_overridden_never_created_under_a_name() {
        let list = list();
        let declared = list.in_effect(&Origin::General).unwrap();
        assert_eq!(Draft::edit(declared, 3).title(), "Override general profile");
        let fresh = Draft::new(Kind::General, 3);
        assert_eq!(fresh.title(), "Edit general profile");
        assert!(fresh.complete(&list));
        assert_eq!(
            fresh.params(false, PowerForm::Named),
            json!({"profile": {"kind": "general"}})
        );
    }

    #[test]
    fn the_power_profile_is_sent_the_way_the_daemon_writes_it() {
        // the list of the protocol document is from a daemon that still writes `performance`
        let list = list();
        assert_eq!(list.power_form(), PowerForm::Switch);
        let declared = list.in_effect(&Origin::General).unwrap();
        assert_eq!(declared.performance, Some(true));
        let mut draft = Draft::edit(declared, list.revision);
        // the draft names the profile, whatever the daemon wrote
        assert_eq!(
            (draft.profile.power_profile, draft.profile.performance),
            (Some(PowerProfile::Performance), None)
        );
        let sent = |draft: &Draft, form| draft.params(false, form)["profile"].clone();
        assert_eq!(
            sent(&draft, PowerForm::Switch),
            json!({"kind": "general", "x3d_mode": "cache", "performance": true})
        );
        assert_eq!(
            sent(&draft, PowerForm::Named),
            json!({"kind": "general", "x3d_mode": "cache", "power_profile": "performance"})
        );
        draft.profile.power_profile = Some(PowerProfile::Keep);
        assert_eq!(sent(&draft, PowerForm::Switch)["performance"], false);
        assert_eq!(sent(&draft, PowerForm::Named)["power_profile"], "keep");
        draft.profile.power_profile = Some(PowerProfile::PowerSaver);
        assert_eq!(
            sent(&draft, PowerForm::Named)["power_profile"],
            "power-saver"
        );
        // inherit: the key is missing in both forms
        draft.profile.power_profile = None;
        let inherit = sent(&draft, PowerForm::Named);
        assert_eq!(
            (inherit.get("power_profile"), inherit.get("performance")),
            (None, None)
        );

        let named: ProfileList = serde_json::from_value(json!({
            "builtin": {"x3d_mode": "cache", "power_profile": "performance"}
        }))
        .unwrap();
        assert_eq!(named.power_form(), PowerForm::Named);
    }

    #[test]
    fn the_scheduler_choices_are_what_scx_loader_offers_and_the_modes_those_it_has() {
        use crate::config::ScxMode;
        let labels = |choices: &[SchedulerChoice]| -> Vec<String> {
            choices.iter().map(|choice| choice.label.clone()).collect()
        };
        let machine = Machine {
            schedulers: Some(vec!["scx_bpfland".to_string(), "scx_lavd".to_string()]),
            scheduler_modes: [
                ("scx_bpfland".to_string(), ScxMode::ALL.to_vec()),
                ("scx_lavd".to_string(), vec![ScxMode::Auto, ScxMode::Gaming]),
                ("scx_rusty".to_string(), vec![ScxMode::Auto]),
            ]
            .into(),
            ..Machine::default()
        };
        let offered = scheduler_choices("Inherit", None, &machine);
        assert_eq!(
            labels(&offered),
            [
                "Inherit",
                "scx_bpfland",
                "scx_lavd",
                "Kernel scheduler",
                "Leave alone"
            ]
        );
        assert_eq!(offered[0].value, None);
        assert_eq!(offered[2].value.as_deref(), Some("scx_lavd"));
        assert_eq!(offered[3].value.as_deref(), Some("none"));
        assert_eq!(offered[4].value.as_deref(), Some("keep"));
        // a chosen scheduler scx_loader does not offer stays, marked
        let chosen = scheduler_choices("Inherit", Some("scx_cake"), &machine);
        assert_eq!(chosen[3].label, "scx_cake (not here)");
        assert!(chosen[3].missing && !chosen[1].missing);
        // one ananicy-cpp would get in the way of: marked, with why
        let blocked = Machine {
            ananicy_schedulers: [(
                "scx_lavd".to_string(),
                "scx_lavd is not started while ananicy-cpp runs: …".to_string(),
            )]
            .into(),
            ..machine.clone()
        };
        let marked = scheduler_choices("Inherit", None, &blocked);
        assert_eq!(marked[2].label, "scx_lavd (blocked)");
        assert!(marked[2]
            .blocked
            .as_deref()
            .unwrap()
            .starts_with("scx_lavd is not started"));
        assert_eq!(marked[1].blocked, None);
        // what a scheduler locks, and what none and keep do not
        assert_eq!(
            scx_lock("scx_lavd", Field::Nice, None).as_deref(),
            Some("Not with scx_lavd: it decides this itself")
        );
        for field in SCX_LOCKED {
            assert!(scx_lock("scx_bpfland", field, None).is_some());
            assert_eq!(scx_lock("none", field, Some("scx_lavd")), None);
            assert_eq!(scx_lock("keep", field, None), None);
        }
        assert_eq!(scx_lock("scx_lavd", Field::IoPriority, None), None);
        assert_eq!(scx_lock("scx_lavd", Field::X3dMode, None), None);
        // keep, while a scheduler GameCore did not start runs
        assert_eq!(
            scx_lock("keep", Field::Nice, Some("scx_bpfland")).as_deref(),
            Some("scx_bpfland is running (not started by GameCore) and decides this itself")
        );
        assert!(scx_locks_text("scx_lavd")
            .unwrap()
            .contains("decides nice, the CPU weight and the cores"));
        assert_eq!(scx_locks_text("keep"), None);
        // nothing known about the machine: only what is chosen, besides none and keep
        let unknown = scheduler_choices("Inherit", Some("scx_lavd"), &Machine::default());
        assert_eq!(
            labels(&unknown),
            ["Inherit", "scx_lavd", "Kernel scheduler", "Leave alone"]
        );
        assert!(!unknown[1].missing);

        // the modes scx_loader has for the scheduler; all five where nothing is known
        let machine = Machine {
            schedulers: Some(
                ["scx_bpfland", "scx_lavd", "scx_rusty"]
                    .map(String::from)
                    .to_vec(),
            ),
            ..machine
        };
        let modes = |scheduler: &str, chosen| -> (Vec<String>, bool) {
            let (choices, open) = mode_choices("Inherit", scheduler, chosen, &machine);
            (choices.iter().map(|c| c.label.clone()).collect(), open)
        };
        let all = [
            "Inherit",
            "Auto",
            "Gaming",
            "Power save",
            "Low latency",
            "Server",
        ];
        assert_eq!(
            modes("scx_bpfland", None),
            (all.map(String::from).to_vec(), true)
        );
        for scheduler in ["none", "keep", "scx_cake"] {
            assert_eq!(
                modes(scheduler, Some(ScxMode::Server)).0,
                all,
                "{scheduler}"
            );
        }
        assert_eq!(
            modes("scx_lavd", Some(ScxMode::Gaming)),
            (vec!["Inherit".into(), "Auto".into(), "Gaming".into()], true)
        );
        // a chosen mode the scheduler has not stays, marked
        let (choices, open) = mode_choices("Inherit", "scx_lavd", Some(ScxMode::Server), &machine);
        assert_eq!(
            choices[3],
            ModeChoice {
                label: "Server (not here)".to_string(),
                value: Some(ScxMode::Server),
                stale: true,
            }
        );
        assert!(open && !choices[2].stale);
        // a scheduler without modes: nothing to choose, unless a stale mode is to be changed
        assert_eq!(
            modes("scx_rusty", None),
            (vec!["Inherit".into(), "Auto".into()], false)
        );
        assert_eq!(
            modes("scx_rusty", Some(ScxMode::Gaming)),
            (
                vec!["Inherit".into(), "Auto".into(), "Gaming (not here)".into()],
                true
            )
        );

        // what the row says
        let note = |scheduler, mode, inherited| mode_note(scheduler, mode, inherited, &machine);
        assert_eq!(note("scx_lavd", Some(ScxMode::Gaming), ScxMode::Auto), None);
        assert_eq!(note("scx_lavd", None, ScxMode::Gaming), None);
        assert_eq!(
            note("scx_lavd", Some(ScxMode::Server), ScxMode::Auto).as_deref(),
            Some(
                "scx_lavd has no Server mode in scx_loader: it would run as Auto. Choose a mode \
                 it has to save the profile."
            )
        );
        assert_eq!(
            note("scx_lavd", None, ScxMode::Server).as_deref(),
            Some("Inherits Server, which is not a mode of scx_lavd in scx_loader: it runs as Auto")
        );
        for mode in [None, Some(ScxMode::Auto)] {
            assert_eq!(
                note("scx_rusty", mode, ScxMode::Gaming).as_deref(),
                Some("scx_rusty has no modes in scx_loader; it always runs with its own defaults")
            );
        }
        for scheduler in ["none", "keep"] {
            assert_eq!(
                note(scheduler, Some(ScxMode::Server), ScxMode::Auto).as_deref(),
                Some("Only used with a scheduler")
            );
            assert_eq!(note(scheduler, None, ScxMode::Server), None);
        }
        assert_eq!(note("scx_cake", Some(ScxMode::Server), ScxMode::Auto), None);
    }

    #[test]
    fn a_running_game_keeps_its_scheduler_in_its_own_profile_where_scx_loader_offers_it() {
        let machine = Machine {
            schedulers: Some(vec!["scx_lavd".to_string()]),
            ..Machine::default()
        };
        let layer = Layer {
            scx_scheduler: Some("scx_lavd".to_string()),
            scx_mode: Some(crate::config::ScxMode::Gaming),
            ..Layer::default()
        };
        let kept = effective_here(layer.clone(), &machine);
        assert_eq!(kept.scx_scheduler.as_deref(), Some("scx_lavd"));
        assert_eq!(kept.scx_mode, Some(crate::config::ScxMode::Gaming));
        // a scheduler that is not offered here: neither it nor its mode is written down
        let other = Layer {
            scx_scheduler: Some("scx_cake".to_string()),
            ..layer
        };
        let dropped = effective_here(other, &machine);
        assert_eq!((dropped.scx_scheduler, dropped.scx_mode), (None, None));
    }

    #[test]
    fn the_power_profile_choices_are_what_the_machine_and_the_daemon_can_do() {
        let labels = |choices: &[PowerChoice]| -> Vec<String> {
            choices.iter().map(|choice| choice.label.clone()).collect()
        };
        let unknown = Machine::default();
        // the daemon does not say what the machine has: all three
        let all = power_choices("Inherit", None, PowerForm::Named, &unknown);
        assert_eq!(
            labels(&all),
            [
                "Inherit",
                "Performance",
                "Balanced",
                "Power saver",
                "Leave alone"
            ]
        );
        assert_eq!(all[0].value, None);
        assert_eq!(all[3].value, Some(PowerProfile::PowerSaver));
        assert_eq!(all[4].value, Some(PowerProfile::Keep));

        // only what the machine has
        let desktop = Machine {
            power_profiles: Some(vec![PowerProfile::Balanced, PowerProfile::PowerSaver]),
            ..Machine::default()
        };
        assert_eq!(
            labels(&power_choices(
                "Built-in default",
                None,
                PowerForm::Named,
                &desktop
            )),
            ["Built-in default", "Balanced", "Power saver", "Leave alone"]
        );
        // a chosen profile the machine lacks stays, marked
        let chosen = power_choices(
            "Inherit",
            Some(PowerProfile::Performance),
            PowerForm::Named,
            &desktop,
        );
        assert_eq!(chosen[1].label, "Performance (not here)");
        assert!(chosen[1].missing && !chosen[2].missing);

        // a daemon that only knows `performance = true|false`
        assert_eq!(
            labels(&power_choices("Inherit", None, PowerForm::Switch, &unknown)),
            ["Inherit", "Performance", "Leave alone"]
        );
    }

    #[test]
    fn deleting_says_what_applies_afterwards() {
        let list = list();
        let (title, body) = delete_question(list.in_effect(&regex("wine-games")).unwrap(), &list);
        assert_eq!(
            title,
            "Delete the regex profile \u{201c}wine-games\u{201d}?"
        );
        assert!(body.starts_with("The declarative profile of the same name applies again."));
        let (title, body) = delete_question(list.in_effect(&game("wow.exe")).unwrap(), &list);
        assert_eq!(
            title,
            "Delete the game profile \u{201c}World of Warcraft\u{201d}?"
        );
        assert!(body.starts_with("The game falls back to the regex profile"));
    }

    #[test]
    fn an_import_is_summed_up_before_it_happens() {
        let imported = Imported {
            added: vec![game("a"), game("b")],
            replaced: vec![regex("x")],
            ignored: vec!["poll_interval".into(), "force_settings".into()],
            ..Imported::default()
        };
        assert_eq!(
            import_summary(&imported),
            "2 profiles added, 1 profile replaced. Not imported, because these stay declarative: \
             poll_interval, force_settings."
        );
        assert_eq!(
            import_summary(&Imported::default()),
            "The file holds no profiles."
        );
    }

    /// A running game as the status reports it: which layer decided each setting.
    fn running(key: &str, name: &str, fields: Value) -> Game {
        serde_json::from_value(json!({
            "key": key, "name": name, "pids": [4242], "since": 0, "profile": "",
            "why": {"layers": [{"kind": "general"}], "fields": fields}
        }))
        .unwrap()
    }

    /// Every field from the general profile or the built-in values, as for a game no profile
    /// names.
    fn from_general() -> Value {
        json!({"x3d_mode": {"kind": "general"}, "disable_split_lock": {"kind": "builtin"},
               "power_profile": {"kind": "general"}, "start": {"kind": "builtin"},
               "stop": {"kind": "builtin"}})
    }

    /// A machine where the X3D mode and the power profile work, and split-lock does nothing.
    fn machine() -> Machine {
        let support = |state, key: &str, values: Option<Vec<&str>>| crate::model::Support {
            state,
            profile_key: key.to_string(),
            values: values.map(|values| values.into_iter().map(String::from).collect()),
            ..crate::model::Support::default()
        };
        let mut machine = Machine::default();
        for support in [
            support(State::Applicable, "x3d_mode", None),
            support(State::NoEffect, "disable_split_lock", None),
            support(
                State::Applicable,
                "power_profile",
                Some(vec!["performance", "balanced", "power-saver"]),
            ),
        ] {
            machine.support.insert(support.profile_key.clone(), support);
        }
        machine.power_profiles = Some(PowerProfile::NAMED.to_vec());
        machine
    }

    #[test]
    fn a_running_game_without_profile_gets_a_new_one_with_what_it_has_now() {
        let game = running(
            "3493540",
            "Transport Fever 3 (Steam 3493540)",
            from_general(),
        );
        assert_eq!(FromGame::of(&game.key, &list()), FromGame::New);
        assert_eq!(FromGame::New.label(), "Save as game profile");
        let draft = from_game(&game, &list(), &machine());
        assert_eq!(draft.intent, Intent::New);
        assert_eq!(draft.title(), "New game profile");
        assert_eq!(draft.replaces, None);
        assert_eq!(draft.revision, 3);
        assert!(draft.complete(&list()));
        // every value written down, so that a change to the general profile leaves it alone;
        // split-lock does nothing here and stays inherited
        assert_eq!(
            draft.params(true, PowerForm::Named),
            json!({"profile": {"kind": "game", "key": "3493540", "name": "Transport Fever 3",
                               "x3d_mode": "cache", "power_profile": "performance",
                               "start": "", "stop": ""},
                   "if_revision": 3})
        );
        // a daemon from before the power profile could be chosen is told it its way
        assert_eq!(
            draft.params(true, PowerForm::Switch)["profile"]["performance"],
            json!(true)
        );
    }

    #[test]
    fn a_running_game_with_a_declarative_profile_overrides_it_filled_in() {
        let mut fields = from_general();
        fields["x3d_mode"] = json!({"kind": "game", "key": "427520"});
        let game = running("427520", "Factorio (Steam 427520)", fields);
        assert_eq!(FromGame::of(&game.key, &list()), FromGame::Override);
        assert_eq!(FromGame::Override.label(), "Override");
        let draft = from_game(&game, &list(), &machine());
        assert_eq!(draft.intent, Intent::Override);
        assert_eq!(draft.replaces, None);
        assert_eq!(draft.profile.source, Source::State);
        assert_eq!(draft.profile.name.as_deref(), Some("Factorio"));
        assert_eq!(draft.profile.ignore, Some(false));
        assert_eq!(draft.profile.x3d_mode, Some(X3dMode::Frequency));
        assert_eq!(draft.profile.power_profile, Some(PowerProfile::Performance));
        assert_eq!(draft.profile.disable_split_lock, None);
        assert_eq!(draft.profile.start.as_deref(), Some(""));
        assert!(draft.remarks(&list()).is_empty());
    }

    #[test]
    fn a_running_game_with_a_profile_of_ones_own_opens_it_as_it_is() {
        let mut fields = from_general();
        fields["x3d_mode"] = json!({"kind": "regex", "name": "wine-games"});
        fields["start"] = json!({"kind": "game", "key": "wow.exe"});
        let game = running("wow.exe", "World of Warcraft (wow.exe)", fields);
        assert_eq!(FromGame::of(&game.key, &list()), FromGame::Edit);
        assert_eq!(FromGame::Edit.label(), "Edit");
        let draft = from_game(&game, &list(), &machine());
        let own = list()
            .in_effect(&Origin::Game {
                key: game.key.clone(),
            })
            .cloned()
            .unwrap();
        assert_eq!(draft, Draft::edit(&own, 3));
        // nothing inherited was written into it
        assert_eq!(draft.profile.x3d_mode, None);
        assert_eq!(draft.profile.start.as_deref(), Some("notify-send hi"));
    }

    #[test]
    fn settings_that_do_nothing_on_this_machine_are_left_to_be_inherited() {
        let game = running("doom.exe", "doom.exe", from_general());
        let mut machine = machine();
        machine.support.get_mut("x3d_mode").unwrap().state = State::NotApplicable;
        // split-lock does nothing here, but the configuration forces it
        machine
            .support
            .get_mut("disable_split_lock")
            .unwrap()
            .forced = true;
        // the general profile wants a power profile this machine does not have
        machine.power_profiles = Some(vec![PowerProfile::Balanced, PowerProfile::PowerSaver]);
        let draft = from_game(&game, &list(), &machine);
        assert_eq!(draft.profile.key.as_deref(), Some("doom.exe"));
        assert_eq!(draft.profile.name, None);
        assert_eq!(draft.profile.x3d_mode, None);
        assert_eq!(draft.profile.disable_split_lock, Some(true));
        assert_eq!(draft.profile.power_profile, None);
        assert_eq!(draft.profile.start.as_deref(), Some(""));

        // without a word from the hardware detection, every value is taken
        let draft = from_game(&game, &list(), &Machine::default());
        assert_eq!(draft.profile.disable_split_lock, Some(true));
        assert_eq!(draft.profile.x3d_mode, Some(X3dMode::Cache));
    }

    #[test]
    fn a_value_whose_layer_is_gone_from_the_profiles_is_not_guessed() {
        let mut fields = from_general();
        fields["x3d_mode"] = json!({"kind": "regex", "name": "removed-meanwhile"});
        let game = running("doom.exe", "doom.exe", fields);
        let draft = from_game(&game, &list(), &machine());
        assert_eq!(draft.profile.x3d_mode, None);
        assert_eq!(draft.profile.power_profile, Some(PowerProfile::Performance));
    }

    #[test]
    fn the_editor_offers_every_priority_and_the_cores_this_machine_has() {
        use crate::config::Nice;
        let nices = nice_choices("Inherit");
        assert_eq!(nices.len(), 42);
        assert_eq!(
            nices[1],
            ("-20 (higher)".to_string(), Some(Nice::Value(-20)))
        );
        assert_eq!(nices[21].0, "0 (normal)");
        assert_eq!(nices[41], ("Leave alone".to_string(), Some(Nice::Keep)));

        let ios = io_choices("Inherit", Some("best-effort/0"));
        assert_eq!(ios.len(), 19);
        assert_eq!(
            ios[1],
            (
                "Best effort 0".to_string(),
                Some("best-effort/0".to_string())
            )
        );
        assert_eq!(ios[17].0, "Idle");
        // a value written some other way stays in the list
        assert_eq!(io_choices("Inherit", Some("realtime/9")).len(), 20);

        let x3d = Machine {
            cores: Some([("cache".to_string(), "0-7,16-23".to_string())].into()),
            ..Machine::default()
        };
        let labels = |choices: &[CoresChoice]| -> Vec<String> {
            choices.iter().map(|choice| choice.label.clone()).collect()
        };
        assert_eq!(
            labels(&cores_choices("Inherit", None, &x3d)),
            ["Inherit", "Cache cores", "Own list", "Leave alone"]
        );
        // P-cores chosen on a machine without them stay, marked; a list is kept for its row
        let chosen = cores_choices("Inherit", Some("p-cores"), &x3d);
        assert_eq!(chosen[2].label, "P-cores (not here)");
        assert!(chosen[2].missing);
        let listed = cores_choices("Inherit", Some("2-5"), &x3d);
        let list = listed.iter().find(|choice| choice.list).unwrap();
        assert_eq!(list.value.as_deref(), Some("2-5"));
        // nothing known about the machine: the named choices are offered
        assert_eq!(cores_choices("Inherit", None, &Machine::default()).len(), 5);
    }

    #[test]
    fn a_draft_inherits_from_the_profiles_below_it_where_they_are_known() {
        let list = list();
        let none = std::collections::BTreeMap::new();
        // [default] over the built-in values, a regex profile over [default]
        assert_eq!(
            layers_below(&Draft::new(Kind::General, 3), &list, &none),
            Some(vec![])
        );
        let below = layers_below(&Draft::new(Kind::Regex, 3), &list, &none).unwrap();
        assert_eq!(below.len(), 1);
        assert_eq!(below[0].0, Origin::General);
        // a game: [default] and the regex profile the daemon says matches it
        let mut draft = Draft::new(Kind::Game, 3);
        draft.profile.key = Some("WoW.exe".into());
        assert_eq!(layers_below(&draft, &list, &none), None, "not asked yet");
        let effective: crate::protocol::Effective = serde_json::from_value(json!({
            "key": "wow.exe", "regex": "wine-games", "profile": {}, "why": {"layers": [], "fields": {}}
        }))
        .unwrap();
        let known = [("wow.exe".to_string(), effective)].into();
        let below = layers_below(&draft, &list, &known).unwrap();
        let origins: Vec<&Origin> = below.iter().map(|(origin, _)| origin).collect();
        assert_eq!(origins, [&Origin::General, &regex("wine-games")]);
    }

    #[test]
    fn an_own_list_of_cpus_is_checked_as_it_is_typed() {
        assert_eq!(cpu_list_problem("0-7,16-23"), None);
        assert_eq!(cpu_list_problem(" 3 "), None);
        assert_eq!(cpu_list_problem("0-7, 16-23"), None);
        assert!(cpu_list_problem("").unwrap().starts_with("Enter the CPUs"));
        for wrong in ["0-", "a-b", "7-0", "0-7;16", "cache", "1,,2"] {
            assert!(
                cpu_list_problem(wrong)
                    .is_some_and(|problem| problem.starts_with("Not a CPU list")),
                "{wrong}"
            );
        }
    }

    #[test]
    fn no_choice_of_a_dropdown_is_too_long_to_be_seen_whole() {
        use crate::config::{CpuWeight, PowerProfile, ScxMode};
        // a machine where everything chosen is missing, so that the marked labels show too
        let machine = Machine {
            cores: Some([("cache".to_string(), "0-7,16-23".to_string())].into()),
            power_profiles: Some(vec![PowerProfile::Balanced]),
            ..Machine::default()
        };
        let mut labels: Vec<String> = ["Inherit", "Built-in default", "Not set"]
            .iter()
            .chain(X3D_CHOICES.iter())
            .chain(SPLIT_LOCK_CHOICES.iter())
            .chain(IDLE_CHOICES.iter())
            .map(|label| label.to_string())
            .collect();
        labels.extend(nice_choices("Inherit").into_iter().map(|(label, _)| label));
        labels.extend(
            weight_choices("Inherit", Some(CpuWeight::Value(12345)))
                .into_iter()
                .map(|(label, _)| label),
        );
        labels.extend(
            io_choices("Inherit", Some("best-effort/7"))
                .into_iter()
                .map(|(label, _)| label),
        );
        for chosen in [None, Some(PowerProfile::PowerSaver)] {
            labels.extend(
                power_choices("Inherit", chosen, PowerForm::Named, &machine)
                    .into_iter()
                    .map(|choice| choice.label),
            );
        }
        labels.extend(
            scheduler_choices("Inherit", Some("scx_bpfland"), &machine)
                .into_iter()
                .map(|choice| choice.label),
        );
        labels.extend(
            mode_choices("Inherit", "scx_lavd", Some(ScxMode::LowLatency), &machine)
                .0
                .into_iter()
                .map(|choice| choice.label),
        );
        for chosen in [None, Some("p-cores"), Some("2-5")] {
            labels.extend(
                cores_choices("Inherit", chosen, &machine)
                    .into_iter()
                    .map(|choice| choice.label),
            );
        }
        for label in &labels {
            assert!(
                label.chars().count() <= LONGEST_CHOICE,
                "{label:?} is {} characters",
                label.chars().count()
            );
        }
    }

    #[test]
    fn an_own_list_that_is_none_keeps_the_profile_from_being_saved() {
        let mut draft = Draft::new(Kind::Game, 3);
        draft.profile.key = Some("doom.exe".into());
        draft.profile.pin_cores = Some("0-7,x".into());
        let remarks = draft.remarks(&list());
        let cores = remarks.iter().find(|r| r.input == Input::Cores).unwrap();
        assert!(cores.blocks);
        assert_eq!(
            cores.message,
            "Pin to cores: Not a CPU list; write it as 0-7,16-23"
        );
        assert!(!draft.complete(&list()));
        for fine in ["0-7,16-23", "cache", "keep"] {
            draft.profile.pin_cores = Some(fine.into());
            assert!(draft.complete(&list()), "{fine}");
        }
    }
}

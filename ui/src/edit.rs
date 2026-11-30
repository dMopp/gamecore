//! Changing profiles: what the editor works on, what is wrong with it before the daemon is
//! even asked, and what is sent to the daemon. No widgets here.

use serde_json::{json, Value};

use crate::config::{Layer, PowerProfile, ScxMode, SCX_KEEP, SCX_NONE};
use crate::model::{Game, Origin, State};
use crate::protocol::{reference_json, Imported, Kind, PowerForm, Profile, ProfileList, Source};
use crate::view::{
    game_title, power_name, running_layer, scheduler_text, scx_mode_name, Field, Machine,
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
    layer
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
                label: format!("{} (not available here)", power_name(profile)),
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
    };
    let mut choices = vec![choice(inherit.to_string(), None, false)];
    let offered = machine.schedulers.clone().unwrap_or_default();
    for name in &offered {
        choices.push(choice(name.clone(), Some(name), false));
    }
    if let Some(name) = current.filter(|name| {
        *name != SCX_NONE && *name != SCX_KEEP && !offered.iter().any(|other| other == name)
    }) {
        if machine.offers_scheduler(name) {
            choices.push(choice(name.to_string(), Some(name), false));
        } else {
            choices.push(choice(
                format!("{name} (not available here)"),
                Some(name),
                true,
            ));
        }
    }
    choices.push(choice(scheduler_text(SCX_NONE), Some(SCX_NONE), false));
    choices.push(choice(scheduler_text(SCX_KEEP), Some(SCX_KEEP), false));
    choices
}

/// What the editor offers for the scheduler mode: saying nothing (`inherit`) and the modes of
/// scx_loader, as (label, value).
pub fn mode_choices(inherit: &str) -> Vec<(String, Option<ScxMode>)> {
    std::iter::once((inherit.to_string(), None))
        .chain(
            ScxMode::ALL
                .into_iter()
                .map(|mode| (scx_mode_name(mode).to_string(), Some(mode))),
        )
        .collect()
}

/// What the mode row says about `mode` with the scheduler the profile ends up with: that it
/// is of no use without a scheduler, or that scx_loader has no arguments of its own for it.
pub fn mode_note(scheduler: &str, mode: ScxMode, machine: &Machine) -> Option<String> {
    if scheduler == SCX_NONE || scheduler == SCX_KEEP {
        return Some("Only used with a scheduler".to_string());
    }
    (machine.offers_scheduler(scheduler) && !machine.mode_has_arguments(scheduler, mode)).then(
        || {
            format!(
                "scx_loader has no arguments of its own for this mode of {scheduler}: it runs \
                 with the scheduler's defaults"
            )
        },
    )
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
    fn the_scheduler_choices_are_what_scx_loader_offers_and_the_mode_says_when_it_sets_nothing() {
        use crate::config::ScxMode;
        let labels = |choices: &[SchedulerChoice]| -> Vec<String> {
            choices.iter().map(|choice| choice.label.clone()).collect()
        };
        let machine = Machine {
            schedulers: Some(vec!["scx_bpfland".to_string(), "scx_lavd".to_string()]),
            scheduler_modes: [
                ("scx_bpfland".to_string(), ScxMode::ALL.to_vec()),
                ("scx_lavd".to_string(), vec![ScxMode::Auto, ScxMode::Gaming]),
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
                "None (kernel scheduler)",
                "Leave alone"
            ]
        );
        assert_eq!(offered[0].value, None);
        assert_eq!(offered[2].value.as_deref(), Some("scx_lavd"));
        assert_eq!(offered[3].value.as_deref(), Some("none"));
        assert_eq!(offered[4].value.as_deref(), Some("keep"));
        // a chosen scheduler scx_loader does not offer stays, marked
        let chosen = scheduler_choices("Inherit", Some("scx_cake"), &machine);
        assert_eq!(chosen[3].label, "scx_cake (not available here)");
        assert!(chosen[3].missing && !chosen[1].missing);
        // nothing known about the machine: only what is chosen, besides none and keep
        let unknown = scheduler_choices("Inherit", Some("scx_lavd"), &Machine::default());
        assert_eq!(
            labels(&unknown),
            [
                "Inherit",
                "scx_lavd",
                "None (kernel scheduler)",
                "Leave alone"
            ]
        );
        assert!(!unknown[1].missing);

        // the modes, always all five; a remark where scx_loader has nothing of its own
        let modes = mode_choices("Inherit");
        assert_eq!(
            labels(
                &modes
                    .iter()
                    .map(|m| SchedulerChoice {
                        label: m.0.clone(),
                        value: None,
                        missing: false
                    })
                    .collect::<Vec<_>>()
            ),
            [
                "Inherit",
                "Auto",
                "Gaming",
                "Power save",
                "Low latency",
                "Server"
            ]
        );
        assert_eq!(modes[2].1, Some(ScxMode::Gaming));
        assert_eq!(mode_note("scx_lavd", ScxMode::Gaming, &machine), None);
        assert_eq!(
            mode_note("scx_lavd", ScxMode::Server, &machine).as_deref(),
            Some("scx_loader has no arguments of its own for this mode of scx_lavd: it runs with the scheduler's defaults")
        );
        assert_eq!(
            mode_note("none", ScxMode::Server, &machine).as_deref(),
            Some("Only used with a scheduler")
        );
        assert_eq!(
            mode_note("keep", ScxMode::Server, &machine).as_deref(),
            Some("Only used with a scheduler")
        );
        assert_eq!(mode_note("scx_cake", ScxMode::Server, &machine), None);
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
        assert_eq!(chosen[1].label, "Performance (not available here)");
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
}

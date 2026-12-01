//! The dialog that creates or changes one profile.
//!
//! Every change of the form is checked twice: at once by `edit::Draft::remarks`, and a moment
//! later by the daemon (`profiles.check`, for a regex profile also `regex.test`). The daemon is
//! asked through the worker; this side only awaits answers.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gamecore_ui::backend::Worker;
use gamecore_ui::config::X3dMode;
use gamecore_ui::config::{Effective, Layer};
use gamecore_ui::config::{ScxMode, Target, SCX_KEEP};
use gamecore_ui::edit::{
    cores_choices, io_choices, mode_choices, mode_note, nice_choices, power_choices,
    scheduler_choices, weight_choices, Draft, Input, Intent,
};
use gamecore_ui::model::Origin;
use gamecore_ui::model::State;
use gamecore_ui::protocol::{
    CallError, Checked, Hello, Kind, PowerForm, ProcessList, ProfileList, RegexTest,
};
use gamecore_ui::view::{inherited_text, tidy, Field, Group, Machine, FIELDS, PIN_NOTE};
use gtk::glib;
use serde_json::{json, Value};

/// What the dialogs need from the window.
pub struct Shared {
    pub worker: Rc<Worker>,
    pub toasts: adw::ToastOverlay,
}

/// How long the form has to rest before the daemon is asked.
const SETTLE: Duration = Duration::from_millis(250);

/// What the daemon said about the draft as it is now.
enum Verdict {
    /// Not asked yet, or the answer is on its way.
    Pending,
    Fine(Box<Checked>),
    Refused(String),
}

struct Editor {
    dialog: adw::Dialog,
    shared: Rc<Shared>,
    draft: RefCell<Draft>,
    list: ProfileList,
    /// May this user see other users' processes in the preview?
    sees_everyone: bool,
    save: gtk::Button,
    name: Option<adw::EntryRow>,
    key: Option<adw::EntryRow>,
    /// The box around the pattern's text, marked when the pattern is wrong.
    pattern: Option<gtk::Widget>,
    /// The groups of settings; hidden for a profile that says its programs are no games.
    settings: Vec<adw::PreferencesGroup>,
    outcome: adw::PreferencesGroup,
    outcome_rows: RefCell<Vec<adw::ActionRow>>,
    matches: adw::PreferencesGroup,
    match_rows: RefCell<Vec<adw::ActionRow>>,
    verdict: RefCell<Verdict>,
    /// Counts the changes of the form; an answer to an older state is dropped.
    generation: Cell<u64>,
    saving: Cell<bool>,
}

/// A row with an icon in front and text that may wrap.
fn message_row(icon: &str, text: &str, class: Option<&str>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(text)
        .use_markup(false)
        .title_lines(0)
        .build();
    let image = gtk::Image::from_icon_name(icon);
    if let Some(class) = class {
        image.add_css_class(class);
    }
    row.add_prefix(&image);
    row
}

/// What the hardware detection says about a setting, for the row that edits it: a short
/// remark, the reason in full, and whether the setting can be used here at all.
fn support_note(field: Field, support: &Machine) -> Option<(&'static str, String, bool)> {
    let support = support.support(field)?;
    match (support.state, support.forced) {
        (State::Applicable, _) => None,
        (State::NoEffect, true) => Some((
            "No effect on this machine, written anyway (force_settings)",
            support.explain(),
            true,
        )),
        (State::NoEffect, false) => Some((
            "No effect on this machine, so it is not written",
            support.explain(),
            true,
        )),
        (State::NotApplicable, _) => {
            Some(("Not available on this machine", support.explain(), false))
        }
    }
}

/// The pattern of a regex profile: text of many lines, as a list of names in verbose mode
/// needs it, in a fixed-width font. The box grows with the text up to a limit and then
/// scrolls, so that the dialog stays on the screen and the matches below stay in view.
fn pattern_input(text: Option<&str>) -> (gtk::ListBoxRow, gtk::ScrolledWindow, gtk::TextBuffer) {
    let buffer = gtk::TextBuffer::new(None);
    buffer.set_text(text.unwrap_or_default());
    let view = gtk::TextView::builder()
        .buffer(&buffer)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::None)
        .accepts_tab(false)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    let frame = gtk::ScrolledWindow::builder()
        .child(&view)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(true)
        .min_content_height(64)
        .max_content_height(260)
        .css_classes(["card"])
        .build();
    let title = gtk::Label::builder()
        .label("Pattern (regular expression)")
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(8)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&title);
    content.append(&frame);
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&content)
        .build();
    (row, frame, buffer)
}

/// A setting with a fixed set of values, the first of which is "say nothing".
/// `inherited`: what the first choice ("Inherit", "Built-in default") comes to, said below the
/// row while it is chosen.
fn choice_row(
    field: Field,
    choices: &[&str],
    selected: u32,
    support: &Machine,
    inherited: Option<String>,
) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(field.title())
        .model(&gtk::StringList::new(choices))
        .selected(selected)
        .build();
    let machine = support_note(field, support).map(|(note, _, _)| note);
    let refresh = move |row: &adw::ComboRow| {
        let inherits = inherited.as_deref().filter(|_| row.selected() == 0);
        row.set_subtitle(&with_notes(field, &[machine, inherits]));
    };
    refresh(&row);
    row.connect_selected_notify(refresh);
    // more about the setting, and why the machine has it or not, in the tooltip
    let reason = support_note(field, support).map(|(_, reason, _)| tidy(&reason));
    let tooltip: Vec<String> = field
        .details()
        .map(str::to_string)
        .into_iter()
        .chain(reason)
        .collect();
    if !tooltip.is_empty() {
        row.set_tooltip_text(Some(&tooltip.join("\n")));
    }
    if let Some((_, _, usable)) = support_note(field, support) {
        // a setting the machine lacks is not offered; one without effect stays editable,
        // because one configuration serves several machines
        row.set_sensitive(usable || selected != 0);
    }
    row
}

/// The subtitle of a setting's row: what it does, and below it what is to be said about the
/// choice (empty: nothing).
fn with_note(field: Field, note: &str) -> String {
    with_notes(field, &[Some(note)])
}

/// The subtitle of a setting's row with several remarks, each on a line of its own.
fn with_notes(field: Field, notes: &[Option<&str>]) -> String {
    std::iter::once(field.summary().to_string())
        .chain(
            notes
                .iter()
                .flatten()
                .filter(|note| !note.is_empty())
                .map(|note| tidy(note)),
        )
        .collect::<Vec<_>>()
        .join("\n")
}

/// What an inherited value is, and from where: "Built-in default: Leave alone", "Inherited
/// from the general profile: Cache".
fn inherited_from(value: &str, origin: &Origin) -> String {
    match origin {
        Origin::Builtin => format!("Built-in default: {value}"),
        origin => format!("Inherited from the {origin}: {value}"),
    }
}

fn switch_choice(value: Option<bool>) -> u32 {
    match value {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    }
}

fn choice_switch(selected: u32) -> Option<bool> {
    match selected {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

pub fn open(
    parent: &impl IsA<gtk::Widget>,
    shared: Rc<Shared>,
    draft: Draft,
    list: ProfileList,
    support: &Machine,
    hello: &Hello,
    below: Option<Vec<(Origin, Layer)>>,
) {
    let kind = draft.profile.kind;
    let inherit = if kind == Kind::General {
        "Built-in default"
    } else {
        "Inherit"
    };
    // What the profile gets where it says nothing, if that is known: the choice says it, so
    // that an inherited value is told apart from the same value set here.
    let inherited: Option<Effective> = below.as_ref().map(|below| {
        let layers: Vec<(Origin, &Layer)> = below
            .iter()
            .map(|(origin, layer)| (origin.clone(), layer))
            .collect();
        gamecore_ui::config::resolve(&layers)
    });
    // the first choice of every row says only "Inherit": what it comes to is said below it
    let inherited_line = |field: Field| -> Option<String> {
        inherited.as_ref().map(|inherited| {
            let (value, origin) = inherited_text(field, inherited);
            inherited_from(&value, &origin)
        })
    };

    let save = gtk::Button::builder()
        .label(if draft.intent == Intent::Override {
            "Override"
        } else {
            "Save"
        })
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let cancel = gtk::Button::with_label("Cancel");
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);

    let page = adw::PreferencesPage::new();
    let identity = adw::PreferencesGroup::new();
    if kind == Kind::Regex {
        identity.set_description(Some(
            "Every program the pattern matches is a game with this profile. Case is ignored, \
             and the pattern may match anywhere unless it says ^ and $.",
        ));
    }
    let settings = adw::PreferencesGroup::builder()
        .title("Settings")
        .description(match kind {
            Kind::General => "What a recognised game gets when no other profile says otherwise.",
            Kind::Regex => {
                "What is left on \u{201c}Inherit\u{201d} comes from the general profile."
            }
            Kind::Game => {
                "What is left on \u{201c}Inherit\u{201d} comes from the regex profile that \
                 matches the game, then from the general profile."
            }
        })
        .build();
    let groups: BTreeMap<Group, adw::PreferencesGroup> = Group::ALL
        .into_iter()
        .map(|group| {
            (
                group,
                adw::PreferencesGroup::builder()
                    .title(group.title())
                    .build(),
            )
        })
        .collect();
    // the rows of the settings, put into their groups in the order of FIELDS once all are made
    let mut placed: Vec<(usize, Group, gtk::Widget)> = Vec::new();
    let at = |field: Field, sub: usize| {
        FIELDS.iter().position(|other| *other == field).unwrap_or(0) * 4 + sub
    };
    let matches = adw::PreferencesGroup::builder()
        .title("Matches right now")
        .visible(kind == Kind::Regex)
        .build();
    let outcome = adw::PreferencesGroup::builder()
        .title("What saving does")
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&page));
    let dialog = adw::Dialog::builder()
        .title(draft.title())
        .content_width(640)
        .content_height(820)
        .child(&toolbar)
        .build();

    let entry = |title: &str, text: Option<&str>| {
        adw::EntryRow::builder()
            .title(title)
            .text(text.unwrap_or_default())
            // Enter saves, as the highlighted button does
            .activates_default(true)
            .build()
    };
    let profile = draft.profile.clone();
    let name = (kind == Kind::Regex).then(|| entry("Name", profile.name.as_deref()));
    let pattern = (kind == Kind::Regex).then(|| pattern_input(profile.pattern.as_deref()));
    let key =
        (kind == Kind::Game).then(|| entry("Steam AppId or program name", profile.key.as_deref()));

    let editor = Rc::new(Editor {
        dialog: dialog.clone(),
        shared,
        draft: RefCell::new(draft),
        sees_everyone: hello.write,
        list,
        save: save.clone(),
        name: name.clone(),
        key: key.clone(),
        pattern: pattern
            .as_ref()
            .map(|(_, frame, _)| frame.clone().upcast::<gtk::Widget>()),
        settings: std::iter::once(settings.clone())
            .chain(groups.values().cloned())
            .collect(),
        outcome: outcome.clone(),
        outcome_rows: RefCell::default(),
        matches: matches.clone(),
        match_rows: RefCell::default(),
        verdict: RefCell::new(Verdict::Pending),
        generation: Cell::new(0),
        saving: Cell::new(false),
    });
    // Change the draft, then look at it again.
    let change = |editor: &Rc<Editor>, with: Box<dyn Fn(&mut Draft)>| {
        let editor = editor.clone();
        move || {
            with(&mut editor.draft.borrow_mut());
            editor.changed();
        }
    };

    match kind {
        Kind::General => {}
        Kind::Regex => {
            if let (Some(name), Some(pattern)) = (&name, &pattern) {
                let row = name.clone();
                let apply = change(
                    &editor,
                    Box::new(move |draft| draft.profile.name = Some(row.text().to_string())),
                );
                name.connect_changed(move |_| apply());
                let (row, _, buffer) = pattern;
                let text = buffer.clone();
                let apply = change(
                    &editor,
                    Box::new(move |draft| {
                        let (start, end) = text.bounds();
                        draft.profile.pattern = Some(text.text(&start, &end, false).to_string());
                    }),
                );
                buffer.connect_changed(move |_| apply());
                identity.add(name);
                identity.add(row);
            }
            let target = adw::ComboRow::builder()
                .title("Matched against")
                .model(&gtk::StringList::new(&[
                    "Program name",
                    "Whole command line",
                ]))
                .selected(match profile.target.unwrap_or_default() {
                    Target::Name => 0,
                    Target::Cmdline => 1,
                })
                .build();
            let row = target.clone();
            let apply = change(
                &editor,
                Box::new(move |draft| {
                    draft.profile.target = Some(if row.selected() == 1 {
                        Target::Cmdline
                    } else {
                        Target::Name
                    })
                }),
            );
            target.connect_selected_notify(move |_| apply());
            identity.add(&target);

            let priority = adw::SpinRow::with_range(-1000.0, 1000.0, 1.0);
            priority.set_title("Priority");
            priority.set_subtitle("Of the profiles that match, the highest wins");
            priority.set_value(f64::from(profile.priority.unwrap_or(0)));
            let row = priority.clone();
            let apply = change(
                &editor,
                Box::new(move |draft| draft.profile.priority = Some(row.value() as i32)),
            );
            priority.connect_value_notify(move |_| apply());
            identity.add(&priority);
        }
        Kind::Game => {
            if let Some(key) = &key {
                let row = key.clone();
                let apply = change(
                    &editor,
                    Box::new(move |draft| draft.profile.key = Some(row.text().to_string())),
                );
                key.connect_changed(move |_| apply());
                identity.add(key);
            }
            let display = entry("Display name (optional)", profile.name.as_deref());
            let row = display.clone();
            let apply = change(
                &editor,
                Box::new(move |draft| draft.profile.name = Some(row.text().to_string())),
            );
            display.connect_changed(move |_| apply());
            identity.add(&display);
        }
    }
    if kind != Kind::General {
        let ignore = adw::SwitchRow::builder()
            .title(if kind == Kind::Regex {
                "Matching programs are not games"
            } else {
                "Not a game"
            })
            .subtitle(if kind == Kind::Regex {
                "For launchers and helpers that a broader pattern would catch"
            } else {
                "Never apply a profile for it"
            })
            .active(profile.ignored())
            .build();
        let row = ignore.clone();
        let apply = change(
            &editor,
            Box::new(move |draft| draft.profile.ignore = Some(row.is_active())),
        );
        ignore.connect_active_notify(move |_| apply());
        identity.add(&ignore);
    }

    let x3d_inherit = inherit.to_string();
    let x3d = choice_row(
        Field::X3dMode,
        &[x3d_inherit.as_str(), "Cache", "Frequency", "Leave alone"],
        match profile.x3d_mode {
            None => 0,
            Some(X3dMode::Cache) => 1,
            Some(X3dMode::Frequency) => 2,
            Some(X3dMode::Keep) => 3,
        },
        support,
        inherited_line(Field::X3dMode),
    );
    let row = x3d.clone();
    let apply = change(
        &editor,
        Box::new(move |draft| {
            draft.profile.x3d_mode = match row.selected() {
                1 => Some(X3dMode::Cache),
                2 => Some(X3dMode::Frequency),
                3 => Some(X3dMode::Keep),
                _ => None,
            }
        }),
    );
    x3d.connect_selected_notify(move |_| apply());
    placed.push((at(Field::X3dMode, 0), Group::Processor, x3d.upcast()));

    let split_inherit = inherit.to_string();
    let split_lock = choice_row(
        Field::DisableSplitLock,
        &[split_inherit.as_str(), "Off", "Leave alone"],
        switch_choice(profile.disable_split_lock),
        support,
        inherited_line(Field::DisableSplitLock),
    );
    let row = split_lock.clone();
    let apply = change(
        &editor,
        Box::new(move |draft| draft.profile.disable_split_lock = choice_switch(row.selected())),
    );
    split_lock.connect_selected_notify(move |_| apply());
    placed.push((
        at(Field::DisableSplitLock, 0),
        Group::Processor,
        split_lock.upcast(),
    ));

    // a daemon from before the idle inhibitor does not know its key: no row for it
    if editor.list.knows_idle() {
        let idle_inherit = inherit.to_string();
        let idle = choice_row(
            Field::InhibitIdle,
            &[idle_inherit.as_str(), "Keep the screen on", "Leave alone"],
            switch_choice(profile.inhibit_idle),
            support,
            inherited_line(Field::InhibitIdle),
        );
        let row = idle.clone();
        let apply = change(
            &editor,
            Box::new(move |draft| draft.profile.inhibit_idle = choice_switch(row.selected())),
        );
        idle.connect_selected_notify(move |_| apply());
        placed.push((at(Field::InhibitIdle, 0), Group::Quiet, idle.upcast()));
    }

    let form = editor.list.power_form();
    let choices = power_choices(inherit, profile.power_profile, form, support);
    let labels: Vec<&str> = choices.iter().map(|choice| choice.label.as_str()).collect();
    let power = choice_row(
        Field::PowerProfile,
        &labels,
        choices
            .iter()
            .position(|choice| choice.value == profile.power_profile)
            .unwrap_or(0) as u32,
        support,
        inherited_line(Field::PowerProfile),
    );
    if support_note(Field::PowerProfile, support).is_none() {
        // what the hardware detection says comes first; otherwise what there is to the choice
        let line = inherited_line(Field::PowerProfile);
        let note = move |row: &adw::ComboRow, choices: &[gamecore_ui::edit::PowerChoice]| {
            let inherits = line.as_deref().filter(|_| row.selected() == 0);
            let missing = choices
                .get(row.selected() as usize)
                .is_some_and(|choice| choice.missing);
            row.set_subtitle(&with_notes(
                Field::PowerProfile,
                &[
                    Some(if missing {
                        "This machine does not offer the chosen profile"
                    } else if form == PowerForm::Switch {
                        "Balanced and Power saver need a newer GameCore daemon"
                    } else {
                        ""
                    }),
                    inherits,
                ],
            ));
        };
        note(&power, &choices);
        let choices = choices.clone();
        power.connect_selected_notify(move |row| note(row, &choices));
    }
    let row = power.clone();
    let apply = change(
        &editor,
        Box::new(move |draft| {
            draft.profile.power_profile = choices
                .get(row.selected() as usize)
                .and_then(|choice| choice.value)
        }),
    );
    power.connect_selected_notify(move |_| apply());
    placed.push((at(Field::PowerProfile, 0), Group::Power, power.upcast()));

    // a daemon from before the sched_ext scheduler does not know its keys: no rows for it
    if editor.list.knows_scx() {
        // The sched_ext scheduler: what scx_loader offers here, none, or leave alone; the mode
        // goes with it. What the profile inherits when it says nothing: [default]'s choice, or
        // the built-in "leave alone".
        let below = if kind == Kind::General {
            SCX_KEEP.to_string()
        } else {
            editor
                .list
                .in_effect(&Origin::General)
                .and_then(|general| general.layer().scx_scheduler)
                .unwrap_or_else(|| SCX_KEEP.to_string())
        };
        let schedulers = scheduler_choices(inherit, profile.scx_scheduler.as_deref(), support);
        let labels: Vec<&str> = schedulers
            .iter()
            .map(|choice| choice.label.as_str())
            .collect();
        let scheduler = choice_row(
            Field::ScxScheduler,
            &labels,
            schedulers
                .iter()
                .position(|choice| choice.value == profile.scx_scheduler)
                .unwrap_or(0) as u32,
            support,
            inherited_line(Field::ScxScheduler),
        );
        // the mode [default] or the built-in value gives, where the profile says nothing
        let inherited = if kind == Kind::General {
            ScxMode::Auto
        } else {
            editor
                .list
                .in_effect(&Origin::General)
                .and_then(|general| general.layer().scx_mode)
                .unwrap_or(ScxMode::Auto)
        };
        // the scheduler the profile ends up with, by the choice of the scheduler row
        let ends_with = {
            let schedulers = schedulers.clone();
            move |row: &adw::ComboRow| {
                schedulers
                    .get(row.selected() as usize)
                    .and_then(|choice| choice.value.clone())
                    .unwrap_or_else(|| below.clone())
            }
        };
        let mode_inherit = inherit.to_string();
        let (choices, open) = mode_choices(
            &mode_inherit,
            &ends_with(&scheduler),
            profile.scx_mode,
            support,
        );
        let labels: Vec<&str> = choices.iter().map(|choice| choice.label.as_str()).collect();
        let mode = choice_row(
            Field::ScxMode,
            &labels,
            choices
                .iter()
                .position(|choice| choice.value == profile.scx_mode)
                .unwrap_or(0) as u32,
            support,
            inherited_line(Field::ScxMode),
        );
        // the modes of the scheduler chosen: the list changes with it
        let modes = Rc::new(RefCell::new(choices));
        // what the hardware detection says comes first; otherwise say what the choice means here
        let own_notes = support_note(Field::ScxScheduler, support).is_none();
        if own_notes {
            mode.set_sensitive(open);
            let note = {
                let schedulers = schedulers.clone();
                let modes = modes.clone();
                let support = support.clone();
                let ends_with = ends_with.clone();
                let (scheduler_line, mode_line) = (
                    inherited_line(Field::ScxScheduler),
                    inherited_line(Field::ScxMode),
                );
                Rc::new(move |scheduler: &adw::ComboRow, mode: &adw::ComboRow| {
                    let chosen = schedulers.get(scheduler.selected() as usize);
                    scheduler.set_subtitle(&with_notes(
                        Field::ScxScheduler,
                        &[
                            Some(if chosen.is_some_and(|choice| choice.missing) {
                                "scx_loader does not offer the chosen scheduler here"
                            } else {
                                ""
                            }),
                            scheduler_line
                                .as_deref()
                                .filter(|_| scheduler.selected() == 0),
                        ],
                    ));
                    let value = modes
                        .borrow()
                        .get(mode.selected() as usize)
                        .and_then(|choice| choice.value);
                    let text = mode_note(&ends_with(scheduler), value, inherited, &support)
                        .unwrap_or_default();
                    mode.set_subtitle(&with_notes(
                        Field::ScxMode,
                        &[
                            Some(&text),
                            mode_line.as_deref().filter(|_| mode.selected() == 0),
                        ],
                    ));
                })
            };
            note(&scheduler, &mode);
            // another scheduler: its modes, the chosen one kept, marked where it is none of them
            let refresh = {
                let (modes, support, note, other) =
                    (modes.clone(), support.clone(), note.clone(), mode.clone());
                move |row: &adw::ComboRow| {
                    let value = modes
                        .borrow()
                        .get(other.selected() as usize)
                        .and_then(|choice| choice.value);
                    let (choices, open) =
                        mode_choices(&mode_inherit, &ends_with(row), value, &support);
                    let labels: Vec<&str> =
                        choices.iter().map(|choice| choice.label.as_str()).collect();
                    let model = gtk::StringList::new(&labels);
                    let selected = choices
                        .iter()
                        .position(|choice| choice.value == value)
                        .unwrap_or(0) as u32;
                    *modes.borrow_mut() = choices;
                    other.set_model(Some(&model));
                    other.set_selected(selected);
                    other.set_sensitive(open);
                    note(row, &other);
                }
            };
            scheduler.connect_selected_notify(refresh);
            let other = scheduler.clone();
            mode.connect_selected_notify(move |row| note(&other, row));
        }
        let row = scheduler.clone();
        let apply = change(
            &editor,
            Box::new(move |draft| {
                draft.profile.scx_scheduler = schedulers
                    .get(row.selected() as usize)
                    .and_then(|choice| choice.value.clone())
            }),
        );
        scheduler.connect_selected_notify(move |_| apply());
        placed.push((
            at(Field::ScxScheduler, 0),
            Group::Scheduler,
            scheduler.upcast(),
        ));
        let row = mode.clone();
        let apply = change(
            &editor,
            Box::new(move |draft| {
                draft.profile.scx_mode = modes
                    .borrow()
                    .get(row.selected() as usize)
                    .and_then(|choice| choice.value)
            }),
        );
        mode.connect_selected_notify(move |_| apply());
        placed.push((at(Field::ScxMode, 0), Group::Scheduler, mode.upcast()));
    }

    // a daemon from before the priorities and cores does not know their keys: no rows for them
    if editor.list.knows_threads() {
        let nices = nice_choices(inherit);
        let labels: Vec<&str> = nices.iter().map(|(label, _)| label.as_str()).collect();
        let nice = choice_row(
            Field::Nice,
            &labels,
            nices
                .iter()
                .position(|(_, value)| *value == profile.nice)
                .unwrap_or(0) as u32,
            support,
            inherited_line(Field::Nice),
        );
        let row = nice.clone();
        let apply = change(
            &editor,
            Box::new(move |draft| {
                draft.profile.nice = nices.get(row.selected() as usize).and_then(|(_, v)| *v)
            }),
        );
        nice.connect_selected_notify(move |_| apply());
        placed.push((at(Field::Nice, 0), Group::Priorities, nice.upcast()));

        if editor.list.knows_weight() {
            let weights = weight_choices(inherit, profile.cpu_weight);
            let labels: Vec<&str> = weights.iter().map(|(label, _)| label.as_str()).collect();
            let weight = choice_row(
                Field::CpuWeight,
                &labels,
                weights
                    .iter()
                    .position(|(_, value)| *value == profile.cpu_weight)
                    .unwrap_or(0) as u32,
                support,
                inherited_line(Field::CpuWeight),
            );
            let row = weight.clone();
            let apply = change(
                &editor,
                Box::new(move |draft| {
                    draft.profile.cpu_weight =
                        weights.get(row.selected() as usize).and_then(|(_, v)| *v)
                }),
            );
            weight.connect_selected_notify(move |_| apply());
            placed.push((at(Field::CpuWeight, 0), Group::Priorities, weight.upcast()));
        }

        let ios = io_choices(inherit, profile.io_priority.as_deref());
        let labels: Vec<&str> = ios.iter().map(|(label, _)| label.as_str()).collect();
        let io = choice_row(
            Field::IoPriority,
            &labels,
            ios.iter()
                .position(|(_, value)| *value == profile.io_priority)
                .unwrap_or(0) as u32,
            support,
            inherited_line(Field::IoPriority),
        );
        let row = io.clone();
        let apply = change(
            &editor,
            Box::new(move |draft| {
                draft.profile.io_priority = ios
                    .get(row.selected() as usize)
                    .and_then(|(_, value)| value.clone())
            }),
        );
        io.connect_selected_notify(move |_| apply());
        placed.push((at(Field::IoPriority, 0), Group::Priorities, io.upcast()));

        // pinning is for one game at a time: the daemon refuses it in [default] and regex
        // profiles (docs/priorities.md, "per game only")
        if kind == Kind::Game {
            let choices = cores_choices(inherit, profile.pin_cores.as_deref(), support);
            let labels: Vec<&str> = choices.iter().map(|choice| choice.label.as_str()).collect();
            let chosen = choices
                .iter()
                .position(|choice| {
                    choice.value == profile.pin_cores
                        || (choice.list
                            && profile.pin_cores.as_deref().is_some_and(|value| {
                                !["cache", "p-cores", "keep"].contains(&value)
                            }))
                })
                .unwrap_or(0);
            let cores = choice_row(
                Field::PinCores,
                &labels,
                chosen as u32,
                support,
                inherited_line(Field::PinCores),
            );
            let list = adw::EntryRow::builder()
                .title("CPUs, as in 0-7,16-23")
                .text(
                    choices
                        .iter()
                        .find(|choice| choice.list)
                        .and_then(|choice| choice.value.clone())
                        .unwrap_or_default(),
                )
                .visible(choices.get(chosen).is_some_and(|choice| choice.list))
                .build();
            let note = {
                let choices = choices.clone();
                let line = inherited_line(Field::PinCores);
                move |row: &adw::ComboRow| {
                    let choice = choices.get(row.selected() as usize);
                    let inherits = line.as_deref().filter(|_| row.selected() == 0);
                    row.set_subtitle(&with_notes(
                        Field::PinCores,
                        &[Some(match choice {
                            Some(choice) if choice.missing => {
                                "This machine does not have the chosen cores; the game is not pinned here"
                            }
                            Some(choice)
                                if choice.value.as_deref().is_some_and(|v| v != "keep") =>
                            {
                                PIN_NOTE
                            }
                            _ => "Off unless a measurement showed a gain",
                        }), inherits],
                    ));
                }
            };
            if support_note(Field::PinCores, support).is_none() {
                note(&cores);
                cores.connect_selected_notify(note);
            }
            let (row, entry) = (cores.clone(), list.clone());
            let choices_now = choices.clone();
            let apply = change(
                &editor,
                Box::new(move |draft| {
                    let choice = choices_now.get(row.selected() as usize);
                    entry.set_visible(choice.is_some_and(|choice| choice.list));
                    draft.profile.pin_cores = match choice {
                        Some(choice) if choice.list => Some(entry.text().trim().to_string()),
                        Some(choice) => choice.value.clone(),
                        None => None,
                    };
                }),
            );
            let apply = Rc::new(apply);
            let on_list = apply.clone();
            cores.connect_selected_notify(move |_| apply());
            list.connect_changed(move |_| on_list());
            placed.push((at(Field::PinCores, 0), Group::Priorities, cores.upcast()));
            placed.push((at(Field::PinCores, 1), Group::Priorities, list.upcast()));
        } else {
            // said, not left out: the row is where it would be in a game profile
            let cores = adw::ActionRow::builder()
                .title(Field::PinCores.title())
                .subtitle(with_note(
                    Field::PinCores,
                    "Only in a game profile: pinning is for one game at a time",
                ))
                .sensitive(false)
                .build();
            placed.push((at(Field::PinCores, 0), Group::Priorities, cores.upcast()));
        }
    }

    for (field, value) in [(Field::Start, &profile.start), (Field::Stop, &profile.stop)] {
        // Off: the command is inherited. On with an empty line: no command, whatever the
        // profiles below say.
        // switched off, the command is inherited: say which, where it is known
        let off_note = inherited_line(field);
        let subtitle = {
            let off_note = off_note.clone();
            move |on: bool| match (&off_note, on) {
                (Some(note), false) => with_note(field, note),
                _ => field.summary().to_string(),
            }
        };
        let command = adw::ExpanderRow::builder()
            .title(field.title())
            .subtitle(subtitle(value.is_some()))
            .show_enable_switch(true)
            .enable_expansion(value.is_some())
            .expanded(value.is_some())
            .build();
        let line = adw::EntryRow::builder()
            .title("Command (empty: none)")
            .activates_default(true)
            .text(value.clone().unwrap_or_default())
            .css_classes(["monospace"])
            .build();
        command.add_row(&line);
        let (switch, text) = (command.clone(), line.clone());
        let apply = Rc::new(change(
            &editor,
            Box::new(move |draft| {
                let value = switch.enables_expansion().then(|| text.text().to_string());
                match field {
                    Field::Start => draft.profile.start = value,
                    _ => draft.profile.stop = value,
                }
            }),
        ));
        let on_switch = apply.clone();
        command.connect_enable_expansion_notify(move |row| {
            row.set_subtitle(&subtitle(row.enables_expansion()));
            on_switch()
        });
        line.connect_changed(move |_| apply());
        placed.push((at(field, 0), Group::Commands, command.upcast()));
    }
    // free settings: a choice among what the declarative file offers, nothing else
    for (name, info) in &editor.list.free {
        let current = match info.kind.as_str() {
            "sysfs" => profile.sysfs.get(name),
            "units" => profile.units.get(name),
            _ => profile.sysctl.get(name),
        };
        // a free setting has no built-in value: in the general profile "inherit" is "not set"
        let unset = if kind == Kind::General {
            "Not set"
        } else {
            inherit
        };
        // what the first choice comes to, said below the row while it is chosen
        let inherits = inherited
            .as_ref()
            .and_then(|inherited| inherited.free.get(name))
            .map(|decided| inherited_from(&decided.value, &decided.origin));
        let (labels, selected) =
            gamecore_ui::free::choices(info, unset, current.map(String::as_str));
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let row = adw::ComboRow::builder()
            .title(name.as_str())
            .model(&gtk::StringList::new(&labels))
            .selected(selected)
            .subtitle_lines(4)
            .build();
        // what the service cannot use here is said before anyone chooses it
        let about: Vec<String> = [info.unavailable_text(), info.short()]
            .into_iter()
            .flatten()
            .collect();
        let refresh = move |row: &adw::ComboRow| {
            let mut lines = about.clone();
            lines.extend(inherits.clone().filter(|_| row.selected() == 0));
            row.set_subtitle(&tidy(&lines.join("\n")));
        };
        refresh(&row);
        row.connect_selected_notify(refresh);
        if let Some(summary) = info.summary() {
            row.set_tooltip_text(Some(&summary));
        }
        if let Some(link) = info.link() {
            row.add_suffix(&crate::window::link_icon(link));
        }
        // the units to pause belong to the quiet ones, the other free settings to their own
        let group = if info.kind == "units" {
            Group::Quiet
        } else {
            Group::Free
        };
        let (combo, info, name) = (row.clone(), info.clone(), name.clone());
        let apply = change(
            &editor,
            Box::new(move |draft| {
                let table = draft.profile.free_table(&name);
                match gamecore_ui::free::chosen(&info, combo.selected()) {
                    Some(value) => table.insert(name.clone(), value),
                    None => table.remove(&name),
                };
            }),
        );
        row.connect_selected_notify(move |_| apply());
        placed.push((FIELDS.len() * 4 + placed.len(), group, row.upcast()));
    }
    // a list with nothing in it is said, not left out
    let named = |units: bool| {
        editor
            .list
            .free
            .values()
            .any(|info| (info.kind == "units") == units)
    };
    if !named(true) {
        let row = adw::ActionRow::builder()
            .title("No units to pause")
            .subtitle("The configuration names none; they are named in [default.units] of the declarative file")
            .sensitive(false)
            .build();
        placed.push((usize::MAX - 1, Group::Quiet, row.upcast()));
    }
    if !named(false) {
        let row = adw::ActionRow::builder()
            .title("No free settings")
            .subtitle("The configuration names none; they are named in [default.sysfs] or [default.sysctl] of the declarative file")
            .sensitive(false)
            .build();
        placed.push((usize::MAX, Group::Free, row.upcast()));
    }
    placed.sort_by_key(|(order, _, _)| *order);
    for (_, group, widget) in &placed {
        groups[group].add(widget);
    }

    page.add(&identity);
    if let (Kind::Game, Some(key_row)) = (kind, &key) {
        if key_row.text().is_empty() {
            page.add(&running_games(&editor.shared, key_row));
        }
    }
    page.add(&matches);
    page.add(&settings);
    for group in groups.values() {
        page.add(group);
    }
    page.add(&outcome);
    identity.set_visible(kind != Kind::General);

    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    save.connect_clicked(glib::clone!(
        #[strong]
        editor,
        move |_| editor.save()
    ));
    dialog.set_default_widget(Some(&save));
    editor.changed();
    dialog.present(Some(parent));
    match (&name, &key) {
        (Some(row), _) | (_, Some(row)) => {
            row.grab_focus();
        }
        _ => {}
    }
}

/// The programs running now that the configuration takes for games and that have no profile
/// of their own yet: a click on one fills in its key. Hidden while there is none.
fn running_games(shared: &Rc<Shared>, key_row: &adw::EntryRow) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Running now")
        .description("Choose one to fill in its key.")
        .visible(false)
        .build();
    let answer = shared
        .worker
        .call("processes.list", json!({"games_only": true}));
    glib::spawn_future_local(glib::clone!(
        #[weak]
        group,
        #[weak]
        key_row,
        async move {
            let Ok(Ok(list)) = answer.recv().await else {
                return;
            };
            let Ok(list) = parse::<ProcessList>(list) else {
                return;
            };
            let mut seen = BTreeSet::new();
            for process in list.processes {
                let Some(game) = process.game else { continue };
                if game.by == "profile" || seen.len() >= 12 || !seen.insert(game.key.clone()) {
                    continue;
                }
                let how = match (game.by.as_str(), &game.regex) {
                    ("steam", _) => "Started by Steam".to_string(),
                    (_, Some(regex)) => {
                        format!("Matched by the regex profile \u{201c}{regex}\u{201d}")
                    }
                    _ => "A game without a profile of its own".to_string(),
                };
                let row = adw::ActionRow::builder()
                    .title(&game.key)
                    .subtitle(format!(
                        "{how} \u{00b7} {} (pid {})",
                        process.name, process.pid
                    ))
                    .use_markup(false)
                    .activatable(true)
                    .build();
                row.add_suffix(&gtk::Image::from_icon_name("list-add-symbolic"));
                let key = game.key.clone();
                row.connect_activated(glib::clone!(
                    #[weak]
                    key_row,
                    move |_| key_row.set_text(&key)
                ));
                group.add(&row);
            }
            group.set_visible(!seen.is_empty());
        }
    ));
    group
}

impl Editor {
    /// The form changed: say what is plain to see, and ask the daemon once it rests.
    fn changed(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        *self.verdict.borrow_mut() = Verdict::Pending;
        let shown = !self.draft.borrow().profile.ignored();
        for group in &self.settings {
            group.set_visible(shown);
        }
        self.render();
        glib::timeout_add_local_once(
            SETTLE,
            glib::clone!(
                #[strong(rename_to = editor)]
                self,
                move || {
                    if editor.generation.get() == generation {
                        editor.ask(generation);
                    }
                }
            ),
        );
    }

    fn ask(self: &Rc<Self>, generation: u64) {
        let draft = self.draft.borrow().clone();
        if draft.profile.kind == Kind::Regex {
            self.preview(&draft, generation);
        }
        if !draft.complete(&self.list) {
            return;
        }
        let answer = self.shared.worker.call(
            "profiles.check",
            draft.params(false, self.list.power_form()),
        );
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = editor)]
            self,
            async move {
                let Ok(answer) = answer.recv().await else {
                    return;
                };
                if editor.generation.get() != generation {
                    return;
                }
                *editor.verdict.borrow_mut() = match answer.and_then(parse::<Checked>) {
                    Ok(checked) => Verdict::Fine(Box::new(checked)),
                    Err(error) => Verdict::Refused(error.text()),
                };
                editor.render();
            }
        ));
    }

    /// The live preview: which running programs the pattern matches.
    fn preview(self: &Rc<Self>, draft: &Draft, generation: u64) {
        let pattern = draft.profile.pattern.clone().unwrap_or_default();
        if pattern.is_empty() {
            self.show_matches(
                "Enter a pattern to see which running programs it matches.",
                &[],
            );
            return;
        }
        let target = draft.profile.target.unwrap_or_default();
        let answer = self.shared.worker.call(
            "regex.test",
            json!({"pattern": pattern, "target": target, "limit": 50}),
        );
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = editor)]
            self,
            async move {
                let Ok(answer) = answer.recv().await else {
                    return;
                };
                if editor.generation.get() != generation {
                    return;
                }
                match answer.and_then(parse::<RegexTest>) {
                    Ok(test) => {
                        let mut summary = match test.total {
                            0 => format!("None of the {} running programs matches.", test.scanned),
                            1 => format!("1 of {} running programs matches.", test.scanned),
                            total => {
                                format!("{total} of {} running programs match.", test.scanned)
                            }
                        };
                        if test.truncated {
                            summary.push_str(" Not all of them are shown.");
                        }
                        if !editor.sees_everyone {
                            summary.push_str(" Only your own programs are looked at.");
                        }
                        let rows: Vec<adw::ActionRow> = test
                            .matches
                            .iter()
                            .map(|process| {
                                let mut detail =
                                    format!("pid {} \u{00b7} {}", process.pid, process.user);
                                if target == Target::Cmdline {
                                    detail.push('\n');
                                    detail.push_str(&process.cmdline);
                                }
                                let row = adw::ActionRow::builder()
                                    .title(&process.name)
                                    .subtitle(detail)
                                    .use_markup(false)
                                    .subtitle_lines(3)
                                    .build();
                                let now = match &process.game {
                                    None => "Not a game so far".to_string(),
                                    Some(game) if game.ignored => "Ignored so far".to_string(),
                                    Some(game) => match &game.regex {
                                        Some(regex) => {
                                            format!("Game through \u{201c}{regex}\u{201d}")
                                        }
                                        None => "Game already".to_string(),
                                    },
                                };
                                let label = gtk::Label::builder()
                                    .label(now)
                                    .css_classes(["dim-label"])
                                    .build();
                                row.add_suffix(&label);
                                row
                            })
                            .collect();
                        editor.show_matches(&summary, &rows);
                    }
                    // an invalid pattern is reported by the check below; do not say it twice
                    Err(CallError::Refused(_)) => {
                        editor.show_matches("The pattern is not valid yet.", &[])
                    }
                    Err(error) => editor.show_matches(&error.text(), &[]),
                }
            }
        ));
    }

    fn show_matches(&self, summary: &str, rows: &[adw::ActionRow]) {
        self.matches.set_description(Some(summary));
        for row in self.match_rows.borrow().iter() {
            self.matches.remove(row);
        }
        for row in rows {
            self.matches.add(row);
        }
        *self.match_rows.borrow_mut() = rows.to_vec();
    }

    /// Show what is known about the draft, and whether it can be saved.
    fn render(&self) {
        let draft = self.draft.borrow();
        let remarks = draft.remarks(&self.list);
        let widget =
            |row: &Option<adw::EntryRow>| row.clone().map(|row| row.upcast::<gtk::Widget>());
        for (input, row) in [
            (Input::Name, widget(&self.name)),
            (Input::Key, widget(&self.key)),
            (Input::Pattern, self.pattern.clone()),
        ] {
            let Some(row) = row else { continue };
            let wrong = remarks
                .iter()
                .any(|remark| remark.input == input && remark.blocks);
            // an untouched new form is not accused of being empty in red
            if wrong && self.generation.get() > 1 {
                row.add_css_class("error");
            } else {
                row.remove_css_class("error");
            }
        }
        let mut rows = Vec::new();
        for remark in &remarks {
            rows.push(if remark.blocks {
                message_row("dialog-error-symbolic", &remark.message, Some("error"))
            } else {
                message_row("dialog-information-symbolic", &remark.message, None)
            });
        }
        let complete = !remarks.iter().any(|remark| remark.blocks);
        let mut fine = false;
        match &*self.verdict.borrow() {
            Verdict::Pending if complete => rows.push(message_row(
                "content-loading-symbolic",
                "Checking\u{2026}",
                None,
            )),
            Verdict::Pending => {}
            Verdict::Refused(message) => {
                let row = message_row("dialog-error-symbolic", message, Some("error"));
                // the daemon marks the mistake in a pattern below it, column by column
                row.add_css_class("monospace");
                rows.push(row);
            }
            Verdict::Fine(checked) => {
                fine = true;
                let what = match (checked.created, checked.overrides) {
                    (true, true) => {
                        "Creates your own version; it replaces the declarative profile of the \
                         same name. Delete yours to get the declarative one back."
                    }
                    (true, false) => "Creates a new profile of your own.",
                    (false, true) => {
                        "Changes your version, which replaces the declarative profile of the \
                         same name."
                    }
                    (false, false) => "Changes your profile.",
                };
                rows.push(message_row("emblem-ok-symbolic", what, Some("success")));
                if draft.profile.kind == Kind::Regex {
                    if let Some(place) = checked
                        .regex_order
                        .iter()
                        .position(|name| Some(name) == checked.profile.name.as_ref())
                    {
                        rows.push(message_row(
                            "view-sort-descending-symbolic",
                            &format!(
                                "Is tried as number {} of {}: {}",
                                place + 1,
                                checked.regex_order.len(),
                                checked.regex_order.join(", ")
                            ),
                            None,
                        ));
                    }
                }
                for game in &checked.affected {
                    rows.push(message_row(
                        "applications-games-symbolic",
                        &format!(
                            "{} is running and changes at once: {} \u{2192} {}",
                            game.name, game.before, game.after
                        ),
                        None,
                    ));
                }
            }
        }
        for row in self.outcome_rows.borrow().iter() {
            self.outcome.remove(row);
        }
        for row in &rows {
            self.outcome.add(row);
        }
        *self.outcome_rows.borrow_mut() = rows;
        self.save
            .set_sensitive(complete && fine && !self.saving.get());
    }

    fn save(self: &Rc<Self>) {
        if self.saving.replace(true) {
            return;
        }
        self.save.set_sensitive(false);
        let params = self.draft.borrow().params(true, self.list.power_form());
        let worker = self.shared.worker.clone();
        let answer = worker.call("profiles.set", params);
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = editor)]
            self,
            async move {
                let answer = match answer.recv().await {
                    Ok(answer) => answer,
                    Err(_) => Err(CallError::Broken("no answer".to_string())),
                };
                editor.saving.set(false);
                match answer {
                    Ok(_) => {
                        editor
                            .shared
                            .toasts
                            .add_toast(adw::Toast::new("Profile saved"));
                        editor.dialog.close();
                    }
                    Err(error) => {
                        if error.name() == "conflict" {
                            // save again means: on top of what is there now
                            if let Ok(Ok(hello)) = worker.call("hello", Value::Null).recv().await {
                                if let Ok(hello) = parse::<Hello>(hello) {
                                    editor.draft.borrow_mut().revision = hello.revision;
                                }
                            }
                        }
                        *editor.verdict.borrow_mut() = Verdict::Refused(error.text());
                        editor.render();
                        // a conflict is no flaw of the draft: it can be sent again
                        editor.save.set_sensitive(error.name() == "conflict");
                    }
                }
            }
        ));
    }
}

/// Read a result of the daemon into its type.
pub fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CallError> {
    serde_json::from_value(value)
        .map_err(|error| CallError::Broken(format!("unexpected answer: {error}")))
}

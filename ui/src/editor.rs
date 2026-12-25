//! The page that creates or changes one profile: a sidebar of sections ("Own settings", the
//! profile itself, the groups of settings) and the rows of the chosen one beside it.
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
    cores_choices, cpu_list_problem, io_choices, mode_choices, mode_note, nice_choices,
    power_choices, scheduler_choices, scx_lock, scx_locks_text, weight_choices, Draft, Input,
    Intent, IDLE_CHOICES, SPLIT_LOCK_CHOICES, X3D_CHOICES,
};
use gamecore_ui::model::Origin;
use gamecore_ui::model::State;
use gamecore_ui::protocol::{
    CallError, Checked, Hello, Kind, PowerForm, ProcessList, ProfileList, RegexTest,
};
use gamecore_ui::view::ANANICY_OFF_COMMAND;
use gamecore_ui::view::{
    inherited_text, named_in_general_profile, set_here, tidy, Field, Group, Machine, ANANICY_OFF,
    ANANICY_REMEDY, FIELDS, FREE_DOCS, UNITS_DOCS,
};
use gtk::glib;
use serde_json::{json, Value};

/// What the dialogs need from the window.
pub struct Shared {
    pub worker: Rc<Worker>,
    pub toasts: adw::ToastOverlay,
    /// The window's pages: the profile editor is pushed onto it, over the main view.
    pub nav: adw::NavigationView,
    /// The section the next editor opens at, by a word of its title ("priorities"); for
    /// scripts and the pictures of the window. None: as fits the profile.
    pub start_section: RefCell<Option<String>>,
    /// The step forward of the editor's assistant, while one is open: for scripts and the
    /// pictures of the window, as its Next button.
    pub next_step: RefCell<Option<Rc<dyn Fn()>>>,
    /// Leaving the editor open as a page, as its back button does: for scripts and tests.
    pub leave: RefCell<Option<Rc<dyn Fn()>>>,
    /// A choice of the open editor made as a click makes it, "scheduler=scx_lavd": for scripts,
    /// tests and the pictures of the window.
    pub choose: RefCell<Option<ChooseFn>>,
    /// The editor beside the table of profiles, the last one opened there.
    pub beside: RefCell<Option<Beside>>,
    /// The question whether to discard changes, while it is asked: for tests, which answer it.
    pub question: glib::WeakRef<adw::AlertDialog>,
}

/// The editor beside the table of profiles, as the window sees it.
#[derive(Clone)]
pub struct Beside(std::rc::Weak<Editor>);

impl Beside {
    /// The profile it edits, when something in it is not saved.
    pub fn unsaved(&self) -> Option<Origin> {
        let editor = self.0.upgrade()?;
        editor
            .is_changed()
            .then(|| editor.initial.borrow().reference())
    }

    /// The page wanted to open this profile anew and left it, since it has changes. Are they
    /// being saved right now, `open` is called once they are.
    pub fn open_when_saved(&self, open: impl FnOnce() + 'static) {
        if let Some(editor) = self.0.upgrade().filter(|editor| editor.saving.get()) {
            *editor.when_saved.borrow_mut() = Some(Box::new(open));
        }
    }

    /// Ask whether its changes go; `answer` gets true when they do.
    pub fn ask_to_discard(&self, answer: impl FnOnce(bool) + 'static) {
        if let Some(editor) = self.0.upgrade() {
            editor.ask_to_discard(answer);
        }
    }

    /// Save, as its button does.
    pub fn save(&self) {
        if let Some(editor) = self.0.upgrade() {
            if editor.save.is_sensitive() {
                editor.save();
            }
        }
    }
}

/// What `Shared::choose` holds.
pub type ChooseFn = Rc<dyn Fn(&str, &str)>;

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
    /// "Own settings": what the profile sets itself, rebuilt with every change.
    set_here: adw::PreferencesGroup,
    set_here_rows: RefCell<Vec<gtk::Widget>>,
    /// The sections in the sidebar, with the label that counts what is set in each.
    sections: RefCell<Vec<(Section, gtk::ListBoxRow, Option<gtk::Label>)>>,
    sidebar: gtk::ListBox,
    /// Shown beside the table of profiles rather than as a page of its own: saving keeps it.
    beside: bool,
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
    outcome: adw::PreferencesGroup,
    outcome_rows: RefCell<Vec<adw::ActionRow>>,
    matches: adw::PreferencesGroup,
    match_rows: RefCell<Vec<adw::ActionRow>>,
    verdict: RefCell<Verdict>,
    /// Counts the changes of the form; an answer to an older state is dropped.
    generation: Cell<u64>,
    saving: Cell<bool>,
    /// Beside the form, wide: the game the key names and what the profile sets so far.
    aside: gtk::Box,
    seen: Vec<gamecore_ui::protocol::SeenGame>,
    /// The marks of the steps done, while the assistant leads through a new profile.
    done: RefCell<Vec<(Section, gtk::Image)>>,
    /// The section shown is the own settings.
    on_summary: Cell<bool>,
    /// The profile as the editor opened with it: leaving asks only when it was changed.
    initial: RefCell<gamecore_ui::protocol::Profile>,
    /// What to do once the changes being saved are saved.
    when_saved: RefCell<Option<Box<dyn FnOnce()>>>,
    /// A line under the name, the key or the pattern saying what is wrong with it.
    hints: RefCell<Vec<(Input, gtk::Label)>>,
}

/// How the editor is opened: what the profile lies over, as far as it is known, and where it
/// is shown - beside the table of profiles, or as a page of its own (None).
pub struct Opening {
    pub below: Option<Vec<(Origin, Layer)>>,
    pub beside: Option<adw::Bin>,
    /// The games GameCore recognised once, offered for a game profile's key.
    pub seen: Vec<gamecore_ui::protocol::SeenGame>,
}

/// One entry of the editor's sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    /// Only what this profile sets itself.
    SetHere,
    /// Name, key or pattern, and whether its programs are games.
    Profile,
    Group(Group),
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::SetHere => "Own settings",
            Section::Profile => "Profile",
            Section::Group(group) => group.title(),
        }
    }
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
/// A row whose setting ananicy-cpp sets for this game: greyed, with why and what to do. One
/// that has a value of its own stays usable, so that the value can be taken out.
fn ananicy_greys(row: &adw::ComboRow, field: Field, key: Option<&str>, support: &Machine) {
    let Some(reason) = key.and_then(|key| support.ananicy_has(key, field)) else {
        return;
    };
    if row.selected() != 0 {
        // a value of the profile's own: in sight, not applied
        row.set_subtitle(&format!("Set in this profile, not applied: {reason}"));
        row.set_sensitive(true);
    } else {
        row.set_subtitle(&format!("{reason}: GameCore leaves it alone"));
        row.set_sensitive(false);
    }
    row.set_tooltip_text(Some(ANANICY_REMEDY));
}

/// The scheduler a profile ends up with, by the choice of its scheduler row.
type EndsWith = Rc<dyn Fn(&adw::ComboRow) -> String>;

/// A row whose setting the sched_ext scheduler the profile ends up with (`scheduler`) decides
/// itself: greyed, with why. A value of the profile's own stays usable, so that it can be taken
/// out - the daemon refuses a profile with both. Once no scheduler locks it, the row is as it
/// was (its own notes again, those of ananicy-cpp too).
fn scx_greys(
    row: &adw::ComboRow,
    field: Field,
    scheduler: &str,
    inherit: &str,
    key: Option<&str>,
    support: &Machine,
) {
    const LOCKED: &str = "scx-locked";
    match scx_lock(scheduler, field, support.scx_running.as_deref()) {
        Some(reason) => {
            row.add_css_class(LOCKED);
            if row.selected() != 0 && scheduler == SCX_KEEP {
                // a scheduler that runs without GameCore: the value may stay, it waits
                row.set_subtitle(&format!(
                    "Set in this profile, not applied: {reason}. It applies once no scheduler runs"
                ));
                row.set_sensitive(true);
            } else if row.selected() != 0 {
                row.set_subtitle(&format!(
                    "Set in this profile, not applied: {reason}. Choose {inherit}: a profile \
                     with a scheduler cannot set it as well"
                ));
                row.set_sensitive(true);
            } else {
                row.set_subtitle(&format!("{reason}."));
                row.set_sensitive(false);
            }
            row.set_tooltip_text(Some(
                "A sched_ext scheduler places the threads and shares the CPU out itself, from \
                 what this setting changes (docs/sched-ext.md).",
            ));
        }
        None if row.has_css_class(LOCKED) => {
            row.remove_css_class(LOCKED);
            row.set_sensitive(true);
            row.set_tooltip_text(None);
            // the row's own notes come back with its choice
            row.notify("selected");
            ananicy_greys(row, field, key, support);
        }
        None => {}
    }
}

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
    how: Opening,
) {
    let Opening {
        below,
        beside,
        seen,
    } = how;
    let kind = draft.profile.kind;
    let draft_is_new = draft.intent == Intent::New;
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
    // leaving the page is cancelling: its back button, Escape, or the back gesture
    // its back button only where the sections fold into a list; wide, the sidebar has the one
    // that leaves the editor
    let content_header = adw::HeaderBar::builder().show_back_button(false).build();
    content_header.pack_end(&save);
    let editor_page = adw::NavigationPage::builder().title(draft.title()).build();
    let identity = adw::PreferencesGroup::new();
    if kind == Kind::Regex {
        identity.set_description(Some(
            "Every program the pattern matches is a game with this profile. Case is ignored, \
             and the pattern may match anywhere unless it says ^ and $.",
        ));
    }
    let settings = adw::PreferencesGroup::builder()
        .description(match kind {
            Kind::General => {
                "What a recognised game gets when no other profile says otherwise. Here are only \
                 the values this profile sets; the sections on the left hold every setting."
            }
            Kind::Regex => {
                "Only the values this profile sets. What is left on \u{201c}Inherit\u{201d} \
                 comes from the general profile."
            }
            Kind::Game => {
                "Only the values this profile sets. What is left on \u{201c}Inherit\u{201d} \
                 comes from the regex profile that matches the game, then from the general \
                 profile."
            }
        })
        .build();
    let groups: BTreeMap<Group, adw::PreferencesGroup> = Group::ALL
        .into_iter()
        // no heading: the header above the rows names the section already
        .map(|group| (group, adw::PreferencesGroup::new()))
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
    crate::window::look::section(&matches);
    // what saving does, said only where it is not plain from the button
    let outcome = adw::PreferencesGroup::new();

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

    let initial = draft.profile.clone();
    let editor = Rc::new(Editor {
        set_here: settings.clone(),
        set_here_rows: RefCell::default(),
        sections: RefCell::default(),
        sidebar: gtk::ListBox::new(),
        beside: beside.is_some(),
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
        outcome: outcome.clone(),
        outcome_rows: RefCell::default(),
        matches: matches.clone(),
        match_rows: RefCell::default(),
        verdict: RefCell::new(Verdict::Pending),
        generation: Cell::new(0),
        saving: Cell::new(false),
        aside: gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .width_request(380)
            .hexpand(false)
            .margin_top(18)
            .margin_end(12)
            .build(),
        seen,
        done: RefCell::default(),
        on_summary: Cell::new(false),
        initial: RefCell::new(initial),
        when_saved: RefCell::default(),
        hints: RefCell::default(),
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
                for input in [Input::Name, Input::Pattern] {
                    identity.add(&editor.hint(input));
                }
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
                identity.add(&editor.hint(Input::Key));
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

    // the rows a sched_ext scheduler decides itself, and the scheduler row with what the
    // profile ends up with: locked while that is a scheduler
    let scx_rows: Rc<RefCell<Vec<(Field, adw::ComboRow)>>> = Rc::default();
    let mut scx_source: Option<(adw::ComboRow, EndsWith)> = None;
    let x3d_inherit = inherit.to_string();
    let x3d = choice_row(
        Field::X3dMode,
        &[[x3d_inherit.as_str()].as_slice(), X3D_CHOICES.as_slice()].concat(),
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
        &[
            [split_inherit.as_str()].as_slice(),
            SPLIT_LOCK_CHOICES.as_slice(),
        ]
        .concat(),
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
            &[[idle_inherit.as_str()].as_slice(), IDLE_CHOICES.as_slice()].concat(),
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
        scx_source = Some((scheduler.clone(), Rc::new(ends_with.clone())));
        // a scheduler ananicy-cpp would get in the way of cannot be chosen: the choice before
        // stays, and a dialog says why and what to do
        {
            let choices = schedulers.clone();
            let shared = editor.shared.clone();
            let before = Rc::new(Cell::new(scheduler.selected()));
            scheduler.connect_selected_notify(move |row| {
                let chosen = row.selected();
                let refused = choices
                    .get(chosen as usize)
                    .filter(|_| chosen != before.get())
                    .and_then(|choice| Some((choice.value.clone()?, choice.blocked.clone()?)));
                let Some((name, why)) = refused else {
                    before.set(chosen);
                    return;
                };
                row.set_selected(before.get());
                let dialog = adw::AlertDialog::new(
                    Some(&format!("{name} cannot be chosen while ananicy-cpp runs")),
                    Some(&format!("{why}.\n\n{ANANICY_OFF}")),
                );
                // the command copied, as the window copies commands elsewhere
                dialog.add_response("copy", "Copy command");
                dialog.add_response("ok", "OK");
                dialog.set_default_response(Some("ok"));
                dialog.set_close_response("ok");
                let shared = shared.clone();
                dialog.connect_response(Some("copy"), move |dialog, _| {
                    dialog.clipboard().set_text(ANANICY_OFF_COMMAND);
                    shared.toasts.add_toast(adw::Toast::new("Copied"));
                });
                dialog.present(Some(row));
            });
            // the same choice as a click makes it, for scripts and pictures
            let (row, schedulers) = (scheduler.clone(), schedulers.clone());
            *editor.shared.choose.borrow_mut() = Some(Rc::new(move |field, value| {
                let index = schedulers
                    .iter()
                    .position(|choice| choice.value.as_deref() == Some(value));
                if let (true, Some(index)) = (field == "scheduler", index) {
                    row.set_selected(index as u32);
                }
            }));
        }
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
                    // a scheduler ananicy-cpp would get in the way of, and what one locks
                    // short below the row, the whole reason in its tooltip
                    let why = chosen.and_then(|choice| choice.blocked.clone());
                    scheduler.set_tooltip_text(
                        why.as_ref()
                            .map(|why| format!("{why}.\n{ANANICY_OFF}"))
                            .as_deref(),
                    );
                    let blocked = why.map(|_| {
                        "Not started while ananicy-cpp runs: turn ananicy-cpp off".to_string()
                    });
                    let locks = scx_locks_text(&ends_with(scheduler));
                    scheduler.set_subtitle(&with_notes(
                        Field::ScxScheduler,
                        &[
                            Some(if chosen.is_some_and(|choice| choice.missing) {
                                "scx_loader does not offer the chosen scheduler here"
                            } else {
                                ""
                            }),
                            blocked.as_deref(),
                            scheduler_line
                                .as_deref()
                                .filter(|_| scheduler.selected() == 0),
                            locks.as_deref(),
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
        ananicy_greys(&nice, Field::Nice, profile.key.as_deref(), support);
        scx_rows.borrow_mut().push((Field::Nice, nice.clone()));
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
            ananicy_greys(&weight, Field::CpuWeight, profile.key.as_deref(), support);
            scx_rows
                .borrow_mut()
                .push((Field::CpuWeight, weight.clone()));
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
        ananicy_greys(&io, Field::IoPriority, profile.key.as_deref(), support);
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
                // the title stands in the empty field as its placeholder
                .title("CPU numbers, such as 0-7,16-23")
                .input_purpose(gtk::InputPurpose::FreeForm)
                .css_classes(["monospace"])
                .text(
                    choices
                        .iter()
                        .find(|choice| choice.list)
                        .and_then(|choice| choice.value.clone())
                        .unwrap_or_default(),
                )
                .visible(choices.get(chosen).is_some_and(|choice| choice.list))
                .build();
            // what the choice means, with the CPUs of this machine where they are known; for an
            // own list, how to write it and whether what is typed is one
            let note = {
                let choices = choices.clone();
                let line = inherited_line(Field::PinCores);
                let cores_here = support.cores.clone().unwrap_or_default();
                let entry = list.clone();
                Rc::new(move |row: &adw::ComboRow| {
                    let choice = choices.get(row.selected() as usize);
                    let inherits = line.as_deref().filter(|_| row.selected() == 0);
                    // short lines: a long one squeezes the choice beside it
                    let here = |name: &str| {
                        cores_here
                            .get(name)
                            .map(|cpus| format!("\nHere: CPUs {cpus}"))
                            .unwrap_or_default()
                    };
                    let mut problem = None;
                    let text = match choice {
                        Some(choice) if choice.missing => {
                            "This machine does not have them\nThe game is not pinned here"
                                .to_string()
                        }
                        Some(choice) if choice.list => {
                            problem = cpu_list_problem(&entry.text());
                            match cores_here.get("cache") {
                                Some(cpus) => format!(
                                    "CPU numbers as lscpu shows them\nCache cores here: {cpus}"
                                ),
                                None => {
                                    "CPU numbers as lscpu shows them, such as 0-7,16-23".to_string()
                                }
                            }
                        }
                        Some(choice) if choice.value.as_deref() == Some("cache") => {
                            format!("The cores with the larger L3 cache{}", here("cache"))
                        }
                        Some(choice) if choice.value.as_deref() == Some("p-cores") => {
                            format!("The performance cores{}", here("p-cores"))
                        }
                        _ => "Off unless a measurement showed a gain".to_string(),
                    };
                    if problem.is_some() {
                        entry.add_css_class("error");
                    } else {
                        entry.remove_css_class("error");
                    }
                    row.set_subtitle(&with_notes(
                        Field::PinCores,
                        &[Some(&text), problem, inherits],
                    ));
                })
            };
            if support_note(Field::PinCores, support).is_none() {
                note(&cores);
                let on_choice = note.clone();
                cores.connect_selected_notify(move |row| on_choice(row));
                let (on_text, row) = (note.clone(), cores.clone());
                list.connect_changed(move |_| on_text(&row));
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
            ananicy_greys(&cores, Field::PinCores, profile.key.as_deref(), support);
            scx_rows.borrow_mut().push((Field::PinCores, cores.clone()));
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

    // a sched_ext scheduler locks what it decides itself, at once when it is chosen; a row's
    // own choice changes what its note says
    if let Some((scheduler, ends_with)) = scx_source {
        let lock = {
            let (rows, inherit, key, support) = (
                scx_rows.clone(),
                inherit.to_string(),
                profile.key.clone(),
                support.clone(),
            );
            let ends_with = ends_with.clone();
            Rc::new(move |scheduler: &adw::ComboRow| {
                let name = ends_with(scheduler);
                for (field, row) in rows.borrow().iter() {
                    scx_greys(row, *field, &name, &inherit, key.as_deref(), &support);
                }
            })
        };
        lock(&scheduler);
        let on_scheduler = lock.clone();
        scheduler.connect_selected_notify(move |row| on_scheduler(row));
        for (field, row) in scx_rows.borrow().iter() {
            let (field, scheduler, ends_with) = (*field, scheduler.clone(), ends_with.clone());
            let (inherit, key, support) =
                (inherit.to_string(), profile.key.clone(), support.clone());
            row.connect_selected_notify(move |row| {
                scx_greys(
                    row,
                    field,
                    &ends_with(&scheduler),
                    &inherit,
                    key.as_deref(),
                    &support,
                )
            });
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
    // where they would be named, in the window's words, with the file and NixOS in the tooltip
    let config_path = if editor.list.sources.config.path.is_empty() {
        gamecore_ui::backend::DEFAULT_CONFIG.to_string()
    } else {
        editor.list.sources.config.path.clone()
    };
    let none_named = |title: &str, what: &str, tables: &[&str], (page, section): (&str, &str)| {
        let (line, details) = named_in_general_profile(what, tables, &config_path);
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(tidy(&line))
            .tooltip_text(tidy(&details))
            .build();
        // the text is dimmed, the link to the documentation stays usable
        row.add_css_class("dim-label");
        row.add_suffix(&crate::window::link_icon(&gamecore_ui::view::docs(
            page, section,
        )));
        row
    };
    if !named(true) {
        let row = none_named("No units to pause", "Units", &["units"], UNITS_DOCS);
        placed.push((usize::MAX - 1, Group::Quiet, row.upcast()));
    }
    if !named(false) {
        let row = none_named(
            "No free settings",
            "Free settings",
            &["sysfs", "sysctl"],
            FREE_DOCS,
        );
        placed.push((usize::MAX, Group::Free, row.upcast()));
    }
    placed.sort_by_key(|(order, _, _)| *order);
    for (_, group, widget) in &placed {
        groups[group].add(widget);
    }
    // --- the page: the sections in a sidebar, the rows of the chosen one beside them ---------
    let filled: BTreeSet<Group> = placed.iter().map(|(_, group, _)| *group).collect();
    let profile_box = gtk::Box::new(gtk::Orientation::Vertical, 24);
    profile_box.append(&identity);
    if let (Kind::Game, Some(key_row)) = (kind, &key) {
        if key_row.text().is_empty() {
            profile_box.append(&running_games(&editor, key_row));
        }
    }
    profile_box.append(&matches);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&settings);
    content.append(&profile_box);
    for group in groups.values() {
        content.append(group);
    }
    // what saving does follows the rows of the section shown, not the bottom of the window:
    // a short section left a wide gap above it
    content.append(&outcome);
    // wide: the form, and beside it the game the key names and what is set so far
    let form_and_aside = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    let form = adw::Clamp::builder()
        .maximum_size(860)
        .child(&content)
        .hexpand(true)
        .build();
    form_and_aside.append(&form);
    form_and_aside.append(&editor.aside);
    editor.aside.set_visible(beside.is_none());
    let scroll = gtk::ScrolledWindow::builder()
        .child(
            &adw::Clamp::builder()
                .maximum_size(1400)
                .child(&form_and_aside)
                .build(),
        )
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let content_view = adw::ToolbarView::new();
    content_view.add_top_bar(&content_header);
    content_view.set_content(Some(&scroll));
    // a new profile: Back and Next lead through the sections, the last one creates it; the
    // button in the header creates it at any step, as Ctrl+S does
    if draft_is_new {
        // Next is what to do; Back and creating at once are there, but quieter
        let back = gtk::Button::builder()
            .label("Back")
            .css_classes(["flat"])
            .build();
        let next = gtk::Button::builder()
            .label("Next")
            .css_classes(["suggested-action", "pill"])
            .build();
        let create = gtk::Button::builder()
            .label("Create profile")
            .css_classes(["suggested-action", "pill"])
            .visible(false)
            .build();
        save.bind_property("sensitive", &create, "sensitive")
            .sync_create()
            .build();
        // creating at once leaves the header for the line of the steps, as a quiet button
        content_header.remove(&save);
        save.set_label("Skip the rest and create");
        save.remove_css_class("suggested-action");
        save.add_css_class("flat");
        // right under what the step shows, not at the bottom of the window
        let buttons = gtk::Box::builder().spacing(12).margin_top(6).build();
        back.set_hexpand(true);
        back.set_halign(gtk::Align::Start);
        buttons.append(&back);
        buttons.append(&save);
        buttons.append(&next);
        buttons.append(&create);
        content.append(&buttons);
        let step = {
            // weak: the window keeps the step, and the editor must be able to go
            let (editor, sidebar) = (Rc::downgrade(&editor), editor.sidebar.clone());
            move |by: i32| {
                let Some(editor) = editor.upgrade() else {
                    return;
                };
                let rows = editor.sections.borrow().clone();
                let now = sidebar
                    .selected_row()
                    .and_then(|row| rows.iter().position(|(_, shown, _)| *shown == row))
                    .unwrap_or(0);
                // the steps that can be taken: a section that offers nothing is passed over
                let mut at = now as i32;
                loop {
                    at += by;
                    let Some((section, row, _)) =
                        usize::try_from(at).ok().and_then(|at| rows.get(at))
                    else {
                        return;
                    };
                    if row.is_sensitive() && row.is_selectable() {
                        if by > 0 {
                            if let Some((_, mark)) = editor
                                .done
                                .borrow()
                                .iter()
                                .find(|(done, _)| *done == rows[now].0)
                            {
                                mark.set_visible(true);
                            }
                        }
                        let _ = section;
                        sidebar.select_row(Some(row));
                        return;
                    }
                }
            }
        };
        let step = Rc::new(step);
        let forward = step.clone();
        next.connect_clicked(move |_| forward(1));
        let backward = step.clone();
        back.connect_clicked(move |_| backward(-1));
        let forward = step.clone();
        *editor.shared.next_step.borrow_mut() = Some(Rc::new(move || forward(1)));
        // the buttons fit the step: no Back on the first, Create on the last
        editor.sidebar.connect_row_selected(glib::clone!(
            #[weak]
            editor,
            #[weak]
            back,
            #[weak]
            next,
            #[weak]
            create,
            move |_, row| {
                let rows = editor.sections.borrow();
                let at = row.and_then(|row| rows.iter().position(|(_, shown, _)| shown == row));
                let last = at == Some(rows.len().saturating_sub(1));
                back.set_sensitive(at.is_some_and(|at| at > 0));
                next.set_visible(!last);
                create.set_visible(last);
                editor.save.set_visible(!last);
            }
        ));
        create.connect_clicked(glib::clone!(
            #[strong]
            editor,
            move |_| editor.save()
        ));
    }
    let content_page = adw::NavigationPage::new(&content_view, Section::SetHere.title());

    // a new profile is walked through from what names it to what it sets in the end; one
    // that exists opens at what it sets
    let mut sections = if draft_is_new {
        vec![]
    } else {
        vec![Section::SetHere]
    };
    if kind != Kind::General {
        sections.push(Section::Profile);
    }
    sections.extend(
        Group::ALL
            .into_iter()
            .filter(|group| filled.contains(group))
            .map(Section::Group),
    );
    if draft_is_new {
        sections.push(Section::SetHere);
    }
    let sidebar = editor.sidebar.clone();
    sidebar.add_css_class("navigation-sidebar");
    for section in &sections {
        let line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        line.append(
            &gtk::Label::builder()
                .label(section.title())
                .xalign(0.0)
                .hexpand(true)
                .build(),
        );
        // how many values the profile sets in the group, as a file manager counts items
        let count = matches!(section, Section::Group(_) | Section::SetHere).then(|| {
            gtk::Label::builder()
                .css_classes(["dim-label", "numeric"])
                .tooltip_text("Values set in this profile")
                .build()
        });
        if let Some(count) = &count {
            line.append(count);
        }
        // the assistant marks the steps done
        if draft_is_new {
            let mark = gtk::Image::builder()
                .icon_name("object-select-symbolic")
                .css_classes(["success"])
                .visible(false)
                .tooltip_text("Done")
                .build();
            line.append(&mark);
            editor.done.borrow_mut().push((*section, mark));
        }
        let row = gtk::ListBoxRow::builder().child(&line).build();
        sidebar.append(&row);
        editor.sections.borrow_mut().push((*section, row, count));
    }
    let show = {
        let (settings, profile_box, groups, content_page, scroll) = (
            settings.clone(),
            profile_box.clone(),
            groups.clone(),
            content_page.clone(),
            scroll.clone(),
        );
        move |section: Section| {
            settings.set_visible(section == Section::SetHere);
            profile_box.set_visible(section == Section::Profile);
            for (group, widget) in &groups {
                widget.set_visible(section == Section::Group(*group));
            }
            content_page.set_title(section.title());
            scroll.vadjustment().set_value(0.0);
        }
    };
    let split = adw::NavigationSplitView::builder()
        .min_sidebar_width(180.0)
        .max_sidebar_width(240.0)
        .build();
    sidebar.connect_row_selected(glib::clone!(
        #[weak]
        editor,
        #[weak]
        split,
        move |_, row| {
            let Some(row) = row else { return };
            let section = editor
                .sections
                .borrow()
                .iter()
                .find(|(_, shown, _)| shown == row)
                .map(|(section, _, _)| *section);
            if let Some(section) = section {
                show(section);
                // folded, the section opens over the list of them; side by side there is
                // nothing to open, and a content shown would take the first "back" for itself
                split.set_show_content(split.is_collapsed());
                editor.on_summary.set(section == Section::SetHere);
                editor.refresh_aside();
            }
        }
    ));
    let sidebar_view = adw::ToolbarView::new();
    // the way out: our own button, so that a changed profile is not lost without asking
    let sidebar_header = adw::HeaderBar::builder().show_back_button(false).build();
    if beside.is_none() {
        let back = gtk::Button::builder()
            .icon_name("go-previous-symbolic")
            .tooltip_text("Back")
            .build();
        crate::window::name_icon_button(&back, "Back");
        back.connect_clicked(glib::clone!(
            #[weak]
            editor,
            move |_| editor.leave()
        ));
        sidebar_header.pack_start(&back);
    }
    sidebar_view.add_top_bar(&sidebar_header);
    sidebar_view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .child(&sidebar)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build(),
    ));
    // the kind of profile is enough above the sections; the button says what saving does
    let short = match kind {
        Kind::General => "General profile",
        Kind::Regex => "Regex profile",
        Kind::Game => "Game profile",
    };
    split.set_sidebar(Some(&adw::NavigationPage::new(&sidebar_view, short)));
    split.set_content(Some(&content_page));
    // narrow: the sections are a list, and one opens over it
    let bin = adw::BreakpointBin::builder()
        .width_request(360)
        .height_request(300)
        .child(&split)
        .build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        620.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
    narrow.add_setter(&content_header, "show-back-button", Some(&true.to_value()));
    narrow.add_setter(&editor.aside, "visible", Some(&false.to_value()));
    bin.add_breakpoint(narrow);
    editor_page.set_child(Some(&bin));
    // Ctrl+S saves at any step, as the button in the header does
    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Managed);
    keys.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>s"),
        Some(gtk::CallbackAction::new(glib::clone!(
            #[weak]
            editor,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                if editor.save.is_sensitive() {
                    editor.save();
                }
                glib::Propagation::Stop
            }
        ))),
    ));
    bin.add_controller(keys);
    // narrow: the form alone
    let without_aside = adw::Breakpoint::new(adw::BreakpointCondition::new_and(
        adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MinWidth,
            621.0,
            adw::LengthUnit::Sp,
        ),
        adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            1100.0,
            adw::LengthUnit::Sp,
        ),
    ));
    without_aside.add_setter(&editor.aside, "visible", Some(&false.to_value()));
    bin.add_breakpoint(without_aside);

    save.connect_clicked(glib::clone!(
        #[strong]
        editor,
        move |_| editor.save()
    ));
    if let Some(holder) = &beside {
        // beside the table: the sections and rows take the place of what was there
        editor_page.set_child(None::<&gtk::Widget>);
        holder.set_child(Some(&bin));
        *editor.shared.beside.borrow_mut() = Some(Beside(Rc::downgrade(&editor)));
        editor.changed();
        select_start(&editor, &sections, draft_is_new, kind, &sidebar);
        return;
    }
    // Enter in a line of the form saves, as the highlighted button does
    let window = parent.root().and_downcast::<gtk::Window>();
    if let Some(window) = &window {
        window.set_default_widget(Some(&save));
    }
    editor_page.connect_hidden(move |_| {
        if let Some(window) = &window {
            window.set_default_widget(None::<&gtk::Widget>);
        }
    });
    editor.changed();
    // one editor at a time: another one opened replaces it
    editor.shared.nav.pop_to_tag("main");
    editor.shared.nav.push(&editor_page);
    select_start(&editor, &sections, draft_is_new, kind, &sidebar);
    split.set_show_content(split.is_collapsed());
    split.connect_collapsed_notify(|split| split.set_show_content(split.is_collapsed()));
    // the page leaves only through the editor's own way out, which asks when there are
    // changes: the back button, Escape, Alt+Left
    editor_page.set_can_pop(false);
    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Managed);
    for trigger in ["Escape", "<Alt>Left"] {
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(gtk::CallbackAction::new(glib::clone!(
                #[weak]
                editor,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    editor.leave();
                    glib::Propagation::Stop
                }
            ))),
        ));
    }
    editor_page.add_controller(keys);
    let leaving = Rc::downgrade(&editor);
    *editor.shared.leave.borrow_mut() = Some(Rc::new(move || {
        if let Some(editor) = leaving.upgrade() {
            editor.leave();
        }
    }));
    match (&name, &key) {
        (Some(row), _) | (_, Some(row)) => {
            row.grab_focus();
        }
        _ => {}
    }
}

/// Choose the section the editor opens at: the one a script asked for, else for a new profile
/// what names it, for one that exists what it sets.
fn select_start(
    editor: &Rc<Editor>,
    sections: &[Section],
    draft_is_new: bool,
    kind: Kind,
    sidebar: &gtk::ListBox,
) {
    let asked = editor
        .shared
        .start_section
        .borrow_mut()
        .take()
        .and_then(|word| {
            sections.iter().copied().find(|section| {
                section
                    .title()
                    .to_lowercase()
                    .replace(' ', "-")
                    .starts_with(&word.to_lowercase())
            })
        });
    let start = asked.unwrap_or(if draft_is_new && kind != Kind::General {
        Section::Profile
    } else {
        Section::SetHere
    });
    if let Some((_, row, _)) = editor
        .sections
        .borrow()
        .iter()
        .find(|(section, _, _)| *section == start)
    {
        sidebar.select_row(Some(row));
    }
}

/// The games without a profile of their own that the key could be: those running now, then
/// those GameCore recognised once. A click fills in the key and the name; the key can still be
/// typed. Hidden while there is none.
fn running_games(editor: &Rc<Editor>, key_row: &adw::EntryRow) -> gtk::Box {
    let both = gtk::Box::new(gtk::Orientation::Vertical, 24);
    let detected = adw::PreferencesGroup::builder()
        .title("Detected games")
        .description("Games GameCore recognised when they started. Choose one to fill it in.")
        .visible(false)
        .build();
    crate::window::look::section(&detected);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    for game in editor.seen.iter().filter(|game| !game.has_profile).take(12) {
        let row = adw::ActionRow::builder()
            .title(&game.name)
            .subtitle(format!(
                "{} \u{00b7} {} \u{00b7} last {}",
                game.key,
                match game.by.as_str() {
                    "steam" => "by Steam",
                    "regex" => "by a regex profile",
                    _ => "by a game profile",
                },
                gamecore_ui::view::ago_text(now.saturating_sub(game.last_seen))
            ))
            .use_markup(false)
            .activatable(true)
            .build();
        row.add_suffix(&gtk::Image::from_icon_name("list-add-symbolic"));
        let (key, name) = (game.key.clone(), game.name.clone());
        row.connect_activated(glib::clone!(
            #[weak]
            key_row,
            #[weak]
            editor,
            move |_| {
                editor.draft.borrow_mut().profile.name = Some(name.clone());
                key_row.set_text(&key);
            }
        ));
        detected.add(&row);
        detected.set_visible(true);
    }
    let group = adw::PreferencesGroup::builder()
        .title("Running now")
        .description("Choose one to fill in its key.")
        .visible(false)
        .build();
    crate::window::look::section(&group);
    both.append(&group);
    both.append(&detected);
    let answer = editor
        .shared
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
    both
}

impl Editor {
    /// The line under a field that says what is wrong with it, hidden while nothing is.
    fn hint(&self, input: Input) -> gtk::Label {
        let hint = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .margin_top(6)
            .margin_start(12)
            .css_classes(["error", "caption"])
            .build();
        self.hints.borrow_mut().push((input, hint.clone()));
        hint
    }

    /// Leave the editor: at once when nothing was changed, else after asking.
    fn leave(self: &Rc<Self>) {
        if !self.is_changed() {
            self.shared.nav.pop();
            return;
        }
        self.ask_to_discard(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |discard| {
                if discard {
                    editor.shared.nav.pop();
                }
            }
        ));
    }

    fn is_changed(&self) -> bool {
        self.draft.borrow().profile != *self.initial.borrow()
    }

    /// Ask whether the changes go; `answer` gets true when they do.
    fn ask_to_discard(&self, answer: impl FnOnce(bool) + 'static) {
        let new = self.draft.borrow().intent == Intent::New;
        let dialog = adw::AlertDialog::new(
            Some(if new {
                "Discard the new profile?"
            } else {
                "Discard your changes?"
            }),
            Some(if new {
                "What you entered is not kept."
            } else {
                "The profile stays as it was saved."
            }),
        );
        dialog.add_response("keep", "Keep editing");
        dialog.add_response("discard", "Discard");
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("keep");
        let answer = Cell::new(Some(answer));
        dialog.connect_response(None, move |_, response| {
            if let Some(answer) = answer.take() {
                answer(response == "discard");
            }
        });
        self.shared.question.set(Some(&dialog));
        dialog.present(Some(&self.shared.nav));
    }

    /// Beside the form: for a game profile the game its key names - its picture, what the key
    /// is, whether GameCore has seen it start -, and for every profile what it sets so far.
    fn refresh_aside(&self) {
        while let Some(child) = self.aside.first_child() {
            self.aside.remove(&child);
        }
        let draft = self.draft.borrow();
        let profile = &draft.profile;
        if profile.kind == Kind::Game {
            let key = profile.key.clone().unwrap_or_default();
            let seen = self.seen.iter().find(|game| game.key == key);
            let name = profile
                .name
                .clone()
                .filter(|name| !name.is_empty())
                .or_else(|| seen.map(|game| game.name.clone()))
                .unwrap_or_else(|| key.clone());
            let card = gtk::Box::new(gtk::Orientation::Horizontal, 16);
            let picture: gtk::Widget =
                crate::window::game_picture(&key, &name, gamecore_ui::art::Art::Poster, 120, 180)
                    .map(|picture| picture.upcast())
                    .unwrap_or_else(|| {
                        crate::window::initials_picture(
                            if name.is_empty() { "?" } else { &name },
                            120,
                            180,
                        )
                    });
            // a poster's size, however large the picture is
            card.append(
                &adw::Clamp::builder()
                    .maximum_size(120)
                    .tightening_threshold(120)
                    // at the left edge of the column, as the heading above and the list below
                    .halign(gtk::Align::Start)
                    .valign(gtk::Align::Start)
                    .child(&picture)
                    .build(),
            );
            let words = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .valign(gtk::Align::Start)
                .build();
            let title = if key.is_empty() {
                "No game yet".to_string()
            } else {
                name.clone()
            };
            words.append(
                &gtk::Label::builder()
                    .label(&title)
                    .xalign(0.0)
                    .wrap(true)
                    .max_width_chars(34)
                    .css_classes(["title-4"])
                    .build(),
            );
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            let lines = [
                if key.is_empty() {
                    "Type its Steam AppId or the name of its program, or choose one of the \
                     games on the left"
                        .to_string()
                } else if gamecore_ui::config::is_appid(&key) {
                    format!("A Steam game: AppId {key}")
                } else {
                    format!("A program, by its name: {key}")
                },
                match seen {
                    Some(game) => format!(
                        "GameCore has seen it start {} {}, last {}",
                        game.starts,
                        if game.starts == 1 { "time" } else { "times" },
                        gamecore_ui::view::ago_text(now.saturating_sub(game.last_seen))
                    ),
                    None if key.is_empty() => String::new(),
                    None => "Not seen yet: GameCore recognises it when it starts".to_string(),
                },
            ];
            for line in lines.iter().filter(|line| !line.is_empty()) {
                words.append(
                    &gtk::Label::builder()
                        .label(line)
                        .xalign(0.0)
                        .wrap(true)
                        // a long line wraps rather than widening the column
                        .max_width_chars(34)
                        .css_classes(["dim-label"])
                        .build(),
                );
            }
            card.append(&words);
            let group = adw::PreferencesGroup::builder().title("The game").build();
            crate::window::look::section(&group);
            group.add(&card);
            self.aside.append(&group);
        }
        // what the profile sets so far, the rest inherited; the step of the own settings shows
        // that list itself
        if self.on_summary.get() {
            return;
        }
        let set = set_here(&profile.layer());
        let so_far = adw::PreferencesGroup::builder()
            .title("Own settings so far")
            .description(if set.is_empty() {
                "None yet: the profile inherits everything"
            } else {
                "Everything else is inherited"
            })
            .build();
        crate::window::look::section(&so_far);
        for (_, title, value) in &set {
            let row = adw::ActionRow::builder()
                .title(title)
                .use_markup(false)
                .build();
            row.add_suffix(&gtk::Label::new(Some(value)));
            so_far.add(&row);
        }
        self.aside.append(&so_far);
    }

    /// What the sidebar and "Own settings" say after a change: how many values each group sets,
    /// and the list of them. For programs that are no games no setting applies: the groups
    /// cannot be chosen then.
    fn refresh_sections(self: &Rc<Self>) {
        let draft = self.draft.borrow();
        let set = set_here(&draft.profile.layer());
        let games = !draft.profile.ignored();
        drop(draft);
        let mut chosen_away = false;
        for (section, row, count) in self.sections.borrow().iter() {
            let number = match section {
                Section::SetHere => set.len(),
                Section::Group(group) => set.iter().filter(|(g, _, _)| g == group).count(),
                Section::Profile => 0,
            };
            if let Some(count) = count {
                count.set_label(&if number == 0 {
                    String::new()
                } else {
                    number.to_string()
                });
            }
            if let Section::Group(_) = section {
                row.set_sensitive(games);
                chosen_away |= !games && row.is_selected();
            }
        }
        if chosen_away {
            if let Some((_, row, _)) = self
                .sections
                .borrow()
                .iter()
                .find(|(section, _, _)| *section == Section::Profile)
            {
                self.sidebar.select_row(Some(row));
            }
        }
        // "Own settings": one row per value, a click opens its group
        for row in self.set_here_rows.borrow_mut().drain(..) {
            self.set_here.remove(&row);
        }
        let rows: Vec<gtk::Widget> = if !games {
            vec![adw::ActionRow::builder()
                .title("Not a game")
                .subtitle("Matching programs get no profile, so no setting applies")
                .build()
                .upcast()]
        } else if set.is_empty() {
            vec![adw::ActionRow::builder()
                .title("No own settings")
                .subtitle("Every setting is inherited; the sections on the left change them")
                .css_classes(["dim-label"])
                .build()
                .upcast()]
        } else {
            set.into_iter()
                .map(|(group, title, value)| {
                    let row = adw::ActionRow::builder()
                        .title(&title)
                        .subtitle(group.title())
                        .activatable(true)
                        .use_markup(false)
                        .build();
                    row.add_suffix(
                        &gtk::Label::builder()
                            .label(&value)
                            .ellipsize(gtk::pango::EllipsizeMode::End)
                            .max_width_chars(28)
                            .tooltip_text(&value)
                            .build(),
                    );
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    let editor = Rc::downgrade(self);
                    row.connect_activated(move |_| {
                        let Some(editor) = editor.upgrade() else {
                            return;
                        };
                        let sections = editor.sections.borrow();
                        if let Some((_, row, _)) = sections
                            .iter()
                            .find(|(section, _, _)| *section == Section::Group(group))
                        {
                            editor.sidebar.select_row(Some(row));
                        }
                    });
                    row.upcast()
                })
                .collect()
        };
        for row in &rows {
            self.set_here.add(row);
        }
        *self.set_here_rows.borrow_mut() = rows;
    }

    /// The form changed: say what is plain to see, and ask the daemon once it rests.
    fn changed(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        *self.verdict.borrow_mut() = Verdict::Pending;
        self.refresh_sections();
        self.render();
        self.refresh_aside();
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
            let accused = wrong && self.generation.get() > 1;
            if accused {
                row.add_css_class("error");
            } else {
                row.remove_css_class("error");
            }
            // what is wrong is said right under the field
            if let Some((_, hint)) = self.hints.borrow().iter().find(|(at, _)| *at == input) {
                let message = remarks
                    .iter()
                    .find(|remark| remark.input == input && remark.blocks)
                    .map(|remark| remark.message.clone())
                    .unwrap_or_default();
                hint.set_label(&message);
                hint.set_visible(accused);
            }
        }
        let mut rows = Vec::new();
        // the fields' own mistakes are at the fields
        let at_field = |input: Input| matches!(input, Input::Name | Input::Key | Input::Pattern);
        for remark in remarks
            .iter()
            .filter(|remark| !(remark.blocks && at_field(remark.input)))
        {
            rows.push(if remark.blocks {
                message_row("dialog-error-symbolic", &remark.message, Some("error"))
            } else {
                message_row("dialog-information-symbolic", &remark.message, None)
            });
        }
        let complete = !remarks.iter().any(|remark| remark.blocks);
        let mut fine = false;
        match &*self.verdict.borrow() {
            Verdict::Pending => {}
            Verdict::Refused(message) => {
                let row = message_row("dialog-error-symbolic", message, Some("error"));
                // the daemon marks the mistake in a pattern below it, column by column
                row.add_css_class("monospace");
                rows.push(row);
            }
            Verdict::Fine(checked) => {
                fine = true;
                // what the button does not say already; creating or changing one's own
                // profile it says
                let what = match (checked.created, checked.overrides) {
                    (true, true) => Some(
                        "Creates your own version; it replaces the declarative profile of the \
                         same name. Delete yours to get the declarative one back.",
                    ),
                    (false, true) => Some(
                        "Changes your version, which replaces the declarative profile of the \
                         same name.",
                    ),
                    _ => None,
                };
                if let Some(what) = what {
                    rows.push(message_row("dialog-information-symbolic", what, None));
                }
                if draft.profile.ignored() {
                    let what = match draft.profile.kind {
                        Kind::Regex => "the programs the pattern matches".to_string(),
                        _ => draft.profile.key.clone().unwrap_or_default(),
                    };
                    rows.push(message_row(
                        "dialog-information-symbolic",
                        &format!("Makes {what} no game: GameCore applies no profile to it."),
                        None,
                    ));
                }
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
        // nothing to say: no box at all
        self.outcome.set_visible(!rows.is_empty());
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
        let sent = self.draft.borrow().profile.clone();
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
                let when_saved = editor.when_saved.take();
                match answer {
                    Ok(_) => {
                        // what was changed while it was saved is still a change
                        *editor.initial.borrow_mut() = sent;
                        editor
                            .shared
                            .toasts
                            .add_toast(adw::Toast::new("Profile saved"));
                        // beside the table the editor stays; the new list brings it anew
                        if !editor.beside {
                            editor.shared.nav.pop();
                        } else if let Some(open) = when_saved {
                            open();
                        }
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

//! The window: its pages built from `view::Pages`, refreshed by a worker thread.
//!
//! Nothing here asks the daemon itself. The worker asks, with a time limit, and this side only
//! turns finished answers into widgets - so the window stays usable whatever the daemon does.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gamecore_ui::backend::{Daemon, Snapshot, Source, Worker};
use gamecore_ui::edit::{self, Draft};
use gamecore_ui::protocol::{
    self, CallError, Exported, Hello, Imported, Kind, Profile, ProfileList,
};
use gamecore_ui::view::{self, Card, Editing, Pages, Pill, ProfileRef, Row, Tone};
use gtk::{gdk, gio, glib};
use serde_json::json;

use crate::editor::{self, parse, Shared};

/// The Benchmark page (build feature `measure`).
#[cfg(feature = "measure")]
mod benchmark;

/// How often the daemon is asked. A change of its status file, and every event it sends,
/// asks at once.
const REFRESH: Duration = Duration::from_secs(2);

const CSS: &str = "
.gc-pill {
  padding: 1px 9px;
  border-radius: 999px;
  font-size: 0.85em;
  font-weight: 700;
}
.gc-pill.active  { color: var(--accent-color);  background: color-mix(in srgb, var(--accent-bg-color) 18%, transparent); }
.gc-pill.good    { color: var(--success-color); background: color-mix(in srgb, var(--success-bg-color) 16%, transparent); }
.gc-pill.warning { color: var(--warning-color); background: color-mix(in srgb, var(--warning-bg-color) 20%, transparent); }
.gc-pill.neutral { background: color-mix(in srgb, currentColor 10%, transparent); }
";

/// What a menu entry or a shortcut does.
type WindowAction = fn(&Rc<Ui>);

/// A page whose groups are replaced when what it shows changes.
struct Page {
    root: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl Page {
    fn new() -> Page {
        Page {
            root: adw::PreferencesPage::new(),
            groups: RefCell::new(Vec::new()),
        }
    }

    fn set(&self, groups: Vec<adw::PreferencesGroup>) {
        for group in self.groups.borrow().iter() {
            self.root.remove(group);
        }
        for group in &groups {
            self.root.add(group);
        }
        *self.groups.borrow_mut() = groups;
    }
}

struct Ui {
    window: adw::ApplicationWindow,
    shared: Rc<Shared>,
    banner: adw::Banner,
    stack: adw::ViewStack,
    /// "loading", "problem" or "content"
    overview_stack: gtk::Stack,
    problem: adw::StatusPage,
    overview: Page,
    profiles: Page,
    hardware: Page,
    advice: Page,
    #[cfg(feature = "measure")]
    bench: Page,
    #[cfg(feature = "measure")]
    bench_state: benchmark::State,
    shown: RefCell<Option<Pages>>,
    /// What the daemon last said; the dialogs start from it.
    snapshot: RefCell<Option<Snapshot>>,
    /// The cards the user opened, by `Card::id`; they stay open across refreshes.
    expanded: Rc<RefCell<HashSet<String>>>,
    /// The hints the user closed; every other hint is shown open.
    closed_tips: Rc<RefCell<HashSet<String>>>,
    /// How many game rows the overview holds right now.
    games_shown: Cell<usize>,
    /// The buttons that keep a running game's settings, as shown: label, and "(off)" when
    /// they cannot be used. For the trace.
    keep_shown: RefCell<Vec<String>>,
    trace: bool,
}

pub fn open(app: &adw::Application, source: Source, trace: bool) {
    if let Some(display) = gdk::Display::default() {
        // Run from the source tree, the icons are not installed anywhere GTK looks.
        #[cfg(debug_assertions)]
        gtk::IconTheme::for_display(&display)
            .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../data/icons"));
        let provider = gtk::CssProvider::new();
        provider.load_from_string(CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("GameCore")
        .icon_name(crate::APP_ID)
        .default_width(860)
        .default_height(820)
        .width_request(360)
        .height_request(300)
        .build();
    let worker = Rc::new(Worker::start(source.clone()));
    let ui = Rc::new(Ui {
        window: window.clone(),
        shared: Rc::new(Shared {
            worker: worker.clone(),
            toasts: adw::ToastOverlay::new(),
        }),
        banner: adw::Banner::new(""),
        stack: adw::ViewStack::new(),
        overview_stack: gtk::Stack::new(),
        problem: adw::StatusPage::new(),
        overview: Page::new(),
        profiles: Page::new(),
        hardware: Page::new(),
        advice: Page::new(),
        #[cfg(feature = "measure")]
        bench: Page::new(),
        #[cfg(feature = "measure")]
        bench_state: benchmark::State::default(),
        shown: RefCell::new(None),
        snapshot: RefCell::new(None),
        expanded: Rc::default(),
        closed_tips: Rc::default(),
        games_shown: Cell::new(0),
        keep_shown: RefCell::new(Vec::new()),
        trace,
    });

    let loading = adw::StatusPage::builder()
        .title("Asking GameCore\u{2026}")
        .child(
            &gtk::Spinner::builder()
                .spinning(true)
                .width_request(32)
                .height_request(32)
                .halign(gtk::Align::Center)
                .build(),
        )
        .build();
    ui.overview_stack.add_named(&loading, Some("loading"));
    ui.overview_stack.add_named(&ui.problem, Some("problem"));
    ui.overview_stack
        .add_named(&ui.overview.root, Some("content"));

    ui.stack.add_titled_with_icon(
        &ui.overview_stack,
        Some("overview"),
        "Overview",
        "applications-games-symbolic",
    );
    ui.stack.add_titled_with_icon(
        &ui.profiles.root,
        Some("profiles"),
        "Profiles",
        "view-list-symbolic",
    );
    ui.stack.add_titled_with_icon(
        &ui.hardware.root,
        Some("hardware"),
        "Hardware",
        "computer-symbolic",
    );
    ui.stack.add_titled_with_icon(
        &ui.advice.root,
        Some("advice"),
        "Advice",
        "dialog-information-symbolic",
    );
    #[cfg(feature = "measure")]
    {
        ui.stack.add_titled_with_icon(
            &ui.bench.root,
            Some("benchmark"),
            "Benchmark",
            "power-profile-performance-symbolic",
        );
        // a measurement the window started ends with it, as with Ctrl+C
        window.connect_close_request(glib::clone!(
            #[weak]
            ui,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                ui.bench_state.stop();
                glib::Propagation::Proceed
            }
        ));
    }
    ui.stack.connect_visible_child_name_notify(glib::clone!(
        #[weak]
        ui,
        move |_| ui.update_banner()
    ));

    let switcher = adw::ViewSwitcher::builder()
        .stack(&ui.stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let menu = gio::Menu::new();
    let profile_items = gio::Menu::new();
    profile_items.append(Some("New game profile"), Some("win.new-game"));
    profile_items.append(Some("New regex profile"), Some("win.new-regex"));
    menu.append_section(None, &profile_items);
    let file_items = gio::Menu::new();
    file_items.append(Some("Import profiles\u{2026}"), Some("win.import"));
    file_items.append(Some("Export profiles\u{2026}"), Some("win.export"));
    menu.append_section(None, &file_items);
    let about_items = gio::Menu::new();
    about_items.append(Some("About GameCore"), Some("win.about"));
    menu.append_section(None, &about_items);
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    header.pack_end(
        &gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main menu")
            .menu_model(&menu)
            .primary(true)
            .build(),
    );

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&ui.banner);
    ui.stack.set_vexpand(true);
    content.append(&ui.stack);
    ui.shared.toasts.set_child(Some(&content));

    let bottom = adw::ViewSwitcherBar::builder().stack(&ui.stack).build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_bottom_bar(&bottom);
    view.set_content(Some(&ui.shared.toasts));
    window.set_content(Some(&view));

    // Narrow: the page switcher moves from the title to the bottom of the window.
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        560.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(&bottom, "reveal", Some(&true.to_value()));
    narrow.add_setter(
        &header,
        "title-widget",
        Some(&None::<gtk::Widget>.to_value()),
    );
    window.add_breakpoint(narrow);

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| {
            adw::AboutDialog::builder()
                .application_name("GameCore")
                .application_icon(crate::APP_ID)
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("Daniel Quolke")
                .copyright("© 2026 Daniel Quolke")
                .license_type(gtk::License::MitX11)
                .website("https://github.com/dMopp/gamecore")
                .issue_url("https://github.com/dMopp/gamecore/issues")
                .comments("Per-game system tuning: X3D mode, power profile, sched_ext scheduler, priorities, core pinning and more.")
                .build()
                .present(Some(&window));
        }
    ));
    window.add_action(&about);

    // Alt+1 to Alt+5 switch the page
    let page = gio::SimpleAction::new("page", Some(glib::VariantTy::STRING));
    page.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, name| {
            if let Some(name) = name.and_then(|name| name.str()) {
                ui.stack.set_visible_child_name(name);
            }
        }
    ));
    window.add_action(&page);

    // Open a profile in the editor by its reference: "general", "regex:NAME" or "game:KEY" -
    // for scripts, the pictures of the window and its tests; the buttons do the same.
    let edit = gio::SimpleAction::new("edit", Some(glib::VariantTy::STRING));
    edit.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, reference| {
            let Some(reference) = reference.and_then(|reference| reference.str()) else {
                return;
            };
            let reference = match reference.split_once(':') {
                None if reference == "general" => gamecore_ui::model::Origin::General,
                Some(("regex", name)) => gamecore_ui::model::Origin::Regex { name: name.into() },
                Some(("game", key)) => gamecore_ui::model::Origin::Game { key: key.into() },
                _ => return,
            };
            let source = ui.snapshot.borrow().as_ref().and_then(|snapshot| {
                let list = snapshot.profiles.as_ref().ok()?;
                list.in_effect(&reference).map(|profile| profile.source)
            });
            match source {
                Some(source) => ui.edit(&ProfileRef {
                    reference,
                    source,
                    overrides: false,
                }),
                None => ui.toast("There is no such profile."),
            }
        }
    ));
    window.add_action(&edit);

    let actions: [(&str, WindowAction); 4] = [
        ("new-game", |ui| ui.create(Kind::Game)),
        ("new-regex", |ui| ui.create(Kind::Regex)),
        ("import", |ui| ui.import()),
        ("export", |ui| ui.export()),
    ];
    for (name, run) in actions {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            ui,
            move |_, _| run(&ui)
        ));
        window.add_action(&action);
    }

    let answers = worker.answers.clone();
    glib::spawn_future_local(glib::clone!(
        #[strong]
        ui,
        async move {
            while let Ok(snapshot) = answers.recv().await {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs());
                let pages = view::pages(&snapshot, now);
                *ui.snapshot.borrow_mut() = Some(snapshot);
                ui.show(pages);
            }
        }
    ));
    worker.ask();
    glib::timeout_add_local(
        REFRESH,
        glib::clone!(
            #[strong]
            worker,
            move || {
                worker.ask();
                glib::ControlFlow::Continue
            }
        ),
    );
    if trace {
        // proof for the smoke test that the main loop keeps turning
        glib::timeout_add_local(Duration::from_millis(250), || {
            println!("alive");
            glib::ControlFlow::Continue
        });
    }
    // The daemon rewrites its status file when a game starts or ends: ask right then.
    let monitor = gio::File::for_path(&source.runtime_dir)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .ok();
    if let Some(monitor) = &monitor {
        monitor.connect_changed(glib::clone!(
            #[strong]
            worker,
            move |_, _, _, _| worker.ask()
        ));
    }
    // the monitor lives as long as the window
    window.connect_destroy(move |_| {
        let _ = &monitor;
    });

    window.present();
}

impl Ui {
    fn show(self: &Rc<Self>, pages: Pages) {
        let mut shown = self.shown.borrow_mut();
        let before = shown.as_ref();
        if before.map(|pages| &pages.overview) != Some(&pages.overview) {
            self.show_overview(&pages.overview);
        }
        if before.map(|pages| &pages.profiles) != Some(&pages.profiles) {
            self.profiles.set(self.profile_groups(&pages.profiles));
        }
        if before.map(|pages| &pages.hardware) != Some(&pages.hardware) {
            self.hardware.set(hardware_groups(&pages.hardware));
        }
        if before.map(|pages| &pages.advice) != Some(&pages.advice) {
            self.advice.set(self.advice_groups(&pages.advice));
        }
        #[cfg(feature = "measure")]
        if before.map(|pages| (&pages.bench, &pages.profiles.editing))
            != Some((&pages.bench, &pages.profiles.editing))
        {
            self.bench
                .set(self.bench_groups(&pages.bench, &pages.profiles.editing));
        }
        if self.trace {
            // what the widgets show now, not what was asked for
            println!(
                "state view={} games={} title={:?} profiles={} editing={} power={:?} keep={:?} template={:?} matched={} hints={} steam={}",
                self.overview_stack.visible_child_name().unwrap_or_default(),
                self.games_shown.get(),
                if pages.overview.problem.is_some() {
                    self.problem.title().to_string()
                } else {
                    String::new()
                },
                match &pages.profiles.error {
                    Some(_) => "error".to_string(),
                    None => (pages.profiles.regex.len() + pages.profiles.games.len()).to_string(),
                },
                match &pages.profiles.editing {
                    Editing::Allowed => "allowed",
                    Editing::Denied(_) => "denied",
                    Editing::Unavailable => "unavailable",
                },
                // the power profile of the general profile, as its row says it
                pages
                    .profiles
                    .general
                    .iter()
                    .find(|row| row.title == "Power profile")
                    .map(|row| row.value.as_str())
                    .unwrap_or_default(),
                self.keep_shown.borrow().join(","),
                pages
                    .profiles
                    .template
                    .as_ref()
                    .and_then(|note| note.pill.as_ref())
                    .map(|pill| pill.text.as_str())
                    .unwrap_or_default(),
                pages
                    .overview
                    .template
                    .as_ref()
                    .and_then(|note| note.matches.as_ref())
                    .map_or(0, Vec::len),
                match &pages.advice.error {
                    Some(_) => "error".to_string(),
                    None => pages.advice.hints.len().to_string(),
                },
                pages
                    .overview
                    .steam
                    .as_ref()
                    .map_or(0, |note| note.apps.len()),
            );
        }
        *shown = Some(pages);
        drop(shown);
        self.update_banner();
    }

    /// The banner says on the other pages what the overview says in full.
    fn update_banner(&self) {
        let title = self
            .shown
            .borrow()
            .as_ref()
            .and_then(|pages| pages.banner.clone());
        let elsewhere = self.stack.visible_child_name().as_deref() != Some("overview");
        if let Some(title) = &title {
            self.banner.set_title(title);
        }
        self.banner.set_revealed(title.is_some() && elsewhere);
    }

    fn show_overview(self: &Rc<Self>, overview: &view::Overview) {
        if let Some(problem) = &overview.problem {
            self.problem.set_icon_name(Some(problem.icon));
            self.problem.set_title(&problem.title);
            self.problem
                .set_description(Some(&glib::markup_escape_text(&problem.description)));
            self.problem
                .set_child(Some(&self.command_list(&problem.commands, problem.help)));
            self.games_shown.set(0);
            self.keep_shown.borrow_mut().clear();
            self.overview_stack.set_visible_child_name("problem");
            return;
        }
        let mut groups = Vec::new();
        if let Some(notice) = &overview.gamemode {
            let group = adw::PreferencesGroup::builder().title("GameMode").build();
            group.set_header_suffix(Some(&help_button(notice.help)));
            let row = plain_row(&notice.title, &notice.body);
            row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
            group.add(&row);
            if !notice.steps.is_empty() {
                let steps = adw::ExpanderRow::builder()
                    .title("What you can do")
                    .use_markup(false)
                    .build();
                for step in &notice.steps {
                    steps.add_row(&plain_row(step, ""));
                }
                self.remember_expansion(&steps, "gamemode-steps");
                group.add(&steps);
            }
            groups.push(group);
        }

        let games = adw::PreferencesGroup::builder()
            .title("Running games")
            .build();
        if overview.games.is_empty() {
            let row = empty_row(
                "No game is running",
                "GameCore watches for games Steam starts and for programs your profiles name.",
            );
            // a hint, not an alarm: most of the time no game is running indeed
            let hint = gtk::LinkButton::builder()
                .uri(view::troubleshooting(view::help::NONE_RECOGNISED))
                .label("No game recognised? Troubleshooting")
                .valign(gtk::Align::Center)
                .css_classes(["caption"])
                .build();
            row.add_suffix(&hint);
            games.add(&row);
        }
        self.keep_shown.borrow_mut().clear();
        for card in &overview.games {
            games.add(&self.card_row(card, None));
        }
        self.games_shown.set(overview.games.len());
        groups.push(games);

        if let Some(note) = &overview.template {
            groups.push(self.template_group(note));
        }
        if let Some(note) = &overview.steam {
            groups.push(self.steam_group(note));
        }

        let settings = adw::PreferencesGroup::builder()
            .title("Settings right now")
            .description("What each setting is at this moment, and what GameCore did to it.")
            .build();
        for row in &overview.settings {
            settings.add(&row_widget(row));
        }
        groups.push(settings);

        if let Some(hints) = overview.advice {
            let group = adw::PreferencesGroup::builder().title("Advice").build();
            let row = plain_row(
                &match hints {
                    0 => "No hints".to_string(),
                    1 => "1 hint".to_string(),
                    n => format!("{n} hints"),
                },
                "What else could be set up for games on this machine.",
            );
            let open = gtk::Button::builder()
                .label("Show")
                .valign(gtk::Align::Center)
                .build();
            let stack = self.stack.clone();
            open.connect_clicked(move |_| stack.set_visible_child_name("advice"));
            row.add_suffix(&open);
            row.set_activatable_widget(Some(&open));
            group.add(&row);
            groups.push(group);
        }

        self.overview.set(groups);
        self.overview_stack.set_visible_child_name("content");
    }

    fn advice_groups(self: &Rc<Self>, page: &view::AdvicePage) -> Vec<adw::PreferencesGroup> {
        if let Some(error) = &page.error {
            let group = adw::PreferencesGroup::builder().title("Advice").build();
            let row = plain_row("The advice could not be read", error);
            row.add_prefix(&gtk::Image::from_icon_name("dialog-error-symbolic"));
            row.add_suffix(&help_button(view::help::ADVICE));
            group.add(&row);
            return vec![group];
        }
        let hints = adw::PreferencesGroup::builder()
            .title(match page.hints.len() {
                0 => "Hints".to_string(),
                1 => "1 hint".to_string(),
                n => format!("{n} hints"),
            })
            .description(&page.description)
            .build();
        if page.hints.is_empty() {
            hints.add(&empty_row(
                "Nothing to improve",
                "GameCore knows of nothing more to set up for games on this machine.",
            ));
        }
        for card in &page.hints {
            hints.add(&self.tip_row(card, true));
        }
        let mut groups = vec![hints];
        if !page.hidden.is_empty() {
            let hidden = adw::PreferencesGroup::builder()
                .title("Hidden")
                .description("Hints you chose not to see. They are still checked.")
                .build();
            for card in &page.hidden {
                hidden.add(&self.tip_row(card, false));
            }
            groups.push(hidden);
        }
        let rest = adw::PreferencesGroup::builder()
            .title("Everything else")
            .build();
        for (id, title, cards) in [
            ("advice-fine", "Fine", &page.fine),
            (
                "advice-not-applicable",
                "Not applicable",
                &page.not_applicable,
            ),
        ] {
            if cards.is_empty() {
                continue;
            }
            let expander = adw::ExpanderRow::builder()
                .title(format!("{title} ({})", cards.len()))
                .use_markup(false)
                .build();
            for card in cards {
                let row = plain_row(&card.title, &card.found);
                row.set_subtitle_selectable(true);
                expander.add_row(&row);
            }
            self.remember_expansion(&expander, id);
            rest.add(&expander);
        }
        if !page.fine.is_empty() || !page.not_applicable.is_empty() {
            groups.push(rest);
        }
        groups
    }

    /// A hint: what was found in the title line; opened, why, what to do with a button that
    /// copies the line, the sources, and a button that hides or shows it.
    fn tip_row(self: &Rc<Self>, card: &view::TipCard, open: bool) -> adw::ExpanderRow {
        let expander = adw::ExpanderRow::builder()
            .title(&card.title)
            .subtitle(&card.found)
            .use_markup(false)
            .build();
        if let Some(pill) = &card.pill {
            expander.add_suffix(&pill_widget(pill));
        }
        expander.add_row(&plain_row("Why it matters", &card.why));
        if let Some(remedy) = &card.remedy {
            expander.add_row(&plain_row("What to do", remedy));
        }
        if let Some(line) = &card.copy {
            expander.add_row(&command_block(line));
            let buttons = button_box();
            let copy = gtk::Button::builder()
                .label("Copy")
                .tooltip_text("Copy it; GameCore runs nothing of this itself")
                .build();
            let (line, toasts) = (line.clone(), self.shared.toasts.clone());
            copy.connect_clicked(move |button| {
                button.clipboard().set_text(&line);
                toasts.add_toast(adw::Toast::new("Copied"));
            });
            buttons.append(&copy);
            expander.add_row(&button_row(&buttons));
        }
        for (title, url) in &card.sources {
            let row = plain_row(title, url);
            row.set_subtitle_lines(1);
            let link = gtk::Button::builder()
                .icon_name("adw-external-link-symbolic")
                .tooltip_text(format!("Read more: {url}"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            name_icon_button(&link, "Read more");
            let url = url.clone();
            link.connect_clicked(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_| ui.open_link(&url)
            ));
            row.add_prefix(&gtk::Image::from_icon_name("help-about-symbolic"));
            row.add_suffix(&link);
            row.set_activatable_widget(Some(&link));
            expander.add_row(&row);
        }
        let buttons = button_box();
        let (label, action) = if open {
            ("Hide this hint", "hide")
        } else {
            ("Show it again", "unhide")
        };
        let toggle = gtk::Button::builder().label(label).build();
        let id = card.id.clone();
        toggle.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_| ui.hide_tip(&id, action)
        ));
        buttons.append(&toggle);
        expander.add_row(&button_row(&buttons));
        // the hints are open unless the user closed them; hidden ones stay closed
        let key = format!("tip-{}", card.id);
        if open && !self.closed_tips.borrow().contains(&key) {
            self.expanded.borrow_mut().insert(key.clone());
        }
        self.remember_expansion(&expander, &key);
        let closed = self.closed_tips.clone();
        expander.connect_expanded_notify(move |expander| {
            if expander.is_expanded() {
                closed.borrow_mut().remove(&key);
            } else {
                closed.borrow_mut().insert(key.clone());
            }
        });
        expander
    }

    /// `gamecore advice hide|unhide ID`, as this user, off the main loop.
    fn hide_tip(self: &Rc<Self>, id: &str, action: &'static str) {
        let answer = self.shared.worker.command(&["advice", action, id]);
        let toasts = self.shared.toasts.clone();
        let id = id.to_string();
        glib::spawn_future_local(async move {
            let text = match answer.recv().await {
                Ok(Ok(_)) if action == "hide" => format!("Hidden: {id}"),
                Ok(Ok(_)) => format!("Shown again: {id}"),
                Ok(Err(error)) => format!("Not changed: {error}"),
                Err(_) => return,
            };
            toasts.add_toast(adw::Toast::new(&text));
        });
    }

    fn profile_groups(self: &Rc<Self>, profiles: &view::Profiles) -> Vec<adw::PreferencesGroup> {
        let mut groups = Vec::new();
        if let Some(error) = &profiles.error {
            let group = adw::PreferencesGroup::builder().title("Profiles").build();
            let row = plain_row(&profiles.source, error);
            row.add_prefix(&gtk::Image::from_icon_name("dialog-error-symbolic"));
            group.add(&row);
            groups.push(group);
            groups.extend(self.note_groups(&profiles.notes));
            return groups;
        }
        let editing = &profiles.editing;
        // Why nothing can be changed, and what is odd about the profiles, come first.
        groups.extend(self.note_groups(&profiles.notes));

        // where the profiles come from, before the first of them
        groups.push(
            adw::PreferencesGroup::builder()
                .description(&profiles.source)
                .build(),
        );
        let general = adw::PreferencesGroup::builder()
            .title("General profile")
            .description("What a recognised game gets when nothing else says otherwise.")
            .build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let own = profiles
            .general_profile
            .as_ref()
            .is_some_and(|profile| profile.source == protocol::Source::State);
        let declared = profiles.general_profile.is_some() && !own;
        let target = profiles.general_profile.clone();
        buttons.append(&self.button(
            if declared { "Override" } else { "Edit" },
            editing,
            glib::clone!(
                #[strong]
                target,
                move |ui| match &target {
                    Some(target) => ui.edit(target),
                    None => ui.create(Kind::General),
                }
            ),
        ));
        if let (true, Some(target)) = (own, target) {
            buttons.append(&self.button("Reset", editing, move |ui| ui.delete(&target)));
        }
        buttons.set_valign(gtk::Align::Center);
        general.set_header_suffix(Some(&buttons));
        for row in &profiles.general {
            general.add(&row_widget(row));
        }
        groups.push(general);

        if let Some(note) = &profiles.template {
            groups.push(self.template_group(note));
        }

        let regex = adw::PreferencesGroup::builder()
            .title("Regex profiles")
            .description(
                "For every program a pattern matches, in the order they are tried: the first \
                 that matches wins and lies over the general profile.",
            )
            .build();
        regex.set_header_suffix(Some(
            &self.button("New", editing, |ui| ui.create(Kind::Regex)),
        ));
        if profiles.regex.is_empty() {
            regex.add(&empty_row(
                "No regex profile",
                "A regex profile makes every program its pattern matches a game - Wine games \
                 outside Steam, for example.",
            ));
        }
        for card in &profiles.regex {
            regex.add(&self.card_row(card, Some(editing)));
        }
        groups.push(regex);

        let games = adw::PreferencesGroup::builder()
            .title("Game profiles")
            .description(
                "One game each, by Steam AppId or program name. A game profile lies over the \
                 regex profile that matches the game and over the general profile.",
            )
            .build();
        games.set_header_suffix(Some(
            &self.button("New", editing, |ui| ui.create(Kind::Game)),
        ));
        if profiles.games.is_empty() {
            games.add(&empty_row(
                "No game profile",
                "Without one, a game gets the regex profile that matches it and the general \
                 profile.",
            ));
        }
        for card in &profiles.games {
            games.add(&self.card_row(card, Some(editing)));
        }
        groups.push(games);

        if !profiles.options.is_empty() {
            let options = adw::PreferencesGroup::builder()
                .title("Detection")
                .description("Declarative only: these are set in the configuration file.")
                .build();
            for row in &profiles.options {
                options.add(&row_widget(row));
            }
            groups.push(options);
        }
        groups
    }

    /// Whether the wine template's list of non-games is in use, what it decides right now,
    /// and where to read more.
    fn template_group(self: &Rc<Self>, note: &view::TemplateNote) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(&note.title)
            .description(&note.text)
            .build();
        let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        suffix.set_valign(gtk::Align::Center);
        if let Some(pill) = &note.pill {
            suffix.append(&pill_widget(pill));
        }
        let read = gtk::Button::builder()
            .label("About the list")
            .tooltip_text(&note.link)
            .valign(gtk::Align::Center)
            .build();
        let link = note.link.clone();
        read.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_| ui.open_link(&link)
        ));
        suffix.append(&read);
        if let Some(help) = note.help {
            suffix.append(&help_icon(help, "Troubleshooting"));
        }
        group.set_header_suffix(Some(&suffix));
        if let Some(matches) = &note.matches {
            if matches.is_empty() {
                group.add(&empty_row(
                    "Nothing running is decided by it",
                    "Programs it takes out or makes a game show here while they run.",
                ));
            }
            for row in matches {
                group.add(&row_widget(row));
            }
        }
        group
    }

    /// The apps running now that Steam calls an application or a tool, each with a way to make
    /// it a game after all.
    fn steam_group(self: &Rc<Self>, note: &view::SteamNote) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(&note.title)
            .description(&note.text)
            .build();
        let read = gtk::Button::builder()
            .label("About it")
            .tooltip_text(&note.link)
            .valign(gtk::Align::Center)
            .build();
        let link = note.link.clone();
        read.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_| ui.open_link(&link)
        ));
        group.set_header_suffix(Some(&read));
        for app in &note.apps {
            let row = row_widget(&app.row);
            let (key, title) = (app.key.clone(), app.title.clone());
            row.add_suffix(&self.button("Treat as a game", &note.editing, move |ui| {
                ui.treat_as_game(&key, &title)
            }));
            group.add(&row);
        }
        group
    }

    /// A new game profile for a Steam app, so that it counts as a game.
    fn treat_as_game(self: &Rc<Self>, key: &str, title: &str) {
        let (key, title) = (key.to_string(), title.to_string());
        self.open_editor(move |list| {
            let mut draft = Draft::new(Kind::Game, list.revision);
            draft.profile.key = Some(key);
            draft.profile.name = Some(title);
            Some(draft)
        });
    }

    /// Open a web page in the browser, through the desktop portal where there is one.
    fn open_link(&self, link: &str) {
        let toasts = self.shared.toasts.clone();
        gtk::UriLauncher::new(link).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |result| {
                if result.is_err() {
                    toasts.add_toast(adw::Toast::new("The page could not be opened"));
                }
            },
        );
    }

    /// A button that does something to profiles; without the right to, it says why not.
    fn button(
        self: &Rc<Self>,
        label: &str,
        editing: &Editing,
        run: impl Fn(&Rc<Ui>) + 'static,
    ) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(label)
            .valign(gtk::Align::Center)
            .build();
        match editing {
            Editing::Allowed => {}
            Editing::Denied(reason) => {
                button.set_sensitive(false);
                button.set_tooltip_text(Some(reason));
            }
            Editing::Unavailable => button.set_sensitive(false),
        }
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_| run(&ui)
        ));
        button
    }

    /// `editing`: the card shows a profile, and this is whether it can be changed.
    fn card_row(self: &Rc<Self>, card: &Card, editing: Option<&Editing>) -> adw::ExpanderRow {
        let expander = adw::ExpanderRow::builder()
            .title(&card.title)
            .subtitle(&card.subtitle)
            .use_markup(false)
            .build();
        if card.profile.is_some() {
            // a profile's line stays one line; the rest is in the card and in the tooltip
            expander.set_subtitle_lines(1);
            expander.set_tooltip_text(Some(&card.subtitle));
        }
        if let Some(pill) = &card.pill {
            expander.add_suffix(&pill_widget(pill));
        }
        for row in &card.rows {
            expander.add_row(&row_widget(row));
            if let Some(text) = &row.block {
                expander.add_row(&block_row(text));
            }
        }
        if let (Some(target), Some(editing)) = (&card.profile, editing) {
            let buttons = button_box();
            let own = target.source == protocol::Source::State;
            let edited = target.clone();
            buttons.append(&self.button(
                if own { "Edit" } else { "Override" },
                editing,
                move |ui| ui.edit(&edited),
            ));
            let copied = target.clone();
            buttons.append(&self.button("Duplicate", editing, move |ui| ui.duplicate(&copied)));
            if own {
                let deleted = target.clone();
                let delete = self.button("Delete", editing, move |ui| ui.delete(&deleted));
                delete.add_css_class("destructive-action");
                buttons.append(&delete);
            }
            expander.add_row(&button_row(&buttons));
        }
        if let Some(keep) = &card.keep {
            let buttons = button_box();
            let key = keep.key.clone();
            let button = self.button(keep.action.label(), &keep.editing, move |ui| {
                ui.keep_game(&key)
            });
            self.keep_shown.borrow_mut().push(if button.is_sensitive() {
                keep.action.label().to_string()
            } else {
                format!("{} (off)", keep.action.label())
            });
            buttons.append(&button);
            expander.add_row(&button_row(&buttons));
        }
        self.remember_expansion(&expander, &card.id);
        expander
    }

    /// Open the row if the user had it open, and keep track of what they do with it.
    fn remember_expansion(&self, expander: &adw::ExpanderRow, id: &str) {
        expander.set_expanded(self.expanded.borrow().contains(id));
        let (expanded, id) = (self.expanded.clone(), id.to_string());
        expander.connect_expanded_notify(move |expander| {
            let mut expanded = expanded.borrow_mut();
            if expander.is_expanded() {
                expanded.insert(id.clone());
            } else {
                expanded.remove(&id);
            }
        });
    }

    /// The commands of a problem, each with a button that copies it, and the link to the
    /// section of the troubleshooting page about it.
    fn command_list(&self, commands: &[view::CommandLine], help: &str) -> adw::Clamp {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        if !commands.is_empty() {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list"])
                .build();
            for row in self.command_rows(commands) {
                list.append(&row);
            }
            content.append(&list);
        }
        let link = help_button(help);
        link.set_halign(gtk::Align::Center);
        content.append(&link);
        adw::Clamp::builder()
            .maximum_size(520)
            .child(&content)
            .build()
    }

    /// Notes about the profiles: what is wrong, the commands that help, and where to read more.
    fn note_groups(&self, notes: &[view::Note]) -> Vec<adw::PreferencesGroup> {
        notes
            .iter()
            .map(|note| {
                let group = adw::PreferencesGroup::new();
                let row = adw::ActionRow::builder()
                    .title(&note.text)
                    .use_markup(false)
                    .title_lines(0)
                    .build();
                row.add_prefix(&gtk::Image::from_icon_name(note.icon));
                row.add_suffix(&help_button(note.help));
                group.add(&row);
                for command in self.command_rows(&note.commands) {
                    group.add(&command);
                }
                group
            })
            .collect()
    }

    /// One row per command, with a button that copies it.
    fn command_rows(&self, commands: &[view::CommandLine]) -> Vec<adw::ActionRow> {
        let mut rows = Vec::new();
        for command in commands {
            let row = adw::ActionRow::builder()
                .title(&command.label)
                .subtitle(&command.line)
                .use_markup(false)
                .subtitle_selectable(true)
                .css_classes(["property", "monospace"])
                .build();
            let copy = gtk::Button::builder()
                .icon_name("edit-copy-symbolic")
                .tooltip_text("Copy to the clipboard")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            name_icon_button(&copy, "Copy to the clipboard");
            let (line, toasts) = (command.line.clone(), self.shared.toasts.clone());
            copy.connect_clicked(move |button| {
                button.clipboard().set_text(&line);
                toasts.add_toast(adw::Toast::new("Copied"));
            });
            row.add_suffix(&copy);
            rows.push(row);
        }
        rows
    }

    // --- Changing profiles ---------------------------------------------------------------

    fn toast(&self, text: &str) {
        self.shared.toasts.add_toast(adw::Toast::new(text));
    }

    /// Say that something did not work, in a dialog the user has to see.
    fn report(&self, heading: &str, error: &CallError) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(&error.text()));
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }

    /// What a change starts from: the profiles and who may write. None, with a word to the
    /// user, when nothing can be changed.
    fn start(&self) -> Option<(ProfileList, Hello, view::Machine)> {
        let snapshot = self.snapshot.borrow();
        let snapshot = snapshot.as_ref()?;
        let pages = self.shown.borrow();
        if let Some(Editing::Denied(reason)) = pages.as_ref().map(|pages| &pages.profiles.editing) {
            self.toast(reason);
            return None;
        }
        match (&snapshot.profiles, &snapshot.hello) {
            (Ok(list), Some(hello)) => Some((list.clone(), hello.clone(), view::machine(snapshot))),
            _ => None,
        }
    }

    fn find(list: &ProfileList, target: &ProfileRef) -> Option<Profile> {
        list.profiles
            .iter()
            .find(|profile| {
                profile.source == target.source && profile.reference() == target.reference
            })
            .cloned()
    }

    fn open_editor(self: &Rc<Self>, draft: impl FnOnce(&ProfileList) -> Option<Draft>) {
        let Some((list, hello, support)) = self.start() else {
            return;
        };
        let Some(draft) = draft(&list) else {
            self.toast("The profile is gone.");
            return;
        };
        self.stack.set_visible_child_name("profiles");
        // what the profile would inherit, from what the daemon said about its game
        let below = self
            .snapshot
            .borrow()
            .as_ref()
            .and_then(|snapshot| edit::layers_below(&draft, &list, &snapshot.effective));
        editor::open(
            &self.window,
            self.shared.clone(),
            draft,
            list,
            &support,
            &hello,
            below,
        );
    }

    fn create(self: &Rc<Self>, kind: Kind) {
        self.open_editor(|list| Some(Draft::new(kind, list.revision)));
    }

    fn edit(self: &Rc<Self>, target: &ProfileRef) {
        self.open_editor(|list| {
            Ui::find(list, target).map(|profile| Draft::edit(&profile, list.revision))
        });
    }

    /// A game profile for a running game, filled in with what it has now.
    fn keep_game(self: &Rc<Self>, key: &str) {
        let found = self
            .snapshot
            .borrow()
            .as_ref()
            .and_then(|snapshot| match &snapshot.daemon {
                Daemon::Running(status) => status
                    .games
                    .iter()
                    .find(|game| game.key == key)
                    .map(|game| (game.clone(), view::machine(snapshot))),
                _ => None,
            });
        let Some((game, machine)) = found else {
            self.toast("The game is not running any more.");
            return;
        };
        self.open_editor(move |list| Some(edit::from_game(&game, list, &machine)));
    }

    fn duplicate(self: &Rc<Self>, target: &ProfileRef) {
        self.open_editor(|list| {
            Ui::find(list, target).map(|profile| Draft::duplicate(&profile, list))
        });
    }

    fn delete(self: &Rc<Self>, target: &ProfileRef) {
        let Some((list, _, _)) = self.start() else {
            return;
        };
        let Some(profile) = Ui::find(&list, target) else {
            self.toast("The profile is gone.");
            return;
        };
        let (heading, body) = edit::delete_question(&profile, &list);
        let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let params = json!({
            "profile": protocol::reference_json(&profile.reference()),
            "if_revision": list.revision,
        });
        dialog.connect_response(
            Some("delete"),
            glib::clone!(
                #[strong(rename_to = ui)]
                self,
                move |_, _| {
                    let answer = ui.shared.worker.call("profiles.delete", params.clone());
                    glib::spawn_future_local(glib::clone!(
                        #[strong]
                        ui,
                        async move {
                            match answer.recv().await {
                                Ok(Ok(_)) => ui.toast("Profile deleted"),
                                Ok(Err(error)) => ui.report("The profile was not deleted", &error),
                                Err(_) => {}
                            }
                        }
                    ));
                }
            ),
        );
        dialog.present(Some(&self.window));
    }

    fn export(self: &Rc<Self>) {
        if self
            .snapshot
            .borrow()
            .as_ref()
            .is_none_or(|s| s.hello.is_none())
        {
            self.toast("Exporting needs a running GameCore daemon with its socket.");
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some("Export profiles"),
            Some(
                "Your own profiles, or everything that is in effect \u{2013} your profiles together \
                 with the declarative ones they do not replace?",
            ),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("effective", "Everything in effect");
        dialog.add_response("state", "My profiles");
        dialog.set_response_appearance("state", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("state"));
        dialog.set_close_response("cancel");
        dialog.connect_response(
            None,
            glib::clone!(
                #[strong(rename_to = ui)]
                self,
                move |_, source| {
                    if source == "cancel" {
                        return;
                    }
                    let answer = ui
                        .shared
                        .worker
                        .call("profiles.export", json!({"source": source}));
                    glib::spawn_future_local(glib::clone!(
                        #[strong]
                        ui,
                        async move {
                            let exported = match answer.recv().await {
                                Ok(answer) => answer.and_then(parse::<Exported>),
                                Err(_) => return,
                            };
                            let exported = match exported {
                                Ok(exported) => exported,
                                Err(error) => {
                                    return ui.report("The profiles were not exported", &error)
                                }
                            };
                            if exported.count == 0 {
                                return ui.toast("There are no profiles to export.");
                            }
                            let chooser = gtk::FileDialog::builder()
                                .title("Export profiles")
                                .initial_name("gamecore-profiles.toml")
                                .build();
                            let Ok(file) = chooser.save_future(Some(&ui.window)).await else {
                                return;
                            };
                            let written = file
                                .replace_contents_future(
                                    exported.text.into_bytes(),
                                    None,
                                    false,
                                    gio::FileCreateFlags::NONE,
                                )
                                .await;
                            match written {
                                Ok(_) => ui.toast(&format!(
                                    "Exported {} profile{}",
                                    exported.count,
                                    if exported.count == 1 { "" } else { "s" }
                                )),
                                Err((_, error)) => ui.report(
                                    "The file was not written",
                                    &CallError::Broken(error.to_string()),
                                ),
                            }
                        }
                    ));
                }
            ),
        );
        dialog.present(Some(&self.window));
    }

    fn import(self: &Rc<Self>) {
        let Some((list, _, _)) = self.start() else {
            return;
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let chooser = gtk::FileDialog::builder().title("Import profiles").build();
            let Ok(file) = chooser.open_future(Some(&ui.window)).await else {
                return;
            };
            let text = match file.load_contents_future().await {
                Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(error) => {
                    return ui.report(
                        "The file was not read",
                        &CallError::Broken(error.to_string()),
                    )
                }
            };
            // Ask first what each way of importing would do; nothing is saved yet.
            let dry = |mode: &str| {
                ui.shared.worker.call(
                    "profiles.import",
                    json!({"text": text, "mode": mode, "dry_run": true}),
                )
            };
            let (merge, replace) = (dry("merge"), dry("replace"));
            let (Ok(merge), Ok(replace)) = (merge.recv().await, replace.recv().await) else {
                return;
            };
            let (merge, replace) = match (
                merge.and_then(parse::<Imported>),
                replace.and_then(parse::<Imported>),
            ) {
                (Ok(merge), Ok(replace)) => (merge, replace),
                (Err(error), _) | (_, Err(error)) => {
                    return ui.report("These profiles cannot be imported", &error)
                }
            };
            let dialog = adw::AlertDialog::new(
                Some("Import profiles?"),
                Some(&format!(
                    "Added to your profiles: {}\n\nIn place of all your profiles: {}",
                    edit::import_summary(&merge),
                    edit::import_summary(&replace)
                )),
            );
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("replace", "Replace mine");
            dialog.add_response("merge", "Add");
            dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
            dialog.set_response_appearance("merge", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("merge"));
            dialog.set_close_response("cancel");
            let revision = list.revision;
            dialog.connect_response(
                None,
                glib::clone!(
                    #[strong]
                    ui,
                    move |_, mode| {
                        if mode == "cancel" {
                            return;
                        }
                        let answer = ui.shared.worker.call(
                            "profiles.import",
                            json!({"text": text, "mode": mode, "if_revision": revision}),
                        );
                        glib::spawn_future_local(glib::clone!(
                            #[strong]
                            ui,
                            async move {
                                match answer.recv().await {
                                    Ok(Ok(done)) => {
                                        let summary = parse::<Imported>(done)
                                            .map(|done| edit::import_summary(&done))
                                            .unwrap_or_default();
                                        ui.toast(&format!("Imported. {summary}"));
                                    }
                                    Ok(Err(error)) => {
                                        ui.report("The profiles were not imported", &error)
                                    }
                                    Err(_) => {}
                                }
                            }
                        ));
                    }
                ),
            );
            dialog.present(Some(&ui.window));
        });
    }
}

fn hardware_groups(page: &view::HardwarePage) -> Vec<adw::PreferencesGroup> {
    if let Some(error) = &page.error {
        let group = adw::PreferencesGroup::builder().title("Processor").build();
        let row = plain_row("The hardware could not be read", error);
        row.add_prefix(&gtk::Image::from_icon_name("dialog-error-symbolic"));
        row.add_suffix(&help_button(view::help::HARDWARE));
        group.add(&row);
        return vec![group];
    }
    let processor = adw::PreferencesGroup::builder().title("Processor").build();
    for row in &page.processor {
        processor.add(&row_widget(row));
    }
    let settings = adw::PreferencesGroup::builder()
        .title("Settings on this machine")
        .description(
            "Whether each setting GameCore knows does something here. One that has no effect \
             is not written, whatever a profile says.",
        )
        .build();
    for row in &page.settings {
        settings.add(&row_widget(row));
    }
    vec![processor, settings]
}

/// A row with a title and a remark, both taken literally.
/// Text as it is written, in a fixed-width font, in a box that scrolls once it is taller than
/// a few lines: a pattern may list a hundred names.
fn block_row(text: &str) -> gtk::ListBoxRow {
    text_block(text, gtk::WrapMode::None)
}

/// The same for a command, broken across lines so that all of it can be read.
fn command_block(text: &str) -> gtk::ListBoxRow {
    text_block(text, gtk::WrapMode::WordChar)
}

fn text_block(text: &str, wrap: gtk::WrapMode) -> gtk::ListBoxRow {
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(wrap)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    view.buffer().set_text(text);
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&view)
        .hscrollbar_policy(if wrap == gtk::WrapMode::None {
            gtk::PolicyType::Automatic
        } else {
            gtk::PolicyType::Never
        })
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(true)
        .max_content_height(240)
        .margin_top(4)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["card"])
        .build();
    gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&scrolled)
        .build()
}

/// The buttons at the foot of an opened card.
fn button_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk::Align::End)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build()
}

fn button_row(buttons: &gtk::Box) -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(buttons)
        .build()
}

fn plain_row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(view::tidy(subtitle))
        .use_markup(false)
        .build()
}

/// Give a button that shows only an icon the name a screen reader says, besides its tooltip.
pub fn name_icon_button(button: &impl IsA<gtk::Accessible>, name: &str) {
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}

/// The row that stands in for a list with nothing in it.
fn empty_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = plain_row(title, subtitle);
    row.add_css_class("dim-label");
    row
}

fn row_widget(row: &Row) -> adw::ActionRow {
    let widget = plain_row(&row.title, &row.subtitle);
    if let Some(pill) = &row.pill {
        widget.add_suffix(&pill_widget(pill));
    }
    if !row.value.is_empty() {
        let value = gtk::Label::builder()
            .label(&row.value)
            .xalign(1.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(44)
            // a long remark beside it must not squeeze a short value down to "Off whi…"
            .width_chars(row.value.chars().count().min(28) as i32)
            .tooltip_text(&row.value)
            .valign(gtk::Align::Center)
            .build();
        if row.code {
            value.add_css_class("monospace");
        }
        if row.dimmed {
            value.add_css_class("dim-label");
        }
        widget.add_suffix(&value);
    }
    if let Some(link) = &row.link {
        widget.add_suffix(&link_icon(link));
    }
    if let Some(help) = row.help {
        widget.add_suffix(&help_icon(help, "What this means, and what to do"));
    }
    if let Some(tooltip) = &row.tooltip {
        widget.set_tooltip_text(Some(tooltip));
    }
    widget
}

/// A small icon that opens a page of documentation in the browser.
pub fn link_icon(link: &str) -> gtk::LinkButton {
    let button = gtk::LinkButton::builder()
        .uri(link)
        // the arrow out of a box that marks a link to a page outside the program
        .icon_name("adw-external-link-symbolic")
        .tooltip_text(format!("Read more: {link}"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    name_icon_button(&button, "Read more");
    button
}

/// "Troubleshooting": opens the section of the troubleshooting page about something, in the
/// browser, through the desktop portal where there is one.
fn help_button(section: &str) -> gtk::LinkButton {
    let link = view::troubleshooting(section);
    gtk::LinkButton::builder()
        .uri(&link)
        .label("Troubleshooting")
        .tooltip_text(&link)
        .valign(gtk::Align::Center)
        .build()
}

/// The same as a small icon, for a row that is not about a problem as such.
fn help_icon(section: &str, tooltip: &str) -> gtk::LinkButton {
    let button = gtk::LinkButton::builder()
        .uri(view::troubleshooting(section))
        .icon_name("help-about-symbolic")
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    name_icon_button(&button, tooltip);
    button
}

fn pill_widget(pill: &Pill) -> gtk::Label {
    gtk::Label::builder()
        .label(&pill.text)
        .valign(gtk::Align::Center)
        .css_classes([
            "gc-pill",
            match pill.tone {
                Tone::Active => "active",
                Tone::Good => "good",
                Tone::Neutral => "neutral",
                Tone::Warning => "warning",
            },
        ])
        .build()
}

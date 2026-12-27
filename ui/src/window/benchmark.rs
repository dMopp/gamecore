//! The Benchmark page: MangoHud, a measurement to start and follow, the results so far.
//!
//! What it shows is worked out in `gamecore_ui::bench` (and tested there); this only turns it
//! into widgets. A measurement is the `gamecore measure` command, run by `backend::Measurement`
//! as the user who plays; MangoHud's file is changed by `gamecore_ui::mangohud`, in this
//! process, only on a click and after the dialog has shown which lines change.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

use adw::prelude::*;
use gamecore_ui::backend::{Measurement, Measuring};
use gamecore_ui::bench::{
    self, BenchPage, Ended, FileCard, MangoCard, RecordId, Run, SettingChoice, Side,
};
use gamecore_ui::mangohud::{self, Change, Target};
use gamecore_ui::protocol::CallError;
use gamecore_ui::view::Editing;
use gtk::glib;

use super::look;

use super::{button_box, button_row, empty_row, link_icon, pill_widget, plain_row, row_widget, Ui};

/// What the user chose in the form; it outlives a rebuild of the page.
#[derive(Debug, Clone)]
pub(super) struct Selection {
    game: Option<String>,
    setting: Option<String>,
    a: Option<String>,
    b: Option<String>,
    rounds: u32,
}

impl Default for Selection {
    fn default() -> Selection {
        Selection {
            game: None,
            setting: None,
            a: None,
            b: None,
            rounds: 4,
        }
    }
}

/// The page's own state, beside what the daemon says.
#[derive(Default)]
pub(super) struct State {
    selection: RefCell<Selection>,
    running: RefCell<Option<Rc<Running>>>,
}

impl State {
    /// Stop a running measurement, as Ctrl+C would; the window is closing.
    pub(super) fn stop(&self) {
        if let Some(running) = self.running.borrow().as_ref() {
            running.measurement.stop();
        }
    }
}

/// A measurement the window started, and the widgets that follow it.
pub(super) struct Running {
    run: RefCell<Run>,
    measurement: Measurement,
    group: adw::PreferencesGroup,
    status: adw::ActionRow,
    /// Shown once the first stretch ran at a steady frame rate.
    capped: adw::ActionRow,
    progress: gtk::ProgressBar,
    output: gtk::TextBuffer,
    cancel: gtk::Button,
    /// When the current stretch began, for the progress between two lines.
    began: Cell<Instant>,
    /// When the command printed its last line.
    said: Cell<Instant>,
    /// The key that starts MangoHud's log.
    key: String,
}

impl Running {
    fn take(&self, line: &str) {
        self.said.set(Instant::now());
        let done = self.run.borrow().done;
        self.run.borrow_mut().take(line);
        if self.run.borrow().done != done || line.starts_with("Measuring ") {
            self.began.set(Instant::now());
        }
        let mut end = self.output.end_iter();
        self.output.insert(&mut end, &format!("{line}\n"));
        if let Some(note) = &self.run.borrow().capped {
            self.capped.set_subtitle(note);
            self.capped.set_visible(true);
        }
        self.tick();
    }

    fn tick(&self) {
        let run = self.run.borrow();
        if let Some(left) = run.countdown_left(self.said.get().elapsed().as_secs_f64()) {
            self.status.set_title(&format!(
                "Starting in {left} \u{2026} switch to the game. Nothing is switched or logged \
                 before; Cancel stops it."
            ));
            self.progress.pulse();
            self.progress.set_text(Some("Countdown"));
            return;
        }
        self.status.set_title(&run.status(&self.key));
        let fraction = run.fraction(self.began.get().elapsed().as_secs_f64());
        if run.phase == bench::Phase::Measuring {
            self.progress.set_fraction(fraction);
            self.progress.set_text(Some(&format!(
                "{} of {} stretches",
                run.done,
                run.stretches()
            )));
        } else {
            self.progress.pulse();
            self.progress.set_text(Some("Not started yet"));
        }
    }
}

fn combo(title: &str, items: &[String]) -> adw::ComboRow {
    let names: Vec<&str> = items.iter().map(String::as_str).collect();
    adw::ComboRow::builder()
        .title(title)
        .use_markup(false)
        .model(&gtk::StringList::new(&names))
        .build()
}

fn select(row: &adw::ComboRow, items: &[String], wanted: Option<&str>, fallback: &str) {
    let at = wanted
        .and_then(|wanted| items.iter().position(|item| item == wanted))
        .or_else(|| items.iter().position(|item| item == fallback))
        .unwrap_or(0);
    row.set_selected(at as u32);
}

/// The values of a setting in the rows A and B, with what was chosen before, else its defaults.
fn fill(a: &adw::ComboRow, b: &adw::ComboRow, choice: &SettingChoice, chosen: &Selection) {
    let model = gtk::StringList::new(&choice.values.iter().map(String::as_str).collect::<Vec<_>>());
    a.set_model(Some(&model));
    b.set_model(Some(&model));
    let same = chosen.setting.as_deref() == Some(choice.name.as_str());
    select(
        a,
        &choice.values,
        chosen.a.as_deref().filter(|_| same),
        &choice.a,
    );
    select(
        b,
        &choice.values,
        chosen.b.as_deref().filter(|_| same),
        &choice.b,
    );
}

fn picked<'a>(row: &adw::ComboRow, items: &'a [String]) -> Option<&'a String> {
    items.get(row.selected() as usize)
}

fn guide_button(section: &str) -> gtk::Button {
    gtk::Button::builder()
        .label("Guide")
        .tooltip_text(bench::guide(section))
        .valign(gtk::Align::Center)
        .build()
}

impl Ui {
    /// The page's groups: MangoHud, the measurement (the form, or the one running), results.
    pub(super) fn bench_groups(
        self: &Rc<Self>,
        page: &BenchPage,
        editing: &Editing,
    ) -> Vec<adw::PreferencesGroup> {
        let measure = match self.bench_state.running.borrow().as_ref() {
            Some(running) => running.group.clone(),
            None => self.measure_group(page),
        };
        // the newest result first, as frame rates; without one, whether a measurement can start
        let figures = match page.results.first().filter(|card| !card.bars.is_empty()) {
            Some(card) => self.result_top(card),
            None => self.start_top(page),
        };
        let mut groups = vec![figures];
        groups.extend(self.mangohud_groups(&page.mangohud));
        groups.push(measure);
        groups.push(self.results_group(page, editing));
        groups
    }

    /// The newest result on a stage: what came out, and under it the frame rates of the better
    /// value against the other's. In the accent only where one measured better.
    fn result_top(self: &Rc<Self>, card: &bench::ResultCard) -> adw::PreferencesGroup {
        let words = super::livery::words(
            &card.headline,
            &format!("{} \u{00b7} {}", card.title, card.subtitle),
        );
        let lanes: Vec<super::livery::Lane> = card
            .bars
            .iter()
            .map(|pair| {
                let (title, a, b) = pair.rates();
                // the winner's figures, or without one those of B, the value tried
                let first = card.winner.as_ref() == Some(&pair.a.0);
                let ((rate, side), (against, other)) = if first {
                    ((a, &pair.a), (b, &pair.b))
                } else {
                    ((b, &pair.b), (a, &pair.a))
                };
                super::livery::Lane {
                    title: format!("{title}, {}", side.0),
                    value: format!("{rate:.0} FPS"),
                    note: format!("{against:.0} FPS with {}", other.0),
                    more: format!("{:.2} ms against {:.2} ms", side.1, other.1),
                    tuned: card.winner.is_some(),
                }
            })
            .collect();
        // by how much, and how sure that is
        if !card.summary.is_empty() {
            words.append(
                &gtk::Label::builder()
                    .label(&card.summary)
                    .xalign(0.0)
                    .wrap(true)
                    .max_width_chars(80)
                    .build(),
            );
        }
        let stage = super::livery::stage(
            &words,
            super::livery::Beside::games_or(super::stage_art(&card.id.game, &card.game), || {
                super::livery::Beside::Stripes
            }),
        );
        super::top_group(&stage, &[super::livery::strip(&lanes, None).upcast()])
    }

    /// The top of the page before the first result: what is needed, and whether it is there.
    fn start_top(self: &Rc<Self>, page: &BenchPage) -> adw::PreferencesGroup {
        let measuring = self.bench_state.running.borrow().is_some();
        let words = if measuring {
            super::livery::words("Measuring", "The result shows here when it is done.")
        } else {
            super::livery::words(
                "No measurement yet",
                "Try two values of a setting in the running game and see which one gives more \
                 frames.",
            )
        };
        let installed = &page.mangohud.installed;
        let lane = |title: &str, value: String, note: &str| super::livery::Lane {
            title: title.to_string(),
            value,
            note: note.to_string(),
            ..super::livery::Lane::default()
        };
        let lanes = [
            lane(
                "MangoHud",
                installed
                    .pill
                    .as_ref()
                    .map(|pill| pill.text.clone())
                    .unwrap_or_else(|| installed.value.clone()),
                "logs the frame times",
            ),
            lane(
                "Game",
                match page.games.as_slice() {
                    [] => "None running".to_string(),
                    [(_, name)] => name.clone(),
                    games => format!("{} running", games.len()),
                },
                "the one that is measured",
            ),
            lane(
                "Measuring",
                if measuring {
                    "Running".to_string()
                } else if page.blocked.is_some() {
                    "Not now".to_string()
                } else {
                    "Ready".to_string()
                },
                match page.blocked.as_deref() {
                    _ if measuring => "follow it below",
                    Some(why) => why,
                    None => "start it below",
                },
            ),
        ];
        let stage = super::livery::stage(&words, super::livery::Beside::Stripes);
        super::top_group(&stage, &[super::livery::strip(&lanes, None).upcast()])
    }

    /// Build the page again from what was shown last: a measurement began or ended.
    fn refresh_bench(self: &Rc<Self>) {
        let shown = self
            .shown
            .borrow()
            .as_ref()
            .map(|pages| (pages.bench.clone(), pages.profiles.editing.clone()));
        if let Some((page, editing)) = shown {
            self.bench.set(self.bench_groups(&page, &editing));
        }
    }

    fn guide_link(self: &Rc<Self>, section: &'static str) -> gtk::Button {
        let button = guide_button(section);
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_| ui.open_link(&bench::guide(section))
        ));
        button
    }

    fn copy_button(&self, line: &str) -> gtk::Button {
        let copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text("Copy to the clipboard")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        crate::window::name_icon_button(&copy, "Copy to the clipboard");
        let (line, toasts) = (line.to_string(), self.shared.toasts.clone());
        copy.connect_clicked(move |button| {
            button.clipboard().set_text(&line);
            toasts.add_toast(adw::Toast::new("Copied"));
        });
        copy
    }

    // --- MangoHud --------------------------------------------------------------------------

    /// MangoHud: whether it is there and how to turn it on, then one group per file.
    fn mangohud_groups(self: &Rc<Self>, card: &MangoCard) -> Vec<adw::PreferencesGroup> {
        let group = adw::PreferencesGroup::builder()
            .title("MangoHud")
            .description(
                "A measurement reads the frame times MangoHud logs while the game runs. \
                 MangoHud is a program of its own; GameCore only uses its log.",
            )
            .build();
        group.set_header_suffix(Some(&self.guide_link("")));
        group.add(&row_widget(&card.installed));
        if let Some(line) = &card.install {
            group.add(&self.copy_row("Install it", line));
        }
        if let Some(flatpak) = &card.flatpak {
            group.add(&row_widget(flatpak));
        }
        if let Some(line) = &card.flatpak_install {
            group.add(&self.copy_row("Install the extension", line));
        }
        for (place, line) in &card.launch {
            let on = adw::ActionRow::builder()
                .title(format!("Turn it on in the game: {place}"))
                .subtitle(format!(
                    "Put \u{201c}{line}\u{201d} into the game's launch options. Lutris, Heroic \
                     and other launchers have a switch of their own (see the guide). The overlay \
                     in the game shows that it runs."
                ))
                .use_markup(false)
                .build();
            on.add_suffix(&self.copy_button(line));
            on.add_suffix(&link_icon(&bench::guide(bench::section::TURN_IT_ON)));
            group.add(&on);
        }
        let mut groups = vec![group];
        for file in &card.files {
            groups.push(self.file_group(file));
        }
        groups
    }

    fn copy_row(&self, title: &str, line: &str) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(line)
            .use_markup(false)
            .subtitle_selectable(true)
            .css_classes(["property", "monospace"])
            .build();
        row.add_suffix(&self.copy_button(line));
        row
    }

    /// One of MangoHud's files: what it says, and setting it up or undoing that.
    fn file_group(self: &Rc<Self>, card: &FileCard) -> adw::PreferencesGroup {
        let home = self
            .snapshot
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.bench.mangohud.home.clone())
            .unwrap_or_default();
        let card_home = |text: &str| mangohud::tilde(text, &home);
        let group = adw::PreferencesGroup::builder()
            .title(&card.title)
            .description(&card.reader)
            .build();
        let settings = adw::ExpanderRow::builder()
            .title("Its settings for logging")
            .subtitle(&card.file)
            .use_markup(false)
            .build();
        if !card.read {
            settings.add_suffix(&pill_widget(&gamecore_ui::view::Pill {
                text: "Not read now".to_string(),
                tone: gamecore_ui::view::Tone::Neutral,
            }));
        }
        for row in &card.settings {
            settings.add_row(&row_widget(row));
        }
        if let Some(note) = &card.others {
            settings.add_row(&plain_row("Files of single games", note));
        }
        self.remember_expansion(&settings, &format!("bench-mangohud-{:?}", card.target));
        group.add(&settings);

        let ready = card.changes.is_empty();
        let row = match (&card.refused, ready) {
            (Some(refused), _) => plain_row(
                "Not set up by the window",
                &format!("The window does not change the file: {refused}."),
            ),
            (None, true) => plain_row(
                "Ready for measuring",
                &format!(
                    "Every frame is logged; start the log with {} in the game. \u{201c}Set \
                     up\u{201d} can also make it start by itself.",
                    card.key
                ),
            ),
            (None, false) => plain_row(
                "Set up for measuring",
                &format!(
                    "{} to change: {}. Nothing is changed without your click; you see the \
                     lines first, and it can be undone.",
                    match card.changes.len() {
                        1 => "One line".to_string(),
                        n => format!("{n} lines"),
                    },
                    card.changes
                        .iter()
                        .map(|change| card_home(&change.line()))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
        };
        let target = card.target;
        if card.refused.is_none() {
            row.add_suffix(&pill_widget(&gamecore_ui::view::Pill {
                text: if ready { "Ready" } else { "Not set up" }.to_string(),
                tone: if ready {
                    gamecore_ui::view::Tone::Good
                } else {
                    gamecore_ui::view::Tone::Warning
                },
            }));
            let set_up = gtk::Button::builder()
                .label("Set up\u{2026}")
                .valign(gtk::Align::Center)
                .build();
            if !ready && card.read {
                set_up.add_css_class("suggested-action");
            }
            set_up.connect_clicked(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_| ui.set_up_mangohud(target)
            ));
            row.add_suffix(&set_up);
        }
        group.add(&row);

        if let Some(undo) = &card.undo {
            let row = plain_row("Undo the set-up", undo);
            let button = gtk::Button::builder()
                .label("Undo\u{2026}")
                .valign(gtk::Align::Center)
                .build();
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_| ui.undo_mangohud(target)
            ));
            row.add_suffix(&button);
            group.add(&row);
        }
        group
    }

    /// Where one of MangoHud's files is and what it says now, as last read.
    fn mangohud_now(&self, target: Target) -> Option<(mangohud::Places, Option<String>, bool)> {
        let snapshot = self.snapshot.borrow();
        let local = &snapshot.as_ref()?.bench;
        let found = local.found(target)?;
        Some((
            local.places.as_ref()?.of(target)?.clone(),
            found.text.clone(),
            found.record.is_some(),
        ))
    }

    /// Show which lines change in which file, then change them on "Change".
    fn set_up_mangohud(self: &Rc<Self>, target: Target) {
        let Some((places, text, recorded)) = self.mangohud_now(target) else {
            self.toast("There is no home directory to find MangoHud's settings in.");
            return;
        };
        let home = places.home.clone();
        let file = mangohud::tilde(&places.file().display().to_string(), &home);
        // Flatpak Steam switches from its own file to this one once the folder exists
        let takes_over =
            places.target == Target::Host && places.sandbox.is_some() && !places.dir.is_dir();
        let describe = {
            let (text, places) = (text.clone(), places.clone());
            move |autostart: bool| -> (Vec<Change>, String) {
                let changes =
                    mangohud::changes(text.as_deref().unwrap_or_default(), &places.logs, autostart);
                if changes.is_empty() {
                    return (
                        changes,
                        format!("{file} has what a measurement needs; nothing has to change."),
                    );
                }
                let lines: Vec<String> = changes
                    .iter()
                    .map(|change| {
                        let line = mangohud::tilde(&change.line(), &home);
                        format!("\u{2022} {line}\n   ({})", change.why)
                    })
                    .collect();
                let copy = match (&text, recorded) {
                    (None, _) => "There is no such file yet: GameCore creates it, and Undo \
                                  removes it again."
                        .to_string(),
                    (Some(_), false) => format!(
                        "First the file as it is now is copied to {}{} next to it; Undo puts \
                         it back.",
                        mangohud::FILE_NAME,
                        mangohud::BACKUP_SUFFIX
                    ),
                    (Some(_), true) => format!(
                        "The copy made at the first set-up ({}{}) stays; Undo puts it back.",
                        mangohud::FILE_NAME,
                        mangohud::BACKUP_SUFFIX
                    ),
                };
                let new = mangohud::apply(text.as_deref().unwrap_or_default(), &changes);
                let folder = mangohud::log_folder(&new, &home);
                let mut folders = mangohud::tilde(&folder.display().to_string(), &home);
                if let Some(there) = places
                    .sandbox
                    .as_ref()
                    .map(|steam| steam.on_host(&folder, &home))
                    .filter(|there| *there != folder)
                {
                    folders.push_str(&format!(
                        ", and {}, where a game in Flatpak Steam writes it",
                        mangohud::tilde(&there.display().to_string(), &home)
                    ));
                }
                let flatpak = if takes_over {
                    "\n\nFlatpak Steam then reads this file instead of its own: it gets this \
                     folder once it exists (its permission xdg-config/MangoHud)."
                } else {
                    ""
                };
                (
                    changes,
                    format!(
                        "GameCore writes these lines into {file}, as you; every other line of \
                         the file stays as it is.\n\n{}\n\n{copy} The folder for the logs \
                         ({folders}) is created if it is missing.{flatpak}",
                        lines.join("\n")
                    ),
                )
            }
        };
        let (changes, body) = describe(false);
        let changes = Rc::new(RefCell::new(changes));
        let dialog = adw::AlertDialog::new(Some("Change MangoHud's settings?"), Some(&body));
        dialog.set_body_use_markup(false);
        let autostart = gtk::CheckButton::new();
        autostart.set_child(Some(
            &gtk::Label::builder()
                .label(
                    "Also start the log by itself, a second after a game starts \
                     (autostart_log=1): no key to press, but then every game started with \
                     MangoHud writes a log.",
                )
                .wrap(true)
                .xalign(0.0)
                .build(),
        ));
        dialog.set_extra_child(Some(&autostart));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("change", "Change");
        dialog.set_response_appearance("change", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("change", !changes.borrow().is_empty());
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        autostart.connect_toggled(glib::clone!(
            #[weak]
            dialog,
            #[strong]
            changes,
            move |check| {
                let (now, body) = describe(check.is_active());
                dialog.set_body(&body);
                dialog.set_response_enabled("change", !now.is_empty());
                *changes.borrow_mut() = now;
            }
        ));
        dialog.connect_response(
            Some("change"),
            glib::clone!(
                #[strong(rename_to = ui)]
                self,
                move |_, _| match mangohud::set_up(&places, text.as_deref(), &changes.borrow()) {
                    Ok(done) => {
                        ui.toast(match done.backup {
                            Some(_) => {
                                "MangoHud's settings changed; the old file is kept beside it"
                            }
                            None => "MangoHud's settings changed",
                        });
                        ui.shared.worker.ask();
                    }
                    Err(error) => ui.report(
                        "MangoHud's settings were not changed",
                        &CallError::Broken(error),
                    ),
                }
            ),
        );
        dialog.present(Some(&self.window));
    }

    fn undo_mangohud(self: &Rc<Self>, target: Target) {
        let Some((places, _, _)) = self.mangohud_now(target) else {
            return;
        };
        let Some(plan) = mangohud::undo_plan(&places) else {
            self.toast("There is nothing to undo.");
            return;
        };
        let path =
            |path: &std::path::Path| mangohud::tilde(&path.display().to_string(), &places.home);
        let mut body = match &plan.restore {
            Some(backup) => format!(
                "{} is put back as it was before GameCore changed it, from {}.",
                path(&plan.file),
                path(backup)
            ),
            None => format!("{} is removed: GameCore created it.", path(&plan.file)),
        };
        if plan.changed_since {
            body.push_str(
                "\n\nThe file was changed after GameCore wrote it (by hand, or by MangoJuice): \
                 those changes go as well.",
            );
        }
        body.push_str("\n\nThe folder of the logs and the logs in it stay.");
        let dialog = adw::AlertDialog::new(Some("Undo the set-up of MangoHud?"), Some(&body));
        dialog.set_body_use_markup(false);
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("undo", "Undo");
        dialog.set_response_appearance("undo", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.connect_response(
            Some("undo"),
            glib::clone!(
                #[strong(rename_to = ui)]
                self,
                move |_, _| {
                    match mangohud::undo(&places) {
                        Ok(_) => ui.toast("MangoHud's settings are as they were"),
                        Err(error) => ui.report("Nothing was undone", &CallError::Broken(error)),
                    }
                    ui.shared.worker.ask();
                }
            ),
        );
        dialog.present(Some(&self.window));
    }

    // --- The measurement -------------------------------------------------------------------

    fn measure_group(self: &Rc<Self>, page: &BenchPage) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Measure")
            .description(
                "Switches one setting of the running game back and forth, round after round, \
                 and compares MangoHud's frame times. Nothing is changed for good: the game \
                 has its profile again afterwards, and a result goes into its profile only \
                 when you put it there.",
            )
            .build();
        group.set_header_suffix(Some(&self.guide_link(bench::section::MEASURE)));
        if let Some(reason) = &page.blocked {
            let row = plain_row("Not now", reason);
            row.add_prefix(&gtk::Image::from_icon_name("dialog-information-symbolic"));
            group.add(&row);
        }
        if page.settings.is_empty() {
            group.add(&empty_row(
                "Nothing to measure",
                "No setting GameCore could switch does something on this machine.",
            ));
            return group;
        }
        let chosen = self.bench_state.selection.borrow().clone();
        let keys: Vec<String> = page.games.iter().map(|(key, _)| key.clone()).collect();
        let names: Vec<String> = page.games.iter().map(|(_, name)| name.clone()).collect();
        let game = combo("Game", &names);
        select(&game, &keys, chosen.game.as_deref(), "");
        game.set_sensitive(!keys.is_empty());

        let settings = Rc::new(page.settings.clone());
        let titles: Vec<String> = settings
            .iter()
            .map(|choice| {
                if choice.title == choice.name {
                    choice.name.clone()
                } else {
                    format!("{} ({})", choice.title, choice.name)
                }
            })
            .collect();
        let names_of_settings: Vec<String> = settings.iter().map(|c| c.name.clone()).collect();
        let setting = combo("Setting", &titles);
        select(&setting, &names_of_settings, chosen.setting.as_deref(), "");
        let a = combo("Value A", &[]);
        let b = combo("Value B", &[]);
        a.set_subtitle("Measured first in the first round");
        if let Some(choice) = settings.get(setting.selected() as usize) {
            fill(&a, &b, choice, &chosen);
        }
        let rounds = adw::SpinRow::with_range(2.0, 10.0, 1.0);
        rounds.set_title("Rounds");
        rounds.set_value(f64::from(chosen.rounds.clamp(2, 10)));
        let length = |rounds: f64| {
            format!(
                "Each round runs A and B for 40 s each (10 s to settle, 30 s measured): about \
                 {} once MangoHud logs.",
                bench::length_text(rounds as usize, 10, 30)
            )
        };
        rounds.set_subtitle(&length(rounds.value()));
        for row in [&game, &setting, &a, &b] {
            group.add(row);
        }
        group.add(&rounds);

        let hint = plain_row(
            "Before you start",
            "Have the game running with MangoHud and stand still at one place (or let the \
             game's own benchmark loop); switch off a frame-rate limit and V-Sync. Then start \
             here: the page counts 5 seconds down before anything happens, time to go back to \
             the game; leave it alone then. The page says if MangoHud's log needs a key.",
        );
        hint.add_prefix(&gtk::Image::from_icon_name("dialog-information-symbolic"));
        group.add(&hint);

        let buttons = button_box();
        let start = gtk::Button::builder()
            .label("Start measuring")
            .css_classes(["suggested-action"])
            .build();
        buttons.append(&start);
        group.add(&button_row(&buttons));

        let blocked = page.blocked.is_some() || keys.is_empty();
        let update = Rc::new(glib::clone!(
            #[strong]
            settings,
            #[weak]
            game,
            #[weak]
            setting,
            #[weak]
            a,
            #[weak]
            b,
            #[weak]
            rounds,
            #[weak]
            start,
            #[weak(rename_to = ui)]
            self,
            #[strong]
            keys,
            move || {
                let choice = settings.get(setting.selected() as usize);
                let (value_a, value_b) = match choice {
                    Some(choice) => (picked(&a, &choice.values), picked(&b, &choice.values)),
                    None => (None, None),
                };
                *ui.bench_state.selection.borrow_mut() = Selection {
                    game: picked(&game, &keys).cloned(),
                    setting: choice.map(|c| c.name.clone()),
                    a: value_a.cloned(),
                    b: value_b.cloned(),
                    rounds: rounds.value() as u32,
                };
                let differ = value_a.is_some() && value_a != value_b;
                start.set_sensitive(!blocked && differ);
                start.set_tooltip_text(if differ {
                    None
                } else {
                    Some("A and B are the same value")
                });
            }
        ));
        setting.connect_selected_notify(glib::clone!(
            #[strong]
            settings,
            #[weak]
            a,
            #[weak]
            b,
            #[strong]
            update,
            #[weak(rename_to = ui)]
            self,
            move |setting| {
                if let Some(choice) = settings.get(setting.selected() as usize) {
                    let chosen = ui.bench_state.selection.borrow().clone();
                    fill(&a, &b, choice, &chosen);
                }
                update();
            }
        ));
        for row in [&game, &a, &b] {
            let update = update.clone();
            row.connect_selected_notify(move |_| update());
        }
        rounds.connect_value_notify(glib::clone!(
            #[strong]
            update,
            move |rounds| {
                rounds.set_subtitle(&length(rounds.value()));
                update();
            }
        ));
        update();
        start.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            #[strong]
            names,
            #[strong]
            keys,
            #[weak]
            game,
            move |_| {
                let chosen = ui.bench_state.selection.borrow().clone();
                let (Some(key), Some(setting), Some(a), Some(b)) =
                    (chosen.game, chosen.setting, chosen.a, chosen.b)
                else {
                    return;
                };
                let name = names
                    .get(game.selected() as usize)
                    .filter(|_| keys.get(game.selected() as usize) == Some(&key))
                    .cloned()
                    .unwrap_or_else(|| key.clone());
                ui.start_measurement(&key, &name, &setting, &a, &b, chosen.rounds);
            }
        ));
        group
    }

    fn start_measurement(
        self: &Rc<Self>,
        key: &str,
        name: &str,
        setting: &str,
        a: &str,
        b: &str,
        rounds: u32,
    ) {
        let args = bench::arguments(key, setting, a, b, rounds);
        let measurement = match self.shared.worker.measure(&args) {
            Ok(measurement) => measurement,
            Err(error) => {
                return self.report("The measurement did not start", &CallError::Broken(error))
            }
        };
        let run = Run::new(name, setting, a, b, rounds as usize);
        let group = adw::PreferencesGroup::builder()
            .title(format!("Measuring {name}"))
            .description(format!(
                "{setting} = {a} (A) against {b} (B), {rounds} rounds: about {} once MangoHud \
                 logs. Leave the game alone meanwhile. Cancel ends it at once; the game has its \
                 profile again either way.",
                run.length_text()
            ))
            .build();
        let status = adw::ActionRow::builder()
            .use_markup(false)
            .title_lines(0)
            .build();
        status.add_prefix(&gtk::Spinner::builder().spinning(true).build());
        group.add(&status);
        let capped = adw::ActionRow::builder()
            .title("A frame-rate limit or V-Sync?")
            .use_markup(false)
            .visible(false)
            .build();
        capped.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        group.add(&capped);
        let progress = gtk::ProgressBar::builder()
            .show_text(true)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        group.add(
            &gtk::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&progress)
                .build(),
        );
        let output = gtk::TextBuffer::new(None);
        let view = gtk::TextView::builder()
            .buffer(&output)
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .build();
        let lines = adw::ExpanderRow::builder()
            .title("What gamecore measure says")
            .use_markup(false)
            .build();
        lines.add_row(
            &gtk::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(
                    &gtk::ScrolledWindow::builder()
                        .child(&view)
                        .hscrollbar_policy(gtk::PolicyType::Never)
                        .propagate_natural_height(true)
                        .max_content_height(240)
                        .build(),
                )
                .build(),
        );
        group.add(&lines);
        let buttons = button_box();
        let cancel = gtk::Button::builder()
            .label("Cancel")
            .css_classes(["destructive-action"])
            .build();
        buttons.append(&cancel);
        group.add(&button_row(&buttons));

        let key_to_press = self
            .snapshot
            .borrow()
            .as_ref()
            .map(|snapshot| mangohud::toggle_key(snapshot.bench.mangohud.text()))
            .unwrap_or_else(|| mangohud::DEFAULT_TOGGLE.to_string());
        let running = Rc::new(Running {
            run: RefCell::new(run),
            measurement,
            group,
            status,
            capped,
            progress,
            output,
            cancel: cancel.clone(),
            began: Cell::new(Instant::now()),
            said: Cell::new(Instant::now()),
            key: key_to_press,
        });
        running.tick();
        let weak = Rc::downgrade(&running);
        cancel.connect_clicked(glib::clone!(
            #[strong]
            weak,
            move |button| {
                if let Some(running) = weak.upgrade() {
                    running.measurement.stop();
                    button.set_sensitive(false);
                    button.set_label("Stopping\u{2026}");
                }
            }
        ));
        *self.bench_state.running.borrow_mut() = Some(running.clone());
        self.refresh_bench();

        let events = running.measurement.events.clone();
        let followed: Weak<Running> = Rc::downgrade(&running);
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = ui)]
            self,
            async move {
                while let Ok(event) = events.recv().await {
                    let Some(running) = followed.upgrade() else {
                        return;
                    };
                    match event {
                        Measuring::Line(line) => running.take(&line),
                        Measuring::Ended { code, stdout } => {
                            let ended = bench::ended(code, &stdout, &running.run.borrow().lines);
                            running.cancel.set_sensitive(false);
                            drop(running);
                            ui.measurement_ended(ended);
                            return;
                        }
                    }
                }
            }
        ));
        glib::timeout_add_seconds_local(1, move || match weak.upgrade() {
            Some(running) => {
                running.tick();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    fn measurement_ended(self: &Rc<Self>, ended: Ended) {
        *self.bench_state.running.borrow_mut() = None;
        self.refresh_bench();
        self.shared.worker.ask();
        match ended {
            Ended::Interrupted => {
                self.toast("Measurement stopped: nothing was saved, the game has its profile again")
            }
            Ended::Failed(why) => {
                self.report("The measurement did not finish", &CallError::Broken(why))
            }
            Ended::Done(record) => {
                let heading = match record.verdict {
                    bench::Verdict::Capped(_) => "The frame rate was held",
                    _ => "Measured",
                };
                let dialog = adw::AlertDialog::new(
                    Some(heading),
                    Some(&format!(
                        "{}\n\nThe result is kept on this page; the game has its profile again.",
                        record.summary
                    )),
                );
                dialog.set_body_use_markup(false);
                dialog.add_response("close", "Close");
                if record.winner().is_some() {
                    dialog.add_response("profile", "Put into the game profile\u{2026}");
                    dialog.set_response_appearance("profile", adw::ResponseAppearance::Suggested);
                    let allowed = matches!(
                        self.shown.borrow().as_ref().map(|p| &p.profiles.editing),
                        Some(Editing::Allowed)
                    );
                    dialog.set_response_enabled("profile", allowed);
                }
                dialog.set_close_response("close");
                let id = record.id();
                dialog.connect_response(
                    Some("profile"),
                    glib::clone!(
                        #[strong(rename_to = ui)]
                        self,
                        move |_, _| ui.put_into_profile(&id, Some(&record))
                    ),
                );
                dialog.present(Some(&self.window));
            }
        }
    }

    // --- Results ---------------------------------------------------------------------------

    fn results_group(
        self: &Rc<Self>,
        page: &BenchPage,
        editing: &Editing,
    ) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Results")
            .description(if page.results_file.is_empty() {
                "Newest first.".to_string()
            } else {
                format!("Newest first, kept in {}.", page.results_file)
            })
            .build();
        group.set_header_suffix(Some(&self.guide_link(bench::section::KEEP)));
        if let Some(error) = &page.results_error {
            let row = plain_row("The results could not be read", error);
            row.add_prefix(&gtk::Image::from_icon_name("dialog-error-symbolic"));
            group.add(&row);
            return group;
        }
        if page.results.is_empty() {
            group.add(&empty_row(
                "No measurement yet",
                "A measurement made here or with gamecore measure shows here when it is done.",
            ));
        }
        for card in &page.results {
            let expander = adw::ExpanderRow::builder()
                .title(&card.title)
                .subtitle(&card.subtitle)
                .use_markup(false)
                .build();
            if let Some(pill) = &card.pill {
                expander.add_suffix(&pill_widget(pill));
            }
            let summary = plain_row("Verdict", &card.summary);
            summary.set_subtitle_selectable(true);
            expander.add_row(&summary);
            // the frame times of A and B as bars, before the figures in words
            if !card.bars.is_empty() {
                let bars = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(16)
                    .margin_top(14)
                    .margin_bottom(14)
                    .margin_start(14)
                    .margin_end(14)
                    .build();
                for pair in &card.bars {
                    bars.append(&look::compare(
                        &pair.title,
                        (&pair.a.0, pair.a.1),
                        (&pair.b.0, pair.b.1),
                        pair.better.map(|side| usize::from(side == Side::B)),
                    ));
                }
                expander.add_row(
                    &gtk::ListBoxRow::builder()
                        .child(&bars)
                        .activatable(false)
                        .selectable(false)
                        .build(),
                );
            }
            for row in &card.rows {
                expander.add_row(&row_widget(row));
            }
            let buttons = button_box();
            if card.winner.is_some() {
                if card.in_profile {
                    buttons.append(
                        &gtk::Label::builder()
                            .label("The game's profile has it")
                            .css_classes(["dim-label"])
                            .build(),
                    );
                } else {
                    let id = card.id.clone();
                    buttons.append(&self.button(
                        "Put into the game profile\u{2026}",
                        editing,
                        move |ui| ui.put_into_profile(&id, None),
                    ));
                }
            }
            let id = card.id.clone();
            let delete = gtk::Button::builder().label("Delete").build();
            delete.add_css_class("destructive-action");
            delete.connect_clicked(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_| ui.delete_result(&id)
            ));
            buttons.append(&delete);
            expander.add_row(&button_row(&buttons));
            self.remember_expansion(
                &expander,
                &format!(
                    "bench-{}-{}-{}",
                    card.id.when, card.id.game, card.id.setting
                ),
            );
            group.add(&expander);
        }
        group
    }

    /// Open the editor on the game's profile with the value that measured better.
    fn put_into_profile(self: &Rc<Self>, id: &RecordId, record: Option<&bench::Record>) {
        let record = record.cloned().or_else(|| {
            let snapshot = self.snapshot.borrow();
            snapshot
                .as_ref()?
                .bench
                .records
                .as_ref()
                .ok()?
                .iter()
                .find(|record| &record.id() == id)
                .cloned()
        });
        let Some(record) = record else {
            self.toast("The measurement is gone.");
            return;
        };
        self.open_editor(move |list| bench::into_profile(&record, list).ok());
    }

    fn delete_result(self: &Rc<Self>, id: &RecordId) {
        let path = self
            .snapshot
            .borrow()
            .as_ref()
            .and_then(|snapshot| snapshot.bench.records_path.clone());
        let Some(path) = path else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some("Delete this measurement?"),
            Some(&format!(
                "{} of {}, measured {}. It is removed from {}; the game's profile stays as it is.",
                id.setting,
                id.game,
                bench::date_text(id.when),
                path.display()
            )),
        );
        dialog.set_body_use_markup(false);
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let id = id.clone();
        dialog.connect_response(
            Some("delete"),
            glib::clone!(
                #[strong(rename_to = ui)]
                self,
                move |_, _| {
                    match bench::forget(&path, &id) {
                        Ok(()) => ui.toast("Measurement deleted"),
                        Err(error) => ui.report("Nothing was deleted", &CallError::Broken(error)),
                    }
                    ui.shared.worker.ask();
                }
            ),
        );
        dialog.present(Some(&self.window));
    }
}

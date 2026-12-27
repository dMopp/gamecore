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
use gtk::{cairo, gdk, gio, glib};
use serde_json::{json, Value};

use crate::editor::{self, parse, Shared};

/// Panels, section labels, figures and the small drawings of the pages.
pub(crate) mod look;

/// The Benchmark page (build feature `measure`).
#[cfg(feature = "measure")]
mod benchmark;
mod cut;
mod livery;
pub(crate) use cut::lean;

/// How often the daemon is asked. A change of its status file, and every event it sends,
/// asks at once.
const REFRESH: Duration = Duration::from_secs(2);

/// The box the details beside a table are shown in.
fn details_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(12)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build()
}

/// What the details beside a table say about one of its lines: its state and all of its
/// remark, with its links.
fn row_details(details: &gtk::Box, row: &view::Row) {
    clear(details);
    details.append(&sheet_title(&row.title, row.pill.as_ref()));
    if !row.value.is_empty() {
        details.append(&look::pairs(&[(
            "Value".to_string(),
            row.value.clone(),
            String::new(),
        )]));
    }
    let text = [Some(row.subtitle.clone()), row.tooltip.clone()]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !text.is_empty() {
        details.append(&sheet_text(&text));
    }
    details.append(&sheet_links(row.link.as_deref(), row.help));
}

/// Empty `details` for what they show next.
fn clear(details: &gtk::Box) {
    while let Some(child) = details.first_child() {
        details.remove(&child);
    }
}

/// The head of a sheet: what it is about, large, and its state beside.
fn sheet_title(title: &str, pill: Option<&Pill>) -> gtk::Box {
    let head = gtk::Box::builder().spacing(10).build();
    head.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .css_classes(["title-3"])
            .build(),
    );
    if let Some(pill) = pill {
        head.append(&pill_widget(pill));
    }
    head
}

/// The words of a sheet: smaller, to be read when wanted.
fn sheet_text(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.0)
        .selectable(true)
        .css_classes(["gc-note"])
        .build()
}

/// The links at the foot of a sheet: read more, troubleshooting.
fn sheet_links(link: Option<&str>, help: Option<&str>) -> gtk::Box {
    let links = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(link) = link {
        links.append(&link_icon(link));
    }
    if let Some(help) = help {
        links.append(&help_button(help));
    }
    links
}

/// A card's name: at most two lines, broken only between words, else cut with "…" at its
/// end; all of it in the tooltip. `room` is the width the name has on the card.
fn card_name(name: &str, room: i32) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(name)
        .xalign(0.5)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Word)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .tooltip_text(name)
        .build();
    // A word too wide for the line is broken inside, and only on the first line can that
    // happen: a later one starts the last line, which is cut with "…". So a first word too
    // wide makes the name one line, cut at its end. Measured once the label has its font.
    let first = name
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string();
    label.connect_realize(move |label| {
        let (width, _) = label.create_pango_layout(Some(&first)).pixel_size();
        if width > room {
            label.set_wrap(false);
            label.set_lines(1);
        }
    });
    label
}

/// A card's picture with its menu on its corner, so that the name below has the whole
/// width of the card and stands centred under it.
fn menu_on_picture(picture: &gtk::Widget, menu: &gtk::MenuButton) -> gtk::Overlay {
    menu.set_halign(gtk::Align::End);
    menu.set_valign(gtk::Align::Start);
    menu.set_margin_top(4);
    menu.set_margin_end(4);
    menu.add_css_class("osd");
    menu.add_css_class("circular");
    let overlay = gtk::Overlay::builder().child(picture).build();
    overlay.add_overlay(menu);
    overlay
}

/// The one dimmed line under the name on a small card: short, the whole of it in `tip`; in
/// the rare case it still does not fit (a very large font), cut at its end.
fn card_line_short(text: &str, tip: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(view::keep_numbers(text))
        .xalign(0.5)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .tooltip_text(tip)
        .css_classes(["dim-label", "caption"])
        .build()
}

/// The small dimmed lines under a card's name, one each: they wrap between words where the
/// card is narrow or the font large, and are never cut short.
fn card_lines(lines: &[String]) -> gtk::Box {
    let lines_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for line in lines {
        lines_box.append(
            &gtk::Label::builder()
                .label(view::keep_numbers(line))
                .xalign(0.5)
                .justify(gtk::Justification::Center)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::Word)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    lines_box
}

/// A running game's name without the key the daemon adds to it ("Name (Steam 123)",
/// "Name (wow.exe)"): the subtitle says what kind of game it is.
fn hero_name(card: &Card) -> String {
    [format!(" (Steam {})", card.id), format!(" ({})", card.id)]
        .iter()
        .find_map(|suffix| card.title.strip_suffix(suffix.as_str()))
        .unwrap_or(&card.title)
        .to_string()
}

/// A change that follows how narrow the window is, and what it belongs to; false once that is
/// gone.
type Adapting = (glib::WeakRef<glib::Object>, Box<dyn Fn(u8) -> bool>);

thread_local! {
    /// How narrow the window is: 0 very wide, the details may stay beside the content; 1 what
    /// belongs together stands side by side; 2 one below the other; 3 no room beside the words
    /// on a stage; 4 tables keep their main columns.
    static NARROW: Cell<u8> = const { Cell::new(0) };
    /// What changes with it, each as long as its widget lives.
    static ADAPTING: RefCell<Vec<Adapting>> = RefCell::new(Vec::new());
}

/// Have `change` follow how narrow the window is: now, and whenever that changes. It returns
/// false once what it changes is gone, and is forgotten with `of`.
fn adapt(of: &impl IsA<glib::Object>, change: impl Fn(u8) -> bool + 'static) {
    if change(NARROW.with(Cell::get)) {
        ADAPTING.with(|all| {
            let mut all = all.borrow_mut();
            // a page built anew leaves those of the old one behind
            all.retain(|(of, _)| of.upgrade().is_some());
            all.push((
                of.upcast_ref::<glib::Object>().downgrade(),
                Box::new(change),
            ));
        });
    }
}

fn set_narrow(level: u8) {
    NARROW.with(|narrow| narrow.set(level));
    // taken out while they run: a change may make widgets that adapt as well
    let all = ADAPTING.with(|all| std::mem::take(&mut *all.borrow_mut()));
    let kept: Vec<_> = all
        .into_iter()
        .filter(|(_, change)| change(level))
        .collect();
    ADAPTING.with(|all| {
        let mut all = all.borrow_mut();
        let added = std::mem::take(&mut *all);
        *all = kept;
        all.extend(added);
    });
}

/// From which narrowness on a column of a table is left out: what the details beside or
/// the tooltip say as well.
fn left_out_from(title: &str) -> u8 {
    match title {
        // the dimmed line says it already, the details say why
        "Note" | "Source" | "Kind" | "Profile key" | "Makes" => 4,
        _ => u8::MAX,
    }
}

/// The size of a game's card on the profiles page, large and small.
const POSTER: (i32, i32) = (190, 350);
const SMALL_POSTER: (i32, i32) = (120, 220);

/// What a menu entry or a shortcut does.
type WindowAction = fn(&Rc<Ui>);

/// A page whose groups are replaced when what it shows changes.
struct Page {
    /// The whole width of the window: lists and tables use it, as a file manager does.
    root: gtk::ScrolledWindow,
    column: gtk::Box,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl Page {
    fn new() -> Page {
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(28)
            .margin_bottom(28)
            .build();
        let root = gtk::ScrolledWindow::builder()
            .child(&column)
            .css_classes(["gc-page"])
            // what does not fit a narrow window scrolls rather than being cut off
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .build();
        // as high as the content would like to be, not as low as it can get: the pictures of
        // the games grow with their width
        if let Some(view) = root.child().and_downcast::<gtk::Viewport>() {
            view.set_vscroll_policy(gtk::ScrollablePolicy::Natural);
        }
        Page {
            root,
            column,
            groups: RefCell::new(Vec::new()),
        }
    }

    /// Keep the page where it is scrolled to while its content is replaced. The button just
    /// clicked goes with the old content; GTK then gives the focus to the first thing on the
    /// page that takes it, and would scroll up to that.
    fn stay(&self) {
        let Some(view) = self.root.child().and_downcast::<gtk::Viewport>() else {
            return;
        };
        if !self.root.is_mapped() || !view.is_scroll_to_focus() {
            return;
        }
        let at = self.root.vadjustment().value();
        view.set_scroll_to_focus(false);
        // the focus moves once the new content is laid out, in the frame after this
        let frames = Cell::new(0);
        self.root.add_tick_callback(move |root, _| {
            frames.set(frames.get() + 1);
            if frames.get() < 4 {
                return glib::ControlFlow::Continue;
            }
            // pictures and cards may have needed a frame to get their height back
            if frames.get() == 4 && root.vadjustment().value() < at {
                root.vadjustment().set_value(at);
            }
            view.set_scroll_to_focus(true);
            glib::ControlFlow::Break
        });
    }

    /// Replace what the page shows; it stays scrolled to where it is.
    fn set(&self, groups: Vec<adw::PreferencesGroup>) {
        self.stay();
        for group in self.groups.borrow().iter() {
            self.column.remove(group);
        }
        for (index, group) in groups.iter().enumerate() {
            // calm at first sight: section labels, the longer words behind an "i"
            look::quiet(group);
            // the stage reaches the edges of the page, everything else keeps off them
            if !group.has_css_class("gc-bleed") {
                group.set_margin_start(24);
                group.set_margin_end(24);
                group.set_margin_top(if index == 0 { 18 } else { 0 });
            }
            self.column.append(group);
        }
        *self.groups.borrow_mut() = groups;
    }
}

/// The wide picture of a game for a stage, if this machine has one.
fn stage_art(key: &str, name: &str) -> Vec<livery::Cover> {
    picture_path(key, name, gamecore_ui::art::Art::Hero)
        .map(|wide| livery::Cover {
            poster: wide.clone(),
            wide: Some(wide),
        })
        .into_iter()
        .collect()
}

/// The pictures of games for a stage: of those this machine has any of.
fn stage_posters<'a>(games: impl Iterator<Item = (&'a String, &'a String)>) -> Vec<livery::Cover> {
    games
        .filter_map(|(key, name)| {
            let wide = picture_path(key, name, gamecore_ui::art::Art::Hero);
            let poster = picture_path(key, name, gamecore_ui::art::Art::Poster);
            Some(livery::Cover {
                poster: poster.or_else(|| wide.clone())?,
                wide,
            })
        })
        .collect()
}

/// The stage while no game runs: some of the games, others each time.
fn idle_stage(overview: &view::Overview) -> gtk::Overlay {
    let words = livery::words(
        "Next game?",
        &match overview
            .table
            .iter()
            .filter(|line| line.next.is_some())
            .count()
        {
            0 => "GameCore watches for games Steam starts and for programs your profiles name."
                .to_string(),
            1 => "One setting changes the moment it starts, unless it has a profile of its own."
                .to_string(),
            count => format!(
                "{count} settings change the moment it starts, unless it has a profile of its own."
            ),
        },
    );
    let hint = gtk::LinkButton::builder()
        .uri(view::troubleshooting(view::help::NONE_RECOGNISED))
        .label("A game is running but not shown?")
        .halign(gtk::Align::Start)
        .build();
    words.append(&hint);
    let games = overview.library.iter().map(|(key, name)| (key, name));
    livery::stage(
        &words,
        livery::Beside::some_of(stage_posters(games), || overview_cores(overview)),
    )
}

/// The CPUs beside the slab of the overview.
fn overview_cores(overview: &view::Overview) -> livery::Beside {
    livery::Beside::cores(overview.cpus, &overview.cores, overview.favoured.as_ref())
}

/// The top of the profiles page: how many there are, and some of the games, others
/// each time.
fn profiles_top(profiles: &view::Profiles) -> adw::PreferencesGroup {
    let count = |count: usize, one: &str, more: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {more}")),
    };
    let line = [
        count(profiles.games.len(), "game", "games"),
        count(profiles.regex.len(), "regex profile", "regex profiles"),
        count(
            profiles.detected.len(),
            "game without a profile",
            "games without a profile",
        ),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let known = profiles
        .table
        .iter()
        .filter(|line| !line.ignored)
        .map(|line| (&line.matches, &line.name));
    let seen = profiles.detected.iter().map(|line| (&line.key, &line.name));
    let stage = livery::stage(
        &livery::words("Profiles", &line),
        livery::Beside::some_of(stage_posters(known.chain(seen)), || livery::Beside::Stripes),
    );
    top_group(&stage, &[])
}

/// The top of a page as its first group: the stage and what belongs right under it.
fn top_group(stage: &gtk::Overlay, under: &[gtk::Widget]) -> adw::PreferencesGroup {
    let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
    whole.append(stage);
    for widget in under {
        whole.append(widget);
    }
    bleed(&whole)
}

/// A group from edge to edge of the page.
fn bleed(whole: &gtk::Box) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .css_classes(["gc-bleed"])
        .build();
    group.add(whole);
    group
}

/// Where the picture of a game is on this machine, if anywhere, looked up once: the sources
/// are files that do not change while the window is open, and a page of a hundred games would
/// read them a hundred times.
fn picture_path(key: &str, name: &str, art: gamecore_ui::art::Art) -> Option<std::path::PathBuf> {
    PICTURES.with(|known| {
        known
            .borrow_mut()
            .entry((
                key.to_string(),
                name.to_string(),
                art == gamecore_ui::art::Art::Hero,
            ))
            .or_insert_with(|| gamecore_ui::art::picture_here(key, name, art))
            .clone()
    })
}

/// The picture of a game at the slant of the livery: Steam's, the user's own, or its initials
/// where this machine has none. `width` is that of its foot; at the top it leans out to the
/// right by `lean(height)`.
pub(crate) fn game_picture(key: &str, name: &str, width: i32, height: i32) -> gtk::Widget {
    let cut = cut::Cut::new(name, initials(name), width, height);
    if let Some(found) = picture_path(key, name, gamecore_ui::art::Art::Poster) {
        // made before: at once; else the card is there now and its picture follows, so that a
        // page of a hundred games opens without waiting for a hundred pictures
        let known =
            TEXTURES.with(|made| made.borrow().get(&(found.clone(), width, height)).cloned());
        match known {
            Some(texture) => cut.set_picture(&texture),
            None => load_later(&cut, found, width, height),
        }
    }
    cut.upcast()
}

thread_local! {
    /// Where each game's picture is, by key, name and whether the wide one.
    static PICTURES: RefCell<std::collections::HashMap<(String, String, bool), Option<std::path::PathBuf>>> =
        RefCell::new(std::collections::HashMap::new());
    /// The pictures cut and scaled for a card, by file and size.
    static TEXTURES: RefCell<std::collections::HashMap<(std::path::PathBuf, i32, i32), gtk::gdk::Texture>> =
        RefCell::new(std::collections::HashMap::new());
}

/// A picture still to be made: the card waiting for it, the file and the size.
type Waiting = (glib::WeakRef<cut::Cut>, std::path::PathBuf, i32, i32);

thread_local! {
    /// Pictures still to be made, the first asked for first.
    static WAITING: RefCell<std::collections::VecDeque<Waiting>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
}

/// Give the system back what building a page and making its pictures took, once the window has
/// come to rest: the allocator keeps all of it otherwise.
fn give_back_memory() {
    thread_local! {
        static WAITS: Cell<bool> = const { Cell::new(false) };
    }
    if WAITS.replace(true) {
        return;
    }
    glib::timeout_add_local_once(Duration::from_secs(2), || {
        WAITS.set(false);
        #[cfg(target_env = "gnu")]
        // SAFETY: malloc_trim(3) may be called at any time; it touches free memory only.
        unsafe {
            libc::malloc_trim(0);
        }
    });
}

/// Make the picture for `picture` when the window has time, a few at a time.
fn load_later(picture: &cut::Cut, path: std::path::PathBuf, width: i32, height: i32) {
    let idle = WAITING.with(|waiting| {
        let mut waiting = waiting.borrow_mut();
        waiting.push_back((picture.downgrade(), path, width, height));
        waiting.len() == 1
    });
    if !idle {
        return;
    }
    glib::idle_add_local(|| {
        for _ in 0..6 {
            let Some((picture, path, width, height)) =
                WAITING.with(|waiting| waiting.borrow_mut().pop_front())
            else {
                give_back_memory();
                return glib::ControlFlow::Break;
            };
            // a card already gone needs no picture
            let Some(picture) = picture.upgrade() else {
                continue;
            };
            let known =
                TEXTURES.with(|made| made.borrow().get(&(path.clone(), width, height)).cloned());
            let texture = known.or_else(|| {
                let texture = cut_to(&path, width, height)?;
                TEXTURES.with(|made| {
                    made.borrow_mut()
                        .insert((path.clone(), width, height), texture.clone())
                });
                Some(texture)
            });
            if let Some(texture) = texture {
                picture.set_picture(&texture);
            }
        }
        if WAITING.with(|waiting| waiting.borrow().is_empty()) {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// The last button in `inside` with this label, one in a menu as well.
fn last_button(inside: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    let mut child = inside.last_child();
    while let Some(widget) = child {
        if let Some(found) = last_button(&widget, label) {
            return Some(found);
        }
        child = widget.prev_sibling();
    }
    inside
        .downcast_ref::<gtk::Button>()
        .filter(|button| button.label().as_deref() == Some(label))
        .cloned()
}

/// Forget the pictures found and made: one of them changed.
fn forget_pictures() {
    PICTURES.with(|known| known.borrow_mut().clear());
    TEXTURES.with(|made| made.borrow_mut().clear());
    livery::forget_pictures();
}

/// How many pixels of the sharpest screen one of the window's takes, at most two: a picture
/// made for more than the screens show would only take memory.
fn sharpness() -> i32 {
    let Some(display) = gdk::Display::default() else {
        return 1;
    };
    let monitors = display.monitors();
    (0..monitors.n_items())
        .filter_map(|index| monitors.item(index).and_downcast::<gdk::Monitor>())
        .map(|monitor| monitor.scale_factor())
        .max()
        .unwrap_or(1)
        .clamp(1, 2)
}

/// The picture in the file cut to the shape `width`×`height`, from its middle, as sharp as the
/// screens are: whatever shape the file has - Steam's poster, a wide header, a
/// square one of the user's -, every card is the same shape and size.
fn cut_to(path: &std::path::Path, width: i32, height: i32) -> Option<gtk::gdk::Texture> {
    if width <= 0 || height <= 0 {
        return None;
    }
    // it leans, and has to cover what it leans over
    let width = width + lean(height);
    let sharp = sharpness();
    // decoded no larger than the card needs: a JPEG is read at a fraction of its size
    let (_, file_w, file_h) = gtk::gdk_pixbuf::Pixbuf::file_info(path)?;
    let (_, _, piece_w, piece_h) = gamecore_ui::art::cover_piece(file_w, file_h, width, height);
    let scale = (f64::from(width * sharp) / f64::from(piece_w.max(1)))
        .max(f64::from(height * sharp) / f64::from(piece_h.max(1)))
        .min(1.0);
    let full = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        (f64::from(file_w) * scale).ceil() as i32,
        (f64::from(file_h) * scale).ceil() as i32,
        true,
    )
    .ok()?;
    if full.width() <= 0 || full.height() <= 0 {
        return None;
    }
    let (x, y, cut_w, cut_h) =
        gamecore_ui::art::cover_piece(full.width(), full.height(), width, height);
    let piece = full.new_subpixbuf(x, y, cut_w, cut_h);
    // never larger than what the file has: more would take memory and show nothing more
    let (wide, high) = if cut_w < width * sharp {
        (cut_w, cut_h)
    } else {
        (width * sharp, height * sharp)
    };
    let scaled = piece.scale_simple(wide, high, gtk::gdk_pixbuf::InterpType::Bilinear)?;
    // cut at the slant once, here: showing it then costs no more than any picture
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, wide, high).ok()?;
    {
        let context = cairo::Context::new(&surface).ok()?;
        let lean = f64::from(high) * livery::SLANT;
        livery::slanted(&context, lean, f64::from(wide), 0.0, f64::from(high));
        context.clip();
        context.set_source_pixbuf(&scaled, 0.0, 0.0);
        context.paint().ok()?;
    }
    let stride = surface.stride() as usize;
    let format = if cfg!(target_endian = "little") {
        gdk::MemoryFormat::B8g8r8a8Premultiplied
    } else {
        gdk::MemoryFormat::A8r8g8b8Premultiplied
    };
    let data = glib::Bytes::from_owned(surface.take_data().ok()?);
    Some(gdk::MemoryTexture::new(wide, high, format, &data, stride).upcast())
}

/// A jump to a part of a page: a flat button with an arrow, so that it reads as one.
fn jump_button(label: &str) -> gtk::Button {
    gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("go-down-symbolic")
                .label(label)
                .build(),
        )
        .css_classes(["flat", "gc-jump"])
        .tooltip_text(format!("Go to {label}"))
        .build()
}

/// The jumps to the parts of a page are shown while two or more of them are: one alone
/// leads nowhere.
fn show_jumps(jumps: &gtk::Box) {
    let mut shown = 0;
    let mut child = jumps.first_child();
    while let Some(button) = child {
        shown += usize::from(button.is_visible());
        child = button.next_sibling();
    }
    jumps.set_visible(shown >= 2);
}

/// What the user chose about the window, kept for the next start.
#[derive(Debug, Clone, Copy, Default)]
struct WindowChoices {
    /// None: not chosen; the window decides by how many games there are.
    profiles_as_list: Option<bool>,
    details_pinned: bool,
    /// The games by when they were played last rather than by name.
    by_last_played: bool,
    /// The cards of the games small, so that more of them fit.
    small_cards: bool,
}

/// Where the choices are kept; `GAMECORE_UI_CHOICES` names another file, so that tests and
/// the pictures of the window leave the user's own choices alone.
fn choices_file() -> std::path::PathBuf {
    std::env::var_os("GAMECORE_UI_CHOICES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| glib::user_config_dir().join("gamecore/window.json"))
}

fn window_choices() -> WindowChoices {
    let Ok(text) = std::fs::read_to_string(choices_file()) else {
        return WindowChoices::default();
    };
    let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    WindowChoices {
        profiles_as_list: value["profiles_as_list"].as_bool(),
        details_pinned: value["details_pinned"].as_bool().unwrap_or(false),
        by_last_played: value["sort"].as_str() == Some("last-played"),
        small_cards: value["cards"].as_str() == Some("small"),
    }
}

/// A content with the details of what is chosen in it: they slide in from the right, with
/// their own close button, over the content that keeps its width; Escape or a click beside
/// them closes them too. Pinned, on a window of 2560 sp or more, they stay beside it.
/// `size`: the sheet's least and most width and its share of the window.
fn sheet_split(
    ui: &Rc<Ui>,
    content: &impl IsA<gtk::Widget>,
    details: &impl IsA<gtk::Widget>,
    size: (f64, f64, f64),
) -> adw::OverlaySplitView {
    let split = adw::OverlaySplitView::builder()
        .content(content)
        .sidebar_position(gtk::PackType::End)
        .min_sidebar_width(size.0)
        .max_sidebar_width(size.1)
        .sidebar_width_fraction(size.2)
        .collapsed(true)
        .show_sidebar(false)
        .build();
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Close")
        .css_classes(["flat", "circular"])
        .build();
    name_icon_button(&close, "Close");
    let pin = gtk::ToggleButton::builder()
        .icon_name("view-pin-symbolic")
        .tooltip_text("Keep beside")
        .css_classes(["flat", "circular"])
        .active(ui.details_pinned.get())
        .build();
    name_icon_button(&pin, "Keep beside");
    let top = gtk::Box::builder()
        .spacing(6)
        .margin_top(6)
        .margin_end(6)
        .halign(gtk::Align::End)
        .build();
    top.append(&pin);
    top.append(&close);
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.append(&top);
    sheet.append(details);
    split.set_sidebar(Some(&sheet));
    close.connect_clicked(glib::clone!(
        #[weak]
        split,
        move |_| split.set_show_sidebar(false)
    ));
    pin.connect_toggled(glib::clone!(
        #[weak]
        ui,
        move |pin| {
            ui.details_pinned.set(pin.is_active());
            ui.keep_choices();
            // every sheet follows, and the window says how wide it is
            set_narrow(NARROW.with(Cell::get));
        }
    ));
    // beside only when pinned and the window is very wide; the pin is offered only there
    let (weak, pin_weak, pinned) = (split.downgrade(), pin.downgrade(), Rc::downgrade(ui));
    adapt(&split, move |narrow| {
        let (Some(split), Some(pin), Some(ui)) =
            (weak.upgrade(), pin_weak.upgrade(), pinned.upgrade())
        else {
            return false;
        };
        let beside = narrow == 0 && ui.details_pinned.get();
        split.set_collapsed(!beside);
        if beside {
            split.set_show_sidebar(true);
        }
        pin.set_visible(narrow == 0);
        if pin.is_active() != ui.details_pinned.get() {
            pin.set_active(ui.details_pinned.get());
        }
        true
    });
    split
}

/// The size a picture the user chooses is kept at: a poster's shape, as Steam's.
const COVER: (i32, i32) = (600, 900);

/// A picture the user chose, made ready to keep: cut to a poster's shape from its middle,
/// scaled to 600×900 and written into `dir`. A JPEG of quality 80 - gdk-pixbuf writes no
/// other chroma subsampling than libjpeg's own -, or a PNG where the picture is transparent:
/// a logo on nothing stays on nothing instead of on a colour of our choosing.
fn prepare_cover(
    source: &std::path::Path,
    dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let full = gtk::gdk_pixbuf::Pixbuf::from_file(source).map_err(|error| error.to_string())?;
    let (x, y, w, h) = gamecore_ui::art::cover_piece(full.width(), full.height(), 2, 3);
    let cover = full
        .new_subpixbuf(x, y, w, h)
        .scale_simple(COVER.0, COVER.1, gtk::gdk_pixbuf::InterpType::Hyper)
        .ok_or("the picture could not be scaled")?;
    let (kind, options): (&str, &[(&str, &str)]) = if cover.has_alpha() {
        ("png", &[])
    } else {
        ("jpeg", &[("quality", "80")])
    };
    let target = dir.join(format!(
        "gamecore-cover-{}.{}",
        std::process::id(),
        if kind == "jpeg" { "jpg" } else { "png" }
    ));
    cover
        .savev(&target, kind, options)
        .map_err(|error| error.to_string())?;
    Ok(target)
}

/// The initials of a game, for one without a picture.
fn initials(name: &str) -> String {
    const SMALL: [&str; 6] = ["of", "the", "a", "an", "and", "in"];
    let initials: String = name
        .split_whitespace()
        .filter(|word| !SMALL.contains(&word.to_lowercase().as_str()))
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    }
}

/// What the details beside the table say about one setting right now.
fn setting_details(details: &gtk::Box, line: &view::SettingLine) {
    clear(details);
    details.append(&sheet_title(&line.title, line.pill.as_ref()));
    details.append(&look::pairs(&[
        ("Now".to_string(), line.now.clone(), String::new()),
        ("Normal".to_string(), line.normal.clone(), String::new()),
        ("Set by".to_string(), line.by.clone(), String::new()),
    ]));
    if !line.chain.is_empty() {
        let chain = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .build();
        chain.append(&look::label("Where it comes from"));
        for step in &line.chain {
            chain.append(
                &gtk::Label::builder()
                    .label(step)
                    .xalign(0.0)
                    .wrap(true)
                    .build(),
            );
        }
        details.append(&chain);
    }
    if !line.details.is_empty() {
        details.append(&sheet_text(&line.details.join("\n")));
    }
    details.append(&sheet_links(line.link.as_deref(), line.help));
}

/// How one line of a table looks.
#[derive(Clone, Default)]
struct LineStyle {
    /// A column whose tooltip says more than the cell: (column, text).
    tip: Option<(usize, String)>,
    /// The heading of a group: bold, cannot be chosen.
    heading: bool,
    /// A setting that does nothing here.
    dim: bool,
    /// The column shown in the accent colour: a value GameCore changed.
    accent: Option<usize>,
    /// A column shown dimmed: it says something of little weight.
    faint: Option<usize>,
    /// A column in the colour of success: the setting works.
    good: Option<usize>,
}

/// A table or a set of cards whose chosen one has its details in a sheet.
enum Chooser {
    Lines(glib::WeakRef<gtk::SingleSelection>),
    Cards(glib::WeakRef<gtk::FlowBox>),
}

impl Chooser {
    /// How many are chosen in it.
    fn chosen(&self) -> usize {
        match self {
            Chooser::Lines(lines) => lines.upgrade().map_or(0, |lines| {
                usize::from(lines.selected() != gtk::INVALID_LIST_POSITION)
            }),
            Chooser::Cards(cards) => cards
                .upgrade()
                .map_or(0, |cards| cards.selected_children().len()),
        }
    }

    fn unchoose(&self) {
        match self {
            Chooser::Lines(lines) => {
                if let Some(lines) = lines.upgrade() {
                    lines.set_selected(gtk::INVALID_LIST_POSITION);
                }
            }
            Chooser::Cards(cards) => {
                if let Some(cards) = cards.upgrade() {
                    cards.unselect_all();
                }
            }
        }
    }
}

/// What a sheet says while nothing is chosen; pinned beside the content, it is open anyway.
fn nothing_chosen(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .margin_top(24)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["dim-label"])
        .build()
}

/// The details in `details` give way to the words for nothing chosen.
fn show_nothing_chosen(details: &gtk::Box) {
    while let Some(child) = details.first_child() {
        details.remove(&child);
    }
    details.append(&nothing_chosen("Choose a line to see its details here."));
}

/// A table of single-line rows with a header, in the style of the platform: `columns` are
/// the headers and whether the column always stays, however narrow the window is, `rows` the cells as text,
/// `styles` how each row looks (none: all plain). Returns the view and its selection.
fn table(
    columns: &[(&str, bool)],
    rows: &[Vec<String>],
    styles: &[LineStyle],
) -> (gtk::ColumnView, gtk::SingleSelection) {
    let cells = Rc::new(rows.to_vec());
    let styles = Rc::new(styles.to_vec());
    let indices: Vec<String> = (0..rows.len()).map(|index| index.to_string()).collect();
    let model = gtk::StringList::new(&indices.iter().map(String::as_str).collect::<Vec<_>>());
    // nothing chosen until a line is clicked: a chosen line is one whose details are open
    let selection = gtk::SingleSelection::builder()
        .model(&model)
        .autoselect(false)
        .can_unselect(true)
        .build();
    selection.set_selected(gtk::INVALID_LIST_POSITION);
    let view = gtk::ColumnView::builder()
        .model(&selection)
        .show_row_separators(true)
        .reorderable(false)
        .css_classes(["data-table", "card", "gc-table"])
        .build();
    for (column, (title, stays)) in columns.iter().enumerate() {
        let factory = gtk::SignalListItemFactory::new();
        // one line each, all of it in the tooltip and the details: a calm table
        factory.connect_setup(move |_, item| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            item.downcast_ref::<gtk::ListItem>()
                .expect("a list item")
                .set_child(Some(&label));
        });
        let cells = cells.clone();
        let styles = styles.clone();
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let index: usize = item
                .item()
                .and_downcast::<gtk::StringObject>()
                .and_then(|text| text.string().parse().ok())
                .unwrap_or(0);
            let style = styles.get(index).cloned().unwrap_or_default();
            item.set_selectable(!style.heading);
            item.set_activatable(!style.heading);
            if let (Some(label), Some(text)) = (
                item.child().and_downcast::<gtk::Label>(),
                cells.get(index).and_then(|row| row.get(column)),
            ) {
                label.set_label(text);
                let tip = match &style.tip {
                    Some((tipped, tip)) if *tipped == column => tip.as_str(),
                    _ => text.as_str(),
                };
                label.set_tooltip_text((!tip.is_empty()).then_some(tip));
                for (class, on) in [
                    ("gc-label", style.heading),
                    ("gc-group", style.heading),
                    ("dim-label", style.dim || style.faint == Some(column)),
                    ("accent", style.accent == Some(column)),
                    ("success", style.good == Some(column)),
                ] {
                    if on {
                        label.add_css_class(class);
                    } else {
                        label.remove_css_class(class);
                    }
                }
            }
        });
        let column_view = gtk::ColumnViewColumn::builder()
            .title(*title)
            .factory(&factory)
            // the room is shared: the values stay near the names they belong to
            .expand(true)
            .resizable(true)
            .build();
        // narrow: the main columns only, as wide as what they hold
        let (weak, stays, from) = (column_view.downgrade(), *stays, left_out_from(title));
        adapt(&column_view, move |narrow| {
            let Some(column) = weak.upgrade() else {
                return false;
            };
            column.set_visible(stays || narrow < from);
            true
        });
        view.append_column(&column_view);
    }
    (view, selection)
}

/// The table "Settings right now": the settings group by group, each with its value now, its
/// normal value and where the value comes from. Returns the view, its selection and, by
/// line of the table, the setting it shows (None: a group's heading).
fn settings_table(
    lines: &[view::SettingLine],
) -> (gtk::ColumnView, gtk::SingleSelection, Vec<Option<usize>>) {
    let mut rows = Vec::new();
    let mut styles = Vec::new();
    let mut shown = Vec::new();
    for group in view::Group::ALL {
        let members: Vec<usize> = (0..lines.len())
            .filter(|&index| lines[index].group == Some(group))
            .collect();
        if members.is_empty() {
            continue;
        }
        rows.push(vec![
            group.title().to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ]);
        styles.push(LineStyle {
            heading: true,
            ..LineStyle::default()
        });
        shown.push(None);
        for index in members {
            let line = &lines[index];
            rows.push(vec![
                line.title.clone(),
                line.now.clone(),
                line.normal.clone(),
                line.by.clone(),
                line.pill
                    .as_ref()
                    .map(|pill| pill.text.clone())
                    .unwrap_or_default(),
            ]);
            styles.push(LineStyle {
                tip: None,
                heading: false,
                dim: line.dimmed,
                // only what GameCore changed stands out
                accent: line.changed.then_some(1),
                // a profile asked for what the setting was anyway, or acts only in a game
                faint: ((line.by_gamecore && !line.changed) || line.upcoming).then_some(3),
                good: None,
            });
            shown.push(Some(index));
        }
    }
    let (view, selection) = table(
        &[
            ("Setting", true),
            ("Now", false),
            ("Normal", false),
            ("Set by", false),
            ("Note", false),
        ],
        &rows,
        &styles,
    );
    (view, selection, shown)
}

/// The strip under the stage: each value GameCore changed beside the one it replaced or,
/// while no game runs, what the next one gets. A lane chosen opens the details of its line in
/// the table (`shown`: the setting on each line). None where there is nothing to show.
fn tune_strip(
    overview: &view::Overview,
    shown: &[Option<usize>],
    selection: &gtk::SingleSelection,
) -> Option<gtk::Overlay> {
    let idle = overview.games.is_empty();
    let (lines, lanes): (Vec<u32>, Vec<livery::Lane>) = shown
        .iter()
        .enumerate()
        .filter_map(|(place, index)| {
            let line = overview.table.get((*index)?)?;
            let (value, note) = match &line.next {
                Some(next) if idle => (next.clone(), format!("now {}", line.now)),
                _ if !idle && line.changed => (
                    // everything in the strip is GameCore's doing
                    line.now.trim_end_matches(" by GameCore").to_string(),
                    format!("instead of {}", line.normal),
                ),
                _ => return None,
            };
            Some((
                place as u32,
                livery::Lane {
                    title: line.title.clone(),
                    value,
                    note,
                    tuned: !idle,
                    ..livery::Lane::default()
                },
            ))
        })
        .unzip();
    if lanes.is_empty() {
        return None;
    }
    let selection = selection.downgrade();
    let choose = move |lane: usize| {
        if let (Some(selection), Some(line)) = (selection.upgrade(), lines.get(lane)) {
            selection.set_selected(*line);
        }
    };
    Some(livery::strip(&lanes, Some(Rc::new(choose))))
}

struct Ui {
    /// The pages with details beside them, by name: narrow, the details slide in.
    splits: RefCell<Vec<(&'static str, adw::OverlaySplitView)>>,
    /// What can be chosen on the pages with a sheet, by page: while the sheet is closed,
    /// nothing in it is chosen.
    choosers: RefCell<Vec<(&'static str, Chooser)>>,
    /// The line last chosen on a page with a sheet, by its title: chosen again when the page
    /// is made anew while the sheet is open.
    chosen_lines: RefCell<Vec<(&'static str, String)>>,
    /// Shows the details of the page shown while they slide in.
    details_button: gtk::ToggleButton,
    window: adw::ApplicationWindow,
    shared: Rc<Shared>,
    /// The details of the setting chosen in the table of the overview.
    overview_details: gtk::Box,
    /// The details beside the table of the hardware page.
    hardware_details: gtk::Box,
    /// The profile chosen in the table of profiles, kept across a new table.
    chosen_profile: RefCell<Option<gamecore_ui::model::Origin>>,
    /// What the profiles are filtered by, kept when the page is made anew.
    profile_filter: RefCell<String>,
    /// Where the chosen profile is edited, beside the table.
    beside: adw::Bin,
    /// The table of profiles as shown: its selection and the profile of each line.
    profiles_selection: RefCell<Vec<(gamecore_ui::model::Origin, gtk::FlowBox, gtk::FlowBoxChild)>>,
    /// The same profiles as a list: its selection, and the profile on each line.
    profiles_list: RefCell<Option<(gtk::SingleSelection, Vec<gamecore_ui::model::Origin>)>>,
    /// The profiles are shown as a list, not as cards; None: as many games make sensible.
    profiles_as_list: Cell<Option<bool>>,
    /// The games sorted by when they were played last, not by name.
    by_last_played: Cell<bool>,
    /// The cards of the games small.
    small_cards: Cell<bool>,
    /// The details stay beside the content on a very wide window instead of sliding in.
    details_pinned: Cell<bool>,
    /// The short list of the general and the regex profiles beside the cards of the games.
    profiles_rules: RefCell<Option<(gtk::SingleSelection, Vec<gamecore_ui::model::Origin>)>>,
    /// The jumps to the parts of the profiles page.
    profiles_jumps: RefCell<Option<gtk::Box>>,
    /// The buttons that show the profiles as cards and as a list.
    profiles_views: RefCell<Option<(gtk::ToggleButton, gtk::ToggleButton)>>,
    banner: adw::Banner,
    stack: adw::ViewStack,
    /// The slanted edge that moves over the pages when another one opens.
    wipe: cut::Wipe,
    /// The games on the stage of the overview, None before the first look.
    staged: RefCell<Option<Vec<String>>>,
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
        provider.load_from_string(look::CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(crate::TITLE)
        .icon_name(crate::ICON)
        .default_width(1280)
        .default_height(900)
        // a program for the desktop: no layout for less
        .width_request(640)
        .height_request(400)
        .build();
    // the style sheet of a program is not told of light and dark by itself: a class says it
    let shade = glib::clone!(
        #[weak]
        window,
        move |style: &adw::StyleManager| {
            if style.is_dark() {
                window.add_css_class("gc-dark");
            } else {
                window.remove_css_class("gc-dark");
            }
        }
    );
    let style = adw::StyleManager::default();
    shade(&style);
    style.connect_dark_notify(shade);
    let worker = Rc::new(Worker::start(source.clone()));
    let stack = adw::ViewStack::new();
    let ui = Rc::new(Ui {
        window: window.clone(),
        shared: Rc::new(Shared {
            worker: worker.clone(),
            toasts: adw::ToastOverlay::new(),
            nav: adw::NavigationView::new(),
            start_section: RefCell::new(None),
            next_step: RefCell::new(None),
            choose: RefCell::new(None),
            leave: RefCell::new(None),
            beside: RefCell::new(None),
            question: glib::WeakRef::new(),
        }),
        overview_details: details_box(),
        hardware_details: details_box(),
        chosen_profile: RefCell::new(None),
        profile_filter: RefCell::default(),
        beside: adw::Bin::new(),
        profiles_selection: RefCell::new(Vec::new()),
        profiles_list: RefCell::new(None),
        profiles_as_list: Cell::new(window_choices().profiles_as_list),
        by_last_played: Cell::new(window_choices().by_last_played),
        small_cards: Cell::new(window_choices().small_cards),
        details_pinned: Cell::new(window_choices().details_pinned),
        profiles_views: RefCell::new(None),
        profiles_jumps: RefCell::new(None),
        profiles_rules: RefCell::new(None),
        banner: adw::Banner::new(""),
        wipe: cut::Wipe::over(&stack),
        stack,
        staged: RefCell::new(None),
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
        splits: RefCell::new(Vec::new()),
        choosers: RefCell::new(Vec::new()),
        chosen_lines: RefCell::new(Vec::new()),
        details_button: gtk::ToggleButton::builder()
            .icon_name("sidebar-show-right-symbolic")
            .tooltip_text("Details")
            .visible(false)
            .build(),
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
    // the overview and the profiles: a table in the middle, the details of its chosen line on
    // the right, as in a file manager; narrow, the details are a pane that slides in
    // the details of what is chosen slide in from the right over the content, which keeps its
    // width; pinned, on a very wide window, they stay beside it
    let overview_split = sheet_split(
        &ui,
        &ui.overview.root,
        &gtk::ScrolledWindow::builder()
            .child(&ui.overview_details)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build(),
        (520.0, 760.0, 0.4),
    );
    ui.overview_stack
        .add_named(&overview_split, Some("content"));
    // a profile is edited in a wider sheet
    ui.beside.set_vexpand(true);
    ui.beside.set_child(Some(&nothing_chosen(
        "Choose a profile to see and change it here.",
    )));
    let profiles_split = sheet_split(&ui, &ui.profiles.root, &ui.beside, (600.0, 1100.0, 0.5));

    ui.stack.add_titled_with_icon(
        &ui.overview_stack,
        Some("overview"),
        "Overview",
        "applications-games-symbolic",
    );
    ui.stack.add_titled_with_icon(
        &profiles_split,
        Some("profiles"),
        "Profiles",
        "view-list-symbolic",
    );
    let hardware_split = sheet_split(
        &ui,
        &ui.hardware.root,
        &gtk::ScrolledWindow::builder()
            .child(&ui.hardware_details)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build(),
        (520.0, 760.0, 0.4),
    );
    ui.stack.add_titled_with_icon(
        &hardware_split,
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
        move |stack| {
            ui.wipe.start();
            give_back_memory();
            if matches!(
                stack.visible_child_name().as_deref(),
                Some("overview" | "profiles")
            ) {
                livery::shuffle();
            }
            ui.update_banner();
            // what is looked at is asked now, not with the next round
            ui.shared.worker.ask();
        }
    ));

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

    // the pages by name on the slab, which begins in the head of the window
    let bar = adw::HeaderBar::builder().show_title(false).build();
    bar.pack_start(
        &adw::ViewSwitcher::builder()
            .stack(&ui.stack)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .build(),
    );
    bar.pack_end(
        &gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main menu")
            .menu_model(&menu)
            .primary(true)
            .build(),
    );
    name_icon_button(&ui.details_button, "Details");
    bar.pack_end(&ui.details_button);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&ui.banner);
    ui.stack.set_vexpand(true);
    let over = gtk::Overlay::builder().child(&ui.stack).build();
    over.add_overlay(&ui.wipe);
    content.append(&over);
    let content_view = adw::ToolbarView::new();
    content_view.add_top_bar(&livery::head(&bar));
    content_view.set_content(Some(&content));
    let root = adw::NavigationPage::builder()
        .title(crate::TITLE)
        .tag("main")
        .child(&content_view)
        .build();
    ui.shared.nav.add(&root);
    ui.shared.toasts.set_child(Some(&ui.shared.nav));
    window.set_content(Some(&ui.shared.toasts));

    // Narrower and narrower: first the details beside a table slide in over it, in the end
    // tables keep their main columns. The conditions
    // do not overlap: one applies at a time.
    let width = |min: Option<f64>, max: f64| {
        let below = adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            max,
            adw::LengthUnit::Sp,
        );
        adw::Breakpoint::new(match min {
            Some(min) => adw::BreakpointCondition::new_and(
                adw::BreakpointCondition::new_length(
                    adw::BreakpointConditionLengthType::MinWidth,
                    min,
                    adw::LengthUnit::Sp,
                ),
                below,
            ),
            None => below,
        })
    };
    // the details stay beside the content as long as both fit; only then do they slide in
    // over it, which hid the right edge of the content
    let tighter = width(Some(1501.0), 2559.0);
    let stacked = width(Some(1271.0), 1500.0);
    let sliding = width(Some(861.0), 1270.0);
    let folded = width(None, 860.0);
    *ui.splits.borrow_mut() = vec![
        ("overview", overview_split.clone()),
        ("profiles", profiles_split.clone()),
        ("hardware", hardware_split.clone()),
    ];
    // a sheet closed - by Escape, its button or a click beside it -: nothing stays chosen
    for (page, split) in ui.splits.borrow().iter() {
        let page = *page;
        split.connect_show_sidebar_notify(glib::clone!(
            #[weak]
            ui,
            move |split| {
                if !split.shows_sidebar() {
                    ui.sheet_closed(page);
                }
            }
        ));
    }
    let levels = [
        (tighter.clone(), 1),
        (stacked.clone(), 2),
        (sliding.clone(), 3),
        (folded.clone(), 4),
    ];
    window.connect_current_breakpoint_notify(glib::clone!(
        #[weak]
        ui,
        move |window| {
            let current = window.current_breakpoint();
            let level = levels
                .iter()
                .find(|(breakpoint, _)| Some(breakpoint) == current.as_ref())
                .map_or(0, |(_, level)| *level);
            set_narrow(level);
            ui.sync_details_button();
        }
    ));
    window.add_breakpoint(tighter);
    window.add_breakpoint(stacked);
    window.add_breakpoint(sliding);
    window.add_breakpoint(folded);
    // the button shows the details of the page shown, as long as they slide in
    for split in [&overview_split, &profiles_split, &hardware_split] {
        split.connect_collapsed_notify(glib::clone!(
            #[weak]
            ui,
            move |_| ui.sync_details_button()
        ));
        split.connect_show_sidebar_notify(glib::clone!(
            #[weak]
            ui,
            move |_| ui.sync_details_button()
        ));
    }
    ui.stack.connect_visible_child_name_notify(glib::clone!(
        #[weak]
        ui,
        move |_| ui.sync_details_button()
    ));
    ui.details_button.connect_toggled(glib::clone!(
        #[weak]
        ui,
        move |button| {
            if let Some(split) = ui.shown_split() {
                if split.shows_sidebar() != button.is_active() {
                    split.set_show_sidebar(button.is_active());
                }
            }
        }
    ));

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| {
            adw::AboutDialog::builder()
                .application_name("GameCore")
                .application_icon(crate::ICON)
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

    // The next step of the editor's assistant, as its Next button; a new game profile for a
    // key and a name ("1942280=Brotato"), as a detected game's Add profile.
    let next_step = gio::SimpleAction::new("editor-next", None);
    next_step.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, _| {
            let step = ui.shared.next_step.borrow().clone();
            if let Some(step) = step {
                step();
            }
        }
    ));
    window.add_action(&next_step);
    // Leave the editor as its back button does: asking where there are changes.
    let editor_back = gio::SimpleAction::new("editor-back", None);
    editor_back.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, _| {
            let leave = ui.shared.leave.borrow().clone();
            if let Some(leave) = leave {
                leave();
            }
        }
    ));
    window.add_action(&editor_back);
    // A choice of the open editor as a click makes it ("scheduler=scx_lavd"), for scripts,
    // tests and the pictures of the window.
    let editor_choose = gio::SimpleAction::new("editor-choose", Some(glib::VariantTy::STRING));
    editor_choose.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, value| {
            let Some((field, value)) = value.and_then(|v| v.str()).and_then(|v| v.split_once('='))
            else {
                return;
            };
            let choose = ui.shared.choose.borrow().clone();
            if let Some(choose) = choose {
                choose(field, value);
            }
        }
    ));
    window.add_action(&editor_choose);
    // Save in the editor beside the profiles, and answer its question about changes ("keep",
    // "discard"), as their buttons do: for tests.
    let editor_save = gio::SimpleAction::new("editor-save", None);
    editor_save.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, _| {
            let beside = ui.shared.beside.borrow().clone();
            if let Some(beside) = beside {
                beside.save();
            }
        }
    ));
    window.add_action(&editor_save);
    let editor_answer = gio::SimpleAction::new("editor-answer", Some(glib::VariantTy::STRING));
    editor_answer.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, answer| {
            if let (Some(question), Some(answer)) = (
                ui.shared.question.upgrade(),
                answer.and_then(|answer| answer.str()),
            ) {
                question.set_close_response(answer);
                question.close();
            }
        }
    ));
    window.add_action(&editor_answer);
    let add_game = gio::SimpleAction::new("add-game", Some(glib::VariantTy::STRING));
    add_game.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, game| {
            if let Some((key, name)) = game
                .and_then(|game| game.str())
                .and_then(|game| game.split_once('='))
            {
                ui.add_seen(key, name);
            }
        }
    ));
    window.add_action(&add_game);

    // Open the menu of the last detected game that has this entry and choose it, as clicks do:
    // for tests.
    let choose_entry = gio::SimpleAction::new("choose-entry", Some(glib::VariantTy::STRING));
    choose_entry.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, entry| {
            let entry = entry.and_then(|entry| entry.str()).unwrap_or_default();
            let Some(button) = last_button(ui.profiles.column.upcast_ref(), entry) else {
                return;
            };
            let menu = button
                .ancestor(gtk::MenuButton::static_type())
                .and_downcast::<gtk::MenuButton>();
            if let Some(menu) = menu {
                menu.grab_focus();
                menu.popup();
            }
            glib::timeout_add_local_once(Duration::from_millis(300), move || {
                let at = ui.profiles.root.vadjustment().value();
                println!("chosen page=profiles at={at:.0}");
                button.emit_clicked();
            });
        }
    ));
    window.add_action(&choose_entry);

    // Show the details of the page shown, as choosing a line does.
    let show_details = gio::SimpleAction::new("show-details", None);
    show_details.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, _| {
            if let Some(split) = ui.shown_split() {
                split.set_show_sidebar(true);
            }
        }
    ));
    window.add_action(&show_details);

    // Close them, as their close button does.
    let hide_details = gio::SimpleAction::new("hide-details", None);
    hide_details.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, _| {
            if let Some(split) = ui.shown_split() {
                split.set_show_sidebar(false);
            }
        }
    ));
    window.add_action(&hide_details);

    // Measure every page: is what it holds wider than the room it has? For the tests and the
    // pictures of the window; it prints one line per page.
    let check_widths = gio::SimpleAction::new("check-widths", None);
    check_widths.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, _| {
            let window_width = ui.window.width();
            // where the profiles page is scrolled to, and whether its jumps are there
            let adjustment = ui.profiles.root.vadjustment();
            println!(
                "scroll page=profiles at={:.0} of={:.0} shown={:.0} jumps={}",
                adjustment.value(),
                adjustment.upper(),
                adjustment.page_size(),
                ui.profiles_jumps
                    .borrow()
                    .as_ref()
                    .is_some_and(|jumps| jumps.is_visible())
            );
            // which page the window shows: the main one, or an editor over it
            println!(
                "page shown={}",
                ui.shared
                    .nav
                    .visible_page()
                    .and_then(|page| page.tag())
                    .map_or("editor".to_string(), |tag| tag.to_string())
            );
            // the whole content against the window, and a page scrolled sideways
            let whole = ui.shared.toasts.width();
            println!(
                "width window={window_width} content={whole}{}",
                if whole > window_width + 1 {
                    " OVERFLOW"
                } else {
                    ""
                }
            );
            for (name, page) in [
                ("overview", &ui.overview),
                ("profiles", &ui.profiles),
                ("hardware", &ui.hardware),
                ("advice", &ui.advice),
            ] {
                let room = page.root.width();
                let holds = page.column.width();
                let adjustment = page.root.hadjustment();
                let shifted = adjustment.value();
                let sideways = adjustment.upper() > adjustment.page_size() + 1.0;
                println!(
                    "width page={name} window={window_width} room={room} holds={holds}{}{}",
                    if holds > room + 1 && room > 0 {
                        " OVERFLOW"
                    } else {
                        ""
                    },
                    if shifted > 0.5 { " SHIFTED" } else { "" }
                );
                if sideways && room > 0 {
                    println!("width page={name} HSCROLL");
                }
                // which part is too wide, by its heading
                if holds > room + 1 && room > 0 {
                    for group in page.groups.borrow().iter() {
                        let (minimum, _, _, _) = group.measure(gtk::Orientation::Horizontal, -1);
                        if minimum > room {
                            println!(
                                "width   too wide: {:?} needs {minimum}",
                                group.title().to_string()
                            );
                        }
                    }
                }
            }
        }
    ));
    window.add_action(&check_widths);

    // Jump to a part of the profiles page by a word of its jump ("games", "detected"), as
    // its button does: for scripts and tests.
    let profiles_jump = gio::SimpleAction::new("profiles-jump", Some(glib::VariantTy::STRING));
    profiles_jump.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, word| {
            let Some(word) = word.and_then(|word| word.str()).map(str::to_lowercase) else {
                return;
            };
            let jumps = ui.profiles_jumps.borrow().clone();
            let mut child = jumps.and_then(|jumps| jumps.first_child());
            while let Some(widget) = child {
                if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                    let label = button.tooltip_text().unwrap_or_default().to_lowercase();
                    if button.is_visible() && label.contains(&word) {
                        button.emit_clicked();
                        break;
                    }
                }
                child = widget.next_sibling();
            }
        }
    ));
    window.add_action(&profiles_jump);

    // Show the profiles as "cards" or as a "list", as the buttons above them do.
    let profiles_view = gio::SimpleAction::new("profiles-view", Some(glib::VariantTy::STRING));
    profiles_view.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, view| {
            let list = view.and_then(|view| view.str()) == Some("list");
            if let Some((cards, lines)) = ui.profiles_views.borrow().as_ref() {
                if list { lines } else { cards }.set_active(true);
            }
        }
    ));
    window.add_action(&profiles_view);

    // Open a profile in the editor by its reference: "general", "regex:NAME" or "game:KEY",
    // optionally at a section ("game:KEY#priorities") - for scripts, the pictures of the window
    // and its tests; the buttons do the same.
    let edit = gio::SimpleAction::new("edit", Some(glib::VariantTy::STRING));
    edit.connect_activate(glib::clone!(
        #[weak]
        ui,
        move |_, reference| {
            let Some(reference) = reference.and_then(|reference| reference.str()) else {
                return;
            };
            let (reference, section) = match reference.split_once('#') {
                Some((reference, section)) => (reference, Some(section.to_string())),
                None => (reference, None),
            };
            *ui.shared.start_section.borrow_mut() = section;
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
            // a profile of the page is chosen there and edited beside it
            // which view is shown: the button says it, chosen or not
            let as_list = ui
                .profiles_views
                .borrow()
                .as_ref()
                .is_some_and(|(_, list)| list.is_active());
            let lists = [
                (as_list, ui.profiles_list.borrow().clone()),
                (!as_list, ui.profiles_rules.borrow().clone()),
            ];
            for (shown, list) in lists {
                let Some((selection, lines)) = list.filter(|_| shown) else {
                    continue;
                };
                if let Some(index) = lines.iter().position(|line| *line == reference) {
                    ui.stack.set_visible_child_name("profiles");
                    if selection.selected() == index as u32 {
                        selection.set_selected(gtk::INVALID_LIST_POSITION);
                    }
                    selection.set_selected(index as u32);
                    return;
                }
            }
            let card = ui
                .profiles_selection
                .borrow()
                .iter()
                .find(|(shown, _, _)| *shown == reference)
                .map(|(_, grid, card)| (grid.clone(), card.clone()));
            if let Some((grid, card)) = card {
                ui.stack.set_visible_child_name("profiles");
                grid.select_child(&card);
                grid.emit_by_name::<()>("child-activated", &[&card]);
                return;
            }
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
                if ui.shown.borrow().as_ref() != Some(&pages) {
                    give_back_memory();
                }
                ui.show(pages);
            }
        }
    ));
    worker.ask();
    livery::restart_load();
    glib::timeout_add_local(
        REFRESH,
        glib::clone!(
            #[strong]
            worker,
            #[weak]
            window,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                // nobody sees it - minimised, on another workspace -, and every question costs
                // the daemon and this program computing time beside the game
                if !window.is_suspended() {
                    worker.look();
                    livery::refresh_load();
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    window.connect_suspended_notify(glib::clone!(
        #[strong]
        worker,
        move |window| {
            if !window.is_suspended() {
                livery::restart_load();
                worker.ask();
            }
        }
    ));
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
            let started = std::time::Instant::now();
            let mut groups = self.profile_groups(&pages.profiles);
            groups.insert(0, profiles_top(&pages.profiles));
            self.profiles.set(groups);
            if self.trace {
                println!(
                    "timing profiles={}ms games={} detected={}",
                    started.elapsed().as_millis(),
                    pages.profiles.table.len(),
                    pages.profiles.detected.len()
                );
            }
        }
        if before.map(|pages| &pages.hardware) != Some(&pages.hardware) {
            self.hardware.set(self.hardware_groups(&pages.hardware));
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
                "state view={} games={} title={:?} profiles={} editing={} power={:?} keep={:?} template={:?} matched={} hints={} steam={} chosen={}",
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
                // lines and cards chosen: none while no sheet is open
                self.choosers
                    .borrow()
                    .iter()
                    .map(|(_, chooser)| chooser.chosen())
                    .sum::<usize>(),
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

        // a game began or ended: the slab wipes over to the new stage, as to another page
        let staged = overview.games.iter().map(|card| card.id.clone()).collect();
        let before = self.staged.replace(Some(staged));
        if before.is_some_and(|before| Some(before) != *self.staged.borrow())
            && self.stack.visible_child_name().as_deref() == Some("overview")
        {
            self.wipe.start();
            livery::shuffle();
        }

        // the game that runs, on a stage as wide as the page, and under it what is tuned
        let games = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.keep_shown.borrow_mut().clear();
        if overview.games.is_empty() {
            games.append(&idle_stage(overview));
        }
        for card in &overview.games {
            games.append(&self.game_stage(card, overview));
        }
        self.games_shown.set(overview.games.len());
        // over a notice about GameMode as well: the stage begins at the edge of the page
        groups.insert(0, bleed(&games));

        // every setting with its value now, its normal value and where the value comes from
        let settings = adw::PreferencesGroup::builder()
            .title("Settings right now")
            .description(
                "Normal: the value without a game. Set by: the profile the value comes from, or \
                 System for the system's own. Choose a setting for the whole chain.",
            )
            .build();
        let (view, selection, shown) = settings_table(&overview.table);
        // the line of the table each setting is on, for the lanes of the strip
        let lane_lines = shown.clone();
        // for pictures of the window: the line of this title chosen (GAMECORE_UI_PICK)
        let pick = std::env::var("GAMECORE_UI_PICK").ok().and_then(|title| {
            shown.iter().position(|index| {
                index
                    .and_then(|index| overview.table.get(index))
                    .is_some_and(|line| line.title == title)
            })
        });
        let lines = overview.table.clone();
        let details = self.overview_details.clone();
        let titles = shown
            .iter()
            .map(|index| {
                index
                    .and_then(|index| lines.get(index))
                    .map(|line| line.title.clone())
            })
            .collect();
        let show = move |selection: &gtk::SingleSelection| {
            let line = shown
                .get(selection.selected() as usize)
                .copied()
                .flatten()
                .and_then(|index| lines.get(index));
            match line {
                Some(line) => setting_details(&details, line),
                None => show_nothing_chosen(&details),
            }
        };
        if let Some(line) = pick {
            selection.set_selected(line as u32);
        }
        show(&selection);
        selection.connect_selected_notify(show);
        self.choose_with_sheet("overview", &selection, titles);
        settings.add(&view);
        settings.set_hexpand(true);
        look::quiet(&settings);
        if let Some(strip) = tune_strip(overview, &lane_lines, &selection) {
            games.append(&strip);
        } else if !overview.games.is_empty() {
            games.append(
                &gtk::Label::builder()
                    .label("Every setting is at its normal value")
                    .xalign(0.0)
                    .css_classes(["gc-still"])
                    .build(),
            );
        }
        if overview.cpus > 0 {
            games.append(&livery::telemetry(
                overview.cpus,
                &overview.cores,
                overview.favoured.as_ref(),
                games.first_child().as_ref(),
            ));
        }

        // beside the table: the hints and the newest measurements
        let side = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(28)
            // the rows in it would take half the page
            .hexpand(false)
            .build();
        side.append(&self.advice_glance(overview));
        if !overview.measurements.is_empty() {
            let measured = adw::PreferencesGroup::builder()
                .title("Last measurements")
                .build();
            let open = gtk::Button::builder()
                .label("All results")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let stack = self.stack.clone();
            open.connect_clicked(move |_| stack.set_visible_child_name("benchmark"));
            measured.set_header_suffix(Some(&open));
            for (title, summary) in &overview.measurements {
                measured.add(
                    &adw::ActionRow::builder()
                        .title(title)
                        .subtitle(summary)
                        .subtitle_lines(1)
                        .use_markup(false)
                        .build(),
                );
            }
            look::quiet(&measured);
            side.append(&measured);
        }
        let body = gtk::Box::builder().spacing(24).build();
        body.append(&settings);
        let side = adw::Clamp::builder().child(&side).build();
        body.append(&side);
        let (weak, beside) = (body.downgrade(), side.downgrade());
        adapt(&body, move |narrow| {
            let (Some(body), Some(side)) = (weak.upgrade(), beside.upgrade()) else {
                return false;
            };
            let under = narrow >= 2;
            body.set_orientation(if under {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
            // a long title in it must not take the table's room
            side.set_maximum_size(if under { 4000 } else { 340 });
            side.set_tightening_threshold(if under { 4000 } else { 340 });
            side.set_size_request(if under { -1 } else { 340 }, -1);
            true
        });
        let middle = adw::PreferencesGroup::new();
        middle.add(&body);
        groups.push(middle);

        // what else is worth knowing, one slim line each
        let more = adw::PreferencesGroup::new();
        if let Some(note) = &overview.template {
            let row = adw::ActionRow::builder()
                .title(&note.title)
                .subtitle(&note.text)
                .subtitle_lines(1)
                .use_markup(false)
                .tooltip_text(&note.text)
                .build();
            if let Some(pill) = &note.pill {
                row.add_suffix(&pill_widget(pill));
            }
            more.add(&row);
        }
        if more.first_child().is_some() {
            groups.push(more);
        }
        if let Some(note) = &overview.steam {
            groups.push(self.steam_group(note));
        }

        self.overview.set(groups);
        self.overview_stack.set_visible_child_name("content");
    }

    /// How many hints the Advice page has, and the way there.
    fn advice_glance(self: &Rc<Self>, overview: &view::Overview) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder().title("Advice").build();
        let (title, note) = match overview.advice {
            None => ("Not available".to_string(), "The advice could not be read"),
            Some(0) => (
                "Nothing more to set up".to_string(),
                "This machine is ready for games",
            ),
            Some(1) => (
                "1 hint".to_string(),
                "What else could be set up for games here",
            ),
            Some(hints) => (
                format!("{hints} hints"),
                "What else could be set up for games here",
            ),
        };
        let row = plain_row(&title, note);
        if overview.advice == Some(0) {
            row.add_prefix(&look::tick());
        }
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.set_activatable(true);
        let stack = self.stack.clone();
        row.connect_activated(move |_| stack.set_visible_child_name("advice"));
        group.add(&row);
        look::quiet(&group);
        group
    }

    /// The running game on its stage: its name, how long and by which profile, and the button
    /// that keeps its settings in a game profile. What it changed is in the strip below.
    fn game_stage(self: &Rc<Self>, card: &Card, overview: &view::Overview) -> gtk::Overlay {
        let name = hero_name(card);
        let words = livery::words(&name, &card.subtitle);
        let foot = gtk::Box::builder().spacing(12).margin_top(6).build();
        if let Some(keep) = &card.keep {
            let key = keep.key.clone();
            let button = self.button(keep.action.label(), &keep.editing, move |ui| {
                ui.keep_game(&key)
            });
            self.keep_shown.borrow_mut().push(if button.is_sensitive() {
                keep.action.label().to_string()
            } else {
                format!("{} (off)", keep.action.label())
            });
            foot.append(&button);
        }
        if let Some(pill) = &card.pill {
            let pill = pill_widget(pill);
            pill.set_valign(gtk::Align::Center);
            foot.append(&pill);
        }
        words.append(&foot);
        livery::stage(
            &words,
            livery::Beside::games_or(stage_art(&card.id, &name), || overview_cores(overview)),
        )
    }

    /// The card of a game profile: Steam's picture of the game, or its initials, and below
    /// it the name and how many values it sets.
    fn game_card(
        self: &Rc<Self>,
        line: &view::ProfileLine,
        editing: &Editing,
    ) -> gtk::FlowBoxChild {
        let poster = self.poster();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        let small = self.small_cards.get();
        let menu = self.card_menu(&line.profile, editing, Some(&line.name));
        let picture = game_picture(&line.matches, &line.name, poster.0, poster.1);
        // the menu on the corner of the picture: nothing beside the name, centred below
        content.append(&menu_on_picture(&picture, &menu));
        let title = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
        words.set_hexpand(true);
        words.append(&card_name(&line.name, poster.0));
        // two quiet lines under the name: where it comes from, and how much it sets itself
        let own = match line.own.as_str() {
            "none" => "inherits all".to_string(),
            "\u{2014}" => "not a game".to_string(),
            "1" => "1 own setting".to_string(),
            count => format!("{count} own settings"),
        };
        // a small card: one short line at its foot, the rest in its tooltip; a large one: two
        // quiet lines under the name
        let short = small.then(|| {
            let text = match line.own.as_str() {
                "none" | "\u{2014}" => own.clone(),
                "1" => "1 setting".to_string(),
                count => format!("{count} settings"),
            };
            card_line_short(&text, &format!("{} \u{00b7} {own}", line.source))
        });
        if short.is_none() {
            words.append(&card_lines(&[line.source.clone(), own]));
        }
        title.append(&words);

        content.append(&title);
        if let Some(short) = &short {
            // at the foot of the card: the same height in every card of the row, whether the
            // name above takes one line or two
            short.set_vexpand(true);
            short.set_valign(gtk::Align::End);
            content.append(short);
        }
        gtk::FlowBoxChild::builder().child(&content).build()
    }

    /// The card of a game seen once: its picture, name, how and when it was seen, and the
    /// button that gives it a profile of its own.
    fn detected_card(
        self: &Rc<Self>,
        line: &view::DetectedLine,
        editing: &Editing,
    ) -> gtk::FlowBoxChild {
        let poster = self.poster();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        let small = self.small_cards.get();
        let menu = self.detected_menu(line, editing);
        let picture = game_picture(&line.key, &line.name, poster.0, poster.1);
        // the menu on the corner of the picture: nothing beside the name, centred below
        content.append(&menu_on_picture(&picture, &menu));
        let title = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
        words.set_hexpand(true);
        words.append(&card_name(&line.name, poster.0));
        // two quiet lines: how it was recognised, and when it was played and how often
        // a small card: when and how often in one short line below, all of it in the tooltip
        let short = small.then(|| {
            card_line_short(
                &format!("{} \u{00b7} {}", line.last_short, line.starts),
                &format!(
                    "{} \u{00b7} {} \u{00b7} {}",
                    line.how, line.last, line.starts
                ),
            )
        });
        if short.is_none() {
            words.append(&card_lines(&[
                line.how.clone(),
                format!("{} \u{00b7} {}", line.last, line.starts),
            ]));
        }
        title.append(&words);

        content.append(&title);
        if let Some(short) = &short {
            content.append(short);
        }
        let (key, name) = (line.key.clone(), line.name.clone());
        let add = self.button("Add profile", editing, move |ui| ui.add_seen(&key, &name));
        add.set_halign(gtk::Align::Center);
        if small {
            // a small card: the button as an icon, its words in the tooltip, on one line
            add.set_icon_name("list-add-symbolic");
            name_icon_button(&add, "Add profile");
            if add.is_sensitive() {
                add.set_tooltip_text(Some("Add profile"));
            }
        } else {
            // with a large font its words wrap rather than widen the card past the poster
            add.set_child(Some(
                &gtk::Label::builder()
                    .label("Add profile")
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::Word)
                    .justify(gtk::Justification::Center)
                    .build(),
            ));
        }
        // what is above the button takes what the row's highest card has, so that the
        // buttons line up: the short line of a small card sits right above the button, at one
        // height in every card of the row; on a large card the name takes the room
        match &short {
            Some(short) => {
                short.set_vexpand(true);
                short.set_valign(gtk::Align::End);
            }
            None => {
                title.set_vexpand(true);
                title.set_valign(gtk::Align::Start);
            }
        }
        content.append(&add);
        gtk::FlowBoxChild::builder()
            .child(&content)
            // the card fills its row; it does not make the page expand
            .vexpand(false)
            .build()
    }

    /// What else can be done to a game seen once: choose its picture, forget it was seen,
    /// or ignore it as no game.
    fn detected_menu(
        self: &Rc<Self>,
        line: &view::DetectedLine,
        editing: &Editing,
    ) -> gtk::MenuButton {
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let chosen = line.key.clone();
        let choose = gtk::Button::with_label("Choose picture\u{2026}");
        choose.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_| ui.choose_picture(&chosen)
        ));
        actions.append(&choose);
        let forgotten = line.key.clone();
        actions.append(&self.button("Forget", editing, move |ui| ui.forget(&forgotten)));
        let (ignored, named) = (line.key.clone(), line.name.clone());
        let ignore = self.button("Ignore", editing, move |ui| ui.ignore(&ignored, &named));
        ignore.set_tooltip_text(Some(
            "Not a game: GameCore leaves it alone, it gets no settings at all",
        ));
        actions.append(&ignore);
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("More")
            .valign(gtk::Align::Start)
            .css_classes(["flat"])
            .popover(&gtk::Popover::builder().child(&actions).build())
            .build();
        name_icon_button(&menu, "More");
        menu
    }

    /// A game seen once that has no picture on this machine, as one compact line: its
    /// initials small, its name, how and when it was seen, and the button that gives it a
    /// profile. A poster's card would be large for two letters.
    fn detected_row(
        self: &Rc<Self>,
        line: &view::DetectedLine,
        editing: &Editing,
    ) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(&line.name)
            .subtitle(format!(
                "{} \u{00b7} {} \u{00b7} {}",
                line.how, line.last, line.starts
            ))
            .subtitle_lines(1)
            .use_markup(false)
            .build();
        let initials = game_picture(&line.key, &line.name, 34, 44);
        initials.set_halign(gtk::Align::Start);
        initials.set_margin_end(lean(44));
        initials.set_valign(gtk::Align::Center);
        initials.set_margin_top(6);
        initials.set_margin_bottom(6);
        row.add_prefix(&initials);
        let (key, name) = (line.key.clone(), line.name.clone());
        let add = self.button("Add profile", editing, move |ui| ui.add_seen(&key, &name));
        add.set_valign(gtk::Align::Center);
        row.add_suffix(&add);
        let menu = self.detected_menu(line, editing);
        menu.set_valign(gtk::Align::Center);
        row.add_suffix(&menu);
        row
    }

    /// What can be done to a profile besides changing it: duplicate it, delete one's own; for
    /// a game (`game`: its name) also choose its picture.
    fn card_menu(
        self: &Rc<Self>,
        target: &ProfileRef,
        editing: &Editing,
        game: Option<&str>,
    ) -> gtk::MenuButton {
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let copied = target.clone();
        actions.append(&self.button("Duplicate", editing, move |ui| ui.duplicate(&copied)));
        if target.source == protocol::Source::State {
            let deleted = target.clone();
            let delete = self.button(
                if target.overrides {
                    "Delete, use declarative"
                } else {
                    "Delete"
                },
                editing,
                move |ui| ui.delete(&deleted),
            );
            delete.add_css_class("destructive-action");
            actions.append(&delete);
        }
        if let (Some(_), gamecore_ui::model::Origin::Game { key }) = (game, &target.reference) {
            // the picture is the user's own, kept in their files: no right to change profiles
            // needed
            let chosen = key.clone();
            let choose = gtk::Button::with_label("Choose picture\u{2026}");
            choose.connect_clicked(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_| ui.choose_picture(&chosen)
            ));
            actions.append(&choose);
            if let Some(home) = std::env::var_os("HOME") {
                if gamecore_ui::art::own_picture(std::path::Path::new(&home), key).is_some() {
                    let dropped = key.clone();
                    let drop = gtk::Button::with_label("Use no own picture");
                    drop.connect_clicked(glib::clone!(
                        #[weak(rename_to = ui)]
                        self,
                        move |_| ui.drop_picture(&dropped)
                    ));
                    actions.append(&drop);
                }
            }
        }
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("More")
            .valign(gtk::Align::Start)
            .css_classes(["flat"])
            .popover(&gtk::Popover::builder().child(&actions).build())
            .build();
        name_icon_button(&menu, "More");
        menu
    }

    /// The hardware page: the processor as tiles of figures, the settings as a table whose
    /// chosen line is explained beside it.
    fn hardware_groups(self: &Rc<Self>, page: &view::HardwarePage) -> Vec<adw::PreferencesGroup> {
        if let Some(error) = &page.error {
            let group = adw::PreferencesGroup::builder().title("Processor").build();
            let row = plain_row("The hardware could not be read", error);
            row.add_prefix(&gtk::Image::from_icon_name("dialog-error-symbolic"));
            row.add_suffix(&help_button(view::help::HARDWARE));
            group.add(&row);
            return vec![group];
        }
        let settings = adw::PreferencesGroup::builder()
            .title("Settings on this machine")
            .description(
                "Whether each setting GameCore knows does something here. One that has no effect \
                 is not written, whatever a profile says. Choose one for why.",
            )
            .build();
        let (rows, styles): (Vec<Vec<String>>, Vec<LineStyle>) = page
            .settings
            .iter()
            .map(|row| {
                let (key, why): (Vec<&str>, Vec<&str>) = row
                    .subtitle
                    .lines()
                    .partition(|line| line.starts_with("Profile key"));
                let state = row
                    .pill
                    .as_ref()
                    .map(|pill| pill.text.clone())
                    .unwrap_or_default();
                let why = why.join(" ");
                let dim = matches!(state.as_str(), "No effect here" | "Not available");
                // why it works or not: in the tooltip and the details, not as a wall of text
                (
                    vec![
                        row.title.clone(),
                        state,
                        key.join(" ")
                            .trim_start_matches("Profile key:")
                            .trim()
                            .to_string(),
                    ],
                    LineStyle {
                        tip: Some((0, why)),
                        dim,
                        good: row
                            .pill
                            .as_ref()
                            .is_some_and(|pill| pill.tone == Tone::Good)
                            .then_some(1),
                        ..LineStyle::default()
                    },
                )
            })
            .unzip();
        let (view, selection) = table(
            &[("Setting", true), ("Here", false), ("Profile key", false)],
            &rows,
            &styles,
        );
        let lines = page.settings.clone();
        let details = self.hardware_details.clone();
        let titles = lines.iter().map(|row| Some(row.title.clone())).collect();
        let show = move |selection: &gtk::SingleSelection| match lines
            .get(selection.selected() as usize)
        {
            Some(row) => row_details(&details, row),
            None => show_nothing_chosen(&details),
        };
        show(&selection);
        selection.connect_selected_notify(show);
        self.choose_with_sheet("hardware", &selection, titles);
        settings.add(&view);
        let (top, other) = self.hardware_top(page);
        let mut groups = vec![top, settings];
        groups.extend(other);
        groups
    }

    /// The top of the hardware page: the processor by name with its CPUs, what sets it apart
    /// in the strip; and the rarer facts as a group of their own.
    fn hardware_top(
        self: &Rc<Self>,
        page: &view::HardwarePage,
    ) -> (adw::PreferencesGroup, Option<adw::PreferencesGroup>) {
        // what the map shows, and what is seldom needed, goes under "Other processor info"
        let on_map = |title: &str| {
            !page.cores.is_empty() && (title.starts_with("L3 cache") || title.ends_with(" cores"))
        };
        let seldom = |title: &str| {
            matches!(
                title,
                "Vendor" | "Split-lock detection" | "Bus-lock detection"
            ) || on_map(title)
        };
        let line = |row: &Row| {
            let value = if row.title == "Power" && !row.subtitle.is_empty() {
                format!("{} \u{00b7} {}", row.value, row.subtitle)
            } else {
                row.value.clone()
            };
            (row.title.clone(), value, view::tidy(&row.subtitle))
        };
        let main: Vec<_> = page
            .processor
            .iter()
            .filter(|row| !seldom(&row.title))
            .map(line)
            .collect();
        let mut other: Vec<_> = page
            .processor
            .iter()
            .filter(|row| seldom(&row.title))
            .map(line)
            .collect();
        if let Some(vendor) = page.processor.iter().find(|row| row.title == "Vendor") {
            if !vendor.subtitle.is_empty() {
                other.insert(
                    0,
                    (
                        "Family and model".to_string(),
                        vendor.subtitle.clone(),
                        String::new(),
                    ),
                );
            }
        }
        let model = main
            .iter()
            .find(|(title, _, _)| title == "Model")
            .map(|(_, value, _)| view::short_cpu_name(value))
            .unwrap_or_default();
        // how many of the settings GameCore knows work on this machine
        let works = page
            .settings
            .iter()
            .filter(|row| row.pill.as_ref().map(|pill| pill.tone) == Some(Tone::Good))
            .count();
        let words = livery::words(
            if model.is_empty() {
                "Processor"
            } else {
                &model
            },
            &format!(
                "{works} of the {} settings GameCore knows do something on this machine.",
                page.settings.len()
            ),
        );
        let lanes: Vec<livery::Lane> = main
            .into_iter()
            .filter(|(title, _, _)| title != "Model")
            .map(|(title, value, _)| {
                // "On battery · 63 %": the remark is not as large as the value
                let (value, note) = match value.split_once(" \u{00b7} ") {
                    Some((value, note)) => (value.to_string(), note.to_string()),
                    None => (value, String::new()),
                };
                livery::Lane {
                    title,
                    value,
                    note,
                    ..livery::Lane::default()
                }
            })
            .collect();
        let mut under: Vec<gtk::Widget> = vec![livery::strip(&lanes, None).upcast()];
        let stage = livery::stage(
            &words,
            livery::Beside::cores(page.cpus, &page.cores, page.favoured.as_ref()),
        );
        if page.cpus > 0 {
            under.push(
                livery::telemetry(
                    page.cpus,
                    &page.cores,
                    page.favoured.as_ref(),
                    Some(stage.upcast_ref()),
                )
                .upcast(),
            );
        }
        let top = top_group(&stage, &under);
        let other = (!other.is_empty()).then(|| {
            let group = adw::PreferencesGroup::builder()
                .title("Other processor info")
                .build();
            let panel = look::panel();
            panel.append(&look::pairs(&other));
            group.add(&panel);
            group
        });
        (top, other)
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
            .title("Hints")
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
        // the finding first, as on the other pages, and how the checks came out
        let words = livery::words(
            &match page.hints.len() {
                0 => "Nothing more to set up".to_string(),
                1 => "1 hint".to_string(),
                n => format!("{n} hints"),
            },
            &[
                (page.fine.len(), "fine"),
                (page.not_applicable.len(), "not applicable on this machine"),
                (page.hidden.len(), "hidden by you"),
            ]
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect::<Vec<_>>()
            .join(", "),
        );
        let stage = livery::stage(&words, livery::Beside::Stripes);
        let figures = top_group(&stage, &[]);
        let mut groups = vec![figures, hints];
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
        // what needs nothing: one line each, the reason in the tooltip
        let rest = adw::PreferencesGroup::builder()
            .title("Everything else")
            .build();
        let (rows, styles): (Vec<Vec<String>>, Vec<LineStyle>) = page
            .fine
            .iter()
            .map(|card| ("Fine", card))
            .chain(
                page.not_applicable
                    .iter()
                    .map(|card| ("Not applicable", card)),
            )
            .map(|(state, card)| {
                (
                    vec![card.title.clone(), state.to_string(), card.found.clone()],
                    LineStyle {
                        tip: Some((2, format!("{}\n\n{}", card.found, card.why))),
                        dim: state == "Not applicable",
                        ..LineStyle::default()
                    },
                )
            })
            .unzip();
        let (view, selection) = table(
            &[("Check", false), ("State", false), ("What it found", true)],
            &rows,
            &styles,
        );
        // no details to open: nothing to choose either, the tooltip says the rest
        view.set_model(Some(&gtk::NoSelection::new(selection.model())));
        view.set_sensitive(true);
        rest.add(&view);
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
        // closed at first, the title says what was found: opened, it stays open
        let key = format!("tip-{}", card.id);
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

        // where the profiles come from: a footnote at the end of the page
        let source = adw::PreferencesGroup::builder()
            .description(&profiles.source)
            .build();
        // every profile: the general and the regex ones as a short list, the games as cards -
        // or all of them in one list; the one chosen is edited beside it
        let head = adw::PreferencesGroup::builder()
            .title("All profiles")
            .description(
                "General first, then the regex profiles in the order they are tried, then the \
                 games. Own settings: the values a profile sets itself; it inherits the rest. \
                 Choose one to change it on the right.",
            )
            .build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_valign(gtk::Align::Center);
        let filter = gtk::SearchEntry::builder()
            .placeholder_text("Filter profiles")
            .width_chars(22)
            .build();
        buttons.append(&filter);
        let new_game = self.button("New game", editing, |ui| ui.create(Kind::Game));
        let new_regex = self.button("New regex", editing, |ui| ui.create(Kind::Regex));
        buttons.append(&new_game);
        buttons.append(&new_regex);
        // narrow: a shorter filter, and new regex profiles from the main menu alone
        let (weak, regex) = (filter.downgrade(), new_regex.downgrade());
        adapt(&filter, move |narrow| {
            let (Some(filter), Some(regex)) = (weak.upgrade(), regex.upgrade()) else {
                return false;
            };
            regex.set_visible(narrow < 4);
            filter.set_width_chars(if narrow >= 1 { 10 } else { 22 });
            true
        });
        let as_grid = gtk::ToggleButton::builder()
            .icon_name("view-grid-symbolic")
            .tooltip_text("Games as cards")
            .build();
        name_icon_button(&as_grid, "Games as cards");
        let as_list = gtk::ToggleButton::builder()
            .icon_name("view-list-symbolic")
            .tooltip_text("All in one list")
            .group(&as_grid)
            .build();
        name_icon_button(&as_list, "All in one list");
        let views = gtk::Box::builder().css_classes(["linked"]).build();
        views.append(&as_grid);
        views.append(&as_list);
        buttons.append(&views);
        // the games by name or by when they were played last
        let sort = gtk::DropDown::from_strings(&["By name", "Last played"]);
        sort.set_selected(u32::from(self.by_last_played.get()));
        sort.set_tooltip_text(Some("Order of the games"));
        sort.connect_selected_notify(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |sort| {
                ui.by_last_played.set(sort.selected() == 1);
                ui.keep_choices();
                ui.repaint();
            }
        ));
        buttons.insert_child_after(&sort, Some(&filter));
        // large cards, or small ones to see more games at once
        let size = gtk::DropDown::from_strings(&["Large cards", "Small cards"]);
        size.set_selected(u32::from(self.small_cards.get()));
        size.set_tooltip_text(Some("Size of the games' cards"));
        size.connect_selected_notify(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |size| {
                ui.small_cards.set(size.selected() == 1);
                ui.keep_choices();
                ui.repaint();
            }
        ));
        buttons.insert_child_after(&size, Some(&sort));
        // the tools on a line of their own under the heading, the filter taking the room:
        // beside the heading they made the page wider than the room beside the details
        filter.set_hexpand(true);
        buttons.set_margin_top(6);
        head.add(&buttons);
        groups.push(head.clone());

        let editing_allowed = matches!(editing, Editing::Allowed);
        // the general and the regex profiles in their order, which decides; the games by name
        // or by when they were played last
        let mut lines = profiles.table.clone();
        let first_game = lines
            .iter()
            .position(|line| {
                matches!(
                    line.profile.reference,
                    gamecore_ui::model::Origin::Game { .. }
                )
            })
            .unwrap_or(lines.len());
        let by_last_played = self.by_last_played.get();
        lines[first_game..].sort_by(|a, b| {
            let by_name = a.name.to_lowercase().cmp(&b.name.to_lowercase());
            if by_last_played {
                b.last_played.cmp(&a.last_played).then(by_name)
            } else {
                by_name
            }
        });
        // an ignored game is no game: it has a small part of its own further down
        let game_count = lines[first_game..]
            .iter()
            .filter(|line| !line.ignored)
            .count();
        let is_game = |line: &view::ProfileLine| {
            matches!(
                line.profile.reference,
                gamecore_ui::model::Origin::Game { .. }
            )
        };
        let cells = |line: &view::ProfileLine| {
            vec![
                line.name.clone(),
                line.kind.clone(),
                line.matches.clone(),
                line.makes.clone(),
                line.own.clone(),
                line.source.clone(),
            ]
        };
        let columns = [
            ("Name", false),
            ("Kind", false),
            ("Key or pattern", true),
            ("Makes", false),
            ("Own settings", false),
            ("Source", false),
        ];
        // a list of profiles whose lines can be filtered and chosen
        let listed = |lines: Vec<view::ProfileLine>| {
            let rows: Vec<Vec<String>> = lines.iter().map(cells).collect();
            // the pattern whole in the tooltip; a summary of it dimmed, it is no pattern
            let styles: Vec<LineStyle> = lines
                .iter()
                .map(|line| LineStyle {
                    tip: Some((2, line.written.clone())),
                    faint: line.summed_up.then_some(2),
                    ..LineStyle::default()
                })
                .collect();
            let (view, selection) = table(&columns, &rows, &styles);
            let filter_model = gtk::FilterListModel::new(
                selection.model(),
                Some(gtk::CustomFilter::new(|_| true)),
            );
            let chosen = gtk::SingleSelection::builder()
                .model(&filter_model)
                .autoselect(false)
                .can_unselect(true)
                .build();
            chosen.set_selected(gtk::INVALID_LIST_POSITION);
            view.set_model(Some(&chosen));
            let words: Vec<String> = rows
                .iter()
                .map(|row| row.join(" ").to_lowercase())
                .collect();
            (view, chosen, filter_model, words, lines)
        };
        let rules = listed(
            lines
                .iter()
                .filter(|line| !is_game(line))
                .cloned()
                .collect(),
        );
        let everything = listed(lines.clone());

        let rules_group = adw::PreferencesGroup::builder()
            .title(format!("General and regex profiles ({first_game})"))
            .build();
        rules_group.add(&rules.0);
        let games_group = adw::PreferencesGroup::builder()
            .title(format!("Games ({game_count})"))
            .build();
        let list_group = adw::PreferencesGroup::new();
        list_group.add(&everything.0);

        // the games as cards, as many side by side as the width holds
        let games = gtk::FlowBox::builder()
            .homogeneous(true)
            .min_children_per_line(2)
            .max_children_per_line(16)
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(true)
            .column_spacing(livery::GAP as u32)
            .row_spacing(20)
            .css_classes(["gc-games"])
            // the last picture of a row leans out of it
            .margin_end(lean(self.poster().1))
            .valign(gtk::Align::Start)
            .build();
        let mut shown = Vec::new();
        for line in lines.iter().filter(|line| is_game(line) && !line.ignored) {
            let card = self.game_card(line, editing);
            games.append(&card);
            shown.push((line.profile.reference.clone(), games.clone(), card));
        }
        games_group.add(&games);
        if shown.is_empty() {
            // the empty state stays in sight: it says what to do
            games_group.add(
                &gtk::Label::builder()
                    .label(
                        "No game has a profile of its own yet: every game gets the general \
                         profile. Add one with New game, or from a game GameCore has seen.",
                    )
                    .wrap(true)
                    .xalign(0.0)
                    .css_classes(["dim-label"])
                    .build(),
            );
        }

        // a card chosen: none of the short list; a line of the short list chosen: no card
        games.connect_child_activated(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            #[strong(rename_to = rules_chosen)]
            rules.1,
            #[strong]
            lines,
            move |games, card| {
                games.select_child(card);
                rules_chosen.set_selected(gtk::INVALID_LIST_POSITION);
                let chosen = ui
                    .profiles_selection
                    .borrow()
                    .iter()
                    .find(|(_, _, shown)| shown == card)
                    .map(|(reference, _, _)| reference.clone());
                if let Some(chosen) = chosen {
                    ui.choose_profile(&lines, &chosen, editing_allowed);
                    ui.reveal_details("profiles");
                }
            }
        ));

        // the filter keeps the cards and the lines whose name, key or pattern holds what is
        // typed
        {
            let cards: Vec<(gtk::FlowBoxChild, String)> = shown
                .iter()
                .filter_map(|(reference, _, card)| {
                    lines
                        .iter()
                        .find(|line| line.profile.reference == *reference)
                        .map(|line| (card.clone(), cells(line).join(" ").to_lowercase()))
                })
                .collect();
            let lists = [
                (rules.2.clone(), rules.3.clone()),
                (everything.2.clone(), everything.3.clone()),
            ];
            let apply = move |text: &str| {
                let text = text.to_lowercase();
                for (card, words) in &cards {
                    card.set_visible(text.is_empty() || words.contains(&text));
                }
                for (model, words) in &lists {
                    let (text, words) = (text.clone(), words.clone());
                    model.set_filter(Some(&gtk::CustomFilter::new(move |item| {
                        let index: usize = item
                            .downcast_ref::<gtk::StringObject>()
                            .and_then(|text| text.string().parse().ok())
                            .unwrap_or(0);
                        text.is_empty()
                            || words.get(index).is_some_and(|words| words.contains(&text))
                    })));
                }
            };
            let before = self.profile_filter.borrow().clone();
            if !before.is_empty() {
                filter.set_text(&before);
                apply(&before);
            }
            filter.connect_search_changed(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |entry| {
                    *ui.profile_filter.borrow_mut() = entry.text().to_string();
                    apply(&entry.text());
                }
            ));
        }

        // keep the profile that was chosen, also when the page is made anew
        // chosen only while its sheet is open: closing it forgets the profile
        let chosen = self.chosen_profile.borrow().clone();
        if let Some(chosen) = &chosen {
            if let Some((_, games, card)) =
                shown.iter().find(|(reference, _, _)| reference == chosen)
            {
                games.select_child(card);
            }
            for list in [&rules, &everything] {
                if let Some(index) = list
                    .4
                    .iter()
                    .position(|line| line.profile.reference == *chosen)
                {
                    list.1.set_selected(index as u32);
                }
            }
            // after the page is shown: the window is in the middle of showing it now
            let (lines, chosen) = (lines.clone(), chosen.clone());
            let ui = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.choose_profile(&lines, &chosen, editing_allowed);
                }
            });
        }
        self.keep_choosers(
            "profiles",
            vec![
                Chooser::Lines(rules.1.downgrade()),
                Chooser::Lines(everything.1.downgrade()),
                Chooser::Cards(games.downgrade()),
            ],
        );
        for (list, cards) in [(&rules, Some(games.clone())), (&everything, None)] {
            let listed = list.4.clone();
            let all = lines.clone();
            list.1.connect_selected_notify(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |selection| {
                    let index: Option<usize> = selection
                        .selected_item()
                        .and_downcast::<gtk::StringObject>()
                        .and_then(|text| text.string().parse().ok());
                    let Some(line) = index.and_then(|index| listed.get(index)) else {
                        return;
                    };
                    if let Some(cards) = &cards {
                        cards.unselect_all();
                    }
                    let chosen = line.profile.reference.clone();
                    ui.choose_profile(&all, &chosen, editing_allowed);
                    ui.reveal_details("profiles");
                }
            ));
        }
        *self.profiles_selection.borrow_mut() = shown;
        *self.profiles_list.borrow_mut() = Some((
            everything.1.clone(),
            everything
                .4
                .iter()
                .map(|line| line.profile.reference.clone())
                .collect(),
        ));
        *self.profiles_rules.borrow_mut() = Some((
            rules.1.clone(),
            rules
                .4
                .iter()
                .map(|line| line.profile.reference.clone())
                .collect(),
        ));

        // jumps to the parts of the page, so that the last one is not far below the first
        let jumps = gtk::Box::builder().spacing(6).margin_top(6).build();
        let jump = |label: String, group: &adw::PreferencesGroup| {
            let button = jump_button(&label);
            let (group, root, column) = (
                group.downgrade(),
                self.profiles.root.downgrade(),
                self.profiles.column.downgrade(),
            );
            button.connect_clicked(move |_| {
                let (Some(group), Some(root), Some(column)) =
                    (group.upgrade(), root.upgrade(), column.upgrade())
                else {
                    return;
                };
                if let Some(at) = group.compute_point(&column, &gtk::graphene::Point::new(0.0, 0.0))
                {
                    root.vadjustment().set_value(f64::from(at.y()) - 12.0);
                }
            });
            jumps.append(&button);
            button
        };
        let to_rules = jump(format!("General and regex ({first_game})"), &rules_group);
        let to_games = jump(format!("Games ({game_count})"), &games_group);
        let to_list = jump(format!("All profiles ({})", lines.len()), &list_group);
        head.add(&jumps);
        // there whenever the page has two parts or more to jump to, with large cards and small
        // ones alike - not only while it is taller than the window
        let weak = jumps.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(jumps) = weak.upgrade() {
                show_jumps(&jumps);
            }
        });
        let jumps_shown = jumps.downgrade();
        *self.profiles_jumps.borrow_mut() = Some(jumps);
        // cards or list, as the user left it
        let show_list = {
            let (rules_group, games_group, list_group) =
                (rules_group.clone(), games_group.clone(), list_group.clone());
            move |list: bool| {
                rules_group.set_visible(!list);
                games_group.set_visible(!list);
                list_group.set_visible(list);
                to_rules.set_visible(!list);
                to_games.set_visible(!list);
                to_list.set_visible(list);
                size.set_visible(!list);
                if let Some(jumps) = jumps_shown.upgrade() {
                    show_jumps(&jumps);
                }
            }
        };
        // as the user left it; the first time, the cards
        let list = self.profiles_as_list.get().unwrap_or(false);
        show_list(list);
        if list {
            as_list.set_active(true);
        } else {
            as_grid.set_active(true);
        }
        as_list.connect_toggled(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |button| {
                ui.profiles_as_list.set(Some(button.is_active()));
                ui.keep_choices();
                show_list(button.is_active());
            }
        ));
        *self.profiles_views.borrow_mut() = Some((as_grid.clone(), as_list.clone()));
        groups.push(rules_group);
        groups.push(games_group);
        groups.push(list_group);

        // games GameCore has seen start that have no profile of their own yet
        if !profiles.detected.is_empty() {
            let detected_group = adw::PreferencesGroup::builder()
                .title(format!("Detected games ({})", profiles.detected.len()))
                .description(
                    "GameCore recognised these games when they started; they get the general \
                     profile. Add a profile to give one settings of its own, or ignore one that \
                     is no game from its menu.",
                )
                .build();
            let cards = gtk::FlowBox::builder()
                .homogeneous(true)
                .min_children_per_line(2)
                .max_children_per_line(16)
                .selection_mode(gtk::SelectionMode::None)
                .column_spacing(livery::GAP as u32)
                .row_spacing(20)
                .css_classes(["gc-games"])
                // the last picture of a row leans out of it
                .margin_end(lean(self.poster().1))
                .valign(gtk::Align::Start)
                .build();
            let mut detected = profiles.detected.clone();
            if !self.by_last_played.get() {
                detected.sort_by_key(|line| line.name.to_lowercase());
            }
            // a game with a picture as a poster's card; one without as a compact line
            let rows = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list"])
                .build();
            for line in &detected {
                if picture_path(&line.key, &line.name, gamecore_ui::art::Art::Poster).is_some() {
                    cards.append(&self.detected_card(line, editing));
                } else {
                    rows.append(&self.detected_row(line, editing));
                }
            }
            if cards.first_child().is_some() {
                detected_group.add(&cards);
            }
            if rows.first_child().is_some() {
                if cards.first_child().is_some() {
                    rows.set_margin_top(16);
                }
                detected_group.add(&rows);
            }
            // its jump, after the others
            if let Some(jumps) = self.profiles_jumps.borrow().as_ref() {
                let button = jump_button(&format!("Detected games ({})", profiles.detected.len()));
                let (group, root, column) = (
                    detected_group.downgrade(),
                    self.profiles.root.downgrade(),
                    self.profiles.column.downgrade(),
                );
                button.connect_clicked(move |_| {
                    let (Some(group), Some(root), Some(column)) =
                        (group.upgrade(), root.upgrade(), column.upgrade())
                    else {
                        return;
                    };
                    if let Some(at) =
                        group.compute_point(&column, &gtk::graphene::Point::new(0.0, 0.0))
                    {
                        root.vadjustment().set_value(f64::from(at.y()) - 12.0);
                    }
                });
                jumps.append(&button);
            }
            groups.push(detected_group);
        }

        // games GameCore leaves alone: findable, and to be taken back
        if !profiles.ignored.is_empty() {
            let title = format!("Ignored ({})", profiles.ignored.len());
            let ignored_group = adw::PreferencesGroup::builder()
                .title(&title)
                .description(
                    "Their game profile says ignore = true: GameCore leaves these programs \
                     alone, they get no settings, not even those of the general profile.",
                )
                .build();
            for line in &profiles.ignored {
                let row = adw::ActionRow::builder()
                    .title(&line.name)
                    .subtitle(&line.subtitle)
                    .use_markup(false)
                    .build();
                let target = line.profile.clone();
                let stop = self.button("Stop ignoring", editing, move |ui| {
                    ui.stop_ignoring(&target)
                });
                if editing_allowed {
                    stop.set_tooltip_text(Some(&line.stop));
                }
                row.add_suffix(&stop);
                let menu = self.card_menu(&line.profile, editing, Some(&line.name));
                menu.set_valign(gtk::Align::Center);
                row.add_suffix(&menu);
                ignored_group.add(&row);
            }
            if let Some(jumps) = self.profiles_jumps.borrow().as_ref() {
                let button = jump_button(&title);
                let (group, root, column) = (
                    ignored_group.downgrade(),
                    self.profiles.root.downgrade(),
                    self.profiles.column.downgrade(),
                );
                button.connect_clicked(move |_| {
                    let (Some(group), Some(root), Some(column)) =
                        (group.upgrade(), root.upgrade(), column.upgrade())
                    else {
                        return;
                    };
                    if let Some(at) =
                        group.compute_point(&column, &gtk::graphene::Point::new(0.0, 0.0))
                    {
                        root.vadjustment().set_value(f64::from(at.y()) - 12.0);
                    }
                });
                jumps.append(&button);
            }
            groups.push(ignored_group);
        }

        if !profiles.options.is_empty() {
            let options = adw::PreferencesGroup::builder()
                .title("Detection")
                .description(
                    "Set only in the configuration file, not here: at its top, before the \
                     general profile ([default]); on NixOS in services.gamecore.settings.",
                )
                .build();
            // seldom needed: folded away
            let folded = adw::ExpanderRow::builder()
                .title("How games are found")
                .subtitle(
                    profiles
                        .options
                        .iter()
                        .map(|row| format!("{}: {}", row.title, row.value))
                        .collect::<Vec<_>>()
                        .join(" \u{00b7} "),
                )
                .subtitle_lines(1)
                .use_markup(false)
                .build();
            for row in &profiles.options {
                folded.add_row(&row_widget(row));
            }
            self.remember_expansion(&folded, "detection");
            options.add(&folded);
            groups.push(options);
        }
        // the wine template's list: worth knowing, seldom needed - below the profiles
        if let Some(note) = &profiles.template {
            groups.push(self.template_group(note));
        }
        groups.push(source);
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
        self.open_editor_in(draft, None);
    }

    /// Let the user pick a picture for the game; a copy is kept with their own files.
    fn choose_picture(self: &Rc<Self>, key: &str) {
        let images = gtk::FileFilter::new();
        images.set_name(Some("Pictures"));
        for kind in gamecore_ui::art::OWN_KINDS {
            images.add_suffix(kind);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&images);
        let dialog = gtk::FileDialog::builder()
            .title("Picture of the game")
            .filters(&filters)
            .default_filter(&images)
            .modal(true)
            .build();
        let key = key.to_string();
        dialog.open(
            Some(&self.window),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |chosen| {
                    let Some(path) = chosen.ok().and_then(|file| file.path()) else {
                        return;
                    };
                    let Some(home) = std::env::var_os("HOME") else {
                        return;
                    };
                    // kept as the card shows it: cut to a poster's shape, 600×900
                    let kept = prepare_cover(&path, &std::env::temp_dir()).and_then(|ready| {
                        let kept = gamecore_ui::art::choose_own_picture(
                            std::path::Path::new(&home),
                            &key,
                            &ready,
                        )
                        .map_err(|error| error.to_string());
                        let _ = std::fs::remove_file(&ready);
                        kept
                    });
                    match kept {
                        Ok(_) => ui.repaint(),
                        Err(error) => ui.toast(&format!("The picture could not be kept: {error}")),
                    }
                }
            ),
        );
    }

    /// Back to the picture the machine has of the game, or its initials.
    fn drop_picture(self: &Rc<Self>, key: &str) {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        match gamecore_ui::art::drop_own_picture(std::path::Path::new(&home), key) {
            Ok(()) => self.repaint(),
            Err(error) => self.toast(&format!("The picture could not be removed: {error}")),
        }
    }

    /// Make every page anew from what the daemon said last: something they show changed
    /// outside of it, such as a picture.
    fn repaint(self: &Rc<Self>) {
        let pages = {
            let snapshot = self.snapshot.borrow();
            let Some(snapshot) = snapshot.as_ref() else {
                return;
            };
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            view::pages(snapshot, now)
        };
        forget_pictures();
        *self.shown.borrow_mut() = None;
        self.show(pages);
    }

    /// The size of a game's card, as the user chose it.
    fn poster(&self) -> (i32, i32) {
        if self.small_cards.get() {
            SMALL_POSTER
        } else {
            POSTER
        }
    }

    /// Keep what the user chose about the window for the next start.
    fn keep_choices(&self) {
        let file = choices_file();
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            &file,
            serde_json::json!({
                "profiles_as_list": self.profiles_as_list.get(),
                "details_pinned": self.details_pinned.get(),
                "sort": if self.by_last_played.get() { "last-played" } else { "name" },
                "cards": if self.small_cards.get() { "small" } else { "large" },
            })
            .to_string(),
        );
    }

    /// The details beside the page shown, if it has any.
    fn shown_split(&self) -> Option<adw::OverlaySplitView> {
        let name = self.stack.visible_child_name()?;
        self.splits
            .borrow()
            .iter()
            .find(|(page, _)| *page == name.as_str())
            .map(|(_, split)| split.clone())
    }

    /// The details button is there while the details of the page shown slide in.
    fn sync_details_button(&self) {
        let split = self.shown_split();
        let sliding = split.as_ref().is_some_and(|split| split.is_collapsed());
        self.details_button.set_visible(sliding);
        let shown = split.is_some_and(|split| split.shows_sidebar());
        if self.details_button.is_active() != shown {
            self.details_button.set_active(shown);
        }
    }

    /// Something was chosen whose details are beside it: while they slide in, they come.
    fn reveal_details(&self, page: &str) {
        if let Some(split) = self.split_of(page).filter(|split| split.is_collapsed()) {
            split.set_show_sidebar(true);
        }
    }

    /// The sheet of `page`, if it has one.
    fn split_of(&self, page: &str) -> Option<adw::OverlaySplitView> {
        self.splits
            .borrow()
            .iter()
            .find(|(name, _)| *name == page)
            .map(|(_, split)| split.clone())
    }

    /// What can be chosen on `page` now, in place of what the page held before.
    fn keep_choosers(&self, page: &'static str, choosers: Vec<Chooser>) {
        let mut all = self.choosers.borrow_mut();
        all.retain(|(shown, _)| *shown != page);
        all.extend(choosers.into_iter().map(|chooser| (page, chooser)));
    }

    /// The sheet of `page` is closed: nothing on the page stays chosen.
    fn sheet_closed(&self, page: &str) {
        self.chosen_lines
            .borrow_mut()
            .retain(|(shown, _)| *shown != page);
        if page == "profiles" {
            *self.chosen_profile.borrow_mut() = None;
        }
        // not borrowed while they let go: that tells their pages
        let choosers: Vec<Chooser> = self
            .choosers
            .borrow()
            .iter()
            .filter(|(shown, _)| *shown == page)
            .map(|(_, chooser)| match chooser {
                Chooser::Lines(lines) => Chooser::Lines(lines.clone()),
                Chooser::Cards(cards) => Chooser::Cards(cards.clone()),
            })
            .collect();
        for chooser in choosers {
            chooser.unchoose();
        }
    }

    /// A table whose chosen line has its details in the sheet of `page`: choosing a line opens
    /// the sheet; made anew while the sheet is open, the line chosen before is chosen again.
    /// `titles`: by line of the table, what names it (None: a heading, never chosen).
    fn choose_with_sheet(
        self: &Rc<Self>,
        page: &'static str,
        selection: &gtk::SingleSelection,
        titles: Vec<Option<String>>,
    ) {
        let open = self
            .split_of(page)
            .is_some_and(|split| split.shows_sidebar());
        let before = self
            .chosen_lines
            .borrow()
            .iter()
            .find(|(shown, _)| *shown == page)
            .map(|(_, title)| title.clone());
        if let Some(line) = before.filter(|_| open).and_then(|before| {
            titles
                .iter()
                .position(|title| title.as_deref() == Some(before.as_str()))
        }) {
            selection.set_selected(line as u32);
        }
        selection.connect_selected_notify(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |selection| {
                let Some(title) = titles.get(selection.selected() as usize).cloned().flatten()
                else {
                    return;
                };
                {
                    let mut chosen = ui.chosen_lines.borrow_mut();
                    chosen.retain(|(shown, _)| *shown != page);
                    chosen.push((page, title));
                }
                ui.reveal_details(page);
            }
        ));
        self.keep_choosers(page, vec![Chooser::Lines(selection.downgrade())]);
    }

    /// A profile chosen on the profiles page, as a card or in the list: it is remembered and,
    /// where profiles can be changed, edited beside.
    fn choose_profile(
        self: &Rc<Self>,
        lines: &[view::ProfileLine],
        chosen: &gamecore_ui::model::Origin,
        editing_allowed: bool,
    ) {
        // what is not saved beside the table stays: when the page is made anew, and when
        // another profile is chosen until the user says that it may go
        let beside = self.shared.beside.borrow().clone();
        let unsaved = beside.and_then(|beside| Some((beside.unsaved()?, beside)));
        if let Some((edited, beside)) = unsaved {
            let (lines, chosen) = (lines.to_vec(), chosen.clone());
            let ui = Rc::downgrade(self);
            if edited == chosen {
                *self.chosen_profile.borrow_mut() = Some(chosen.clone());
                beside.open_when_saved(move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.choose_profile(&lines, &chosen, editing_allowed);
                    }
                });
                return;
            }
            // chosen while it is asked, too: the page may be made anew meanwhile
            *self.chosen_profile.borrow_mut() = Some(edited);
            beside.ask_to_discard(move |discard| {
                let Some(ui) = ui.upgrade() else { return };
                if discard {
                    *ui.shared.beside.borrow_mut() = None;
                    *ui.chosen_profile.borrow_mut() = Some(chosen);
                }
                // the page made anew marks the profile chosen now, and opens it
                ui.repaint();
            });
            return;
        }
        *self.chosen_profile.borrow_mut() = Some(chosen.clone());
        if let Some(line) = lines.iter().find(|line| line.profile.reference == *chosen) {
            if editing_allowed {
                self.edit_beside(&line.profile);
            }
        }
    }

    /// The profile in the editor beside the table of profiles, instead of a page of its own.
    fn edit_beside(self: &Rc<Self>, target: &ProfileRef) {
        self.open_editor_in(
            |list| Ui::find(list, target).map(|profile| Draft::edit(&profile, list.revision)),
            Some(self.beside.clone()),
        );
    }

    fn open_editor_in(
        self: &Rc<Self>,
        draft: impl FnOnce(&ProfileList) -> Option<Draft>,
        beside: Option<adw::Bin>,
    ) {
        let Some((list, hello, support)) = self.start() else {
            return;
        };
        let Some(draft) = draft(&list) else {
            self.toast("The profile is gone.");
            return;
        };
        // beside the table it is also opened anew while another page is shown
        if beside.is_none() {
            self.stack.set_visible_child_name("profiles");
        }
        // what the profile would inherit, from what the daemon said about its game
        let below = self
            .snapshot
            .borrow()
            .as_ref()
            .and_then(|snapshot| edit::layers_below(&draft, &list, &snapshot.effective));
        // the games seen once, offered for the key of a new game profile
        let seen = self
            .snapshot
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.seen.clone())
            .unwrap_or_default();
        editor::open(
            &self.window,
            self.shared.clone(),
            draft,
            list,
            &support,
            &hello,
            editor::Opening {
                below,
                beside,
                seen,
            },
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

    /// A new game profile for a game seen once: its key and name filled in.
    fn add_seen(self: &Rc<Self>, key: &str, name: &str) {
        let (key, name) = (key.to_string(), name.to_string());
        self.open_editor(move |list| {
            let mut draft = Draft::new(Kind::Game, list.revision);
            draft.profile.key = Some(key);
            draft.profile.name = Some(name);
            Some(draft)
        });
    }

    /// No longer offer a game seen once; it is seen again when it starts again.
    fn forget(self: &Rc<Self>, key: &str) {
        let answer = self
            .shared
            .worker
            .call("games.forget", json!({ "keys": [key] }));
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = ui)]
            self,
            async move {
                match answer.recv().await {
                    Ok(Ok(_)) => {
                        ui.toast("Forgotten until it starts again");
                        ui.shared.worker.ask();
                    }
                    Ok(Err(error)) => ui.report("The game was not forgotten", &error),
                    Err(_) => {}
                }
            }
        ));
    }

    /// Leave a game seen once alone: a game profile of its own with `ignore = true`, as
    /// "Add profile" would write one. It moves from the detected games to the ignored ones.
    fn ignore(self: &Rc<Self>, key: &str, name: &str) {
        let Some((list, _, _)) = self.start() else {
            return;
        };
        if list
            .in_effect(&gamecore_ui::model::Origin::Game {
                key: key.to_string(),
            })
            .is_some()
        {
            // a profile came since: never write over it
            self.toast("The game has a profile by now.");
            return;
        }
        let params = edit::ignore_params(key, name, list.revision);
        self.profile_call(
            "profiles.set",
            params,
            "Ignored: GameCore leaves it alone",
            "The game was not ignored",
        );
    }

    /// Let GameCore look after an ignored game again: delete the profile "Ignore" made, or
    /// switch `ignore` off in one that holds more, so that nothing of it is lost.
    fn stop_ignoring(self: &Rc<Self>, target: &ProfileRef) {
        let Some((list, _, _)) = self.start() else {
            return;
        };
        let Some(profile) = Ui::find(&list, target) else {
            self.toast("The profile is gone.");
            return;
        };
        let (method, params) = match edit::stop_ignoring(&profile, &list) {
            edit::StopIgnoring::Delete(params) => ("profiles.delete", params),
            edit::StopIgnoring::Unset(params) => ("profiles.set", params),
        };
        self.profile_call(
            method,
            params,
            "No longer ignored",
            "The game is still ignored",
        );
    }

    /// Change the profiles without the editor; the new list comes with the daemon's event.
    fn profile_call(self: &Rc<Self>, method: &str, params: Value, done: &str, failed: &str) {
        let answer = self.shared.worker.call(method, params);
        let (done, failed) = (done.to_string(), failed.to_string());
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = ui)]
            self,
            async move {
                match answer.recv().await {
                    Ok(Ok(_)) => ui.toast(&done),
                    Ok(Err(error)) => ui.report(&failed, &error),
                    Err(_) => {}
                }
            }
        ));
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

/// A row with a title and a remark, both taken literally.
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

pub(crate) fn pill_widget(pill: &Pill) -> gtk::Label {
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

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::gdk_pixbuf::{Colorspace, Pixbuf};

    /// A picture of `width`×`height` written as `kind` into `dir`.
    fn picture(
        dir: &std::path::Path,
        name: &str,
        width: i32,
        height: i32,
        alpha: bool,
    ) -> std::path::PathBuf {
        let pixbuf = Pixbuf::new(Colorspace::Rgb, alpha, 8, width, height).unwrap();
        pixbuf.fill(0x3080c0ff);
        let kind = if name.ends_with(".png") {
            "png"
        } else {
            "jpeg"
        };
        let path = dir.join(name);
        pixbuf.savev(&path, kind, &[]).unwrap();
        path
    }

    #[test]
    fn a_chosen_picture_is_kept_as_a_poster_of_600_by_900() {
        let dir = std::env::temp_dir().join(format!("gamecore-cover-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, width, height, alpha, kind) in [
            // a large photo, a transparent logo, a very wide banner
            ("photo.jpg", 4000, 3000, false, "jpg"),
            ("logo.png", 512, 512, true, "png"),
            ("banner.jpg", 3840, 400, false, "jpg"),
        ] {
            let source = picture(&dir, name, width, height, alpha);
            let out = dir.join("out");
            std::fs::create_dir_all(&out).unwrap();
            let kept = prepare_cover(&source, &out).unwrap();
            assert_eq!(kept.extension().unwrap(), kind, "{name}");
            let back = Pixbuf::from_file(&kept).unwrap();
            assert_eq!((back.width(), back.height()), COVER, "{name}");
            assert_eq!(back.has_alpha(), alpha, "{name}");
            std::fs::remove_file(kept).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

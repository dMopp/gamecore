//! The livery of the window: a slab in the user's accent, cut at a slant, with the name of what
//! a page is about; beside it the games, or the CPUs at work; under it the tuned values as
//! slanted tiles, and the load of the CPUs with its last two minutes.
//!
//! Drawn with cairo in the colours of the theme: an area's own colour is the accent (class
//! `gc-slab`), the one of its parent that of the words.

use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gamecore_ui::load::{Meter, LOOKS};
use gamecore_ui::view::{CoreGroup, Favoured};
use gtk::{cairo, gdk, gdk_pixbuf::Pixbuf, glib};

/// How far everything leans: to the left by this much of its height.
pub const SLANT: f64 = 0.25;
/// The gap between slanted things.
pub const GAP: f64 = 12.0;

thread_local! {
    /// What the order of the games on the stage is made from: a number, and the game that was
    /// the first in the order before.
    static MIX: Cell<(u32, u64)> = Cell::new((glib::random_int(), 0));
    /// The game that is the first now.
    static SHOWN_FIRST: Cell<u64> = const { Cell::new(0) };
    /// How high the head of the window is: the slab begins there and goes on in the page.
    static HEAD: Cell<f64> = const { Cell::new(47.0) };
    /// How busy the CPUs are, for everything that shows it.
    static LOAD: RefCell<Meter> = RefCell::new(Meter::default());
    /// What shows the load: each shows it again if it can be seen; false once it is gone.
    static FOLLOWING: RefCell<Vec<Box<dyn Fn() -> bool>>> = const { RefCell::new(Vec::new()) };
    /// The pictures of the stages, by file and the height they were made for.
    static PICTURES: RefCell<std::collections::HashMap<(PathBuf, i32, i32), Option<Pixbuf>>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Measure how busy the CPUs are and show it where it can be seen.
pub fn refresh_load() {
    let all = FOLLOWING.with(|all| std::mem::take(&mut *all.borrow_mut()));
    LOAD.with(|load| load.borrow_mut().look());
    let kept: Vec<_> = all.into_iter().filter(|show| show()).collect();
    FOLLOWING.with(|all| all.borrow_mut().extend(kept));
}

/// Begin to measure anew: the time before - the window was not open, or not seen - is not
/// what is to be shown.
pub fn restart_load() {
    LOAD.with(|load| {
        let mut load = load.borrow_mut();
        *load = Meter::default();
        load.look();
    });
}

/// Have `show` follow the load as long as `widget` lives, whenever it can be seen.
fn follow_load<W: IsA<gtk::Widget>>(widget: &W, show: impl Fn(&W) + 'static) {
    let show = Rc::new(show);
    let mapped = show.clone();
    // its page is opened: the load as last measured, not what it was when last seen
    widget.connect_map(move |widget| mapped(widget));
    let weak = widget.downgrade();
    FOLLOWING.with(|all| {
        all.borrow_mut().push(Box::new(move || {
            let Some(widget) = weak.upgrade() else {
                return false;
            };
            if widget.is_mapped() {
                show(&widget);
            }
            true
        }))
    });
}

/// Forget the pictures made: one of them changed.
pub fn forget_pictures() {
    PICTURES.with(|made| made.borrow_mut().clear());
}

/// Where the slab ends at the very top of a window this wide: in a narrow one it is all slab.
fn edge(width: f64) -> f64 {
    if width <= 860.0 {
        width * 2.0
    } else {
        (width * 0.56).clamp(660.0, 1100.0)
    }
}

/// How wide the words on the slab may be, by how narrow the window is.
fn room(narrow: u8) -> i32 {
    match narrow {
        0 => 860,
        1 => 640,
        2 => 520,
        3 => 430,
        _ => 580,
    }
}

fn paint(context: &cairo::Context, colour: gdk::RGBA, alpha: f64) {
    context.set_source_rgba(
        colour.red().into(),
        colour.green().into(),
        colour.blue().into(),
        f64::from(colour.alpha()) * alpha,
    );
}

/// The colour of the accent and that of the words, for an area that draws.
fn colours(area: &gtk::DrawingArea) -> (gdk::RGBA, gdk::RGBA) {
    let accent = area.color();
    (
        accent,
        area.parent().map_or(accent, |parent| parent.color()),
    )
}

/// The path of something slanted: from `left` to `right` at the height `top` of a drawing whose
/// slant begins at the height 0, down to `bottom`.
pub fn slanted(context: &cairo::Context, left: f64, right: f64, top: f64, bottom: f64) {
    context.new_path();
    context.move_to(left - SLANT * top, top);
    context.line_to(right - SLANT * top, top);
    context.line_to(right - SLANT * bottom, bottom);
    context.line_to(left - SLANT * bottom, bottom);
    context.close_path();
}

/// The head of the window on its piece of the slab.
pub fn head(bar: &adw::HeaderBar) -> gtk::Overlay {
    let area = gtk::DrawingArea::builder().css_classes(["gc-slab"]).build();
    area.set_draw_func(|area, context, width, height| {
        let (accent, _) = colours(area);
        HEAD.with(|head| head.set(height.into()));
        slanted(context, -1000.0, edge(width.into()), 0.0, height.into());
        paint(context, accent, 1.0);
        let _ = context.fill();
    });
    let whole = gtk::Overlay::builder()
        .child(&area)
        .css_classes(["gc-head"])
        .build();
    whole.add_overlay(bar);
    whole.set_measure_overlay(bar, true);
    let weak = whole.downgrade();
    super::adapt(&whole, move |narrow| {
        let Some(whole) = weak.upgrade() else {
            return false;
        };
        // all of it is slab
        if narrow >= 4 {
            whole.add_css_class("gc-full");
        } else {
            whole.remove_css_class("gc-full");
        }
        true
    });
    whole
}

/// The pictures of a game: its poster, and a wide one for a strip as wide as high.
#[derive(Clone, Hash)]
pub struct Cover {
    pub poster: PathBuf,
    pub wide: Option<PathBuf>,
}

/// What stands beside the slab.
pub enum Beside {
    /// Pictures of games, one slanted strip each: the first ones or, `mixed`, any of them.
    Games { covers: Vec<Cover>, mixed: bool },
    /// Every CPU as a slanted bar that fills with its load.
    Cores(Vec<CoreGroup>, Option<Favoured>),
    /// Nothing to show: stripes that run out.
    Stripes,
}

impl Beside {
    /// The CPUs of a machine, or stripes where they are not known.
    pub fn cores(total: usize, groups: &[CoreGroup], favoured: Option<&Favoured>) -> Beside {
        if total == 0 {
            return Beside::Stripes;
        }
        Beside::Cores(whole_groups(total, groups), favoured.cloned())
    }

    /// The pictures, or `other` without any.
    pub fn games_or(covers: Vec<Cover>, other: impl FnOnce() -> Beside) -> Beside {
        Beside::games(covers, false, other)
    }

    /// Some of the pictures, others after every `shuffle`, or `other` without any.
    pub fn some_of(covers: Vec<Cover>, other: impl FnOnce() -> Beside) -> Beside {
        Beside::games(covers, true, other)
    }

    fn games(covers: Vec<Cover>, mixed: bool, other: impl FnOnce() -> Beside) -> Beside {
        if covers.is_empty() {
            other()
        } else {
            Beside::Games { covers, mixed }
        }
    }
}

/// Have the stage show other games, in another order, from its next drawing on.
pub fn shuffle() {
    let first = SHOWN_FIRST.with(Cell::get);
    MIX.with(|mix| mix.set((glib::random_int(), first)));
    // those shown before are not needed again: a library of hundreds would pile up
    forget_pictures();
}

/// The covers in the order of the last `shuffle`, which holds however often the page is made
/// anew. The game that was the first before it is not the first again.
fn mixed(covers: &[Cover]) -> Vec<&Cover> {
    let (seed, before) = MIX.with(Cell::get);
    let place = |cover: &Cover| {
        let mut hasher = DefaultHasher::new();
        (seed, cover).hash(&mut hasher);
        hasher.finish()
    };
    let name = |cover: &Cover| {
        let mut hasher = DefaultHasher::new();
        cover.hash(&mut hasher);
        hasher.finish()
    };
    let mut order: Vec<&Cover> = covers.iter().collect();
    order.sort_by_cached_key(|cover| place(cover));
    if order.len() > 1 && name(order[0]) == before {
        order.rotate_left(1);
    }
    if let Some(first) = order.first() {
        SHOWN_FIRST.with(|shown| shown.set(name(first)));
    }
    order
}

/// The groups, or all CPUs as one where nothing tells them apart.
fn whole_groups(total: usize, groups: &[CoreGroup]) -> Vec<CoreGroup> {
    if groups.is_empty() {
        vec![CoreGroup {
            title: "All CPUs".to_string(),
            cpus: (0..total as u32).collect(),
            ..CoreGroup::default()
        }]
    } else {
        groups.to_vec()
    }
}

/// How high the stage is: the same on every page, so that nothing jumps from one to the next.
const STAGE: i32 = 360;

/// The top of a page over the whole width: `words` on the slab, and what stands beside it.
pub fn stage(words: &gtk::Box, beside: Beside) -> gtk::Overlay {
    let area = gtk::DrawingArea::builder()
        .css_classes(["gc-slab"])
        .content_height(STAGE)
        .build();
    let cores = matches!(beside, Beside::Cores(..));
    if cores {
        follow_load(&area, |area| area.queue_draw());
    }
    // opened again: it may be other games by now
    area.connect_map(|area| area.queue_draw());
    area.set_draw_func(move |area, context, width, height| {
        let (accent, plain) = colours(area);
        let (width, height) = (f64::from(width), f64::from(height));
        let head = HEAD.with(Cell::get);
        // as if the drawing began at the top of the window: one line from there to here
        context.translate(0.0, -head);
        let (top, bottom) = (head, head + height);
        let slab = edge(width);
        slanted(context, -1000.0, slab, top, bottom);
        paint(context, accent, 1.0);
        let _ = context.fill();
        let from = slab + GAP;
        if from - SLANT * bottom > width {
            return;
        }
        match &beside {
            Beside::Games { covers, mixed: mix } => {
                let covers = if *mix {
                    mixed(covers)
                } else {
                    covers.iter().collect()
                };
                // no strip narrower than a poster needs to be known; with few games they are
                // wider, and all of the room is taken
                let to = width + SLANT * bottom;
                let count = covers
                    .len()
                    .min(((to - from) / 190.0).floor().max(1.0) as usize);
                let step = (to - from) / count as f64;
                for (index, cover) in covers.iter().take(count).enumerate() {
                    let left = from + index as f64 * step;
                    let right = left + step - if index + 1 < count { GAP } else { 0.0 };
                    // a poster in a strip as wide as high would show a tenth of itself
                    let path = match &cover.wide {
                        Some(wide) if step > height => wide,
                        _ => &cover.poster,
                    };
                    let _ = context.save();
                    slanted(context, left, right, top, bottom);
                    context.clip();
                    let x = left - SLANT * bottom;
                    let wide = (right - SLANT * top).min(width) - x;
                    paint_cover(area, context, path, x, top, wide, height);
                    let _ = context.restore();
                }
            }
            Beside::Cores(groups, favoured) => {
                let count: usize = groups.iter().map(|group| group.cpus.len()).sum();
                // room between the groups as wide as a bar
                let slots = count + groups.len().saturating_sub(1);
                let to = width + SLANT * top - 24.0;
                // a processor with few CPUs: bars, not blocks
                let step = ((to - from) / slots.max(1) as f64).min(110.0);
                let gap = (step * 0.28).clamp(1.0, 9.0);
                let mut left = from;
                for group in groups {
                    for cpu in &group.cpus {
                        bar(
                            context,
                            (left, left + step - gap),
                            (top, bottom),
                            *cpu,
                            steered(favoured.as_ref(), *cpu),
                            (accent, plain),
                        );
                        left += step;
                    }
                    left += step;
                }
            }
            Beside::Stripes => stripes(context, accent, from, (top, bottom)),
        }
    });
    let cores = cores.then_some("gc-cores");
    let stage = gtk::Overlay::builder()
        .child(&area)
        .css_classes(cores.into_iter().collect::<Vec<_>>())
        .overflow(gtk::Overflow::Hidden)
        .build();
    words.add_css_class("gc-on-slab");
    let held = adw::Clamp::builder()
        .child(words)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .margin_start(28)
        .margin_top(20)
        .margin_bottom(28)
        .build();
    stage.add_overlay(&held);
    stage.set_measure_overlay(&held, true);
    let weak = held.downgrade();
    super::adapt(&held, move |narrow| {
        let Some(held) = weak.upgrade() else {
            return false;
        };
        held.set_maximum_size(room(narrow));
        held.set_tightening_threshold(room(narrow));
        true
    });
    stage
}

/// The stripes of the livery from `left` on: wide and strong, then narrower and fainter.
fn stripes(context: &cairo::Context, accent: gdk::RGBA, mut left: f64, (top, bottom): (f64, f64)) {
    for (wide, alpha) in [(90.0, 0.55), (54.0, 0.32), (30.0, 0.18), (14.0, 0.1)] {
        slanted(context, left, left + wide, top, bottom);
        paint(context, accent, alpha);
        let _ = context.fill();
        left += wide + GAP;
    }
}

/// Whether games are steered to `cpu`; where nothing steers them, every CPU is as good.
fn steered(favoured: Option<&Favoured>, cpu: u32) -> bool {
    favoured.is_none_or(|favoured| favoured.cpus.contains(&cpu))
}

/// A CPU as a slanted bar, filled from its foot as far as it is busy.
fn bar(
    context: &cairo::Context,
    (left, right): (f64, f64),
    (top, bottom): (f64, f64),
    cpu: u32,
    steered: bool,
    (accent, plain): (gdk::RGBA, gdk::RGBA),
) {
    slanted(context, left, right, top, bottom);
    paint(context, plain, 0.1);
    let _ = context.fill();
    let busy = LOAD.with(|load| load.borrow().busy(cpu)).unwrap_or(0.0);
    // never quite empty: it is there
    let high = ((bottom - top) * busy).max(2.0);
    slanted(context, left, right, bottom - high, bottom);
    if steered {
        paint(context, accent, 1.0);
    } else {
        paint(context, plain, 0.6);
    }
    let _ = context.fill();
}

/// Paint the picture in the file so that it covers the rectangle.
fn paint_cover(
    area: &gtk::DrawingArea,
    context: &cairo::Context,
    path: &std::path::Path,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) {
    let sharp = area.scale_factor().clamp(1, 2);
    // made for steps of the width: a window being resized does not read the file each time
    let wide = ((width / 160.0).ceil() * 160.0) as i32 * sharp;
    let high = height as i32 * sharp;
    let key = (path.to_path_buf(), wide, high);
    let made = PICTURES.with(|made| made.borrow().get(&key).cloned());
    let Some(picture) = made else {
        // the stage is there now and its picture follows
        PICTURES.with(|made| made.borrow_mut().insert(key.clone(), None));
        let weak = area.downgrade();
        glib::idle_add_local_once(move || {
            let picture = covering(&key.0, wide, high);
            PICTURES.with(|made| {
                let mut made = made.borrow_mut();
                // what the window was before, in another size, is not needed again
                made.retain(|(path, _, high), _| *path != key.0 || *high != key.2);
                made.insert(key, picture);
            });
            if let Some(area) = weak.upgrade() {
                area.queue_draw();
            }
        });
        return;
    };
    let Some(picture) = picture else {
        return;
    };
    let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = (width / w).max(height / h);
    let _ = context.save();
    context.translate(
        x + (width - w * scale) / 2.0,
        // faces and names are rather above the middle of a picture
        y + (height - h * scale) * 0.35,
    );
    context.scale(scale, scale);
    context.set_source_pixbuf(&picture, 0.0, 0.0);
    let _ = context.paint();
    let _ = context.restore();
}

/// The picture in the file, no larger than it takes to cover `width`×`height`.
fn covering(path: &std::path::Path, width: i32, height: i32) -> Option<Pixbuf> {
    let (_, w, h) = Pixbuf::file_info(path)?;
    let scale = (f64::from(width) / f64::from(w.max(1)))
        .max(f64::from(height) / f64::from(h.max(1)))
        .min(1.0);
    Pixbuf::from_file_at_scale(
        path,
        (f64::from(w) * scale).ceil() as i32,
        (f64::from(h) * scale).ceil() as i32,
        true,
    )
    .ok()
}

/// The words on a stage: the name, as large as it can be, and a line under it.
pub fn words(name: &str, line: &str) -> gtk::Box {
    let longest = name
        .split_whitespace()
        .map(|word| word.chars().count())
        .max();
    let size = match (longest.unwrap_or(0), name.chars().count()) {
        (..=6, ..=13) => "gc-huge",
        (..=9, ..=20) => "gc-large",
        _ => "gc-long",
    };
    let words = gtk::Box::new(gtk::Orientation::Vertical, 10);
    words.append(
        &gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .natural_wrap_mode(gtk::NaturalWrapMode::Word)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .tooltip_text(name)
            .css_classes(["gc-stage-name", size])
            .build(),
    );
    words.append(
        &gtk::Label::builder()
            .label(line)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["gc-stage-text"])
            .build(),
    );
    words
}

/// One tile of the strip: a setting, its value large, and what it is otherwise.
#[derive(Default)]
pub struct Lane {
    pub title: String,
    pub value: String,
    pub note: String,
    /// One more line, for figures.
    pub more: String,
    /// The value is in effect, not one for the next game.
    pub tuned: bool,
}

/// The tiles under the stage: what GameCore tuned, or will for the next game. `chosen` hears
/// which one was clicked; without it they are only to be read.
pub fn strip(lanes: &[Lane], chosen: Option<Rc<dyn Fn(usize)>>) -> gtk::Overlay {
    let tiles = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .column_spacing(0)
        .row_spacing(GAP as u32)
        .css_classes(["gc-strip"])
        .build();
    for (index, lane) in lanes.iter().enumerate() {
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let line = |text: &str, class: &[&str]| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(12)
                .max_width_chars(22)
                .css_classes(class.to_vec())
                .build()
        };
        words.append(&line(&lane.title, &[]));
        let value = line(
            &lane.value,
            if lane.tuned {
                &["gc-tuned", "gc-live"]
            } else {
                &["gc-tuned"]
            },
        );
        // the large type needs fewer characters for the same width
        value.set_width_chars(8);
        words.append(&value);
        for text in [&lane.note, &lane.more] {
            if !text.is_empty() {
                words.append(&line(text, &["gc-key"]));
            }
        }
        let tip = format!("{}: {}, {}", lane.title, lane.value, lane.note);
        let tip = tip.trim_end_matches([',', ' ']);
        let whole: gtk::Widget = if let Some(chosen) = chosen.clone() {
            let button = gtk::Button::builder()
                .child(&words)
                .css_classes(["flat", "gc-lane"])
                .build();
            button.connect_clicked(move |_| chosen(index));
            button.upcast()
        } else {
            words.add_css_class("gc-lane");
            words.upcast()
        };
        whole.set_tooltip_text(Some(tip));
        tiles.append(
            &gtk::FlowBoxChild::builder()
                .child(&whole)
                .focusable(false)
                .build(),
        );
    }
    // as many side by side as there is room for, and rows as full as each other
    let (weak, count) = (tiles.downgrade(), lanes.len().max(1));
    super::adapt(&tiles, move |narrow| {
        let Some(tiles) = weak.upgrade() else {
            return false;
        };
        let most = match narrow {
            0 => 8,
            1 => 6,
            2 => 5,
            3 => 4,
            _ => 3,
        };
        let beside = count.div_ceil(count.div_ceil(most)) as u32;
        // the larger bound first when it grows, the smaller first when it shrinks
        tiles.set_min_children_per_line(1);
        tiles.set_max_children_per_line(beside);
        tiles.set_min_children_per_line(beside);
        // smaller words rather than words cut short
        if narrow >= 4 {
            tiles.add_css_class("gc-tight");
        } else {
            tiles.remove_css_class("gc-tight");
        }
        true
    });
    // the tiles lean over the bounds of their words: drawn together, behind them
    let area = gtk::DrawingArea::builder().css_classes(["gc-tile"]).build();
    // one that can be clicked is drawn lighter while pointed at
    let mut index = 0;
    while let Some(tile) = tiles.child_at_index(index) {
        index += 1;
        if let Some(button) = tile.child().and_downcast::<gtk::Button>() {
            let area = area.downgrade();
            button.connect_state_flags_changed(move |_, _| {
                if let Some(area) = area.upgrade() {
                    area.queue_draw();
                }
            });
        }
    }
    let weak = tiles.downgrade();
    area.set_draw_func(move |area, context, _, _| {
        let Some(tiles) = weak.upgrade() else {
            return;
        };
        let plain = area.parent().map_or(area.color(), |on| on.color());
        let mut index = 0;
        while let Some(tile) = tiles.child_at_index(index) {
            index += 1;
            let Some(place) = tile.compute_bounds(area) else {
                continue;
            };
            let (x, y) = (f64::from(place.x()), f64::from(place.y()));
            let (wide, high) = (f64::from(place.width()), f64::from(place.height()));
            let _ = context.save();
            context.translate(x + SLANT * high / 2.0, y);
            slanted(context, 0.0, wide - GAP, 0.0, high);
            paint(context, area.color(), 1.0);
            let _ = context.fill_preserve();
            let pointed = tile
                .child()
                .and_downcast::<gtk::Button>()
                .is_some_and(|button| button.state_flags().contains(gtk::StateFlags::PRELIGHT));
            if pointed {
                paint(context, plain, 0.08);
                let _ = context.fill_preserve();
            }
            context.new_path();
            let _ = context.restore();
        }
    });
    let whole = gtk::Overlay::builder()
        .child(&area)
        .overflow(gtk::Overflow::Hidden)
        .margin_top(GAP as i32)
        .build();
    whole.add_overlay(&tiles);
    whole.set_measure_overlay(&tiles, true);
    whole
}

/// The CPUs at work: a bar for each, group by group, and the load of each group over the last
/// two minutes as a curve. `above`: the stage over it, which may show the bars already.
pub fn telemetry(
    total: usize,
    groups: &[CoreGroup],
    favoured: Option<&Favoured>,
    above: Option<&gtk::Widget>,
) -> gtk::Box {
    let shown = above.is_some_and(|stage| stage.has_css_class("gc-cores"));
    let mut groups = whole_groups(total, groups);
    if groups.len() > 3 {
        // too many to name: those games are steered to, and the others
        let all: Vec<u32> = groups.iter().flat_map(|g| g.cpus.clone()).collect();
        let (best, other): (Vec<u32>, Vec<u32>) =
            all.into_iter().partition(|cpu| steered(favoured, *cpu));
        groups = [("Games go here", best), ("Other CPUs", other)]
            .into_iter()
            .filter(|(_, cpus)| !cpus.is_empty())
            .map(|(title, cpus)| CoreGroup {
                title: title.to_string(),
                cpus,
                ..CoreGroup::default()
            })
            .collect();
        if groups.len() == 1 {
            groups[0].title = "All CPUs".to_string();
        }
    }
    let band = gtk::Box::builder()
        .spacing(32)
        .css_classes(["gc-telemetry"])
        .build();
    let dies = gtk::Box::builder().spacing(28).build();
    let many = groups.len() > 2;
    for group in &groups {
        dies.append(&die(group, favoured, shown));
    }
    band.append(&dies);
    band.append(&curves(&groups, favoured));
    band.set_tooltip_text(Some(&about(favoured)));
    let (weak, dies) = (band.downgrade(), dies.downgrade());
    super::adapt(&band, move |narrow| {
        let (Some(band), Some(dies)) = (weak.upgrade(), dies.upgrade()) else {
            return false;
        };
        // one below the other where they do not fit side by side
        dies.set_orientation(if narrow >= if many { 3 } else { 4 } {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        band.set_orientation(if narrow >= 3 {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        true
    });
    band
}

/// How high the bars and the curves of the telemetry are.
const BAND: i32 = 78;

/// One group of CPUs: its bars, its name and how busy it is. `shown`: the stage has the bars,
/// unless it is too narrow for them.
fn die(group: &CoreGroup, favoured: Option<&Favoured>, shown: bool) -> gtk::Box {
    let count = group.cpus.len().max(1);
    let step = (260.0 / count as f64).clamp(2.0, 28.0);
    let gap = (step * 0.3).max(1.0);
    let lean = SLANT * f64::from(BAND);
    let area = gtk::DrawingArea::builder()
        .css_classes(["gc-slab"])
        .accessible_role(gtk::AccessibleRole::Img)
        .content_width((step * count as f64 + lean).ceil() as i32)
        .content_height(BAND)
        .valign(gtk::Align::Center)
        .has_tooltip(true)
        .build();
    let cpus: Vec<(u32, bool)> = group
        .cpus
        .iter()
        .map(|cpu| (*cpu, steered(favoured, *cpu)))
        .collect();
    let drawn = cpus.clone();
    area.set_draw_func(move |area, context, _, height| {
        let colours = colours(area);
        for (index, (cpu, steered)) in drawn.iter().enumerate() {
            let left = lean + index as f64 * step;
            let span = (0.0, f64::from(height));
            bar(
                context,
                (left, left + step - gap),
                span,
                *cpu,
                *steered,
                colours,
            );
        }
    });
    area.connect_query_tooltip(move |_, x, y, _, tooltip| {
        let place = (f64::from(x) - lean + SLANT * f64::from(y)) / step;
        let Some((cpu, _)) = (place >= 0.0).then(|| cpus.get(place as usize)).flatten() else {
            return false;
        };
        tooltip.set_text(Some(&match LOAD.with(|load| load.borrow().busy(*cpu)) {
            Some(busy) => format!("CPU {cpu}: {:.0} % busy", busy * 100.0),
            None => format!("CPU {cpu}"),
        }));
        true
    });
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::End)
        .build();
    let busy = gtk::Label::builder()
        .xalign(0.0)
        .width_chars(5)
        .css_classes(["gc-busy"])
        .build();
    words.append(&busy);
    let line = |text: &str| {
        gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .css_classes(["gc-note"])
            .build()
    };
    words.append(&line(&match group.detail.as_str() {
        "" => group.title.clone(),
        detail => format!("{}, {detail}", group.title),
    }));
    let word = favoured
        .filter(|f| group.cpus.iter().any(|cpu| f.cpus.contains(cpu)))
        .map(|f| f.word);
    words.append(&line(word.unwrap_or("busy")));
    if word.is_some() {
        busy.add_css_class("gc-live");
    }
    let (cpus, name) = (group.cpus.clone(), group.title.clone());
    let bars = area.downgrade();
    follow_load(&busy, move |label| {
        let text = match LOAD.with(|load| load.borrow().busy_of(&cpus)) {
            Some(busy) => format!("{:.0} %", busy * 100.0),
            None => "\u{2013}".to_string(),
        };
        label.set_label(&text);
        let Some(area) = bars.upgrade() else {
            return;
        };
        area.update_property(&[gtk::accessible::Property::Label(&format!(
            "{name}: {text} busy"
        ))]);
        area.queue_draw();
    });
    if shown {
        let weak = area.downgrade();
        super::adapt(&area, move |narrow| {
            let Some(area) = weak.upgrade() else {
                return false;
            };
            area.set_visible(narrow >= 4);
            true
        });
    }
    let die = gtk::Box::builder().spacing(12).build();
    die.append(&area);
    die.append(&words);
    die
}

/// The load of each group over the last two minutes, now at the right.
fn curves(groups: &[CoreGroup], favoured: Option<&Favoured>) -> gtk::Overlay {
    let area = gtk::DrawingArea::builder()
        .css_classes(["gc-slab"])
        .content_height(BAND)
        .content_width(180)
        .hexpand(true)
        .build();
    // those games are steered to last: on top of the others
    let mut drawn: Vec<(Vec<u32>, bool)> = groups
        .iter()
        .map(|group| {
            let best = group.cpus.iter().any(|cpu| steered(favoured, *cpu));
            (group.cpus.clone(), best)
        })
        .collect();
    drawn.sort_by_key(|(_, best)| *best);
    area.set_draw_func(move |area, context, width, height| {
        let (accent, plain) = colours(area);
        let (width, height) = (f64::from(width), f64::from(height) - 2.0);
        for share in [0.0, 0.5, 1.0] {
            context.rectangle(0.0, (height * share).round(), width, 1.0);
            paint(context, plain, 0.12);
            let _ = context.fill();
        }
        for (cpus, best) in &drawn {
            let past = LOAD.with(|load| load.borrow().past(cpus));
            if past.len() < 2 {
                continue;
            }
            let step = width / (LOOKS - 1) as f64;
            let first = width - (past.len() - 1) as f64 * step;
            let line = |context: &cairo::Context| {
                context.new_path();
                for (index, busy) in past.iter().enumerate() {
                    context.line_to(first + index as f64 * step, height * (1.0 - busy) + 1.0);
                }
            };
            let (colour, strength) = if *best { (accent, 1.0) } else { (plain, 0.55) };
            // the ground under the curve fades out towards its foot
            line(context);
            context.line_to(width, height + 1.0);
            context.line_to(first, height + 1.0);
            context.close_path();
            let fade = cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
            let (r, g, b) = (
                colour.red().into(),
                colour.green().into(),
                colour.blue().into(),
            );
            fade.add_color_stop_rgba(0.0, r, g, b, 0.6 * strength);
            fade.add_color_stop_rgba(1.0, r, g, b, 0.0);
            if context.set_source(&fade).is_ok() {
                let _ = context.fill();
            }
            line(context);
            paint(context, colour, strength);
            context.set_line_width(if *best { 2.5 } else { 1.5 });
            context.set_line_join(cairo::LineJoin::Round);
            let _ = context.stroke();
        }
    });
    follow_load(&area, |area| area.queue_draw());
    let whole = gtk::Overlay::builder().child(&area).hexpand(true).build();
    whole.add_overlay(
        &gtk::Label::builder()
            .label("Load, last 2 minutes")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_top(4)
            .css_classes(["gc-note"])
            .build(),
    );
    whole
}

/// What the telemetry shows, in words.
fn about(favoured: Option<&Favoured>) -> String {
    let mut words = "Each bar is a CPU and fills as far as it is busy.".to_string();
    if let Some(favoured) = favoured {
        words.push_str(&format!(
            " In the accent colour: the CPUs {}. While you play, most of the load should be there.",
            favoured.why
        ));
    }
    words
}

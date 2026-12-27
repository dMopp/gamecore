//! The look of the pages: the style sheet, panels, section labels and figures; what is slanted
//! is in `livery` and `cut`.
//!
//! One rule runs through all of it: what is stock is plain, what GameCore tuned is in the
//! accent. Every colour comes from the theme: the user's accent, the window's own colours and
//! libadwaita's colours for success and warning. Nothing here has a colour of its own.

use adw::prelude::*;

/// The style sheet of the window; libadwaita's variables only.
pub const CSS: &str = "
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

/* the picture of a game, see cut.rs: its colour is that of its edge */
.gc-cut { color: transparent; }
.gc-games > flowboxchild, .gc-games > flowboxchild:hover, .gc-games > flowboxchild:active, .gc-games > flowboxchild:selected { padding: 0; background: none; outline: none; }
.gc-games > flowboxchild:hover .gc-cut { color: color-mix(in srgb, var(--window-fg-color) 45%, transparent); }
.gc-games > flowboxchild:selected .gc-cut { color: var(--accent-color); }
.gc-games > flowboxchild:focus-visible .gc-cut { color: var(--window-fg-color); }

/* the menu on it: to be seen on a light picture and on a dark one */
.gc-games menubutton > button { background-color: rgb(0 0 0 / 55%); color: white; }
.gc-games menubutton > button:hover { background-color: rgb(0 0 0 / 80%); }

/* the ground of a page: a shade off the window, so that the panels stand on it */
window { --gc-ground: color-mix(in srgb, var(--window-fg-color) 5%, var(--window-bg-color)); }
.gc-page { background-color: var(--gc-ground); }
/* the livery: see livery.rs, which draws it in these colours */
.gc-slab { color: var(--accent-bg-color); }
.gc-tile { color: color-mix(in srgb, var(--window-fg-color) 11%, var(--gc-ground)); }

/* the head of the window: the pages by name on the slab */
.gc-head { background-color: var(--gc-ground); }
.gc-head headerbar { background: none; box-shadow: none; }
.gc-head viewswitcher { color: var(--accent-fg-color); }
.gc-head viewswitcher button { padding: 0 2px; border-radius: 8px; font-weight: 600; }
.gc-head viewswitcher button box { border-spacing: 0; }
.gc-head.gc-full viewswitcher button { padding: 0; }
.gc-head viewswitcher button image { -gtk-icon-size: 1px; opacity: 0; min-width: 0; margin: 0; }
.gc-head viewswitcher button:not(:checked) label { opacity: 0.75; }
.gc-head viewswitcher button:checked { background-color: color-mix(in srgb, currentColor 14%, transparent); font-weight: 800; }
.gc-head.gc-full headerbar { color: var(--accent-fg-color); }

/* the words on the slab */
.gc-on-slab { color: var(--accent-fg-color); }
.gc-on-slab .gc-pill { color: inherit; background-color: color-mix(in srgb, currentColor 14%, transparent); }
.gc-on-slab button { color: inherit; }
.gc-on-slab button.link { padding-left: 0; padding-right: 0; }
.gc-stage-name { font-weight: 800; letter-spacing: -0.05em; line-height: 0.88; }
.gc-stage-name.gc-huge { font-size: 6.6em; }
.gc-stage-name.gc-large { font-size: 5.6em; }
.gc-stage-name.gc-long { font-size: 4em; }
.gc-stage-text { font-size: 1.2em; font-weight: 600; }

/* the tiles under the stage */
.gc-strip { padding: 0 4px; }
.gc-strip > flowboxchild, .gc-strip > flowboxchild:hover, .gc-strip > flowboxchild:active { padding: 0; background: none; }
button.gc-lane, box.gc-lane { padding: 14px 20px 14px 46px; border-radius: 0; font-weight: normal; }
button.gc-lane, button.gc-lane:hover, button.gc-lane:active { background: none; box-shadow: none; }
button.gc-lane:hover .gc-tuned { text-decoration: underline; }
.gc-tuned { font-size: 2em; font-weight: 800; letter-spacing: -0.03em; font-feature-settings: \"tnum\"; }
.gc-strip.gc-tight .gc-tuned { font-size: 1.45em; }
.gc-strip.gc-tight .gc-lane { padding-left: 38px; padding-right: 10px; }
.gc-live { color: var(--accent-color); }
.gc-still { padding: 18px 28px; }

/* the CPUs at work */
.gc-telemetry { padding: 26px 28px 0 28px; }
.gc-busy { font-size: 1.9em; font-weight: 800; letter-spacing: -0.03em; font-feature-settings: \"tnum\"; }

/* a panel: a flat card with a fine edge */
.gc-panel,
columnview.gc-table {
  background-color: var(--card-bg-color);
  color: var(--card-fg-color);
  border-radius: 10px;
  box-shadow: 0 0 0 1px color-mix(in srgb, var(--window-fg-color) 10%, transparent);
}
.gc-panel { padding: 18px 20px; }
/* dark: the ground deeper than the window, so that pictures and tuned values stand out */
window.gc-dark { --gc-ground: color-mix(in srgb, black 45%, var(--window-bg-color)); }
/* jumps to the parts of a page: there when wanted, not loud */
button.gc-jump { font-weight: normal; padding: 2px 8px; min-height: 24px; color: color-mix(in srgb, currentColor 72%, transparent); }

/* the heading of a part of a page, and the quieter label inside one */
preferencesgroup.gc-section > box > box.header > box.labels > label.heading { font-size: 1.25em; font-weight: 700; }
.gc-label { font-weight: 700; }
columnview.gc-table > header, columnview.gc-table > header * { opacity: 1; }
columnview.gc-table > header label { font-weight: 500; color: color-mix(in srgb, var(--window-fg-color) 72%, transparent); }

.gc-key { color: color-mix(in srgb, currentColor 70%, transparent); }
.gc-note { font-size: 0.9em; color: color-mix(in srgb, currentColor 70%, transparent); }
.gc-value { font-feature-settings: \"tnum\"; }

/* tables: a panel, roomier lines */
columnview.gc-table > listview { background-color: transparent; }
columnview.gc-table > listview > row > cell { padding: 7px 14px; }
columnview.gc-table > header > button { padding: 6px 14px; }
columnview.gc-table label.gc-group { padding-top: 10px; }

/* the shades of a drawing: the accent strong to faint, and what is not GameCore's */
.gc-tone-1 { color: var(--accent-bg-color); }
.gc-tone-2 { color: color-mix(in srgb, var(--accent-bg-color) 42%, var(--window-bg-color)); }
.gc-tone-0 { color: color-mix(in srgb, var(--window-fg-color) 22%, var(--window-bg-color)); }
.gc-cell { min-height: 18px; min-width: 8px; border-radius: 4px; background-color: currentColor; }
";

/// The label of a panel or of a part of one.
pub fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["gc-label"])
        .build()
}

/// An empty panel; the content follows.
pub fn panel() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .hexpand(true)
        .css_classes(["gc-panel"])
        .build()
}

/// A small button with an "i" whose popover holds the longer words: what a page says on
/// demand rather than all at once.
pub fn about(text: &str) -> gtk::MenuButton {
    let words = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .max_width_chars(52)
        .xalign(0.0)
        .selectable(true)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let button = gtk::MenuButton::builder()
        .icon_name("dialog-information-symbolic")
        .tooltip_text("About this")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .popover(&gtk::Popover::builder().child(&words).build())
        .build();
    super::name_icon_button(&button, "About this");
    button
}

/// A group's title as the heading of a part of a page.
pub fn section(group: &adw::PreferencesGroup) {
    let title = group.title();
    if !title.is_empty() && !group.has_css_class("gc-section") {
        group.add_css_class("gc-section");
    }
}

/// A group of a page made calm: its title as a section label, its description behind an
/// "i" beside it. A group without a title keeps its words: they are all it has.
pub fn quiet(group: &adw::PreferencesGroup) {
    if group.title().is_empty() {
        return;
    }
    section(group);
    let description = group.description().unwrap_or_default();
    if description.is_empty() {
        return;
    }
    group.set_description(None);
    let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    suffix.append(&about(&description));
    if let Some(old) = group.header_suffix() {
        group.set_header_suffix(None::<&gtk::Widget>);
        suffix.append(&old);
    }
    group.set_header_suffix(Some(&suffix));
}

/// Keys and their values in two quiet columns; the third of each is the value's tooltip.
pub fn pairs(lines: &[(String, String, String)]) -> gtk::Grid {
    let grid = gtk::Grid::builder()
        .column_spacing(28)
        .row_spacing(9)
        .build();
    for (index, (key, value, tip)) in lines.iter().enumerate() {
        let row = index as i32;
        grid.attach(
            &gtk::Label::builder()
                .label(key)
                .xalign(0.0)
                .valign(gtk::Align::Start)
                .css_classes(["gc-key"])
                .build(),
            0,
            row,
            1,
            1,
        );
        let tip = if tip.is_empty() { value } else { tip };
        grid.attach(
            &gtk::Label::builder()
                .label(value)
                .xalign(0.0)
                .hexpand(true)
                // a long value wraps onto a second line rather than being cut; a short one
                // stays whole
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .width_chars(value.chars().count().min(16) as i32)
                .tooltip_text(tip)
                .css_classes(["gc-value"])
                .build(),
            1,
            row,
            1,
            1,
        );
    }
    grid
}

/// Two frame times as bars: what a measure of a benchmark found, at a glance. The side the
/// measure found better (`better`: 0 for A, 1 for B) in the accent; without one, both alike.
#[cfg(feature = "measure")]
pub fn compare(title: &str, a: (&str, f64), b: (&str, f64), better: Option<usize>) -> gtk::Box {
    const WIDE: f64 = 260.0;
    let whole = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    whole.append(&label(title));
    let grid = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .build();
    let most = a.1.max(b.1).max(f64::EPSILON);
    for (row, (side, (name, value))) in [("A", a), ("B", b)].into_iter().enumerate() {
        let row = row as i32;
        grid.attach(
            &gtk::Label::builder()
                .label(format!("{side} \u{00b7} {name}"))
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(24)
                .tooltip_text(name)
                .css_classes(["gc-key"])
                .build(),
            0,
            row,
            1,
            1,
        );
        let tone = match better {
            None => "gc-tone-2",
            Some(side) if side == row as usize => "gc-tone-1",
            Some(_) => "gc-tone-0",
        };
        let bar = gtk::Box::builder()
            .width_request(((value / most) * WIDE).round().max(4.0) as i32)
            .height_request(10)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .css_classes(["gc-cell", tone])
            .build();
        let track = gtk::Box::builder()
            .width_request(WIDE as i32)
            .hexpand(true)
            .build();
        track.append(&bar);
        grid.attach(&track, 1, row, 1, 1);
        grid.attach(
            &gtk::Label::builder()
                .label(format!("{value:.2} ms"))
                .xalign(1.0)
                .css_classes(["gc-value"])
                .build(),
            2,
            row,
            1,
            1,
        );
    }
    whole.append(&grid);
    whole
}

/// The mark of what is in order.
pub fn tick() -> gtk::Image {
    gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .css_classes(["success"])
        .build()
}

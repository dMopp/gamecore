//! The look of the pages: panels, section labels, figures, and a map of the CPUs.
//!
//! Every colour comes from the theme: the user's accent, the window's own colours and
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

/* a game without a picture: its initials on a soft fall of the accent */
.gc-cover {
  border-radius: 14px;
  color: var(--accent-color);
  background-image: linear-gradient(150deg,
    color-mix(in srgb, var(--accent-bg-color) 42%, var(--card-bg-color)),
    color-mix(in srgb, var(--accent-bg-color) 6%, var(--card-bg-color)));
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--accent-bg-color) 26%, transparent);
}
.gc-cover .gc-initials { font-size: 2.2em; font-weight: 800; letter-spacing: 0.04em; }
.gc-cover .gc-name { font-weight: 600; color: var(--window-fg-color); opacity: 0.7; }
.gc-cover.gc-small { border-radius: 10px; }
.gc-cover.gc-small .gc-initials { font-size: 1em; }

/* the ground of a page: a shade off the window, so that the panels stand on it */
.gc-page {
  background-color: color-mix(in srgb, var(--window-fg-color) 5%, var(--window-bg-color));
}

/* a panel: a soft card with a fine edge */
.gc-panel,
columnview.gc-table {
  background-color: var(--card-bg-color);
  color: var(--card-fg-color);
  border-radius: 14px;
  box-shadow: 0 0 0 1px color-mix(in srgb, var(--window-fg-color) 10%, transparent),
              0 1px 2px color-mix(in srgb, black 6%, transparent),
              0 8px 18px -10px color-mix(in srgb, black 22%, transparent);
}
.gc-panel { padding: 18px 20px; }
@media (prefers-color-scheme: dark) {
  .gc-page {
    background-color: color-mix(in srgb, black 12%, var(--window-bg-color));
  }
  .gc-panel,
  columnview.gc-table {
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--window-fg-color) 8%, transparent),
                0 8px 18px -10px color-mix(in srgb, black 40%, transparent);
  }
}
.gc-panel.gc-tight { padding: 0; }
/* jumps to the parts of a page: there when wanted, not loud */
button.gc-jump { font-weight: normal; padding: 2px 8px; min-height: 24px; color: color-mix(in srgb, currentColor 72%, transparent); }

/* a section label: small spaced capitals */
.gc-label,
preferencesgroup.gc-section > box > box.header > box.labels > label.heading,
columnview.gc-table > header label {
  font-size: 0.78em;
  font-weight: 800;
  letter-spacing: 0.08em;
  color: color-mix(in srgb, currentColor 72%, transparent);
}
.gc-label.accent  { color: var(--accent-color); }
.gc-label.good    { color: var(--success-color); }
.gc-label.warning { color: var(--warning-color); }

.gc-figure { font-size: 2.3em; font-weight: 700; font-feature-settings: \"tnum\"; }
.gc-figure-small { font-size: 1.35em; font-weight: 700; font-feature-settings: \"tnum\"; }
.gc-key { color: color-mix(in srgb, currentColor 70%, transparent); }
.gc-note { font-size: 0.9em; color: color-mix(in srgb, currentColor 70%, transparent); }
.gc-value { font-feature-settings: \"tnum\"; }

/* tables: a panel, roomier lines */
columnview.gc-table > header label { font-size: 0.95em; }
columnview.gc-table > listview { background-color: transparent; }
columnview.gc-table > listview > row > cell { padding-top: 6px; padding-bottom: 6px; }
columnview.gc-table label.gc-group { padding-top: 10px; }

/* the shades of a drawing: the accent strong to faint, and what is not GameCore's */
.gc-tone-1 { color: var(--accent-bg-color); }
.gc-tone-2 { color: color-mix(in srgb, var(--accent-bg-color) 42%, var(--window-bg-color)); }
.gc-tone-3 { color: color-mix(in srgb, var(--accent-bg-color) 22%, var(--window-bg-color)); }
.gc-tone-0 { color: color-mix(in srgb, var(--window-fg-color) 22%, var(--window-bg-color)); }
.gc-swatch { min-width: 10px; min-height: 10px; border-radius: 3px; background-color: currentColor; }
.gc-cell { min-height: 18px; min-width: 8px; border-radius: 4px; background-color: currentColor; }
";

/// A section label: small spaced capitals.
pub fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text.to_uppercase())
        .xalign(0.0)
        .css_classes(["gc-label"])
        .build()
}

/// A panel with its label at the top, `suffix` at the label's end; the content follows.
pub fn panel(title: &str, suffix: Option<&gtk::Widget>) -> gtk::Box {
    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .hexpand(true)
        .css_classes(["gc-panel"])
        .build();
    if !title.is_empty() || suffix.is_some() {
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let text = label(title);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        head.append(&text);
        if let Some(suffix) = suffix {
            suffix.set_valign(gtk::Align::Center);
            head.append(suffix);
        }
        panel.append(&head);
    }
    panel
}

/// Panels side by side, each as wide as the others; once the details slide in rather
/// than stand beside, one below the other, each as high as it needs.
pub fn row(panels: &[gtk::Widget]) -> gtk::Box {
    let row = gtk::Box::builder().spacing(16).build();
    for panel in panels {
        row.append(panel);
    }
    let weak = row.downgrade();
    super::adapt(move |narrow| {
        let Some(row) = weak.upgrade() else {
            return false;
        };
        let beside = narrow < 2;
        row.set_orientation(if beside {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        });
        row.set_homogeneous(beside);
        true
    });
    row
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

/// A group's title as a section label: small spaced capitals.
pub fn section(group: &adw::PreferencesGroup) {
    let title = group.title();
    if !title.is_empty() && !group.has_css_class("gc-section") {
        group.set_title(&title.to_uppercase());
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

/// How a figure's label is coloured.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tint {
    Plain,
    Accent,
    Good,
    Warning,
}

impl Tint {
    fn class(self) -> Option<&'static str> {
        match self {
            Tint::Plain => None,
            Tint::Accent => Some("accent"),
            Tint::Good => Some("good"),
            Tint::Warning => Some("warning"),
        }
    }
}

/// A figure: its label small and coloured above, the figure large, a dimmed line below.
pub fn figure(caption: &str, value: &str, note: &str, tint: Tint) -> gtk::Box {
    let figure = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    let caption = label(caption);
    if let Some(class) = tint.class() {
        caption.add_css_class(class);
    }
    figure.append(&caption);
    figure.append(
        &gtk::Label::builder()
            .label(value)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .tooltip_text(value)
            .css_classes(["gc-figure"])
            .build(),
    );
    if !note.is_empty() {
        figure.append(
            &gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["gc-note"])
                .build(),
        );
    }
    figure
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

/// Keys and their values as `pairs` does, in `columns` side by side while the window is wide
/// and in one once the details slide in rather than stand beside.
pub fn pairs_in_columns(lines: &[(String, String, String)], columns: usize) -> gtk::Grid {
    let grid = pairs(lines);
    let cells: Vec<(gtk::Widget, gtk::Widget)> = (0..lines.len() as i32)
        .filter_map(|row| Some((grid.child_at(0, row)?, grid.child_at(1, row)?)))
        .collect();
    let per_column = lines.len().div_ceil(columns.max(1)).max(1);
    let weak = grid.downgrade();
    super::adapt(move |narrow| {
        let Some(grid) = weak.upgrade() else {
            return false;
        };
        let one = narrow >= 2;
        for (key, value) in &cells {
            grid.remove(key);
            grid.remove(value);
        }
        for (index, (key, value)) in cells.iter().enumerate() {
            let (column, row) = if one {
                (0, index)
            } else {
                (index / per_column, index % per_column)
            };
            // room between the columns: the second starts well after the first's values
            key.set_margin_start(if column > 0 { 40 } else { 0 });
            grid.attach(key, column as i32 * 2, row as i32, 1, 1);
            grid.attach(value, column as i32 * 2 + 1, row as i32, 1, 1);
        }
        true
    });
    grid
}

/// A small square in a shade of the drawings, as in a legend.
fn swatch(tone: u8) -> gtk::Box {
    gtk::Box::builder()
        .valign(gtk::Align::Center)
        .css_classes(["gc-swatch", tone_class(tone)])
        .build()
}

fn tone_class(tone: u8) -> &'static str {
    match tone {
        1 => "gc-tone-1",
        2 => "gc-tone-2",
        3 => "gc-tone-3",
        _ => "gc-tone-0",
    }
}

/// A line of a legend: its shade, what it is, a dimmed remark, and its count.
fn legend_line(tone: u8, title: &str, note: &str, count: &str) -> (gtk::Box, gtk::Box) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let shade = swatch(tone);
    line.append(&shade);
    let words = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    words.set_hexpand(true);
    words.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .tooltip_text(title)
            .build(),
    );
    if !note.is_empty() {
        words.append(
            &gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
    }
    line.append(&words);
    line.append(
        &gtk::Label::builder()
            .label(count)
            .xalign(1.0)
            .css_classes(["gc-value", "heading"])
            .build(),
    );
    (line, shade)
}

/// A group of CPUs for the map: what sets them apart, a remark, and which they are.
pub struct Cores<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub cpus: &'a [u32],
}

/// The CPUs of the machine as small squares in a row or two, each in the shade of its group,
/// and the groups below.
pub fn core_map(total: usize, groups: &[Cores]) -> gtk::Box {
    let map = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .build();
    let lines = total.div_ceil(16).max(1);
    let across = total.div_ceil(lines).max(1);
    let grid = gtk::Grid::builder()
        .column_spacing(4)
        .row_spacing(4)
        .column_homogeneous(true)
        .build();
    let group_of = |cpu: u32| groups.iter().position(|group| group.cpus.contains(&cpu));
    for cpu in 0..total {
        let group = group_of(cpu as u32);
        let tone = group.map_or(0, |index| (index as u8 + 1).min(3));
        let cell = gtk::Box::builder()
            .hexpand(true)
            .css_classes(["gc-cell", tone_class(tone)])
            .tooltip_text(match group {
                Some(index) => format!("CPU {cpu} \u{00b7} {}", groups[index].title),
                None => format!("CPU {cpu}"),
            })
            .build();
        grid.attach(&cell, (cpu % across) as i32, (cpu / across) as i32, 1, 1);
    }
    map.append(&grid);
    let legend = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    for (index, group) in groups.iter().enumerate() {
        let count = match group.cpus.len() {
            1 => "1 CPU".to_string(),
            n => format!("{n} CPUs"),
        };
        let (line, _) = legend_line((index as u8 + 1).min(3), group.title, group.detail, &count);
        legend.append(&line);
    }
    map.append(&legend);
    map
}

/// A figure and, beside it, what goes with it; from narrowness `below` on, under it.
pub fn beside(figure: &gtk::Box, other: &impl IsA<gtk::Widget>, below: u8) -> gtk::Box {
    let whole = gtk::Box::builder().spacing(48).build();
    figure.set_valign(gtk::Align::Start);
    whole.append(figure);
    whole.append(other);
    let weak = whole.downgrade();
    super::adapt(move |narrow| {
        let Some(whole) = weak.upgrade() else {
            return false;
        };
        let under = narrow >= below;
        whole.set_orientation(if under {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        whole.set_spacing(if under { 16 } else { 48 });
        true
    });
    whole
}

/// A figure and, beside it, counts with their marks: "✓ 6 work here". A count of none is
/// left out.
pub fn summary(figure: gtk::Box, counts: &[(Tint, usize, &str)]) -> gtk::Box {
    let marks = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .valign(gtk::Align::Center)
        .build();
    for (tint, count, text) in counts {
        if *count == 0 {
            continue;
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.append(&mark(*tint));
        line.append(
            &gtk::Label::builder()
                .label(format!("{count} {text}"))
                .xalign(0.0)
                .wrap(true)
                .build(),
        );
        marks.append(&line);
    }
    beside(&figure, &marks, 4)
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

/// Marks for a list of what works: a tick, a dash, a warning.
pub fn mark(tint: Tint) -> gtk::Image {
    let (icon, class) = match tint {
        Tint::Good => ("object-select-symbolic", "success"),
        Tint::Warning => ("dialog-warning-symbolic", "warning"),
        _ => ("list-remove-symbolic", "dim-label"),
    };
    gtk::Image::builder()
        .icon_name(icon)
        .css_classes([class])
        .build()
}

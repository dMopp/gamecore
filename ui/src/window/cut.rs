//! What is cut at the slant of the livery: the picture of a game, or its initials where it has
//! none, and the edge that wipes from one page to the next.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use super::livery::{slanted, GAP, SLANT};

/// How much further to the right something this high begins at its top than at its foot.
pub fn lean(height: i32) -> i32 {
    (f64::from(height) * SLANT).round() as i32
}

mod imp {
    use super::*;
    use std::cell::{Cell, OnceCell, RefCell};

    /// A game's picture, slanted: its foot is as wide as the widget, its top leans out of it
    /// to the right, into the room the slanted picture beside it leaves.
    #[derive(Default)]
    pub struct Cut {
        pub picture: RefCell<Option<gdk::Texture>>,
        pub initials: RefCell<String>,
        pub size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cut {
        const NAME: &'static str = "GameCoreCut";
        type Type = super::Cut;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Cut {}

    impl WidgetImpl for Cut {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let (width, height) = self.size.get();
            let (least, best) = match orientation {
                gtk::Orientation::Horizontal => (width, width),
                // wider than asked for: higher as well, so that a row of them has no holes. That
                // is a wish, not a need: a row hands the pixels left over to its first pictures,
                // which are then a little wider than the one its height was measured for.
                _ if for_size > width => (height, for_size * height / width.max(1)),
                _ => (height, height),
            };
            (least, best, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
            let lean = height * SLANT;
            let bounds = graphene::Rect::new(0.0, 0.0, (width + lean) as f32, height as f32);
            if let Some(picture) = &*self.picture.borrow() {
                // cut when it was made
                snapshot.append_texture(picture, &bounds);
            } else {
                let plain = widget.parent().map_or(widget.color(), |on| on.color());
                let shade = |alpha: f32| {
                    gdk::RGBA::new(
                        plain.red(),
                        plain.green(),
                        plain.blue(),
                        plain.alpha() * alpha,
                    )
                };
                let context = snapshot.append_cairo(&bounds);
                let shape = |left: f64, right: f64, alpha: f32| {
                    slanted(&context, lean + left, lean + right, 0.0, height);
                    context.set_source_color(&shade(alpha));
                    let _ = context.fill();
                };
                shape(0.0, width, 0.11);
                // the stripes of the livery, running out to the right
                for (from, to, alpha) in [(0.62, 0.8, 0.1), (0.84, 0.92, 0.07), (0.95, 0.98, 0.05)]
                {
                    shape(width * from, width * to, alpha);
                }
                let layout = widget.create_pango_layout(Some(&self.initials.borrow()));
                let mut font = widget
                    .pango_context()
                    .font_description()
                    .unwrap_or_default();
                font.set_weight(gtk::pango::Weight::Ultrabold);
                font.set_absolute_size(width * 0.42 * f64::from(gtk::pango::SCALE));
                layout.set_font_description(Some(&font));
                let (_, ink) = layout.pixel_extents();
                let (wide, high) = (f64::from(ink.width()), f64::from(ink.height()));
                // in the middle, where the slant leaves the same room on both sides
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    ((width + lean - wide) / 2.0) as f32,
                    ((height - high) / 2.0) as f32,
                ));
                snapshot.append_layout(&layout, &shade(0.75));
                snapshot.restore();
            }
            // pointed at or chosen: the style sheet gives it a colour, and that is its edge
            let edge = widget.color();
            if edge.alpha() > 0.0 {
                let context = snapshot.append_cairo(&bounds.inset_r(-6.0, -6.0));
                slanted(&context, lean - 3.0, lean + width + 3.0, -3.0, height + 3.0);
                context.set_source_color(&edge);
                context.set_line_width(3.0);
                let _ = context.stroke();
            }
        }
    }

    /// Shows what was there before, cut away from the left by a slanted edge.
    #[derive(Default)]
    pub struct Wipe {
        /// What is wiped away: follows the widget it is of.
        pub watched: OnceCell<gtk::WidgetPaintable>,
        pub before: RefCell<Option<gdk::Paintable>>,
        pub far: Cell<f64>,
        pub moving: OnceCell<adw::TimedAnimation>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Wipe {
        const NAME: &'static str = "GameCoreWipe";
        type Type = super::Wipe;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Wipe {}

    impl WidgetImpl for Wipe {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let before = self.before.borrow();
            let Some(before) = before.as_ref() else {
                return;
            };
            let widget = self.obj();
            let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
            // behind the edge, stripes in the accent that run out: wide, narrow, narrower
            let stripes = [(110.0, 1.0), (54.0, 0.6), (24.0, 0.3)];
            let behind: f64 = stripes.iter().map(|(wide, _)| wide + GAP).sum();
            let edge = self.far.get() * (width + height * SLANT + behind);
            let angle = SLANT.atan().to_degrees() as f32;
            let lean = |angle| gsk::Transform::new().skew(angle, 0.0);
            let high = height as f32;

            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, width as f32, high));
            snapshot.save();
            snapshot.transform(Some(&lean(-angle)));
            snapshot.push_clip(&graphene::Rect::new(
                edge as f32,
                0.0,
                (width + height * SLANT) as f32,
                high,
            ));
            snapshot.transform(Some(&lean(angle)));
            before.snapshot(snapshot, width, height);
            snapshot.pop();
            snapshot.restore();

            snapshot.save();
            snapshot.transform(Some(&lean(-angle)));
            let accent = widget.color();
            let mut right = edge;
            for (wide, alpha) in stripes {
                let colour =
                    gdk::RGBA::new(accent.red(), accent.green(), accent.blue(), alpha as f32);
                let left = right - wide;
                snapshot.append_color(
                    &colour,
                    &graphene::Rect::new(left as f32, 0.0, wide as f32, high),
                );
                right = left - GAP;
            }
            snapshot.restore();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Cut(ObjectSubclass<imp::Cut>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Cut {
    /// The picture of the game `name`, `width`×`height`: `initials` until it has one.
    pub fn new(name: &str, initials: String, width: i32, height: i32) -> Cut {
        let cut: Cut = glib::Object::builder()
            .property("tooltip-text", name)
            .property("css-classes", ["gc-cut"].to_value())
            .build();
        cut.update_property(&[gtk::accessible::Property::Label(name)]);
        cut.imp().initials.replace(initials);
        cut.imp().size.set((width, height));
        cut
    }

    pub fn set_picture(&self, picture: &gdk::Texture) {
        self.imp().picture.replace(Some(picture.clone()));
        self.queue_draw();
    }
}

glib::wrapper! {
    pub struct Wipe(ObjectSubclass<imp::Wipe>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Wipe {
    /// Lies over `widget` and does nothing until it is started.
    pub fn over(widget: &impl IsA<gtk::Widget>) -> Wipe {
        let wipe: Wipe = glib::Object::builder()
            .property("css-classes", ["gc-slab"].to_value())
            .property("can-target", false)
            .property("visible", false)
            .build();
        let _ = wipe
            .imp()
            .watched
            .set(gtk::WidgetPaintable::new(Some(widget)));
        let weak = wipe.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |far| {
            if let Some(wipe) = weak.upgrade() {
                wipe.imp().far.set(far);
                wipe.queue_draw();
            }
        });
        let moving = adw::TimedAnimation::new(&wipe, 0.0, 1.0, 520, target);
        moving.set_easing(adw::Easing::EaseInOutCubic);
        let weak = wipe.downgrade();
        moving.connect_done(move |_| {
            if let Some(wipe) = weak.upgrade() {
                wipe.imp().before.replace(None);
                wipe.set_visible(false);
            }
        });
        let _ = wipe.imp().moving.set(moving);
        wipe
    }

    /// Wipe away what is on the screen now: what the widget shows from here on appears behind
    /// the edge. At once where animations are off.
    pub fn start(&self) {
        let (Some(watched), Some(moving)) = (self.imp().watched.get(), self.imp().moving.get())
        else {
            return;
        };
        let seen = watched.widget().is_some_and(|widget| widget.is_mapped());
        if !seen || !adw::is_animations_enabled(self) || watched.intrinsic_width() == 0 {
            return;
        }
        // what was there stays the page before, not half a wipe
        moving.reset();
        self.imp().before.replace(Some(watched.current_image()));
        self.imp().far.set(0.0);
        self.set_visible(true);
        moving.play();
    }
}

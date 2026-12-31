//! A drive's page (F-18): the header over a removable drive's own folder and over `/`, and the page
//! (`Location::Volume`) of a drive that is not mounted or has just been let go of. What letting go has come to is
//! `mount`'s to say; this only draws it.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use crate::menus::Ctx;
use crate::mount::{self, State};
use crate::nav::{self, Location};
use crate::window::Window;
use crate::{drives, entry, icons, page, speak};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// The stage's height over a removable drive and over this computer's disk, and the drive art's width.
const HEIGHT: i32 = 236;
const DISK_HEIGHT: i32 = 196;
const ART: i32 = 160;
/// How far the drive moves away once it can be pulled out, and the time it takes, in microseconds.
const AWAY: f64 = 44.0;
const SLIDE: f64 = 420_000.0;
/// A light's way from the laptop to the drive, in microseconds, and where the lights start.
const TRIP: f64 = 1_400_000.0;
const LIGHTS: [f64; 3] = [0.16, 0.44, 0.72];

const LAPTOP_SIGN: &str = "M5.5 5.5L18.5 5.5L18.5 15.5L5.5 15.5ZM3 18.5L21 18.5";
const TICK_SIGN: &str = "M5 12.5L10 17.5L19 7";
const WARN_SIGN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";

/// How a drive stands.
#[derive(Clone, Debug, Default, PartialEq)]
enum Look {
    #[default]
    Mounted,
    NotMounted,
    Ejecting,
    Ejected,
    /// It didn't go, and why.
    Stuck(String),
}

/// The title, the line under it, and the button's words.
fn words(look: &Look, name: &str, free: Option<&str>) -> (String, String, Option<&'static str>) {
    match look {
        Look::Mounted => (
            name.to_owned(),
            free.unwrap_or_default().to_owned(),
            Some("Eject"),
        ),
        Look::NotMounted => (name.to_owned(), "Not mounted".to_owned(), Some("Mount")),
        Look::Ejecting => (
            format!("Ejecting “{name}”"),
            "Don’t unplug it yet…".to_owned(),
            None,
        ),
        Look::Ejected => (
            "Ejected".to_owned(),
            "It’s safe to unplug.".to_owned(),
            None,
        ),
        Look::Stuck(why) => (
            format!("Couldn’t eject “{name}”"),
            why.clone(),
            Some("Try again"),
        ),
    }
}

/// Where things stand across a stage `width` wide: the words' width, and the centres or left edges of the two
/// things, as drawn at 932. Narrower, the line between them shortens and then the laptop goes.
#[derive(Debug, PartialEq)]
struct Places {
    words: i32,
    /// The laptop's centre.
    laptop: Option<i32>,
    /// The drive's left edge.
    drive: i32,
}

/// The least a stage can be: the words, the drive, and the room it moves away into.
const NARROWEST: i32 = 408;

fn places(width: i32) -> Places {
    let drive = (width - 232).max(200);
    let laptop = (drive - 280).max(232);
    let laptop = (drive - laptop >= 72).then_some(laptop);
    let words = (laptop.map_or(drive, |centre| centre - 32) - 40).min(290);
    Places {
        words,
        laptop,
        drive,
    }
}

/// What a drive's stage shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    look: Look,
    name: String,
    /// The drive's file system, for the tooltip.
    filesystem: String,
    /// The share of it in use and what is left, for a mounted one.
    room: Option<(f64, String)>,
    /// What Eject and Try again are asked about (its path), or Mount (its block device).
    target: String,
}

fn room(path: &Path) -> Option<(f64, String)> {
    let (free, total) = kit::disk_space(path)?;
    let used = 1.0 - free as f64 / total.max(1) as f64;
    Some((used, format!("{} available", entry::size(free))))
}

/// A part of a stage drawn with cairo; it says nothing to a screen reader, the words beside it do.
fn drawing(width: i32, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area
}

/// The accent disc with a laptop on it, `size` across.
fn laptop(size: i32) -> gtk::DrawingArea {
    let area = drawing(size, size);
    area.set_draw_func(move |_, cr, width, _| {
        let palette = &theme::look().palette;
        let radius = f64::from(width) / 2.0;
        kit::disc(cr, radius, radius, radius, &palette.accent);
        cr.translate(radius - 12.0, radius - 12.0);
        theme::set_source(cr, &palette.on_accent, 1.0);
        kit::stroke(cr, LAPTOP_SIGN, 24.0);
    });
    area
}

fn label(class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    label.add_css_class(class);
    label
}

fn centred(class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .build();
    label.add_css_class(class);
    label
}

fn meter(height_class: Option<&str>) -> gtk::ProgressBar {
    let meter = gtk::ProgressBar::new();
    meter.add_css_class("meter");
    if let Some(class) = height_class {
        meter.add_css_class(class);
    }
    speak::name(&meter, "Space used");
    meter
}

/// What a stage is made of, in the order Tab and a screen reader take it.
struct Parts {
    words: gtk::Box,
    title: gtk::Label,
    body: gtk::Label,
    button: gtk::Button,
    laptop: gtk::DrawingArea,
    laptop_name: gtk::Label,
    way: gtk::DrawingArea,
    /// The drive with its light on, and off.
    lit: gtk::DrawingArea,
    dark: gtk::DrawingArea,
    about: gtk::Box,
    name: gtk::Label,
    meter: gtk::ProgressBar,
    room: gtk::Label,
    mark: gtk::DrawingArea,
}

impl Parts {
    fn new(look: Rc<RefCell<Look>>, lights: Rc<Cell<f64>>) -> Self {
        let (title, body) = (label("drive-title"), label("drive-body"));
        let button = gtk::Button::new();
        button.add_css_class("suggested-action");
        button.add_css_class("drive-action");
        button.set_halign(gtk::Align::Start);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
        words.append(&title);
        words.append(&body);
        words.append(&button);

        let way = drawing(8, 18);
        let at = look.clone();
        way.set_draw_func(move |_, cr, width, height| {
            let palette = &theme::look().palette;
            let (colour, alpha) = match &*at.borrow() {
                Look::NotMounted => (&palette.text2, 0.6),
                Look::Stuck(_) => (&palette.danger, 0.5),
                _ => (&palette.accent, 0.5),
            };
            let (width, middle) = (f64::from(width), f64::from(height) / 2.0);
            theme::set_source(cr, colour, alpha);
            cr.set_line_width(2.0);
            cr.set_dash(&[2.0, 7.0], 0.0);
            cr.move_to(0.0, middle);
            cr.line_to(width, middle);
            let _ = cr.stroke();
            if *at.borrow() == Look::Ejecting {
                for start in LIGHTS {
                    let x = (start + lights.get()).fract() * width;
                    theme::set_source(cr, &palette.accent, 0.22);
                    cr.new_sub_path();
                    cr.arc(x, middle, 9.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    kit::disc(cr, x, middle, 4.0, &palette.accent);
                }
            }
        });

        let mark = drawing(28, 28);
        let at = look;
        mark.set_draw_func(move |_, cr, _, _| {
            let palette = &theme::look().palette;
            let (fill, ink, sign) = if matches!(*at.borrow(), Look::Stuck(_)) {
                (&palette.surface, &palette.danger, WARN_SIGN)
            } else {
                (&palette.accent, &palette.on_accent, TICK_SIGN)
            };
            kit::disc(cr, 14.0, 14.0, 14.0, fill);
            cr.translate(6.0, 6.0);
            theme::set_source(cr, ink, 1.0);
            kit::stroke(cr, sign, 16.0);
        });

        let (name, meter, room) = (centred("drive-name"), meter(None), centred("drive-room"));
        meter.set_halign(gtk::Align::Center);
        meter.set_size_request(120, -1);
        let about = gtk::Box::new(gtk::Orientation::Vertical, 6);
        about.append(&name);
        about.append(&meter);
        about.append(&room);

        let laptop_name = centred("drive-name");
        laptop_name.set_label(&drives::system_name());

        Self {
            words,
            title,
            body,
            button,
            laptop: laptop(64),
            laptop_name,
            way,
            lit: icons::drive(ART, Some(|palette| &palette.glow)),
            dark: icons::drive(ART, None),
            about,
            name,
            meter,
            room,
            mark,
        }
    }

    fn all(&self) -> [&gtk::Widget; 8] {
        [
            self.words.upcast_ref(),
            self.laptop.upcast_ref(),
            self.laptop_name.upcast_ref(),
            self.way.upcast_ref(),
            self.lit.upcast_ref(),
            self.dark.upcast_ref(),
            self.about.upcast_ref(),
            self.mark.upcast_ref(),
        ]
    }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::rc::Rc;

    use autark_common::motion;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};

    #[derive(Default)]
    pub struct Scene {
        pub(super) parts: OnceCell<super::Parts>,
        pub(super) shown: RefCell<Option<super::Shown>>,
        pub(super) look: Rc<RefCell<super::Look>>,
        /// How far along their way the lights are, and how far the drive has moved away: 0 to 1.
        pub(super) lights: Rc<Cell<f64>>,
        pub(super) slid: Cell<f64>,
        pub(super) running: motion::Drive,
        pub(super) sliding: motion::Drive,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Scene {
        const NAME: &'static str = "AutarkFilesDriveScene";
        type Type = super::Scene;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Scene {
        fn constructed(&self) {
            self.parent_constructed();
            let parts = super::Parts::new(self.look.clone(), self.lights.clone());
            for part in parts.all() {
                part.set_parent(&*self.obj());
            }
            let _ = self.parts.set(parts);
        }

        fn dispose(&self) {
            if let Some(parts) = self.parts.get() {
                for part in parts.all() {
                    part.unparent();
                }
            }
        }
    }

    impl WidgetImpl for Scene {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (super::NARROWEST, 932, -1, -1),
                _ => (super::HEIGHT, super::HEIGHT, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let Some(parts) = self.parts.get() else {
                return;
            };
            let places = super::places(width);
            let away = (self.slid.get() * super::AWAY).round() as i32;
            let put = |part: &gtk::Widget, x: i32, y: i32, width: i32| {
                if !part.should_layout() {
                    return;
                }
                let least = part.measure(gtk::Orientation::Horizontal, -1).0;
                let width = width.max(least);
                let height = part.measure(gtk::Orientation::Vertical, width).1;
                let at = gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32));
                part.allocate(width, height, -1, Some(at));
            };
            put(parts.words.upcast_ref(), 24, 40, places.words);
            let drive = places.drive + away;
            put(parts.lit.upcast_ref(), drive, 40, super::ART);
            put(parts.dark.upcast_ref(), drive, 40, super::ART);
            put(parts.about.upcast_ref(), drive, 160, super::ART);
            let laptop = places.laptop;
            for part in [
                parts.laptop.upcast_ref::<gtk::Widget>(),
                parts.laptop_name.upcast_ref(),
                parts.way.upcast_ref(),
                parts.mark.upcast_ref(),
            ] {
                part.set_child_visible(laptop.is_some());
            }
            if let Some(centre) = laptop {
                put(parts.laptop.upcast_ref(), centre - 32, 66, 64);
                put(parts.laptop_name.upcast_ref(), centre - 80, 138, 160);
                let from = centre + 40;
                put(
                    parts.way.upcast_ref(),
                    from,
                    89,
                    (places.drive - 8 - from).max(8),
                );
                put(parts.mark.upcast_ref(), (centre + drive) / 2, 84, 28);
            }
        }
    }
}

glib::wrapper! {
    /// The laptop, the drive and what passes between them, with the words about it.
    pub struct Scene(ObjectSubclass<imp::Scene>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Scene {
    fn show(&self, mut shown: Shown) {
        let imp = self.imp();
        let Some(parts) = imp.parts.get() else {
            return;
        };
        let before = imp.shown.borrow().clone();
        // Its folder goes as it is let go: what it held is still what it was.
        if shown.room.is_none() && matches!(shown.look, Look::Ejecting | Look::Stuck(_)) {
            shown.room = before.as_ref().and_then(|before| before.room.clone());
        }
        let free = shown.room.as_ref().map(|(_, free)| free.as_str());
        let (title, body, button) = words(&shown.look, &shown.name, free);
        parts.title.set_label(&title);
        parts.body.set_label(&body);
        parts.body.set_visible(!body.is_empty());
        parts.button.set_visible(button.is_some());
        // The name first off: a target of the last action's type is not given to the next.
        parts.button.set_action_name(None);
        if let Some(button) = button {
            parts.button.set_label(button);
            parts
                .button
                .set_action_target_value(Some(&shown.target.to_variant()));
            let action = if shown.look == Look::NotMounted {
                "win.mount"
            } else {
                "win.eject"
            };
            parts.button.set_action_name(Some(action));
        }
        parts.name.set_label(&shown.name);
        parts.about.set_tooltip_text(
            Some(&shown.filesystem)
                .filter(|kind| !kind.is_empty())
                .map(String::as_str),
        );
        parts.meter.set_visible(shown.room.is_some());
        parts.room.set_visible(shown.room.is_some());
        if let Some((used, free)) = &shown.room {
            parts.meter.set_fraction(*used);
            parts.room.set_label(free);
        }
        let dark = matches!(shown.look, Look::NotMounted | Look::Ejected);
        parts.lit.set_visible(!dark);
        parts.dark.set_visible(dark);
        parts.way.set_visible(shown.look != Look::Ejected);
        parts
            .mark
            .set_visible(matches!(shown.look, Look::Ejected | Look::Stuck(_)));
        imp.look.replace(shown.look.clone());
        parts.way.queue_draw();
        parts.mark.queue_draw();
        self.run_lights(shown.look == Look::Ejecting);
        self.move_away(before.map(|before| before.look), &shown.look);
        imp.shown.replace(Some(shown));
        self.queue_allocate();
    }

    /// The lights run while it is being let go: only a sign that it is working, so nothing says how far it is.
    fn run_lights(&self, ejecting: bool) {
        let imp = self.imp();
        let Some(parts) = imp.parts.get() else {
            return;
        };
        if !ejecting || !motion::enabled() {
            imp.running.stop();
            imp.lights.set(0.0);
            return;
        }
        if imp.running.running() {
            return;
        }
        let (lights, way) = (imp.lights.clone(), parts.way.downgrade());
        let mut start = None;
        imp.running.start(&parts.way, move |now| {
            let Some(way) = way.upgrade() else {
                return false;
            };
            let start = *start.get_or_insert(now);
            let going = motion::enabled();
            lights.set(if going {
                ((now - start) as f64 / TRIP).fract()
            } else {
                0.0
            });
            way.queue_draw();
            going
        });
    }

    /// Once it can be pulled out, the drive moves away from the laptop.
    fn move_away(&self, before: Option<Look>, now: &Look) {
        let imp = self.imp();
        if *now != Look::Ejected {
            imp.sliding.stop();
            imp.slid.set(0.0);
        } else if before == Some(Look::Ejecting) && motion::enabled() {
            imp.slid.set(0.0);
            let scene = self.downgrade();
            let mut start = None;
            imp.sliding.start(self, move |time| {
                let Some(scene) = scene.upgrade() else {
                    return false;
                };
                let start = *start.get_or_insert(time);
                let along = ((time - start) as f64 / SLIDE).min(1.0);
                scene.imp().slid.set(motion::ease(along));
                scene.queue_allocate();
                along < 1.0
            });
        } else if before != Some(Look::Ejected) {
            imp.sliding.stop();
            imp.slid.set(1.0);
        }
    }

    fn look(&self) -> Option<Look> {
        self.imp()
            .shown
            .borrow()
            .as_ref()
            .map(|shown| shown.look.clone())
    }
}

/// The picture a stage lies on, with `content` over it, inset from the view's edges.
fn framed(content: &impl IsA<gtk::Widget>, height: i32) -> gtk::Box {
    let picture = kit::picture(height);
    picture.add_overlay(content);
    picture.set_measure_overlay(content, true);
    picture.set_hexpand(true);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("drive-stage");
    root.set_margin_top(20);
    root.set_margin_bottom(20);
    root.set_margin_start(20);
    root.set_margin_end(20);
    root.append(&picture);
    root
}

/// A removable drive's stage.
struct Stage {
    root: gtk::Box,
    scene: Scene,
}

impl Stage {
    fn new() -> Self {
        let scene: Scene = glib::Object::new();
        let root = framed(&scene, HEIGHT);
        speak::group(&root, "Drive");
        Self { root, scene }
    }
}

/// This computer's disk: what is left of it.
struct Disk {
    root: gtk::Box,
    title: gtk::Label,
    of: gtk::Label,
    meter: gtk::ProgressBar,
}

impl Disk {
    fn new() -> Self {
        let name = centred("drive-name");
        name.set_label(&drives::system_name());
        let disc = laptop(72);
        disc.set_halign(gtk::Align::Center);
        let place = gtk::Box::new(gtk::Orientation::Vertical, 8);
        place.set_valign(gtk::Align::Center);
        place.append(&disc);
        place.append(&name);
        let (title, of) = (label("drive-title"), label("drive-body"));
        // A size and no more: wrapped, they would be measured as narrow as a letter and ask for a tall header.
        title.set_wrap(false);
        of.set_wrap(false);
        let meter = meter(Some("disk-meter"));
        meter.set_margin_top(10);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_valign(gtk::Align::Center);
        words.set_hexpand(true);
        words.append(&title);
        words.append(&of);
        words.append(&meter);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 56);
        content.set_margin_start(64);
        content.set_margin_end(32);
        content.append(&place);
        content.append(&words);
        let root = framed(&content, DISK_HEIGHT);
        speak::group(&root, "Disk");
        Self {
            root,
            title,
            of,
            meter,
        }
    }

    fn refresh(&self) {
        let Some((free, total)) = kit::disk_space(Path::new("/")) else {
            return;
        };
        self.title
            .set_label(&format!("{} available", entry::size(free)));
        self.of.set_label(&format!("of {}", entry::size(total)));
        self.meter
            .set_fraction(1.0 - free as f64 / total.max(1) as f64);
    }
}

#[derive(Default)]
struct Part {
    /// The stage over a drive's folder, and the one on its page with what scrolls it.
    head: RefCell<Option<Rc<Stage>>>,
    page: RefCell<Option<(Rc<Stage>, gtk::ScrolledWindow)>>,
    disk: RefCell<Option<Rc<Disk>>>,
    /// The header of the listing on screen is ours.
    headed: Cell<bool>,
}

impl Part {
    fn head(&self) -> Rc<Stage> {
        self.head
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(Stage::new()))
            .clone()
    }

    fn page(&self) -> (Rc<Stage>, gtk::ScrolledWindow) {
        self.page
            .borrow_mut()
            .get_or_insert_with(|| {
                let stage = Rc::new(Stage::new());
                stage.root.set_valign(gtk::Align::Start);
                let scroller = gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .child(&stage.root)
                    .build();
                (stage, scroller)
            })
            .clone()
    }
}

pub fn install(win: &Rc<Window>) {
    page::on_shown(win, show);
    // Nothing is listed on a drive's page: where the status bar would count, it says how the drive stands.
    let me = win.me.clone();
    win.status.connect_label_notify(move |status| {
        if status.label() == "0 items"
            && let Some(win) = me.upgrade()
            && let Location::Volume(object) = &*win.location.borrow()
            && let Some(stands) = stands(object)
        {
            status.set_label(&stands);
        }
    });
}

/// How the drive at `object` stands, for the status bar; while it is being let go, the bar already says.
fn stands(object: &str) -> Option<String> {
    match mount::letting_of(object).map(|letting| letting.state) {
        None | Some(State::Left) => Some("Not mounted".to_owned()),
        Some(State::Ejected) => Some("Ejected; it’s safe to unplug".to_owned()),
        Some(State::Stuck(_)) => Some(format!("Couldn’t eject “{}”", mount::volume_name(object))),
        Some(State::Ejecting) => None,
    }
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// After each listing: the page of the drive that is not mounted, or the header over a drive's own folder. Not over
/// a search, and no header in a window that picks a file.
fn show(win: &Window) {
    let location = win.location.borrow().clone();
    let header = match &location {
        Location::Volume(object) => {
            show_page(win, object);
            None
        }
        Location::Folder(path) if !win.mode.picks() && win.search.text().trim().is_empty() => {
            if path == Path::new("/") {
                let part = win.part::<Part>();
                let disk = part
                    .disk
                    .borrow_mut()
                    .get_or_insert_with(|| Rc::new(Disk::new()))
                    .clone();
                disk.refresh();
                Some((disk.root.clone(), DISK_HEIGHT))
            } else {
                drive_header(win, path).map(|root| (root, HEIGHT))
            }
        }
        _ => None,
    };
    let headed = win.part::<Part>().headed.replace(header.is_some());
    match header {
        Some((root, height)) => {
            // An empty folder says so under the header, not across its button.
            win.empty.root.set_margin_top(height + 40);
            page::header(win, Some(root.upcast()));
        }
        None if headed => win.empty.root.set_margin_top(0),
        None => {}
    }
}

fn drive_header(win: &Window, path: &Path) -> Option<gtk::Box> {
    let drive = drives::removable_at(path);
    let letting = mount::letting_at(path).filter(|letting| !letting.unmounted);
    if drive.is_none() && letting.is_none() {
        return None;
    }
    let look = match letting.as_ref().map(|letting| &letting.state) {
        Some(State::Ejecting) => Look::Ejecting,
        Some(State::Stuck(why)) => Look::Stuck(why.clone()),
        _ => Look::Mounted,
    };
    let stage = win.part::<Part>().head();
    stage.scene.show(Shown {
        look,
        name: letting.map_or_else(
            || {
                drive
                    .as_ref()
                    .map_or_else(String::new, |drive| drive.name.clone())
            },
            |letting| letting.name,
        ),
        filesystem: drive
            .as_ref()
            .map_or_else(String::new, |drive| drive.filesystem.clone()),
        room: drive.and_then(|_| room(path)),
        target: path.to_string_lossy().into_owned(),
    });
    Some(stage.root.clone())
}

fn show_page(win: &Window, object: &str) {
    let letting = mount::letting_of(object);
    let filesystem = drives::snapshot()
        .volumes
        .into_iter()
        .find(|volume| volume.object == object)
        .map_or_else(String::new, |volume| volume.filesystem);
    let (look, target) = match &letting {
        Some(letting) => {
            let path = letting.path.to_string_lossy().into_owned();
            match &letting.state {
                State::Ejecting => (Look::Ejecting, path),
                State::Ejected => (Look::Ejected, path),
                State::Stuck(why) => (Look::Stuck(why.clone()), path),
                State::Left => (Look::NotMounted, object.to_owned()),
            }
        }
        None => (Look::NotMounted, object.to_owned()),
    };
    let name = mount::volume_name(object);
    if let Some(stands) = stands(object) {
        win.status.set_label(&stands);
    }
    let (stage, scroller) = win.part::<Part>().page();
    stage.scene.show(Shown {
        look,
        name,
        filesystem,
        room: None,
        target,
    });
    page::body(win, Some(scroller.upcast()));
}

/// What `mount` knows about the drives has changed: the window leaves a folder that is gone, and what it shows of a
/// drive is brought up to date.
pub fn changed(win: &Window) {
    let location = win.location.borrow().clone();
    match location {
        Location::Folder(path) => {
            let gone = mount::letting_over(&path).filter(|letting| {
                letting.unmounted && drives::removable_at(&letting.path).is_none()
            });
            if let Some(letting) = gone {
                if letting.state == State::Left || win.mode.picks() {
                    nav::go(win, Location::Folder(glib::home_dir()), false);
                    return;
                }
                // The page takes up where the header was, so that the drive is seen to move away.
                let part = win.part::<Part>();
                let head = part.head();
                if head.scene.look() == Some(Look::Ejecting)
                    && let Some(shown) = head.scene.imp().shown.borrow().clone()
                {
                    part.page().0.scene.show(shown);
                }
                nav::go(win, Location::Volume(letting.object), false);
            } else if mount::letting_at(&path).is_some() || drives::removable_at(&path).is_some() {
                show(win);
            } else if path != Path::new("/") && win.part::<Part>().headed.replace(false) {
                // Pulled out: there is no drive to say anything about.
                win.empty.root.set_margin_top(0);
                page::header(win, None);
            }
        }
        Location::Volume(object) => {
            let volume = drives::snapshot()
                .volumes
                .into_iter()
                .find(|volume| volume.object == object);
            match (mount::letting_of(&object), volume) {
                // Mounted by someone else: there it is.
                (
                    None,
                    Some(drives::Volume {
                        mount: Some(path), ..
                    }),
                ) => {
                    nav::go(win, Location::Folder(path), false);
                }
                // Pulled out: there is no drive to show.
                (None, None) => nav::go(win, Location::Folder(glib::home_dir()), false),
                _ => show(win),
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::testing::{all, button, spin, window, words as seen};

    #[test]
    fn only_an_ejected_drive_is_said_to_be_safe_to_unplug() {
        let looks = [
            Look::Mounted,
            Look::NotMounted,
            Look::Ejecting,
            Look::Stuck("no".to_owned()),
        ];
        for look in looks {
            let (title, body, _) = words(&look, "Field USB", Some("12.1 GB available"));
            assert!(!format!("{title} {body}").contains("safe"), "{look:?}");
        }
        assert_eq!(
            words(&Look::Ejected, "Field USB", None),
            (
                "Ejected".to_owned(),
                "It’s safe to unplug.".to_owned(),
                None
            )
        );
        assert_eq!(
            words(&Look::Stuck("Why.".to_owned()), "Field USB", None),
            (
                "Couldn’t eject “Field USB”".to_owned(),
                "Why.".to_owned(),
                Some("Try again")
            )
        );
    }

    #[test]
    fn the_stage_is_as_drawn_and_gives_up_the_laptop_when_narrow() {
        assert_eq!(
            places(932),
            Places {
                words: 290,
                laptop: Some(420),
                drive: 700
            }
        );
        let narrow = places(NARROWEST);
        assert_eq!(narrow.laptop, None);
        assert!(narrow.words >= 100 && narrow.words + 24 < narrow.drive);
        assert!(narrow.drive + ART + AWAY as i32 <= NARROWEST);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_removable_drive_and_this_computers_disk_have_headers() {
        mount::offline();
        let win = window();
        let stick = glib::home_dir().join("stick");
        std::fs::create_dir_all(&stick).unwrap();
        std::fs::write(stick.join("notes.txt"), "from the stick").unwrap();
        drives::set_snapshot(drives::Snapshot {
            volumes: vec![drives::Volume {
                object: "/org/freedesktop/UDisks2/block_devices/autark_test".to_owned(),
                name: "Field USB".to_owned(),
                mount: Some(stick.clone()),
                ..drives::Volume::default()
            }],
            ..drives::Snapshot::default()
        });
        nav::go(&win, Location::Folder(stick.clone()), true);
        spin();
        let said = seen(&win.views);
        assert!(said.iter().any(|said| said == "Field USB"), "{said:?}");
        let eject = button(&win.views, "Eject");
        assert_eq!(eject.action_name().as_deref(), Some("win.eject"));

        // The system disk says what is left of it, and offers no Eject.
        nav::go(&win, Location::Folder("/".into()), true);
        spin();
        let said = seen(&win.views);
        assert!(said.iter().any(|said| said.starts_with("of ")), "{said:?}");
        // All of it is inside its picture, the bar last.
        let bar = all::<gtk::ProgressBar>(&win.views)
            .into_iter()
            .find(|bar| bar.has_css_class("disk-meter") && bar.is_mapped())
            .expect("the bar");
        let picture = bar
            .ancestor(gtk::Overlay::static_type())
            .expect("its picture");
        let at = bar.compute_bounds(&picture).expect("in the picture");
        assert!(
            at.y() + at.height() <= picture.height() as f32,
            "the bar ends at {} in a picture {} high",
            at.y() + at.height(),
            picture.height()
        );
        assert!(
            !all::<gtk::Button>(&win.views)
                .iter()
                .any(|button| button.is_mapped() && button.label().as_deref() == Some("Eject"))
        );

        // And neither goes with the window elsewhere.
        nav::go(&win, Location::Folder(glib::home_dir()), true);
        spin();
        let said = seen(&win.views);
        assert!(!said.iter().any(|said| said == "Field USB"), "{said:?}");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn with_motion_off_the_ejected_drive_is_away_at_once() {
        mount::offline();
        let _win = window();
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let stage = Stage::new();
        let shown = |look| Shown {
            look,
            name: "Field USB".to_owned(),
            ..Shown::default()
        };
        stage.scene.show(shown(Look::Ejecting));
        assert!(!stage.scene.imp().running.running());
        stage.scene.show(shown(Look::Ejected));
        assert_eq!(stage.scene.imp().slid.get(), 1.0);
        assert!(!stage.scene.imp().sliding.running());
    }
}

//! The opening page, shown while nobody is picked: everyone, standing with the group they are in (by address book
//! where there are no groups), the time where they are, and whose birthday it is.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::rc::Rc;

use autark_common::{kit, motion, theme};
use chrono::NaiveDate;
use gtk::subclass::prelude::*;
use gtk::{glib, pango, prelude::*};

use super::{Contacts, PEOPLE, Scope, face, groups, list, search, theirtime};
use crate::backend::{Book, Group, Stored};
use crate::logic;

/// The most faces a group shows, one in the middle and six round it, and an address book's wider circle.
const GROUP_FACES: usize = 7;
const BOOK_FACES: usize = 19;
/// The most people in no group who get a face; the others are counted.
const APART: usize = 16;

/// The face in the middle of a circle, and the others.
const MIDDLE: i32 = 48;
const FACE: i32 = 32;

/// The picture's height with one row of circles, and the width it would like.
const TALL: i32 = 280;
const WIDE: i32 = 620;

const CAKE: &str = "M5.5 12L18.5 12A1.5 1.5 0 0 1 20 13.5L20 18.5A1.5 1.5 0 0 1 18.5 20L5.5 20A1.5 1.5 0 0 1 4 18.5L4 13.5A1.5 1.5 0 0 1 5.5 12ZM4 16L20 16M12 12L12 8.5M12 5L12.01 5";

/// The faces fade in over `FADE` ms, at most `APART_MS` after one another and all within `ARRIVE`.
const FADE: f64 = 160.0;
const APART_MS: f64 = 20.0;
const ARRIVE: f64 = 600.0;

#[derive(Default)]
pub(super) struct State {
    /// The sheet last showed the wait for the first fetch: the people gather as they come.
    pub(super) coming: Cell<bool>,
}

/// People who stand together: a group, or an address book.
#[derive(Debug)]
struct Circle {
    name: String,
    /// What the list is narrowed to when the circle is pressed.
    scope: Scope,
    /// In the list's order; the first stands in the middle.
    people: Vec<Stored>,
}

fn sorted(mut people: Vec<Stored>) -> Vec<Stored> {
    people.sort_by_cached_key(|stored| logic::sort_key(&stored.contact));
    people
}

/// The circles of `books`, and who is in none of them.
fn circles(books: &[Book], groups: &[Group]) -> (Vec<Circle>, Vec<Stored>) {
    if groups.is_empty() {
        let held = books.iter().filter(|book| !book.contacts.is_empty());
        let circles = held.map(|book| {
            let others = books.iter().filter(|other| other.account == book.account);
            Circle {
                name: if others.count() > 1 {
                    list::book_label(book)
                } else {
                    book.account_name.clone()
                },
                scope: Scope::Book(book.url.clone()),
                people: sorted(book.contacts.clone()),
            }
        });
        return (circles.collect(), Vec::new());
    }
    let everyone = || books.iter().flat_map(|book| &book.contacts);
    let circles = groups.iter().map(|group| {
        // Two books can each have a group of the same name.
        let twice = groups.iter().filter(|other| other.name == group.name);
        let book = books.iter().find(|book| book.url == group.book);
        let members = everyone().filter(|stored| group.members.contains(&stored.url));
        Circle {
            name: match book {
                Some(book) if twice.count() > 1 => {
                    format!("{} — {}", group.name, book.account_name)
                }
                _ => group.name.clone(),
            },
            scope: Scope::Group {
                book: group.book.clone(),
                name: group.name.clone(),
            },
            people: sorted(members.cloned().collect()),
        }
    });
    let grouped =
        |stored: &&Stored| (groups.iter()).any(|group| group.members.contains(&stored.url));
    let loose = everyone().filter(|stored| !grouped(stored)).cloned();
    (circles.collect(), sorted(loose.collect()))
}

/// How much there is to place: the faces of each circle, whether the circles are the wide ones of address books, and
/// the places wanted for people in none.
#[derive(Clone, Debug, Default)]
struct Shape {
    faces: Vec<usize>,
    big: bool,
    apart: usize,
}

/// A circle's middle and radius, where its faces stand and how big each is, and the top of its name.
#[derive(Debug)]
struct Round {
    x: f64,
    y: f64,
    r: f64,
    faces: Vec<(f64, f64, i32)>,
    pill: f64,
}

/// Where everything in the picture goes.
#[derive(Debug)]
struct Plan {
    height: i32,
    rounds: Vec<Round>,
    apart: Vec<(f64, f64)>,
}

/// Where the faces of a circle stand about its middle.
fn spots(count: usize, big: bool) -> impl Iterator<Item = (f64, f64, i32)> {
    (0..count).map(move |at| {
        let turn = |of: usize| 360.0 / of.max(1) as f64;
        let (radius, degrees, size) = match at {
            0 => (0.0, 0.0, MIDDLE),
            _ if !big => (50.0, (at - 1) as f64 * turn(count - 1) - 90.0, FACE),
            1..=6 => (48.0, (at - 1) as f64 * 60.0 - 90.0, FACE),
            _ => (
                88.0,
                (at as f64 - 6.5) * turn(count.saturating_sub(7)) - 90.0,
                FACE,
            ),
        };
        let (sin, cos) = (degrees * PI / 180.0).sin_cos();
        (radius * cos, radius * sin, size)
    })
}

/// The circles in rows `width` wide, every other one a little lower, with people in none between and under them.
fn plan(shape: &Shape, width: i32) -> Plan {
    let width = f64::from(width);
    let (slot, r, base, lower, pill, row_tall) = if shape.big {
        (232.0, 108.0, 138.0, 0.0, 98.0, 260)
    } else {
        (152.0, 72.0, 148.0, 16.0, 68.0, 180)
    };
    let count = shape.faces.len();
    // As many as stand a slot apart with the outer two inside the picture.
    let fit = ((width - 2.0 * r - 4.0).max(0.0) / slot) as usize + 1;
    let columns = fit.min(count.max(1));
    // The title has the top left: the wide circles stand clear of it where there is room.
    let shift = if shape.big {
        let spare = width / 2.0 - (columns - 1) as f64 * slot / 2.0 - r;
        spare.clamp(0.0, 56.0)
    } else {
        0.0
    };
    let mut rounds = Vec::with_capacity(count);
    let mut apart = Vec::with_capacity(shape.apart);
    let rows = count.div_ceil(columns);
    for row in 0..rows {
        let first = row * columns;
        let here = columns.min(count - first);
        let x = |at: usize| width / 2.0 + shift + (at as f64 - (here as f64 - 1.0) / 2.0) * slot;
        let top = (row * row_tall) as f64;
        for at in 0..here {
            let x = x(at);
            let y = top + base + if at % 2 == 1 { lower } else { 0.0 };
            let faces = spots(shape.faces[first + at], shape.big);
            rounds.push(Round {
                x,
                y,
                r,
                faces: faces.map(|(dx, dy, size)| (x + dx, y + dy, size)).collect(),
                pill: y + pill,
            });
        }
        // Between two circles of a row, from the middle outwards.
        let mut gaps: Vec<usize> = (1..here).collect();
        gaps.sort_by_key(|&gap| ((2 * gap).abs_diff(here), here - gap));
        let gaps = gaps.into_iter().take(shape.apart - apart.len());
        apart.extend(gaps.map(|gap| ((x(gap - 1) + x(gap)) / 2.0, top + base + 88.0)));
    }
    let mut height = TALL + (rows.saturating_sub(1) * row_tall) as i32;
    // Who is left over stands in rows below.
    let across = (((width - 24.0) / 40.0) as usize).max(1);
    while apart.len() < shape.apart {
        let here = across.min(shape.apart - apart.len());
        let y = f64::from(height) + 4.0;
        apart.extend((0..here).map(|at| {
            (
                width / 2.0 + (at as f64 - (here as f64 - 1.0) / 2.0) * 40.0,
                y,
            )
        }));
        height += 40;
    }
    Plan {
        height,
        rounds,
        apart,
    }
}

/// The circle the pointer at (`x`, `y`) is in, or on whose name.
fn hit(plan: &Plan, x: f64, y: f64) -> Option<usize> {
    plan.rounds.iter().position(|round| {
        let inside = (x - round.x).hypot(y - round.y) <= round.r;
        inside || ((x - round.x).abs() <= 70.0 && y >= round.pill && y <= round.pill + 28.0)
    })
}

/// What a widget of the picture is, which says where it goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Sky,
    Halo(usize),
    Face(usize, usize),
    Apart(usize),
    Cake(usize, usize),
    Name(usize),
    Title,
    New,
}

impl At {
    fn circle(self) -> Option<usize> {
        match self {
            At::Halo(circle) | At::Name(circle) => Some(circle),
            At::Face(circle, _) | At::Cake(circle, _) => Some(circle),
            At::Sky | At::Apart(_) | At::Title | At::New => None,
        }
    }
}

mod imp {
    use super::*;

    /// The picture: its widgets stand where `plan` says for the width it is given.
    #[derive(Default)]
    pub struct Crowd {
        pub(super) items: RefCell<Vec<(gtk::Widget, At)>>,
        pub(super) shape: RefCell<Shape>,
        /// How far the faces are from where they come in (0) to their places (1).
        pub(super) gathered: Cell<f64>,
        /// Whose face a widget is, and where the search reads where each one stands.
        pub(super) who: RefCell<HashMap<gtk::Widget, String>>,
        pub(super) stood: RefCell<search::Poses>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Crowd {
        const NAME: &'static str = "AutarkContactsCrowd";
        type Type = super::Crowd;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Crowd {
        fn dispose(&self) {
            self.who.take();
            for (widget, _) in self.items.take() {
                widget.unparent();
            }
        }
    }

    impl WidgetImpl for Crowd {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (152, WIDE, -1, -1);
            }
            let width = if for_size < 0 { WIDE } else { for_size };
            let height = plan(&self.shape.borrow(), width).height;
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let plan = plan(&self.shape.borrow(), width);
            let gathered = self.gathered.get();
            let mut flying = 0;
            for (widget, at) in self.items.borrow().iter() {
                // The middle of where it goes, and on the way there for a face.
                let mut fly = |x: f64, y: f64| {
                    let turn = f64::from(flying) * 2.4;
                    let radius = 26.0 + f64::from(flying % 20) * 4.4;
                    flying += 1;
                    let from = (
                        f64::from(width) / 2.0 + radius * 1.9 * turn.cos(),
                        140.0 + radius * 0.8 * turn.sin(),
                    );
                    (
                        from.0 + (x - from.0) * gathered,
                        from.1 + (y - from.1) * gathered,
                    )
                };
                let wide = widget.measure(gtk::Orientation::Horizontal, -1).1;
                let tall = widget.measure(gtk::Orientation::Vertical, wide).1;
                let about = |(x, y): (f64, f64)| {
                    let left = (x - f64::from(wide) / 2.0).round() as i32;
                    let top = (y - f64::from(tall) / 2.0).round() as i32;
                    gtk::Allocation::new(left, top, wide, tall)
                };
                let stands = |(x, y): (f64, f64), size: f64| {
                    if let Some(url) = self.who.borrow().get(widget) {
                        let x = x - f64::from(width) / 2.0;
                        let pose = search::Pose {
                            x,
                            y,
                            size,
                            alpha: 1.0,
                        };
                        self.stood.borrow().borrow_mut().insert(url.clone(), pose);
                    }
                    (x, y)
                };
                let place = match *at {
                    At::Sky => gtk::Allocation::new(0, 0, width, height),
                    At::Halo(circle) => {
                        let round = &plan.rounds[circle];
                        let side = (2.0 * round.r) as i32;
                        let (left, top) = (round.x - round.r, round.y - round.r);
                        gtk::Allocation::new(left as i32, top as i32, side, side)
                    }
                    At::Face(circle, face) => {
                        let (x, y, size) = plan.rounds[circle].faces[face];
                        about(stands(fly(x, y), f64::from(size)))
                    }
                    At::Apart(at) => {
                        let (x, y) = plan.apart[at];
                        about(stands(fly(x, y), f64::from(FACE)))
                    }
                    At::Cake(circle, face) => {
                        let (x, y, _) = plan.rounds[circle].faces[face];
                        about((x + 17.0, y + 18.0))
                    }
                    At::Name(circle) => {
                        let round = &plan.rounds[circle];
                        let wide = wide.min(140);
                        let left = (round.x - f64::from(wide) / 2.0).round() as i32;
                        gtk::Allocation::new(left, round.pill as i32, wide, tall)
                    }
                    At::Title => gtk::Allocation::new(24, 20, wide.min(width - 24), tall),
                    At::New => gtk::Allocation::new(width - 24 - wide, 18, wide, tall),
                };
                widget.size_allocate(&place, -1);
            }
        }
    }
}

glib::wrapper! {
    pub struct Crowd(ObjectSubclass<imp::Crowd>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Crowd {
    fn new(shape: Shape) -> Self {
        let crowd: Crowd = glib::Object::new();
        crowd.add_css_class("everyone-picture");
        crowd.set_overflow(gtk::Overflow::Hidden);
        crowd.imp().gathered.set(1.0);
        *crowd.imp().shape.borrow_mut() = shape;
        crowd
    }

    /// Adds `face`, which is `url`'s.
    fn put_face(&self, face: &impl IsA<gtk::Widget>, at: At, url: &str) {
        (self.imp().who.borrow_mut()).insert(face.as_ref().clone(), url.to_owned());
        self.put(face, at);
    }

    /// Adds `widget` over what is there.
    fn put(&self, widget: &impl IsA<gtk::Widget>, at: At) {
        widget.as_ref().set_parent(self);
        (self.imp().items.borrow_mut()).push((widget.as_ref().clone(), at));
    }

    fn items(&self) -> Vec<(gtk::Widget, At)> {
        self.imp().items.borrow().clone()
    }

    fn set_gathered(&self, gathered: f64) {
        self.imp().gathered.set(gathered);
        self.queue_allocate();
    }

    /// Brings the circle `hot` forward and steps the others back, with nobody's cake in the way; `None` puts all as
    /// they were.
    fn point_at(&self, hot: Option<usize>) {
        let set = |widget: &gtk::Widget, class: &str, on: bool| {
            if on {
                widget.add_css_class(class);
            } else {
                widget.remove_css_class(class);
            }
        };
        for (widget, at) in self.items() {
            if matches!(at, At::Sky | At::Title | At::New) {
                continue;
            }
            let lit = hot.is_some() && at.circle() == hot;
            set(
                &widget,
                "hot",
                lit && matches!(at, At::Halo(_) | At::Name(_)),
            );
            set(&widget, "back", hot.is_some() && !lit);
            set(&widget, "gone", hot.is_some() && matches!(at, At::Cake(..)));
        }
    }

    /// Points at circles with the pointer, and with the keyboard on what is in them.
    fn follow(&self) {
        let pointer = gtk::EventControllerMotion::new();
        let weak = self.downgrade();
        pointer.connect_motion(move |_, x, y| {
            if let Some(crowd) = weak.upgrade() {
                let plan = plan(&crowd.imp().shape.borrow(), crowd.width());
                crowd.point_at(hit(&plan, x, y));
            }
        });
        let weak = self.downgrade();
        pointer.connect_leave(move |_| {
            if let Some(crowd) = weak.upgrade() {
                crowd.point_at(None);
            }
        });
        self.add_controller(pointer);
        for (widget, at) in self.items() {
            let Some(circle) = at.circle() else {
                continue;
            };
            let keys = gtk::EventControllerFocus::new();
            let weak = self.downgrade();
            keys.connect_enter(move |_| {
                if let Some(crowd) = weak.upgrade() {
                    crowd.point_at(Some(circle));
                }
            });
            let weak = self.downgrade();
            keys.connect_leave(move |_| {
                if let Some(crowd) = weak.upgrade() {
                    crowd.point_at(None);
                }
            });
            widget.add_controller(keys);
        }
    }
}

fn button(classes: &[&str], child: &impl IsA<gtk::Widget>, said: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(child)
        .css_classes(classes)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(said)]);
    button
}

/// Someone's face, which opens them.
fn who(me: &Rc<Contacts>, stored: &Stored, size: i32, today: bool) -> gtk::Button {
    let name = logic::title(&stored.contact);
    let said = if today {
        format!("{name}, birthday today")
    } else {
        name.clone()
    };
    let who = button(&["who"], &face(&stored.contact, size), &said);
    who.set_tooltip_text(Some(&name));
    if today {
        who.add_css_class("today");
    }
    let (weak, url) = (Rc::downgrade(me), stored.url.clone());
    who.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            me.open(&url);
        }
    });
    groups::drag_source(me, &who, stored);
    groups::arriving(me, &who, &stored.url);
    who
}

/// Narrows the list to `scope` when `button` is pressed.
fn goes_to(me: &Rc<Contacts>, button: &gtk::Button, scope: &Scope) {
    let (weak, scope) = (Rc::downgrade(me), scope.clone());
    button.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            me.show(scope.clone());
        }
    });
}

/// The picture of everyone: how many, and who stands with whom.
fn picture(
    me: &Rc<Contacts>,
    circles: &[Circle],
    loose: &[Stored],
    by_book: bool,
    count: usize,
    today: &[String],
) -> Crowd {
    let most = if by_book { BOOK_FACES } else { GROUP_FACES };
    // The last place says how many more there are, when not all have a face.
    let faces_apart = if loose.len() > APART {
        APART - 1
    } else {
        loose.len()
    };
    let shape = Shape {
        faces: (circles.iter())
            .map(|circle| circle.people.len().min(most))
            .collect(),
        big: by_book,
        apart: faces_apart + usize::from(loose.len() > faces_apart),
    };
    let crowd = Crowd::new(shape);
    crowd.imp().stood.replace(me.page_search.poses.clone());

    let sky = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sky.set_draw_func(|_, cr, width, height| {
        theirtime::sky(cr, width.into(), height.into(), theme::look().dark);
    });
    theme::redraw_on_change(&sky);
    crowd.put(&sky, At::Sky);

    let empty = || gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (at, circle) in circles.iter().enumerate() {
        let halo = button(&["halo"], &empty(), &format!("Show {}", circle.name));
        // The name under it is what the keyboard reaches.
        halo.set_focusable(false);
        goes_to(me, &halo, &circle.scope);
        crowd.put(&halo, At::Halo(at));
    }
    let mut cakes = Vec::new();
    for (at, circle) in circles.iter().enumerate() {
        for (place, stored) in circle.people.iter().take(most).enumerate() {
            let born_today = today.contains(&stored.url);
            let size = if place == 0 { MIDDLE } else { FACE };
            let face = who(me, stored, size, born_today);
            crowd.put_face(&face, At::Face(at, place), &stored.url);
            if born_today {
                cakes.push(At::Cake(at, place));
            }
        }
    }
    for (at, stored) in loose.iter().take(faces_apart).enumerate() {
        let born_today = today.contains(&stored.url);
        let face = who(me, stored, FACE, born_today);
        crowd.put_face(&face, At::Apart(at), &stored.url);
    }
    if loose.len() > faces_apart {
        let more = loose.len() - faces_apart;
        let label = gtk::Label::new(Some(&format!("+{more}")));
        label.add_css_class("more");
        crowd.put(&label, At::Apart(faces_apart));
    }
    for cake in cakes {
        let disc = gtk::Box::new(gtk::Orientation::Vertical, 0);
        disc.add_css_class("cake");
        disc.set_can_target(false);
        disc.append(&kit::sign(CAKE, 14, |palette| &palette.on_accent));
        crowd.put(&disc, cake);
    }
    for (at, circle) in circles.iter().enumerate() {
        let total = circle.people.len();
        let label = gtk::Label::builder()
            .label(format!("{} {total}", circle.name))
            .ellipsize(pango::EllipsizeMode::Middle)
            .build();
        let people = if total == 1 { "person" } else { "people" };
        let said = format!("{}, {total} {people}", circle.name);
        let name = button(&["pill"], &label, &said);
        goes_to(me, &name, &circle.scope);
        crowd.put(&name, At::Name(at));
    }
    let people = if count == 1 { "person" } else { "people" };
    let title = gtk::Label::builder()
        .label(format!("{count} {people}"))
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["everyone-title"])
        .build();
    crowd.put(&title, At::Title);
    if let Some(create) = groups::create(me) {
        let new = gtk::Button::with_label("New group");
        new.add_css_class("glass");
        new.connect_clicked(move |_| create());
        crowd.put(&new, At::New);
    }
    crowd.follow();
    takes_drops(me, &crowd, circles);
    crowd
}

/// Lets a person be dropped on a group's circle, on its faces too, which brings it forward while they are over it.
fn takes_drops(me: &Rc<Contacts>, crowd: &Crowd, circles: &[Circle]) {
    let scopes: Vec<Scope> = circles.iter().map(|circle| circle.scope.clone()).collect();
    let under = |crowd: &Crowd, x: f64, y: f64| {
        hit(&plan(&crowd.imp().shape.borrow(), crowd.width()), x, y)
    };
    let (weak, lit) = (crowd.downgrade(), crowd.downgrade());
    groups::drop_target(
        me,
        crowd,
        move |x, y| match scopes.get(under(&weak.upgrade()?, x, y)?) {
            Some(Scope::Group { book, name }) => Some((book.clone(), name.clone())),
            _ => None,
        },
        move |at| {
            if let Some(crowd) = lit.upgrade() {
                crowd.point_at(at.and_then(|(x, y)| under(&crowd, x, y)));
            }
        },
    );
}

/// The row that makes the first group, where there is none.
fn first_group(create: Box<dyn Fn()>) -> gtk::Widget {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    line.append(&kit::sign(PEOPLE, 20, |palette| &palette.text));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    for (text, class) in [
        ("New group…", "value"),
        ("Family, a team, a band: they stand together here.", "note"),
    ] {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .css_classes([class])
            .build();
        words.append(&label);
    }
    line.append(&words);
    line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
    let row = button(&["flat", "card-row", "two"], &line, "New group…");
    row.connect_clicked(move |_| create());
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("card-rows");
    rows.add_css_class("everyone-new");
    rows.set_overflow(gtk::Overflow::Hidden);
    rows.append(&row);
    rows.upcast()
}

/// Whose birthday is today or tomorrow, today's first: who, the age it makes them, and whether it is today.
fn birthdays(people: &[Stored], today: NaiveDate) -> Vec<(&Stored, Option<i32>, bool)> {
    let tomorrow = today.succ_opt();
    let mut soon: Vec<_> = people
        .iter()
        .filter_map(|stored| {
            let (day, age) = logic::next_birthday(stored.contact.birthday?, today)?;
            (day == today || Some(day) == tomorrow).then_some((stored, age, day == today))
        })
        .collect();
    soon.sort_by_key(|&(_, _, today)| !today);
    soon
}

fn birthday_rows(me: &Rc<Contacts>, soon: &[(&Stored, Option<i32>, bool)]) -> gtk::Widget {
    let part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let heading = gtk::Label::builder()
        .label("Birthdays")
        .xalign(0.0)
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["card-heading"])
        .build();
    part.append(&heading);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("card-rows");
    rows.set_overflow(gtk::Overflow::Hidden);
    for &(stored, age, today) in soon {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let picture = face(&stored.contact, 32);
        picture.set_valign(gtk::Align::Center);
        line.append(&picture);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let name = logic::title(&stored.contact);
        let turns = age.map(|age| format!("Turns {age}"));
        let day = if today { "Today" } else { "Tomorrow" };
        let label = |text: &str, class: &str| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .css_classes([class])
                .build()
        };
        words.append(&label(&name, "value"));
        if let Some(turns) = &turns {
            words.append(&label(turns, "note"));
        }
        line.append(&words);
        line.append(&label(day, "kind"));
        let said = [Some(name.as_str()), turns.as_deref(), Some(day)];
        let said = said.into_iter().flatten().collect::<Vec<_>>().join(", ");
        let row = button(&["flat", "card-row", "two"], &line, &said);
        let (weak, url) = (Rc::downgrade(me), stored.url.clone());
        row.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.open(&url);
            }
        });
        rows.append(&row);
    }
    part.append(&rows);
    part.upcast()
}

/// The faces come in one after another and then glide to their places; what stands round them, and `below` the
/// picture, arrives with that. It is over at once if the page is hidden.
fn gather(crowd: &Crowd, below: Vec<gtk::Widget>) {
    let (mut faces, mut rest) = (Vec::new(), below);
    for (widget, at) in crowd.items() {
        match at {
            At::Face(..) | At::Apart(_) => faces.push(widget),
            At::Halo(_) | At::Cake(..) | At::Name(_) => rest.push(widget),
            At::Sky | At::Title | At::New => {}
        }
    }
    let apart = (ARRIVE / faces.len().max(1) as f64).min(APART_MS);
    let arrived = apart * faces.len().saturating_sub(1) as f64 + FADE;
    let step = {
        let weak = crowd.downgrade();
        Rc::new(move |since: f64, gathered: f64| {
            for (at, face) in faces.iter().enumerate() {
                face.set_opacity(((since - at as f64 * apart) / FADE).clamp(0.0, 1.0));
            }
            for widget in &rest {
                widget.set_opacity(gathered.clamp(0.0, 1.0));
            }
            if let Some(crowd) = weak.upgrade() {
                crowd.set_gathered(gathered);
            }
        })
    };
    step(0.0, 0.0);
    let mut glide = motion::SpringValue::new(motion::SPRING_OPEN, 0.0).with_precision(0.001);
    let drive = motion::Drive::default();
    let (run, mut begun, mut off) = (step.clone(), None, false);
    drive.start(crowd, move |frame| {
        let since = (frame - *begun.get_or_insert(frame)) as f64 / 1000.0;
        if since >= arrived && !off {
            off = true;
            glide.go(1.0);
        }
        glide.step(frame);
        run(since, glide.value());
        !off || glide.running()
    });
    crowd.connect_unmap(move |_| {
        drive.stop();
        step(f64::MAX, 1.0);
    });
}

/// Draws the page into the sheet. Whether it did: otherwise the sheet says to select a contact.
pub(super) fn draw(me: &Rc<Contacts>) -> bool {
    if *me.shown.borrow() != Scope::Everyone || !me.search.text().is_empty() {
        return false;
    }
    let books = me.backend.snapshot();
    let people = sorted(
        (books.iter())
            .flat_map(|book| book.contacts.iter().cloned())
            .collect(),
    );
    if people.is_empty() {
        return false;
    }
    let groups = me.backend.groups();
    let (circles, loose) = circles(&books, &groups);
    let soon = birthdays(&people, logic::now().date_naive());
    let today: Vec<String> = (soon.iter())
        .filter(|(_, _, today)| *today)
        .map(|(stored, ..)| stored.url.clone())
        .collect();

    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.add_css_class("everyone");
    let crowd = picture(
        me,
        &circles,
        &loose,
        groups.is_empty(),
        people.len(),
        &today,
    );
    page.append(&crowd);
    let mut below = Vec::new();
    if groups.is_empty()
        && let Some(create) = groups::create(me)
    {
        below.push(first_group(create));
    }
    below.extend(theirtime::row(me, &people));
    if !soon.is_empty() {
        below.push(birthday_rows(me, &soon));
    }
    for part in &below {
        page.append(part);
    }
    me.detail.append(&page);
    if me.everyone.coming.replace(false) && motion::enabled() {
        gather(&crowd, below);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_pim::vcard::{Birthday, Contact};

    fn stored(name: &str) -> Stored {
        Stored {
            url: format!("http://localhost/{name}"),
            etag: "1".to_owned(),
            contact: Contact {
                name: name.to_owned(),
                ..Contact::default()
            },
        }
    }

    fn book(account: &str, account_name: &str, names: &[&str]) -> Book {
        Book {
            account: account.to_owned(),
            account_name: account_name.to_owned(),
            url: format!("http://localhost/{account}"),
            name: "Contacts".to_owned(),
            contacts: names.iter().map(|name| stored(name)).collect(),
        }
    }

    fn names(people: &[Stored]) -> Vec<&str> {
        people
            .iter()
            .map(|stored| stored.contact.name.as_str())
            .collect()
    }

    #[test]
    fn groups_stand_together_and_the_rest_apart() {
        let books = [book(
            "home",
            "Personal",
            &["Ramon Abad", "Ben Lim", "Elena Abad"],
        )];
        let groups = [Group {
            name: "Family".to_owned(),
            account: "home".to_owned(),
            book: books[0].url.clone(),
            members: vec![
                books[0].contacts[0].url.clone(),
                books[0].contacts[2].url.clone(),
            ],
            cards: Vec::new(),
        }];
        let (circles, loose) = circles(&books, &groups);
        assert_eq!(circles.len(), 1);
        assert_eq!(circles[0].name, "Family");
        assert_eq!(names(&circles[0].people), ["Elena Abad", "Ramon Abad"]);
        assert_eq!(names(&loose), ["Ben Lim"]);
    }

    #[test]
    fn without_groups_people_stand_by_address_book() {
        let books = [
            book("home", "Personal", &["Ben Lim"]),
            book("work", "Work", &[]),
            book("job", "Job", &["Ada Lovelace"]),
        ];
        let (circles, loose) = circles(&books, &[]);
        let named: Vec<&str> = circles.iter().map(|circle| circle.name.as_str()).collect();
        assert_eq!(named, ["Personal", "Job"]);
        assert_eq!(circles[0].scope, Scope::Book(books[0].url.clone()));
        assert!(loose.is_empty());
    }

    #[test]
    fn four_groups_and_two_apart_stand_as_drawn() {
        let shape = Shape {
            faces: vec![6, 7, 4, 5],
            big: false,
            apart: 2,
        };
        let plan = plan(&shape, 620);
        let middles: Vec<(f64, f64)> = plan.rounds.iter().map(|round| (round.x, round.y)).collect();
        assert_eq!(
            middles,
            [
                (82.0, 148.0),
                (234.0, 164.0),
                (386.0, 148.0),
                (538.0, 164.0)
            ]
        );
        assert_eq!(plan.apart, [(310.0, 236.0), (462.0, 236.0)]);
        assert_eq!(plan.height, TALL);
        // The sheet's and the picture's borders take a few pixels, and the four still stand in one row.
        assert_eq!(super::plan(&shape, 616).height, TALL);
        assert_eq!(hit(&plan, 82.0, 208.0), Some(0));
        assert_eq!(hit(&plan, 234.0, 240.0), Some(1));
        assert_eq!(hit(&plan, 300.0, 20.0), None);
    }

    #[test]
    fn five_hundred_people_in_twenty_groups_stay_within_the_window() {
        let shape = Shape {
            faces: vec![GROUP_FACES; 20],
            big: false,
            apart: APART,
        };
        for width in [180, 320, 400, 620, 900, 1600] {
            let plan = plan(&shape, width);
            let within = |x: f64, y: f64, size: i32| {
                let half = f64::from(size) / 2.0;
                x >= half
                    && x <= f64::from(width) - half
                    && y >= half
                    && y <= f64::from(plan.height) - half
            };
            assert_eq!(plan.rounds.len(), 20);
            assert_eq!(plan.apart.len(), APART);
            for round in &plan.rounds {
                assert!(within(round.x, round.y, 144), "{width}: {round:?}");
                for &(x, y, size) in &round.faces {
                    assert!(within(x, y, size), "{width}: {x} {y}");
                }
            }
            for &(x, y) in &plan.apart {
                assert!(within(x, y, FACE), "{width}: {x} {y}");
            }
        }
    }

    #[test]
    fn a_29_february_birthday_is_kept_on_the_28th() {
        let mut leap = stored("Leap");
        leap.contact.birthday = Some(Birthday {
            year: Some(1996),
            month: 2,
            day: 29,
        });
        let people = [leap];
        let on = |year, month, day| {
            let today = NaiveDate::from_ymd_opt(year, month, day).expect("a day");
            birthdays(&people, today)
                .iter()
                .map(|&(_, age, today)| (age, today))
                .collect::<Vec<_>>()
        };
        assert_eq!(on(2027, 2, 27), [(Some(31), false)]);
        assert_eq!(on(2027, 2, 28), [(Some(31), true)]);
        assert_eq!(on(2027, 3, 1), []);
        assert_eq!(on(2028, 2, 28), [(Some(32), false)]);
        assert_eq!(on(2028, 2, 29), [(Some(32), true)]);
    }
}

/// On a hidden session with a throwaway HOME (tests/look/pim.sh test contacts everyone::).
#[cfg(test)]
mod shown {
    use super::*;
    use crate::backend::Backend;
    use crate::pane_check as check;
    use autark_pim::vcard::Contact;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// `count` people in one book, spread over twenty groups.
    fn books(count: usize) -> Vec<Book> {
        let contacts = (0..count).map(|at| Stored {
            url: format!("http://localhost/book/{at}"),
            etag: "1".to_owned(),
            contact: Contact {
                name: format!("Person {at:03}"),
                extra: vec![format!("CATEGORIES:Group {:02}", at % 20)],
                ..Contact::default()
            },
        });
        vec![Book {
            account: "work".to_owned(),
            account_name: "Work".to_owned(),
            url: "http://localhost/book".to_owned(),
            name: "Contacts".to_owned(),
            contacts: contacts.collect(),
        }]
    }

    fn open(id: &str, count: usize) -> Rc<Contacts> {
        let app = check::frost_app(id, crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.present();
        check::spin();
        me.backend.hold(books(count));
        me.draw();
        check::spin();
        me
    }

    fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
        (check::all(root.upcast_ref()).into_iter())
            .filter_map(|widget| widget.downcast::<T>().ok())
            .collect()
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn five_hundred_people_are_drawn_without_a_stall() {
        let me = open("org.autark.Contacts.CrowdTest", 500);
        let begun = Instant::now();
        me.draw();
        check::spin();
        assert!(
            begun.elapsed() < Duration::from_secs(1),
            "{:?}",
            begun.elapsed()
        );
        let crowd = all::<Crowd>(&me.detail).pop().expect("the picture");
        let faces = (crowd.items().into_iter())
            .filter(|(_, at)| matches!(at, At::Face(..)))
            .count();
        assert_eq!(faces, 20 * GROUP_FACES);
        assert!(crowd.width() <= me.window.width());
        for (widget, _) in crowd.items() {
            let place = widget.compute_bounds(&crowd).expect("placed");
            assert!(place.x() >= 0.0 && place.x() + place.width() <= crowd.width() as f32);
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_face_opens_that_person() {
        let me = open("org.autark.Contacts.FaceTest", 30);
        let face = (all::<gtk::Button>(&me.detail).into_iter())
            .find(|button| button.tooltip_text().as_deref() == Some("Person 001"))
            .expect("a face");
        face.emit_clicked();
        check::spin();
        assert_eq!(
            me.selected.borrow().as_deref(),
            Some("http://localhost/book/1")
        );
    }
}

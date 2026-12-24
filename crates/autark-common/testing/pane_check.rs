//! What a test asks of an app window that is one pane of glass: the content on the solid sheet, the frame off it,
//! and every word and symbol on the glass in the main ink. Each app crate's tests include this file by path. They
//! need a display and a throwaway HOME (tests/look/session.sh), so they are ignored by default.

// Each crate uses the part its windows need.
#![allow(dead_code)]

use autark_common::theme;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, graphene};

/// Frost by night in the throwaway HOME, where the frame's glass and the sheet differ enough to tell apart, then GTK
/// with `css` installed as the app installs it.
pub fn frost_app(id: &str, css: &'static str) -> gtk::Application {
    let home = std::env::var("HOME").unwrap_or_default();
    assert!(
        home.starts_with("/tmp"),
        "run in a throwaway HOME, not {home}"
    );
    let config = std::path::Path::new(&home).join(".config/autark");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("theme.toml"),
        "look = \"frost\"\ntheme = \"dark\"\n",
    )
    .unwrap();
    gtk::init().expect("a display");
    autark_common::app::install(css);
    let app = gtk::Application::builder()
        .application_id(id)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).expect("registered");
    app
}

/// Lets the window draw and its transitions end.
pub fn spin() {
    let context = glib::MainContext::default();
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = done.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
        flag.set(true)
    });
    while !done.get() {
        context.iteration(true);
    }
}

pub fn all(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut out = vec![widget.clone()];
    let mut child = widget.first_child();
    while let Some(next) = child {
        out.extend(all(&next));
        child = next.next_sibling();
    }
    out
}

/// The first widget under `root` with the CSS class `class`.
pub fn find(root: &impl IsA<gtk::Widget>, class: &str) -> gtk::Widget {
    all(root.upcast_ref())
        .into_iter()
        .find(|widget| widget.has_css_class(class) && widget.is_mapped())
        .unwrap_or_else(|| panic!("nothing shown with .{class}"))
}

/// The pixel of `of`'s own drawing at `x`, `y` in `widget`, as red, green and blue.
fn pixel(of: &gtk::Widget, widget: &gtk::Widget, x: f32, y: f32) -> [u8; 3] {
    let at = widget
        .compute_point(of, &graphene::Point::new(x, y))
        .expect("a place");
    let paintable = gtk::WidgetPaintable::new(Some(of));
    let width = paintable.intrinsic_width() as usize;
    let height = paintable.intrinsic_height() as usize;
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width as f64, height as f64);
    let texture = of
        .native()
        .and_then(|native| native.renderer())
        .expect("a renderer")
        .render_texture(
            snapshot.to_node().expect("something drawn"),
            Some(&graphene::Rect::new(0.0, 0.0, width as f32, height as f32)),
        );
    let mut pixels = vec![0; width * height * 4];
    texture.download(&mut pixels, width * 4);
    let at = (at.y() as usize * width + at.x() as usize) * 4;
    // Blue first.
    [pixels[at + 2], pixels[at + 1], pixels[at]]
}

fn hex(colour: gdk::RGBA) -> String {
    let [red, green, blue] = [colour.red(), colour.green(), colour.blue()]
        .map(|channel| (channel * 255.0).round() as u8);
    format!("#{red:02X}{green:02X}{blue:02X}")
}

/// `hex` or `rgba(…)` as it is stored over nothing: its channels times its alpha.
fn over_nothing(colour: &str) -> [f32; 3] {
    let colour = gdk::RGBA::parse(colour).unwrap();
    [colour.red(), colour.green(), colour.blue()].map(|channel| channel * colour.alpha() * 255.0)
}

fn near(got: [u8; 3], want: &str) -> bool {
    over_nothing(want)
        .iter()
        .zip(got)
        .all(|(want, got)| (want - f32::from(got)).abs() < 3.0)
}

/// That `window` shows the frame's glass just under `widget`'s top edge, half-way along, clear of what it holds.
fn on_glass(window: &gtk::Widget, widget: &gtk::Widget) {
    let glass = theme::look().palette.glass_window.clone();
    let got = pixel(window, widget, widget.width() as f32 / 2.0, 2.0);
    assert!(
        near(got, &glass),
        "{} {:?} is painted {got:?}, not the glass {glass}",
        widget.type_(),
        widget.css_classes()
    );
}

/// The window is a pane: each of `content` lies on a sheet, painted `fill`; each of `frame` is off the sheets and
/// shows the glass.
pub fn pane(
    window: &impl IsA<gtk::Widget>,
    content: &[&gtk::Widget],
    frame: &[&gtk::Widget],
    fill: &str,
) {
    let window = window.upcast_ref::<gtk::Widget>();
    assert!(window.has_css_class("app-pane"), "not a pane");
    let sheets: Vec<gtk::Widget> = all(window)
        .into_iter()
        .filter(|widget| widget.has_css_class("app-sheet") && widget.is_mapped())
        .collect();
    assert!(!sheets.is_empty(), "no sheet");
    let on_a_sheet = |widget: &gtk::Widget| {
        sheets
            .iter()
            .any(|sheet| widget == sheet || widget.is_ancestor(sheet))
    };
    for sheet in &sheets {
        assert_eq!(
            sheet.overflow(),
            gtk::Overflow::Hidden,
            "the sheet's content keeps to its corners"
        );
        let got = pixel(window, sheet, 3.0, sheet.height() as f32 / 2.0);
        assert!(near(got, fill), "the sheet is painted {got:?}, not {fill}");
    }
    for widget in content {
        assert!(on_a_sheet(widget), "{} is content", widget.type_());
    }
    for widget in frame {
        assert!(!on_a_sheet(widget), "{} is frame", widget.type_());
        on_glass(window, widget);
    }
}

/// That `widget`, a line on the glass saying what went wrong, has a solid fill of its own to be read on.
pub fn error_has_a_fill(window: &impl IsA<gtk::Widget>, widget: &impl IsA<gtk::Widget>) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let fill = theme::look().palette.surface.clone();
    // In the padding before the words.
    let got = pixel(
        window.upcast_ref(),
        widget,
        -4.0,
        widget.height() as f32 / 2.0,
    );
    assert!(near(got, &fill), "an error on {got:?}, not {fill}");
}

/// That `panel`, which floats over the window where nothing can blur what is behind it, is painted solid, and that
/// every label of class `class` in it reads on what it lies on at 4.5:1.
pub fn reads_over_solid(
    window: &impl IsA<gtk::Widget>,
    panel: &impl IsA<gtk::Widget>,
    class: &str,
) {
    let window = window.upcast_ref::<gtk::Widget>();
    let labels: Vec<gtk::Widget> = all(panel.upcast_ref())
        .into_iter()
        .filter(|widget| widget.has_css_class(class) && widget.is_mapped())
        .collect();
    assert!(!labels.is_empty(), "no .{class}");
    let panel = panel.upcast_ref::<gtk::Widget>();
    // A point in the panel's left padding, in its own picture and in the window's.
    let bounds = panel.compute_bounds(window).expect("a place");
    let half = bounds.height() / 2.0;
    let alone = pixel(panel, panel, 6.0, half);
    let over = pixel(window, window, bounds.x() + 6.0, bounds.y() + half);
    assert!(
        alone.iter().zip(over).all(|(a, b)| a.abs_diff(b) <= 1),
        "the panel shows what is behind it: {alone:?} alone, {over:?} over the window"
    );
    for label in labels {
        // Just outside the words, on the row that holds them.
        let row = label.parent().expect("a row");
        let under = pixel(window, &row, 0.0, 0.0);
        let under = format!("#{:02X}{:02X}{:02X}", under[0], under[1], under[2]);
        let ink = hex(label.color());
        let ratio = theme::contrast_ratio(&ink, &under);
        assert!(ratio >= 4.5, "{ink} on {under} is {ratio:.2}:1");
    }
}

/// That `row`, the one picked in a panel, is told from the panel by its fill at 3:1, and its words read on that fill.
pub fn picked(window: &impl IsA<gtk::Widget>, row: &gtk::Widget) {
    let window = window.upcast_ref::<gtk::Widget>();
    let bounds = row.compute_bounds(window).expect("a place");
    let at = |x: f32| {
        let got = pixel(window, window, x, bounds.y() + bounds.height() / 2.0);
        format!("#{:02X}{:02X}{:02X}", got[0], got[1], got[2])
    };
    let (fill, ground) = (at(bounds.x() + 3.0), at(bounds.x() - 4.0));
    let ratio = theme::contrast_ratio(&fill, &ground);
    assert!(ratio >= 3.0, "picked {fill} on {ground} is {ratio:.2}:1");
    for label in all(row).iter().filter(|widget| widget.is::<gtk::Label>()) {
        let ink = hex(label.color());
        let ratio = theme::contrast_ratio(&ink, &fill);
        assert!(ratio >= 4.5, "{ink} on {fill} is {ratio:.2}:1");
    }
}

/// Every word and symbol off the sheets is in the main ink, in what reads on the accent where its row or button is
/// filled with it, or in `danger` on a destructive button or an error's own fill. Returns the words that were looked
/// at.
pub fn inks(window: &impl IsA<gtk::Widget>) -> Vec<String> {
    let look = theme::look();
    let palette = &look.palette;
    let mut seen = Vec::new();
    for widget in all(window.upcast_ref()) {
        let words = widget
            .downcast_ref::<gtk::Label>()
            .map(|label| label.text().to_string());
        let symbol = widget.is::<gtk::Image>();
        if (words.as_deref().is_none_or(str::is_empty) && !symbol) || !widget.is_mapped() {
            continue;
        }
        let up: Vec<gtk::Widget> =
            std::iter::successors(Some(widget.clone()), |widget| widget.parent()).collect();
        // A field, the window buttons, and what floats over the window paint their own ground.
        if up.iter().any(|w| {
            w.has_css_class("app-sheet")
                || w.is::<gtk::Text>()
                || w.is::<gtk::Entry>()
                || w.is::<gtk::SearchEntry>()
                || w.is::<gtk::WindowControls>()
                || w.is::<gtk::Popover>()
        }) {
            continue;
        }
        let has = |class: &str| up.iter().any(|w| w.has_css_class(class));
        let filled = up
            .iter()
            .any(|w| w.css_name() == "row" && w.state_flags().contains(gtk::StateFlags::SELECTED))
            || has("current")
            || has("primary")
            || has("suggested-action");
        let mut allowed = vec![if filled {
            &palette.on_accent
        } else {
            &palette.text
        }];
        if has("destructive") || has("error") {
            allowed.push(&palette.danger);
        }
        let got = widget.color();
        assert!(
            allowed.iter().any(|want| {
                let want = gdk::RGBA::parse(want.as_str()).unwrap();
                (want.red() - got.red()).abs() < 0.01
                    && (want.green() - got.green()).abs() < 0.01
                    && (want.blue() - got.blue()).abs() < 0.01
                    && got.alpha() > 0.99
            }),
            "{:?} {:?} on the glass is {got}, not {}",
            words.as_deref().unwrap_or("a symbol"),
            up.iter()
                .take(3)
                .map(|w| w.css_classes())
                .collect::<Vec<_>>(),
            allowed[0]
        );
        // No dimming either: the theme fades some of its own classes (`.subtitle`), which leaves the colour as it was.
        if words.is_some() {
            let strongest = strongest_alpha(&widget);
            assert!(
                strongest > 215,
                "{words:?} on the glass is drawn at {strongest}/255"
            );
        }
        seen.extend(words);
    }
    seen
}

/// The most solid pixel of `widget`'s own drawing, out of 255.
fn strongest_alpha(widget: &gtk::Widget) -> u8 {
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let width = paintable.intrinsic_width() as usize;
    let height = paintable.intrinsic_height() as usize;
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width as f64, height as f64);
    let Some(node) = snapshot.to_node() else {
        return 0;
    };
    let texture = widget
        .native()
        .and_then(|native| native.renderer())
        .expect("a renderer")
        .render_texture(
            node,
            Some(&graphene::Rect::new(0.0, 0.0, width as f32, height as f32)),
        );
    let mut pixels = vec![0; width * height * 4];
    texture.download(&mut pixels, width * 4);
    pixels.iter().skip(3).step_by(4).copied().max().unwrap_or(0)
}

/// The keyboard on `row`, which is filled with the accent, is shown by a ring inset in the ink that reads there.
pub fn ringed(window: &impl IsA<gtk::Window>, row: &gtk::Widget) {
    let window = window.as_ref();
    let look = theme::look();
    let palette = &look.palette;
    row.grab_focus();
    gtk::prelude::GtkWindowExt::set_focus_visible(window, true);
    spin();
    assert!(
        row.state_flags().contains(gtk::StateFlags::FOCUS_VISIBLE),
        "the keyboard is not on the row"
    );
    let drawn = |x: f32| pixel(row, row, x, row.height() as f32 / 2.0);
    assert!(
        near(drawn(1.0), &palette.accent),
        "edge of {:?} is {:?}, not {}",
        row.css_classes(),
        drawn(1.0),
        palette.accent
    );
    assert!(
        near(drawn(3.0), &palette.on_accent),
        "ring {:?}, not {}",
        drawn(3.0),
        palette.on_accent
    );
}

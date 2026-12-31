//! The window buttons every Autark app shares: minimise, maximise and close. In Linen they sit at the right end of the
//! top bar as quiet rounded buttons with their symbols always showing, in Linen's greys, with close turning red only
//! under the pointer. In Frost (with `controls = "dots"`) they are three small coloured dots at the left, in a Mac's
//! order, each showing its symbol only while the pointer is over them. [`controls`] builds them and keeps them
//! following the theme; the stylesheet comes with every app's theme (see [`css`]).
//!
//! The dots go at the *start* of a bar. [`controls`] packs them and aligns them there, but the app still decides
//! where the widget sits in its own layout: [`place_in_box`] and [`place_in_centre`] put them at the end of a bar in
//! Linen and at the start in Frost, and move them when the look changes.

use gtk::prelude::*;

use crate::theme;

/// Linen's quiet buttons. Added to every stylesheet by `theme::install` (see [`css`]), before the app's own, so
/// an app can still adjust its buttons.
pub const CSS: &str = "
windowcontrols.autark-controls {
  margin: 0;
}

/* The class is named twice on purpose: an app's own `window.x button` rule is as specific as one, and comes later,
   so it would give these buttons its padding and stretch them. */
windowcontrols.autark-controls.autark-controls button {
  min-width: 28px;
  min-height: 28px;
  margin: 0 0 0 2px;
  padding: 0;
  border: none;
  border-radius: 8px;
  box-shadow: none;
  background: none;
  color: @text2;
}

windowcontrols.autark-controls.autark-controls button:hover {
  background-color: alpha(@text, 0.08);
  color: @text;
}

windowcontrols.autark-controls.autark-controls button:active {
  background-color: alpha(@text, 0.14);
}

windowcontrols.autark-controls.autark-controls button.close:hover {
  background-color: @danger;
  color: @on_danger;
}

/* The default theme draws a round plate behind the symbol itself; here the button is the only plate. */
windowcontrols.autark-controls.autark-controls button image {
  -gtk-icon-size: 14px;
  min-width: 0;
  min-height: 0;
  margin: 0;
  padding: 0;
  border: none;
  border-radius: 0;
  box-shadow: none;
  background: none;
}
";

/// The stylesheet for the buttons: Linen's quiet ones, or (with `dots`) Frost's coloured dots, which need the
/// `dot_*` colour tokens. `theme::install` picks by [`theme::Theme::dots`]. The dots name the class twice for the
/// reason [`CSS`] does: an app's `window.x button` rule would otherwise stretch them into pills.
pub fn css(dots: bool) -> String {
    if dots {
        theme::dots_css("windowcontrols.autark-controls.autark-controls")
    } else {
        CSS.to_owned()
    }
}

/// Which buttons, and on which side of the bar they go.
fn layout(dots: bool, maximize: bool) -> &'static str {
    match (dots, maximize) {
        (true, true) => "close,minimize,maximize:",
        (true, false) => "close,minimize:",
        (false, true) => ":minimize,maximize,close",
        (false, false) => ":minimize,close",
    }
}

fn arrange(controls: &gtk::WindowControls, dots: bool, maximize: bool) {
    controls.set_side(if dots {
        gtk::PackType::Start
    } else {
        gtk::PackType::End
    });
    controls.set_decoration_layout(Some(layout(dots, maximize)));
    controls.set_halign(if dots {
        gtk::Align::Start
    } else {
        gtk::Align::End
    });
}

/// Minimise, maximise (when `maximize`) and close, to go at the right end of a bar, or at the left end as dots
/// in the Frost look. They switch with the theme while the app runs.
pub fn controls(maximize: bool) -> gtk::WindowControls {
    let controls = gtk::WindowControls::new(gtk::PackType::End);
    controls.add_css_class("autark-controls");
    controls.set_valign(gtk::Align::Center);
    arrange(&controls, theme::look().theme.dots(), maximize);
    let weak = controls.downgrade();
    theme::on_change(move |look| {
        if let Some(controls) = weak.upgrade() {
            arrange(&controls, look.theme.dots(), maximize);
        }
    });
    controls
}

/// Puts `controls` in the horizontal box `bar`: first with Frost's dots, last with Linen's buttons, and moves them
/// when the look changes. Call it once the other children are in (the controls need not be).
pub fn place_in_box(bar: &gtk::Box, controls: &gtk::WindowControls) {
    put_in_box(bar, controls, theme::look().theme.dots());
    let (bar, controls) = (bar.downgrade(), controls.downgrade());
    theme::on_change(move |look| {
        if let (Some(bar), Some(controls)) = (bar.upgrade(), controls.upgrade()) {
            put_in_box(&bar, &controls, look.theme.dots());
        }
    });
}

fn put_in_box(bar: &gtk::Box, controls: &gtk::WindowControls, dots: bool) {
    if controls.parent().is_none() {
        bar.append(controls);
    }
    if dots {
        bar.reorder_child_after(controls, None::<&gtk::Widget>);
    } else if let Some(last) = bar
        .last_child()
        .filter(|last| last != controls.upcast_ref::<gtk::Widget>())
    {
        bar.reorder_child_after(controls, Some(&last));
    }
}

/// Puts `controls` in `bar`: the start widget with Frost's dots, the end widget with Linen's buttons, and moves
/// them when the look changes. The other end is left empty, so the centre widget stays centred.
pub fn place_in_centre(bar: &gtk::CenterBox, controls: &gtk::WindowControls) {
    put_in_centre(bar, controls, theme::look().theme.dots());
    let (bar, controls) = (bar.downgrade(), controls.downgrade());
    theme::on_change(move |look| {
        if let (Some(bar), Some(controls)) = (bar.upgrade(), controls.upgrade()) {
            put_in_centre(&bar, &controls, look.theme.dots());
        }
    });
}

fn put_in_centre(bar: &gtk::CenterBox, controls: &gtk::WindowControls, dots: bool) {
    let controls = controls.upcast_ref::<gtk::Widget>();
    // A widget can only be in one slot: take it out of the one it is leaving first.
    let (leaving, arriving) = if dots {
        (bar.end_widget(), bar.start_widget())
    } else {
        (bar.start_widget(), bar.end_widget())
    };
    if leaving.as_ref() == Some(controls) {
        if dots {
            bar.set_end_widget(None::<&gtk::Widget>);
        } else {
            bar.set_start_widget(None::<&gtk::Widget>);
        }
    }
    if arriving.as_ref() != Some(controls) {
        if dots {
            bar.set_start_widget(Some(controls));
        } else {
            bar.set_end_widget(Some(controls));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_follow_the_look() {
        assert_eq!(layout(false, true), ":minimize,maximize,close");
        assert_eq!(layout(false, false), ":minimize,close");
        assert_eq!(layout(true, true), "close,minimize,maximize:");
        assert_eq!(layout(true, false), "close,minimize:");
        assert_eq!(css(false), CSS);
        let dots = css(true);
        for want in [
            "windowcontrols.autark-controls.autark-controls button.close {\n  background-color: @dot_close;",
            "windowcontrols.autark-controls.autark-controls button.minimize {\n  background-color: @dot_minimize;",
            "windowcontrols.autark-controls.autark-controls button.maximize {\n  background-color: @dot_zoom;",
            "min-width: 12px;",
            "button image {\n  -gtk-icon-size: 8px;\n  min-width: 0;\n  min-height: 0;",
            "windowcontrols.autark-controls.autark-controls:hover button image {\n  opacity: 1;",
        ] {
            assert!(dots.contains(want), "{want}");
        }
        assert!(!dots.contains("28px"), "none of the quiet buttons' rules");
        // A ring in the main ink, inside the 12 px, so a dot keeps its edge over any glass.
        let dot = dots
            .split("windowcontrols.autark-controls.autark-controls button {")
            .nth(1)
            .and_then(|rule| rule.split('}').next())
            .expect("a rule for every dot");
        assert!(dot.contains("box-shadow: inset 0 0 0 1px @text;"), "{dot}");
    }

    /// White on the dark looks' danger (a light red) is 2.1:1, so the close button's hover takes `@on_danger`.
    #[test]
    fn the_close_hover_reads_on_the_danger_fill() {
        let hover = CSS
            .split("button.close:hover {")
            .nth(1)
            .and_then(|rule| rule.split('}').next())
            .expect("a rule for the close hover");
        assert!(hover.contains("background-color: @danger;"), "{hover}");
        assert!(hover.contains("color: @on_danger;"), "{hover}");
        assert!(!hover.contains("#FFFFFF"), "{hover}");
    }
}

/// Where the controls end up, in real widgets, so it needs a display. Run it in a headless session:
///
/// ```sh
/// WAYLAND_DISPLAY=... cargo test -p autark-common --features style placement -- --ignored
/// ```
#[cfg(all(test, feature = "style"))]
mod placement {
    use super::*;

    fn names(bar: &gtk::Box) -> Vec<String> {
        let mut out = Vec::new();
        let mut child = bar.first_child();
        while let Some(widget) = child {
            out.push(if widget.is::<gtk::WindowControls>() {
                "controls".into()
            } else {
                widget.widget_name().to_string()
            });
            child = widget.next_sibling();
        }
        out
    }

    fn named(name: &str) -> gtk::Label {
        let label = gtk::Label::new(None);
        label.set_widget_name(name);
        label
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_dots_go_first_and_the_quiet_buttons_last_and_back() {
        gtk::init().expect("a display");
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.append(&named("title"));
        bar.append(&named("info"));
        let controls = controls(true);
        // Not yet a child: Linen appends it, Frost puts it first.
        put_in_box(&bar, &controls, false);
        assert_eq!(names(&bar), ["title", "info", "controls"]);
        put_in_box(&bar, &controls, true);
        assert_eq!(names(&bar), ["controls", "title", "info"]);
        put_in_box(&bar, &controls, true);
        assert_eq!(names(&bar), ["controls", "title", "info"], "twice is once");
        put_in_box(&bar, &controls, false);
        assert_eq!(names(&bar), ["title", "info", "controls"]);
        let fresh = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        fresh.append(&named("title"));
        put_in_box(&fresh, &super::controls(false), true);
        assert_eq!(names(&fresh), ["controls", "title"], "added first as dots");

        let centre = gtk::CenterBox::new();
        let tabs = named("tabs");
        centre.set_center_widget(Some(&tabs));
        let last = super::controls(false);
        put_in_centre(&centre, &last, false);
        assert_eq!(centre.end_widget().as_ref(), Some(last.upcast_ref()));
        assert!(centre.start_widget().is_none());
        put_in_centre(&centre, &last, true);
        assert_eq!(centre.start_widget().as_ref(), Some(last.upcast_ref()));
        assert!(centre.end_widget().is_none());
        put_in_centre(&centre, &last, false);
        assert_eq!(centre.end_widget().as_ref(), Some(last.upcast_ref()));
        assert!(centre.start_widget().is_none());
        assert_eq!(centre.center_widget().as_ref(), Some(tabs.upcast_ref()));
    }
}

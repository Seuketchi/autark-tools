//! What every Autark app window shares, so the apps look like one family with the shell in Frost: the app sheet
//! (`app.css`, its classes listed at its top), the window's own classes, and one header row.
//!
//! An app loads its stylesheet with [`install`] instead of `theme::install`: the same tokens, lengths and window
//! buttons, with the app sheet before the app's own CSS while the look is Frost. Under Linen only the search field's
//! ring and the disk bars are shared (`app-linen.css`, `levelbar.css`). [`adopt`] puts `autark-app` on each window and
//! dialog and keeps `frost` and `dark` on it in step with the look; [`Header`] builds the toolbar row with the window
//! buttons in their place. A window that is one pane of glass adds `app-pane` to itself and `app-sheet` to its content.
//!
//! Only apps call this. The sheet styles nodes an app can't put a class on (`tooltip`, `popover`,
//! `window.dialog.alert`) without a scope, which is safe only because no shell process (the bar, the dock, the
//! launcher, notifications, the lock screen, the OSD) loads it: they keep `theme::install`.

use gtk::prelude::*;

use crate::theme::{self, Design, Look};

/// The Frost app sheet; see its first comment for the classes.
const CSS: &str = concat!(include_str!("app.css"), include_str!("levelbar.css"));

/// What Linen's apps share: the search field's ring and the disk bars.
const LINEN: &str = concat!(include_str!("app-linen.css"), include_str!("levelbar.css"));

/// The app sheet for `design`: `app.css` in Frost, the few rules of `app-linen.css` in Linen; the disk bars in both.
pub(crate) fn sheet(design: Design) -> &'static str {
    match design {
        Design::Frost => CSS,
        Design::Linen => LINEN,
    }
}

/// Loads an app's `css` for the whole display with the theme's tokens and the look's app sheet, and keeps it
/// current as the theme changes. Call it once, before the first window is shown.
pub fn install(css: &'static str) {
    theme::install_sheet(css, theme::Sheet::App);
}

/// Makes `window` an app window: the `autark-app` class the sheet hangs on, `frost` while the look is Frost (for an
/// app's own Frost rules) and `dark` while it is dark. Use it on every app window and dialog.
pub fn adopt(window: &impl IsA<gtk::Window>) {
    let window = window.as_ref();
    window.add_css_class("autark-app");
    restyle(window, &theme::look());
    let weak = window.downgrade();
    theme::on_change(move |look| {
        if let Some(window) = weak.upgrade() {
            restyle(&window, look);
        }
    });
}

fn restyle(window: &gtk::Window, look: &Look) {
    for (class, on) in [
        ("frost", look.theme.design == Design::Frost),
        ("dark", look.dark),
    ] {
        if on {
            window.add_css_class(class);
        } else {
            window.remove_css_class(class);
        }
    }
}

/// A section label, as Control Center's "DISPLAY": 11 px semibold uppercase in `@text2`.
pub fn section(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["app-section"])
        .build()
}

/// A row of toggle buttons, one picked at a time (the first to begin with), as `.app-segmented`. The buttons are
/// the box's children, in order.
pub fn segmented(labels: &[&str]) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .valign(gtk::Align::Center)
        .css_classes(["app-segmented"])
        .build();
    let mut first: Option<gtk::ToggleButton> = None;
    for label in labels {
        let button = gtk::ToggleButton::with_label(label);
        match &first {
            Some(first) => button.set_group(Some(first)),
            None => {
                button.set_active(true);
                first = Some(button.clone());
            }
        }
        row.append(&button);
    }
    row
}

/// The one toolbar row at the top of an app window: the window buttons (dots at the left in Frost, Linen's quiet
/// ones at the right), the title, the app's own widgets at the start and the end, a segmented control in the centre
/// and a search field at the end. Every widget is centred in the row's height at its own size. It replaces
/// `gtk::HeaderBar` and the apps' hand-built top boxes.
///
/// [`Header::install`] makes it the window's titlebar; [`Header::build`] gives it to the app to place, such as
/// above the content beside a full-height sidebar.
///
/// Set as the titlebar it also carries GTK's `.titlebar`; the sheet's header rules are more specific than an app's
/// own `window.<app> .titlebar` rule (such as `min-height: 0`), so that rule can't flatten the header. An app that
/// means to restyle the header uses `.app-header` in its Frost rules.
#[derive(Default)]
pub struct Header {
    title: String,
    subtitle: Option<String>,
    start: Vec<gtk::Widget>,
    end: Vec<gtk::Widget>,
    search: Option<gtk::SearchEntry>,
    segmented: Option<gtk::Widget>,
    maximize: bool,
    compact: bool,
    classes: Vec<String>,
}

/// A built [`Header`]: the row, and its title and subtitle labels so the app can change them.
pub struct HeaderRow {
    pub handle: gtk::WindowHandle,
    pub title: gtk::Label,
    pub subtitle: gtk::Label,
}

impl Header {
    /// A header with `title` and a maximise button.
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_owned(),
            maximize: true,
            ..Self::default()
        }
    }

    /// A quieter line beside the title.
    pub fn subtitle(mut self, subtitle: &str) -> Self {
        self.subtitle = Some(subtitle.to_owned());
        self
    }

    /// A widget after the title, at the start of the row.
    pub fn start(mut self, widget: &impl IsA<gtk::Widget>) -> Self {
        self.start.push(widget.clone().upcast());
        self
    }

    /// A widget at the end of the row, before the search field.
    pub fn end(mut self, widget: &impl IsA<gtk::Widget>) -> Self {
        self.end.push(widget.clone().upcast());
        self
    }

    /// A search field at the end of the row, drawn as a capsule.
    pub fn search(mut self, entry: &gtk::SearchEntry) -> Self {
        self.search = Some(entry.clone());
        self
    }

    /// A widget in the centre of the row: a segmented control (see [`segmented`]).
    pub fn segmented(mut self, widget: &impl IsA<gtk::Widget>) -> Self {
        self.segmented = Some(widget.clone().upcast());
        self
    }

    /// Whether the window can be maximised (a zoom dot), true by default.
    pub fn maximize(mut self, maximize: bool) -> Self {
        self.maximize = maximize;
        self
    }

    /// 38 px instead of 52, for a small utility window.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// One more class on the row, so an app's own rules (for Linen) still find it.
    pub fn class(mut self, class: &str) -> Self {
        self.classes.push(class.to_owned());
        self
    }

    /// The row, for the app to place.
    pub fn build(self) -> HeaderRow {
        let title = gtk::Label::builder()
            .label(&self.title)
            .xalign(0.0)
            .valign(gtk::Align::Center)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["app-title"])
            .build();
        let subtitle = gtk::Label::builder()
            .label(self.subtitle.as_deref().unwrap_or_default())
            .xalign(0.0)
            .valign(gtk::Align::Center)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .visible(self.subtitle.is_some())
            .css_classes(["app-subtitle"])
            .build();

        let start = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        start.set_valign(gtk::Align::Center);
        start.append(&title);
        start.append(&subtitle);
        for widget in &self.start {
            widget.set_valign(gtk::Align::Center);
            start.append(widget);
        }
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        end.set_valign(gtk::Align::Center);
        for widget in &self.end {
            widget.set_valign(gtk::Align::Center);
            end.append(widget);
        }
        if let Some(search) = &self.search {
            search.add_css_class("app-search");
            search.set_valign(gtk::Align::Center);
            end.append(search);
        }
        let middle = gtk::CenterBox::builder().hexpand(true).build();
        middle.set_start_widget(Some(&start));
        if let Some(segmented) = &self.segmented {
            segmented.set_valign(gtk::Align::Center);
            middle.set_center_widget(Some(segmented));
        }
        middle.set_end_widget(Some(&end));

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&middle);
        crate::chrome::place_in_box(&row, &crate::chrome::controls(self.maximize));

        let handle = gtk::WindowHandle::builder().child(&row).build();
        handle.add_css_class("app-header");
        if self.compact {
            handle.add_css_class("compact");
        }
        for class in &self.classes {
            handle.add_css_class(class);
        }
        HeaderRow {
            handle,
            title,
            subtitle,
        }
    }

    /// The row as `window`'s titlebar.
    pub fn install(self, window: &impl IsA<gtk::Window>) -> HeaderRow {
        let row = self.build();
        window.as_ref().set_titlebar(Some(&row.handle));
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, Sheet, Theme};

    fn look(design: Design, dark: bool) -> Look {
        let theme = Theme {
            design,
            ..Theme::default()
        };
        let palette = match design {
            Design::Linen => Palette::linen(dark, &theme.accent, false),
            Design::Frost => Palette::frost(dark, &theme.accent, false, true),
        };
        Look {
            theme,
            dark,
            palette,
        }
    }

    /// The sheet's rules as (selector, body), comments left out.
    fn rules(css: &str) -> Vec<(String, String)> {
        let mut plain = String::new();
        let mut rest = css;
        while let Some(at) = rest.find("/*") {
            plain.push_str(&rest[..at]);
            rest = rest[at..].split_once("*/").map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        plain
            .split('}')
            .filter_map(|rule| rule.split_once('{'))
            .map(|(selector, body)| (selector.trim().to_owned(), body.trim().to_owned()))
            .collect()
    }

    fn literal_colour(body: &str) -> bool {
        body.contains("rgba(")
            || body.contains("rgb(")
            || body.match_indices('#').any(|(at, _)| {
                body[at + 1..]
                    .chars()
                    .take_while(char::is_ascii_hexdigit)
                    .count()
                    >= 3
            })
    }

    #[test]
    fn only_the_hud_has_literal_colours() {
        let rules = rules(CSS);
        assert!(rules.len() > 40, "the sheet is read: {} rules", rules.len());
        for (selector, body) in &rules {
            if literal_colour(body) {
                assert!(
                    selector.split(',').all(|part| part.contains(".app-hud")),
                    "a literal colour outside .app-hud: {selector}"
                );
            }
        }
        assert!(
            rules
                .iter()
                .any(|(selector, body)| selector == ".app-hud" && literal_colour(body)),
            "the HUD is the Island's black"
        );
    }

    /// (classes and pseudo-classes, node names) of one compound selector chain; no ids in these sheets.
    fn specificity(selector: &str) -> (usize, usize) {
        let classes = selector.matches(['.', ':']).count();
        let names = selector
            .split(|c: char| c.is_whitespace() || c == '>')
            .filter(|word| word.starts_with(|c: char| c.is_ascii_alphabetic()))
            .count();
        (classes, names)
    }

    #[test]
    fn only_the_button_that_confirms_a_destructive_act_is_solid_red() {
        let all = rules(CSS);
        // Where the last rule listing `wanted` stands, and what every rule listing it says.
        let listing = |wanted: &str| {
            let found: Vec<(usize, &str)> = all
                .iter()
                .enumerate()
                .filter(|(_, (selector, _))| selector.split(',').any(|part| part.trim() == wanted))
                .map(|(at, (_, body))| (at, body.as_str()))
                .collect();
            let (at, _) = *found
                .last()
                .unwrap_or_else(|| panic!("no rule for {wanted}"));
            let bodies: Vec<&str> = found.iter().map(|(_, body)| *body).collect();
            (at, bodies.join("\n"))
        };
        let says = |selector: &str, wants: &[&str]| {
            let (_, body) = listing(selector);
            for want in wants {
                assert!(body.contains(want), "{selector} lacks {want}: {body}");
            }
        };
        const RED: [&str; 2] = ["background-color: @danger;", "color: @on_danger;"];
        const RING: [&str; 2] = ["outline: 2px solid @on_danger;", "outline-offset: -4px;"];

        // Delete and the like keep red words on the button's own fill.
        for words in [
            "window.autark-app button.destructive",
            "popover button.destructive",
        ] {
            assert_eq!(listing(words).1, "color: @danger;", "{words}");
        }
        let confirm = "window.autark-app button.destructive-action";
        says(confirm, &RED);
        says(confirm, &["font-weight: 600;"]);
        says(
            &format!("{confirm}:hover"),
            &["background-color: @danger;", "filter: brightness(1.06);"],
        );
        says(&format!("{confirm}:focus-visible"), &RING);
        for dialog in ["alert", "message"] {
            let button = format!("window.dialog.{dialog} .dialog-action-area button");
            says(&button, &["background-color: @track;"]);
            let hover = format!("{button}:hover");
            says(&hover, &["background-color: mix(@track, @text, 0.1);"]);
            let red = format!("{button}.destructive-action");
            says(&red, &RED);
            says(&format!("{red}:focus-visible"), &RING);
            // As strong as the pointer's rule and after it, so the button stays red under the pointer.
            assert!(specificity(&red) >= specificity(&hover), "{red}");
            assert!(listing(&red).0 > listing(&hover).0, "{red}");
        }
    }

    #[test]
    fn a_picked_row_stays_the_accent_under_the_pointer() {
        let all = rules(CSS);
        for (picked, hover) in [
            (".app-sidebar row:selected:hover", ".app-sidebar row:hover"),
            (
                "list.app-list row:selected:hover",
                "list.app-list row:hover",
            ),
            (
                "listview.app-list row:selected:hover",
                "listview.app-list row:hover",
            ),
        ] {
            let (_, body) = all
                .iter()
                .find(|(selector, _)| selector.split(',').any(|part| part.trim() == picked))
                .unwrap_or_else(|| panic!("no rule for {picked}"));
            assert!(body.contains("background-color: @accent"), "{picked}");
            assert!(specificity(picked) > specificity(hover), "{picked}");
        }
    }

    #[test]
    fn the_header_outranks_an_apps_own_titlebar_rule() {
        // GTK puts `.titlebar` on the widget set as the titlebar, so an app's `window.x .titlebar { min-height: 0 }`
        // would flatten the header if the sheet's rules were weaker.
        let app_rule = specificity("window.monitor .titlebar");
        for (size, rule) in [("52px", ".app-header"), ("38px", ".app-header.compact")] {
            let (selector, _) = rules(CSS)
                .into_iter()
                .find(|(selector, body)| {
                    selector.ends_with(rule) && body.contains(&format!("min-height: {size}"))
                })
                .unwrap_or_else(|| panic!("the {size} header rule"));
            assert!(specificity(&selector) > app_rule, "{selector}");
        }
    }

    #[test]
    fn an_app_pane_is_one_glass_with_a_solid_sheet_laid_in() {
        let all = rules(CSS);
        let rule = |wanted: &str| {
            all.iter()
                .find(|(selector, _)| selector.split(',').any(|part| part.trim() == wanted))
                .map(|(_, body)| body.as_str())
                .unwrap_or_else(|| panic!("no rule for {wanted}"))
        };
        assert_eq!(
            rule("window.autark-app.app-pane"),
            "background-color: @glass_window;"
        );
        // The header and the sidebar have no fill of their own there, and say so more strongly than where they get one.
        for (clear, filled) in [
            (
                "window.autark-app.app-pane .app-header.app-header",
                "window.autark-app .app-header.app-header",
            ),
            ("window.autark-app.app-pane .app-sidebar", ".app-sidebar"),
        ] {
            assert!(rule(clear).contains("background: none;"), "{clear}");
            assert!(specificity(clear) > specificity(filled), "{clear}");
        }
        // Words on the glass are the main ink.
        for quiet in [
            "window.autark-app.app-pane .app-header .app-subtitle",
            "window.autark-app.app-pane .app-sidebar .app-section",
            "popover .app-section",
            "popover.menu accelerator",
        ] {
            assert_eq!(rule(quiet), "color: @text;", "{quiet}");
        }
        let sheet = rule("window.autark-app .app-sheet");
        for want in [
            "margin: var(--space-2);",
            "border-radius: var(--radius-sheet);",
            "background-color: @surface;",
        ] {
            assert!(sheet.contains(want), "{want}: {sheet}");
        }
        assert!(specificity("window.autark-app .app-sheet") > specificity(".app-content"));
        let menu = rule("popover > contents");
        assert!(menu.contains("background-color: @glass_menu;"), "{menu}");
        assert!(menu.contains("color: @text;"), "{menu}");
    }

    #[test]
    fn every_listed_class_has_a_rule() {
        let header = CSS.split("*/").next().unwrap();
        let listed: Vec<&str> = header
            .split_once("Classes:")
            .expect("the class list")
            .1
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        assert!(listed.len() > 30, "{listed:?}");
        let selectors: Vec<String> = rules(CSS).into_iter().map(|(s, _)| s).collect();
        for class in listed {
            // `button`, `scale`... are node names; `.app-x` and `window.x.y` are classes.
            let found = selectors.iter().any(|selector| {
                selector.split(',').any(|part| {
                    let part = part.trim();
                    if class.starts_with('.') {
                        part.match_indices(class).any(|(at, _)| {
                            !part[at + class.len()..].starts_with(|c: char| {
                                c.is_ascii_alphanumeric() || c == '-' || c == '_'
                            })
                        })
                    } else {
                        part.split(|c: char| c.is_whitespace() || c == '>')
                            .any(|word| {
                                word == class
                                    || word.starts_with(&format!("{class}."))
                                    || word.starts_with(&format!("{class}:"))
                            })
                    }
                })
            });
            assert!(found, "no rule for {class}");
        }
    }

    #[test]
    fn the_app_sheet_comes_with_frost_only() {
        let own = ".mine { color: @text; }";
        let frost = theme::text(own, &look(Design::Frost, false), Sheet::App);
        assert!(frost.contains(".app-header {"), "Frost apps get the sheet");
        let sheet_at = frost.find(".app-header {").unwrap();
        assert!(
            frost.find("windowcontrols.autark-controls").unwrap() > sheet_at,
            "before the window buttons, so it can't stretch the dots"
        );
        assert!(
            frost.find(".mine").unwrap() > sheet_at,
            "before the app's own"
        );
        let linen = theme::text(own, &look(Design::Linen, false), Sheet::App);
        assert!(!linen.contains(".app-header"), "Linen apps don't");
        let shell = theme::text(own, &look(Design::Linen, false), Sheet::Shell);
        assert_eq!(
            linen.replacen(LINEN, "", 1),
            shell,
            "Linen has its own few rules and nothing else"
        );
        for shared in [
            "entry.search:focus-within {",
            "levelbar block.filled.high,",
            "levelbar block.filled.full,",
        ] {
            assert!(linen.contains(shared), "{shared}");
        }
        let shell = theme::text(own, &look(Design::Frost, true), Sheet::Shell);
        assert!(!shell.contains(".app-header"), "the shell never does");
    }
}

/// Real widgets, so it needs a display. Run it in a headless session:
///
/// ```sh
/// WAYLAND_DISPLAY=... cargo test -p autark-common --features style app::widgets -- --ignored
/// ```
#[cfg(test)]
mod widgets {
    use super::*;
    use crate::theme::Theme;

    fn look(design: Design, dark: bool) -> Look {
        let theme = Theme {
            design,
            ..Theme::default()
        };
        let palette = theme.palette();
        Look {
            theme,
            dark,
            palette,
        }
    }

    fn classes(window: &gtk::Window) -> (bool, bool, bool) {
        (
            window.has_css_class("autark-app"),
            window.has_css_class("frost"),
            window.has_css_class("dark"),
        )
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn adopt_follows_the_look_and_the_header_puts_the_dots_first() {
        gtk::init().expect("a display");
        theme::apply(look(Design::Frost, false));
        let window = gtk::Window::new();
        adopt(&window);
        assert_eq!(classes(&window), (true, true, false));
        theme::apply(look(Design::Frost, true));
        assert_eq!(classes(&window), (true, true, true));
        theme::apply(look(Design::Linen, false));
        assert_eq!(classes(&window), (true, false, false));

        // The header: dots first in Frost (with dots), the quiet buttons last in Linen.
        let frost = Look {
            theme: Theme {
                design: Design::Frost,
                controls: theme::Controls::Dots,
                ..Theme::default()
            },
            ..look(Design::Frost, false)
        };
        theme::apply(frost);
        let search = gtk::SearchEntry::new();
        let row = Header::new("Files")
            .subtitle("Home")
            .search(&search)
            .compact()
            .install(&window);
        assert!(row.handle.has_css_class("app-header"));
        assert!(row.handle.has_css_class("compact"));
        assert!(search.has_css_class("app-search"));
        assert!(row.title.has_css_class("app-title"));
        assert_eq!(row.subtitle.label(), "Home");
        let bar = row.handle.child().and_downcast::<gtk::Box>().unwrap();
        assert!(bar.first_child().unwrap().is::<gtk::WindowControls>());

        // With the app sheet loaded, the dots stay 12 px round: no button rule of the sheet reaches them.
        install("");
        window.present();
        let context = gtk::glib::MainContext::default();
        for _ in 0..100 {
            while context.iteration(false) {}
            if window.is_mapped() && bar.first_child().is_some_and(|dots| dots.width() > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let dots = bar.first_child().unwrap();
        let mut sizes = Vec::new();
        let mut stack = vec![dots];
        while let Some(widget) = stack.pop() {
            if widget.css_name() == "button" {
                sizes.push((widget.width(), widget.height()));
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                stack.push(next);
            }
        }
        assert_eq!(sizes, [(12, 12); 3], "three 12 px dots");

        theme::apply(look(Design::Linen, false));
        assert!(bar.last_child().unwrap().is::<gtk::WindowControls>());
        assert!(window.titlebar().is_some());
        window.destroy();
    }
}

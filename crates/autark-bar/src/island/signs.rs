//! The signs the notch draws for live things (see [`super::live`]): the sound wave, a recording's red dot, an app's icon,
//! the agent dot and a cup.
//!
//! Each is made once. The notch moves them with [`Signs::apply`] (which sign goes at which end) and [`Signs::step`] (the
//! 4 Hz beat, which redraws only the wave, and only when it is shown). The wave is not the audio: a
//! row of bars that steps through a fixed list of heights, because a real spectrum would need a frame clock.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;

use super::light;
use super::live::{Assistant, Glyph, Slots};
use super::pages::LiveSign;
use super::pages::music::Art;

/// Bars in the wave, and the heights a bar takes (1 is a speck, [`LEVELS`] the full height).
pub const BARS: usize = 4;
pub const LEVELS: u8 = 5;
/// Frames in the wave's loop.
pub const FRAMES: usize = 8;

const PATTERNS: [[u8; BARS]; FRAMES] = [
    [2, 4, 3, 1],
    [3, 5, 2, 2],
    [4, 3, 5, 3],
    [2, 5, 4, 1],
    [1, 3, 5, 4],
    [3, 2, 4, 5],
    [5, 3, 2, 3],
    [4, 1, 3, 4],
];

/// The bar heights at beat `phase`: a loop of [`FRAMES`] steps.
pub fn wave(phase: u32) -> [u8; BARS] {
    PATTERNS[phase as usize % FRAMES]
}

/// The names to try for an app's icon, best first: the desktop entry the player gave, then its name as the icon themes
/// spell such things, then a generic one that every theme has.
pub fn icon_names(desktop: &str, identity: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut add = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    let desktop = desktop.trim().trim_end_matches(".desktop");
    add(desktop.to_owned());
    add(desktop.to_lowercase());
    // `org.mozilla.firefox` is `firefox` in most themes.
    if let Some(last) = desktop.rsplit('.').next() {
        add(last.to_lowercase());
    }
    add(identity.trim().to_lowercase().replace(' ', "-"));
    add("multimedia-player".to_owned());
    add("audio-x-generic".to_owned());
    names
}

/// What a page's sign shows in the notch, and what hovering it says. A line made as "what · number" ("ubuntu-26.04.iso ·
/// 12.4 MB", "Standup · 14:30") shows the number only: the notch is too narrow for the name, and the name is what gets cut.
/// The whole line is the hover text whenever the notch shows less than it.
pub fn page_words(text: &str) -> (&str, Option<&str>) {
    let shown = text
        .rsplit_once(" · ")
        .map_or(text, |(_, number)| number.trim());
    let shown = if shown.is_empty() { text } else { shown };
    (shown, (shown != text).then_some(text))
}

/// How many characters of a page's sign fit in the notch.
const PAGE_TEXT_CHARS: i32 = 10;
/// How many characters of a song's title fit at the left of the closed capsule.
const TRACK_CHARS: i32 = 7;
/// The round art of a song in the closed capsule.
const TRACK_ART_PX: i32 = 16;

/// How many characters of the assistant's words fit in the closed capsule, beside its ring and the line of its voice.
const ASSISTANT_CHARS: i32 = 22;
/// The box its ring is drawn in: the capsule's height, so that the light round it is not cut.
const RING_W: i32 = 22;
const RING_H: i32 = 24;
const VOICE_W: i32 = 46;
const VOICE_H: i32 = 16;

const WAVE_W: i32 = 18;
const WAVE_H: i32 = 14;

fn drawing(width: i32, height: i32, class: &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .valign(gtk::Align::Center)
        .build();
    area.add_css_class(class);
    area
}

/// A page's sign: its icon and a few words.
struct PageSign {
    root: gtk::Box,
    icon: gtk::Image,
    text: gtk::Label,
}

impl PageSign {
    fn new() -> PageSign {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        root.add_css_class("island-page-sign");
        let icon = gtk::Image::new();
        icon.set_pixel_size(14);
        let text = gtk::Label::new(None);
        text.add_css_class("island-page-text");
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.set_max_width_chars(PAGE_TEXT_CHARS);
        root.append(&icon);
        root.append(&text);
        PageSign { root, icon, text }
    }

    /// Where the icon goes: before the words, or after them (the right end of the closed capsule, so that it is the
    /// icon that sits in the round end).
    fn icon_last(&self, last: bool) {
        let after = last.then_some(&self.text);
        self.root.reorder_child_after(&self.icon, after);
    }

    fn set(&self, sign: &LiveSign) {
        if self.icon.icon_name().as_deref() != Some(sign.icon) {
            self.icon.set_icon_name(Some(sign.icon));
        }
        let (shown, full) = page_words(&sign.text);
        if self.text.label() != shown {
            self.text.set_label(shown);
        }
        // Whatever the notch cuts or leaves out is on hover, on the whole sign.
        let hover =
            full.or_else(|| (shown.chars().count() > PAGE_TEXT_CHARS as usize).then_some(shown));
        if self.root.tooltip_text().as_deref() != hover {
            self.root.set_tooltip_text(hover);
        }
    }
}

/// The signs of one notch.
pub struct Signs {
    /// The two ends the signs go in.
    pub lead: gtk::Box,
    pub trail: gtk::Box,
    /// The agent dot, which [`super::pulse`] dims and brightens.
    pub agent: gtk::Box,
    app: gtk::Image,
    /// The song in the closed capsule: its cover in a circle (the app's icon without one) and its title.
    art: Art,
    track: gtk::Box,
    title: gtk::Label,
    wave: gtk::DrawingArea,
    rec: gtk::DrawingArea,
    cup: gtk::Image,
    /// The assistant: its ring and, in a conversation, its words; and the line of its voice.
    assistant: gtk::Box,
    ring: gtk::DrawingArea,
    said: gtk::Label,
    voice: gtk::DrawingArea,
    assistant_state: Rc<Cell<Assistant>>,
    /// The signs of the pages that have one, two at most.
    pages: [PageSign; 2],
    phase: Rc<Cell<u32>>,
    app_of: RefCell<(String, String)>,
    /// The slots as they were last placed, and whether as the closed capsule's.
    placed: RefCell<Option<(Slots, bool)>>,
    shown: RefCell<Vec<Glyph>>,
}

impl Signs {
    pub fn new() -> Signs {
        let phase = Rc::new(Cell::new(0u32));
        let wave_area = drawing(WAVE_W, WAVE_H, "island-wave");
        wave_area.set_draw_func({
            let phase = phase.clone();
            move |area, cr, width, height| {
                cr.set_source_color(&area.color());
                let (gap, bar) = (2.0, 3.0);
                let heights = wave(phase.get());
                let middle = f64::from(height) / 2.0;
                let total = BARS as f64 * bar + (BARS as f64 - 1.0) * gap;
                let left = (f64::from(width) - total) / 2.0;
                for (index, level) in heights.iter().enumerate() {
                    let tall = f64::from(height) * f64::from(*level) / f64::from(LEVELS);
                    let x = left + index as f64 * (bar + gap);
                    cr.rectangle(x, middle - tall / 2.0, bar, tall);
                }
                let _ = cr.fill();
            }
        });
        let rec = drawing(10, 10, "island-rec");
        rec.set_draw_func(|area, cr, width, height| {
            cr.set_source_color(&area.color());
            cr.arc(
                f64::from(width) / 2.0,
                f64::from(height) / 2.0,
                f64::from(width.min(height)) / 2.0,
                0.0,
                std::f64::consts::TAU,
            );
            let _ = cr.fill();
        });
        let app = gtk::Image::from_icon_name("multimedia-player");
        app.set_pixel_size(16);
        app.add_css_class("island-app");
        let art = Art::new(TRACK_ART_PX, 12, "island-track-art");
        let title = gtk::Label::new(None);
        title.add_css_class("island-text");
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_max_width_chars(TRACK_CHARS);
        let track = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        track.append(&art.stack);
        track.append(&title);
        let cup = gtk::Image::from_icon_name("lucide-coffee-symbolic");
        cup.set_pixel_size(14);
        cup.add_css_class("island-cup");
        let assistant_state = Rc::new(Cell::new(Assistant::Waiting));
        let ring = drawing(RING_W, RING_H, "island-ring");
        ring.set_draw_func({
            let (state, phase) = (assistant_state.clone(), phase.clone());
            move |_, cr, width, height| {
                light::ring(
                    cr,
                    f64::from(width),
                    f64::from(height),
                    state.get(),
                    phase.get(),
                );
            }
        });
        let voice = drawing(VOICE_W, VOICE_H, "island-voice");
        voice.set_draw_func({
            let phase = phase.clone();
            move |_, cr, width, height| {
                let size = (f64::from(width), f64::from(height));
                light::voice(cr, (0.0, 0.0), size, phase.get());
            }
        });
        let said = gtk::Label::new(None);
        said.add_css_class("island-text");
        said.set_ellipsize(gtk::pango::EllipsizeMode::End);
        said.set_max_width_chars(ASSISTANT_CHARS);
        let assistant = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        assistant.append(&ring);
        assistant.append(&said);
        let agent = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        agent.add_css_class("island-dot");
        agent.set_valign(gtk::Align::Center);
        let lead = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        lead.add_css_class("island-lead");
        let trail = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        trail.add_css_class("island-trail");
        Signs {
            lead,
            trail,
            agent,
            app,
            art,
            track,
            title,
            wave: wave_area,
            rec,
            cup,
            assistant,
            ring,
            said,
            voice,
            assistant_state,
            pages: [PageSign::new(), PageSign::new()],
            phase,
            app_of: RefCell::default(),
            placed: RefCell::default(),
            shown: RefCell::default(),
        }
    }

    fn widget(&self, glyph: Glyph) -> gtk::Widget {
        match glyph {
            Glyph::Rec => self.rec.clone().upcast(),
            Glyph::App => self.app.clone().upcast(),
            Glyph::Track => self.track.clone().upcast(),
            Glyph::Wave => self.wave.clone().upcast(),
            Glyph::Agent => self.agent.clone().upcast(),
            Glyph::Cup => self.cup.clone().upcast(),
            Glyph::Assistant => self.assistant.clone().upcast(),
            Glyph::Voice => self.voice.clone().upcast(),
            Glyph::Page => self.pages[0].root.clone().upcast(),
            Glyph::OtherPage => self.pages[1].root.clone().upcast(),
        }
    }

    /// What the `at`th page with a sign says in the closed Island. Nothing is touched when it is as it was.
    pub fn set_page(&self, at: usize, sign: &LiveSign) {
        if let Some(page) = self.pages.get(at) {
            page.set(sign);
        }
    }

    /// What the assistant is doing, and its words, which only the closed capsule has (`compact`): the strip says them on its
    /// own line.
    pub fn set_assistant(&self, state: Assistant, words: &str, compact: bool) {
        if self.assistant_state.replace(state) != state {
            self.ring.queue_draw();
            if state == Assistant::Stranger {
                self.said.add_css_class("island-assistant-quiet");
            } else {
                self.said.remove_css_class("island-assistant-quiet");
            }
        }
        let shown = compact && state.busy() && !words.is_empty();
        if shown && self.said.label() != words {
            self.said.set_label(words);
        }
        if self.said.is_visible() != shown {
            self.said.set_visible(shown);
        }
    }

    /// The beat as it stands.
    pub fn phase(&self) -> u32 {
        self.phase.get()
    }

    /// The cover's place in the closed capsule, which the music page fills.
    pub(crate) fn art(&self) -> Art {
        self.art.clone()
    }

    /// The title beside the cover.
    pub fn set_track(&self, title: &str) {
        if self.title.label() != title {
            self.title.set_label(title);
            // What the capsule cuts is on hover.
            self.track.set_tooltip_text(Some(title));
        }
    }

    /// How wide the signs at the left end and at the right end are, as they are now.
    pub fn widths(&self) -> (i32, i32) {
        let width = |end: &gtk::Box| end.measure(gtk::Orientation::Horizontal, -1).1;
        (width(&self.lead), width(&self.trail))
    }

    /// Puts the signs at their ends; `compact`: as the closed capsule has them, with the icons of the right end last.
    /// Nothing is touched when both are as they were.
    pub fn apply(&self, slots: &Slots, compact: bool) {
        if self
            .placed
            .borrow()
            .as_ref()
            .is_some_and(|(placed, was)| placed == slots && *was == compact)
        {
            return;
        }
        for (at, page) in self.pages.iter().enumerate() {
            let glyph = [Glyph::Page, Glyph::OtherPage][at];
            page.icon_last(compact && slots.trail.contains(&glyph));
        }
        for glyph in self.shown.borrow().iter() {
            let widget = self.widget(*glyph);
            if let Some(parent) = widget.parent().and_downcast::<gtk::Box>() {
                parent.remove(&widget);
            }
        }
        let mut shown = Vec::new();
        if let Some(glyph) = slots.lead {
            self.lead.append(&self.widget(glyph));
            shown.push(glyph);
        }
        for glyph in &slots.trail {
            self.trail.append(&self.widget(*glyph));
            shown.push(*glyph);
        }
        *self.shown.borrow_mut() = shown;
        *self.placed.borrow_mut() = Some((slots.clone(), compact));
    }

    /// Names the app that plays: its icon from the desktop entry's file, else the first themed name that exists. Nothing
    /// is looked up again for the same player.
    pub fn set_app(&self, desktop: &str, identity: &str) {
        let key = (desktop.to_owned(), identity.to_owned());
        if *self.app_of.borrow() == key {
            return;
        }
        *self.app_of.borrow_mut() = key;
        let id = format!("{}.desktop", desktop.trim_end_matches(".desktop"));
        if !desktop.is_empty()
            && let Some(icon) = gtk::gio::AppInfo::all()
                .into_iter()
                .find(|info| info.id().is_some_and(|found| found == id))
                .and_then(|info| info.icon())
        {
            self.app.set_from_gicon(&icon);
            self.art.none.set_from_gicon(&icon);
            return;
        }
        let theme = gtk::gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
        let name = theme
            .and_then(|theme| {
                icon_names(desktop, identity)
                    .into_iter()
                    .find(|name| theme.has_icon(name))
            })
            .unwrap_or_else(|| "multimedia-player".to_owned());
        self.app.set_icon_name(Some(&name));
        self.art.none.set_icon_name(Some(&name));
    }

    /// One beat: the wave takes its next step, if it is shown.
    pub fn step(&self) {
        self.phase.set(self.phase.get().wrapping_add(1));
        let shown = self.shown.borrow();
        if shown.contains(&Glyph::Wave) {
            self.wave.queue_draw();
        }
        if shown.contains(&Glyph::Assistant) && self.assistant_state.get().moves() {
            self.ring.queue_draw();
        }
        if shown.contains(&Glyph::Voice) {
            self.voice.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wave_stays_inside_its_levels_whatever_the_beat() {
        for phase in 0..(FRAMES as u32 * 3) {
            for level in wave(phase) {
                assert!((1..=LEVELS).contains(&level), "{level} at {phase}");
            }
        }
    }

    #[test]
    fn every_step_of_the_wave_changes_it_and_the_loop_closes() {
        for phase in 0..FRAMES as u32 {
            assert_ne!(wave(phase), wave(phase + 1), "the wave stalls at {phase}");
        }
        assert_eq!(wave(0), wave(FRAMES as u32));
    }

    #[test]
    fn the_wave_moves_every_bar_over_a_loop() {
        for bar in 0..BARS {
            let heights: std::collections::BTreeSet<u8> =
                (0..FRAMES as u32).map(|p| wave(p)[bar]).collect();
            assert!(heights.len() >= 3, "bar {bar} hardly moves: {heights:?}");
        }
    }

    #[test]
    fn a_sign_with_a_name_shows_the_number_and_hovers_the_whole_line() {
        assert_eq!(
            page_words("ubuntu-26.04-desktop-amd64.iso · 12.4 MB"),
            ("12.4 MB", Some("ubuntu-26.04-desktop-amd64.iso · 12.4 MB"))
        );
        assert_eq!(
            page_words("2 downloads · 13.0 MB"),
            ("13.0 MB", Some("2 downloads · 13.0 MB"))
        );
        // Only the last " · " splits.
        assert_eq!(page_words("a · b · 5 s"), ("5 s", Some("a · b · 5 s")));
    }

    #[test]
    fn a_sign_that_is_only_a_number_is_shown_as_it_is() {
        assert_eq!(page_words("12m"), ("12m", None));
        assert_eq!(page_words("1h 05m"), ("1h 05m", None));
        assert_eq!(page_words(""), ("", None));
        // Nothing after the dot: keep the line rather than an empty sign.
        assert_eq!(page_words("name · "), ("name · ", None));
    }

    #[test]
    fn an_apps_icon_is_looked_up_by_its_entry_then_its_name_then_a_generic_one() {
        assert_eq!(
            icon_names("org.mozilla.Firefox", "Firefox"),
            vec![
                "org.mozilla.Firefox",
                "org.mozilla.firefox",
                "firefox",
                "multimedia-player",
                "audio-x-generic"
            ]
        );
        assert_eq!(
            icon_names("spotify.desktop", "Spotify"),
            vec!["spotify", "multimedia-player", "audio-x-generic"]
        );
        assert_eq!(
            icon_names("", "Music Player"),
            vec!["music-player", "multimedia-player", "audio-x-generic"]
        );
        assert_eq!(
            icon_names("", ""),
            vec!["multimedia-player", "audio-x-generic"]
        );
    }
}

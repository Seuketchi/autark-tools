//! What the notch shows while it rests: which live activities there are and where their signs go. No widgets and no
//! clock, so the choices are tested without a compositor.
//!
//! Six things can be live, in the order they win a place: a recording, a page's own sign (a timer running, a download), music
//! playing, an agent at work, Kith thinking and a keep-awake hold. The first one is the *lead* (the sign at the notch's left end); the signs of the rest, and the
//! second half of the lead's own (the sound wave of music), are the *trail* at its right end.
//!
//! Power: only music playing and Kith thinking move at a rate of their own, and they share one timer of [`BEAT`] (4 Hz).
//! An agent at work is [`super::pulse`]'s one-second dot. Everything else is still, and with none of them live the
//! notch asks for no timer at all.

use std::time::Duration;

/// One step of the sound wave and of Kith's dots. 4 Hz is the ceiling: each step is one redraw of a small widget, and
/// nothing here runs on the frame clock.
pub const BEAT: Duration = Duration::from_millis(250);

/// A live thing, in the order it takes the lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Recording,
    /// A page has something to say in the closed Island (see `ModulePage::live`).
    Page,
    Media,
    Agents,
    Kith,
    KeepAwake,
}

/// A sign in the notch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Glyph {
    /// The red dot of a recording.
    Rec,
    /// A page's icon and words.
    Page,
    /// The icon of the app that plays.
    App,
    /// The stepped sound wave of music playing.
    Wave,
    /// The accent dot of an agent at work.
    Agent,
    /// Kith's three dots, one lit at a time.
    Kith,
    /// A cup, for keep-awake.
    Cup,
}

impl Kind {
    /// The sign this kind takes when it leads.
    fn lead(self) -> Glyph {
        match self {
            Kind::Recording => Glyph::Rec,
            Kind::Page => Glyph::Page,
            Kind::Media => Glyph::App,
            Kind::Agents => Glyph::Agent,
            Kind::Kith => Glyph::Kith,
            Kind::KeepAwake => Glyph::Cup,
        }
    }

    /// The sign this kind has at the trailing end: the wave for music (its app icon is only the lead), else the same
    /// sign as when it leads.
    fn trail(self) -> Glyph {
        match self {
            Kind::Media => Glyph::Wave,
            other => other.lead(),
        }
    }
}

/// What is live now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Live {
    pub recording: bool,
    /// A page has a live sign.
    pub page: bool,
    /// A player is playing (paused or stopped is not live).
    pub media: bool,
    pub agents: bool,
    pub kith: bool,
    pub keep_awake: bool,
}

/// Where the signs go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slots {
    pub lead: Option<Glyph>,
    /// In the order of [`Kind`], each once.
    pub trail: Vec<Glyph>,
}

impl Live {
    /// The live kinds, first to take the lead first.
    pub fn kinds(&self) -> Vec<Kind> {
        [
            (Kind::Recording, self.recording),
            (Kind::Page, self.page),
            (Kind::Media, self.media),
            (Kind::Agents, self.agents),
            (Kind::Kith, self.kith),
            (Kind::KeepAwake, self.keep_awake),
        ]
        .into_iter()
        .filter_map(|(kind, on)| on.then_some(kind))
        .collect()
    }

    pub fn any(&self) -> bool {
        !self.kinds().is_empty()
    }

    pub fn slots(&self) -> Slots {
        let kinds = self.kinds();
        let Some((first, rest)) = kinds.split_first() else {
            return Slots::default();
        };
        let mut trail = Vec::new();
        // The lead's own trailing sign, when it differs from the lead sign (music: icon, then wave).
        if first.trail() != first.lead() {
            trail.push(first.trail());
        }
        trail.extend(rest.iter().map(|kind| kind.trail()));
        Slots {
            lead: Some(first.lead()),
            trail,
        }
    }

    /// Whether the [`BEAT`] timer has anything to move: music playing or Kith thinking.
    pub fn needs_beat(&self) -> bool {
        self.media || self.kith
    }

    /// What the strip says for the live things the pages do not say themselves, most important first. `glance` is what
    /// the pages say (music and agents), `hold` the keep-awake line.
    pub fn text(&self, glance: Option<String>, hold: Option<String>) -> Option<String> {
        if self.recording {
            return Some("Recording".to_owned());
        }
        glance
            .or_else(|| self.kith.then(|| "Kith is thinking".to_owned()))
            .or(hold)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_live_means_no_signs_and_no_timer() {
        let live = Live::default();
        assert!(!live.any());
        assert_eq!(live.slots(), Slots::default());
        assert!(!live.needs_beat());
    }

    #[test]
    fn the_beat_is_at_most_four_hertz() {
        assert!(
            BEAT >= Duration::from_millis(250),
            "{BEAT:?} is quicker than 4 Hz"
        );
    }

    #[test]
    fn music_leads_with_the_app_icon_and_trails_with_the_wave() {
        let live = Live {
            media: true,
            ..Live::default()
        };
        assert_eq!(
            live.slots(),
            Slots {
                lead: Some(Glyph::App),
                trail: vec![Glyph::Wave]
            }
        );
        assert!(live.needs_beat());
    }

    #[test]
    fn one_agent_at_work_is_one_dot_and_needs_no_beat() {
        let live = Live {
            agents: true,
            ..Live::default()
        };
        assert_eq!(
            live.slots(),
            Slots {
                lead: Some(Glyph::Agent),
                trail: vec![]
            }
        );
        // The dot has the one-second pulse of its own.
        assert!(!live.needs_beat());
    }

    #[test]
    fn a_recording_leads_and_music_keeps_its_wave_behind_it() {
        let live = Live {
            recording: true,
            media: true,
            agents: true,
            ..Live::default()
        };
        assert_eq!(
            live.kinds(),
            vec![Kind::Recording, Kind::Media, Kind::Agents]
        );
        assert_eq!(
            live.slots(),
            Slots {
                lead: Some(Glyph::Rec),
                trail: vec![Glyph::Wave, Glyph::Agent]
            }
        );
    }

    #[test]
    fn every_kind_has_a_sign_and_no_sign_is_shown_twice() {
        let all = Live {
            recording: true,
            page: true,
            media: true,
            agents: true,
            kith: true,
            keep_awake: true,
        };
        let slots = all.slots();
        let mut seen = slots.trail.clone();
        seen.extend(slots.lead);
        seen.sort();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "{slots:?}");
        assert_eq!(slots.lead, Some(Glyph::Rec));
        assert_eq!(
            slots.trail,
            vec![
                Glyph::Page,
                Glyph::Wave,
                Glyph::Agent,
                Glyph::Kith,
                Glyph::Cup
            ]
        );
    }

    #[test]
    fn a_pages_sign_comes_after_a_recording_and_before_everything_else() {
        let page = Live {
            page: true,
            media: true,
            ..Live::default()
        };
        assert_eq!(page.slots().lead, Some(Glyph::Page));
        assert_eq!(page.slots().trail, vec![Glyph::Wave]);
        let recording = Live {
            recording: true,
            ..page
        };
        assert_eq!(recording.slots().lead, Some(Glyph::Rec));
        assert_eq!(recording.slots().trail, vec![Glyph::Page, Glyph::Wave]);
        // A page's sign does not move, so it asks for no beat.
        assert!(
            !Live {
                page: true,
                ..Live::default()
            }
            .needs_beat()
        );
    }

    #[test]
    fn kith_thinking_needs_the_beat_and_a_hold_does_not() {
        let kith = Live {
            kith: true,
            ..Live::default()
        };
        assert!(kith.needs_beat());
        let hold = Live {
            keep_awake: true,
            ..Live::default()
        };
        assert!(!hold.needs_beat());
        assert_eq!(hold.slots().lead, Some(Glyph::Cup));
    }

    #[test]
    fn the_strip_says_the_recording_first_then_the_pages_then_kith_then_the_hold() {
        let all = Live {
            recording: true,
            media: true,
            kith: true,
            keep_awake: true,
            ..Live::default()
        };
        let say = |live: Live| live.text(Some("Band – Song".into()), Some("Keeping awake".into()));
        assert_eq!(say(all).as_deref(), Some("Recording"));
        assert_eq!(
            say(Live {
                recording: false,
                ..all
            })
            .as_deref(),
            Some("Band – Song")
        );
        assert_eq!(
            Live {
                recording: false,
                ..all
            }
            .text(None, Some("Keeping awake".into()))
            .as_deref(),
            Some("Kith is thinking")
        );
        assert_eq!(
            Live {
                keep_awake: true,
                ..Live::default()
            }
            .text(None, Some("Keeping awake".into()))
            .as_deref(),
            Some("Keeping awake")
        );
        assert_eq!(Live::default().text(None, None), None);
    }
}

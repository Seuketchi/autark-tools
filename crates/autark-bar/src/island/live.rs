//! What the Island shows while it is closed: which live activities there are and where their signs go. No widgets and no
//! clock, so the choices are tested without a compositor.
//!
//! Seven things can be live, in this order: a recording, up to two pages' own signs (a timer running, a download), music
//! playing, an agent at work, a keep-awake hold and a voice assistant (which leads while it is in a conversation). The song takes the *lead* (the sign at the Island's left end),
//! else the first that is not a page's; all the others are the *trail* at its right end, so that a song is always at the
//! left and a timer at the right, in the closed capsule as in the strip. The strip also has the song's sound wave at the
//! right end; the closed capsule has none (see [`Live::compact_slots`]).
//!
//! The strip says the same things (see [`strip`]): the lead's words on the notch's own line, and the words of every other
//! live thing on a line under it, each with its action. A click on an end of the closed Island opens that end's page
//! (see [`Live::page_at`]).
//!
//! Power: only the wave of music playing moves at a rate of its own, on one timer of [`BEAT`] (4 Hz), and only where it
//! is drawn: not in the closed capsule.
//! An agent at work is [`super::pulse`]'s one-second dot. Everything else is still, and with none of them live the
//! notch asks for no timer at all.

use std::time::Duration;

/// One step of the sound wave. 4 Hz is the ceiling: each step is one redraw of a small widget, and
/// nothing here runs on the frame clock.
pub const BEAT: Duration = Duration::from_millis(250);

/// A live thing, in the order they are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Recording,
    /// A page has something to say in the closed Island (see `ModulePage::live`).
    Page,
    /// A second page does at the same time.
    OtherPage,
    Media,
    Agents,
    KeepAwake,
    /// A voice assistant that is connected (see [`Assistant`]).
    Assistant,
}

/// What a voice assistant is doing, as it says over the bus (see [`super::bus`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assistant {
    /// Waiting to be called: a dim ring, and nothing moves.
    Waiting,
    /// It was called and hears the person.
    Listening,
    /// It is finding the answer.
    Finding,
    Speaking,
    /// It was called by a voice it does not know.
    Stranger,
}

impl Assistant {
    /// The state a word of the bus stands for.
    pub fn named(word: &str) -> Option<Assistant> {
        Some(match word {
            "waiting" => Assistant::Waiting,
            "listening" => Assistant::Listening,
            "finding" => Assistant::Finding,
            "speaking" => Assistant::Speaking,
            "stranger" => Assistant::Stranger,
            _ => return None,
        })
    }

    /// Whether it is in a conversation: it then has the closed capsule to itself.
    pub fn busy(self) -> bool {
        self != Assistant::Waiting
    }

    /// Whether its sign moves, by steps of [`BEAT`].
    pub fn moves(self) -> bool {
        matches!(
            self,
            Assistant::Listening | Assistant::Finding | Assistant::Speaking
        )
    }
}

/// A sign in the notch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Glyph {
    /// The red dot of a recording.
    Rec,
    /// A page's icon and words.
    Page,
    /// The second page's.
    OtherPage,
    /// The icon of the app that plays.
    App,
    /// The round art and the title of the track, in the closed capsule.
    Track,
    /// The stepped sound wave of music playing.
    Wave,
    /// The accent dot of an agent at work.
    Agent,
    /// A cup, for keep-awake.
    Cup,
    /// The assistant's ring, with its words in the closed capsule.
    Assistant,
    /// The line of light while the assistant speaks.
    Voice,
}

impl Kind {
    /// The sign of this kind.
    fn sign(self) -> Glyph {
        match self {
            Kind::Recording => Glyph::Rec,
            Kind::Page => Glyph::Page,
            Kind::OtherPage => Glyph::OtherPage,
            Kind::Media => Glyph::App,
            Kind::Agents => Glyph::Agent,
            Kind::KeepAwake => Glyph::Cup,
            Kind::Assistant => Glyph::Assistant,
        }
    }
}

/// What is live now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Live {
    pub recording: bool,
    /// A page has a live sign.
    pub page: bool,
    /// A second page has one too.
    pub other_page: bool,
    /// A player is playing (paused or stopped is not live).
    pub media: bool,
    pub agents: bool,
    pub keep_awake: bool,
    /// What a connected assistant is doing; none while there is none, or it is turned off.
    pub assistant: Option<Assistant>,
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
            (Kind::OtherPage, self.other_page),
            (Kind::Media, self.media),
            (Kind::Agents, self.agents),
            (Kind::KeepAwake, self.keep_awake),
            (Kind::Assistant, self.assistant.is_some()),
        ]
        .into_iter()
        .filter_map(|(kind, on)| on.then_some(kind))
        .collect()
    }

    #[cfg(test)]
    pub fn any(&self) -> bool {
        !self.kinds().is_empty()
    }

    /// Whether the assistant is in a conversation.
    pub fn talking(&self) -> bool {
        self.assistant.is_some_and(Assistant::busy)
    }

    /// Whether the closed capsule is the wide one: with anything live, but not for an assistant that only waits, whose
    /// ring fits in the small one.
    pub fn wide(&self) -> bool {
        self.talking() || self.kinds().iter().any(|kind| *kind != Kind::Assistant)
    }

    /// The line of light, while the assistant speaks.
    fn voice(&self) -> Option<Glyph> {
        (self.assistant == Some(Assistant::Speaking)).then_some(Glyph::Voice)
    }

    /// The thing whose sign sits at the left end: the assistant in a conversation, else the song, else the first that is not a page's, which keeps to the
    /// right.
    fn left(&self) -> Option<Kind> {
        if self.talking() {
            return Some(Kind::Assistant);
        }
        if self.media {
            return Some(Kind::Media);
        }
        self.kinds()
            .into_iter()
            .find(|kind| !matches!(kind, Kind::Page | Kind::OtherPage))
    }

    /// The live things with the left end's first, so that the notch's own line in the strip has its words.
    fn ordered(&self) -> Vec<Kind> {
        let left = self.left();
        let mut kinds = self.kinds();
        kinds.sort_by_key(|kind| Some(*kind) != left);
        kinds
    }

    /// The signs of everything but the left end's, in the order of [`Kind`].
    fn others(&self) -> impl Iterator<Item = Glyph> {
        let left = self.left();
        self.kinds()
            .into_iter()
            .filter(move |kind| Some(*kind) != left)
            .map(Kind::sign)
    }

    /// Where the signs go in the strip and on the open card's head: the sides of the closed capsule, and the song's
    /// wave at the right end.
    pub fn slots(&self) -> Slots {
        let wave = self.media.then_some(Glyph::Wave);
        Slots {
            lead: self.left().map(Kind::sign),
            trail: (self.voice().into_iter())
                .chain(wave)
                .chain(self.others())
                .collect(),
        }
    }

    /// Where the signs go in the closed capsule: the song at the left, as its art and title with no wave, so that it
    /// holds still; the pages' signs (a timer, a download) at the right.
    /// An assistant in a conversation has the capsule to itself; the others' signs are back when it is done.
    pub fn compact_slots(&self) -> Slots {
        if self.talking() {
            return Slots {
                lead: Some(Glyph::Assistant),
                trail: self.voice().into_iter().collect(),
            };
        }
        Slots {
            lead: self.left().map(|kind| match kind {
                Kind::Media => Glyph::Track,
                other => other.sign(),
            }),
            trail: self.others().collect(),
        }
    }

    /// The page a click on one end of the closed Island opens, `page` giving each thing's: the first of that end that has
    /// one, else of the other end. None: nothing live has a page.
    pub fn page_at<T>(&self, right: bool, page: impl Fn(Kind) -> Option<T>) -> Option<T> {
        let mut kinds = self.ordered();
        if right && self.left().is_some() {
            kinds.rotate_left(1);
        }
        kinds.into_iter().find_map(page)
    }

    /// Whether the [`BEAT`] timer has anything to move: music playing.
    pub fn needs_beat(&self) -> bool {
        self.media
    }

    /// Whether the assistant's sign moves on that timer, which it does in the closed capsule too.
    pub fn assistant_moves(&self) -> bool {
        self.assistant.is_some_and(Assistant::moves)
    }

    /// The lines of the live things, the left end's first, so that the first one is the lead's. `say` gives what
    /// a live thing has to say; one with nothing to say has no line, except the lead, whose words go beside its sign: it
    /// is then called by what it is, so that another's words never take its place.
    pub fn lines(&self, mut say: impl FnMut(Kind) -> Option<Say>) -> Vec<Line> {
        self.ordered()
            .into_iter()
            .enumerate()
            .filter_map(|(at, kind)| {
                let say = say(kind).or_else(|| (at == 0).then(|| kind.unnamed()))?;
                Some(Line { kind, say })
            })
            .collect()
    }
}

/// What can be done to a live thing from the strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    PauseTimer,
    ResumeTimer,
    StopStopwatch,
    StopRecording,
    Skip,
}

impl Act {
    /// What its button says.
    pub fn label(self) -> &'static str {
        match self {
            Act::PauseTimer => "Pause",
            Act::ResumeTimer => "Resume",
            Act::StopStopwatch | Act::StopRecording => "Stop",
            Act::Skip => "Skip",
        }
    }
}

/// The words for a live thing, and its action if it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Say {
    pub words: String,
    pub act: Option<Act>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub say: Say,
}

impl Kind {
    /// A page's words may end in a number that has to stay in sight ("name · 12.4 MB"), so they are cut in the middle.
    pub fn cut_in_the_middle(self) -> bool {
        matches!(self, Kind::Page | Kind::OtherPage)
    }

    /// What a live thing is called when its source has no words for it.
    fn unnamed(self) -> Say {
        let words = match self {
            Kind::Recording => "Recording",
            Kind::Page | Kind::OtherPage => "Running",
            Kind::Media => "Playing",
            Kind::Agents => "Agent working",
            Kind::KeepAwake => "Keeping awake",
            Kind::Assistant => "Assistant",
        };
        Say {
            words: words.to_owned(),
            act: None,
        }
    }
}

/// What the strip shows: the notch's own line, with its action, and the lines under it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Strip {
    pub words: String,
    pub act: Option<Act>,
    /// Whether `words` are cut in the middle when they do not fit, and not at the end.
    pub middle: bool,
    pub rows: Vec<Line>,
}

/// Lays out the strip. A notice takes the notch's own line, and the live things all go under it while the pointer is on
/// the Island (a notice that just arrives stays one line). Without one the lead's line is the notch's own, so the words
/// match the sign, and every other live thing is under it.
pub fn strip(mut lines: Vec<Line>, notice: Option<&str>, hover: bool) -> Strip {
    if let Some(notice) = notice {
        return Strip {
            words: notice.to_owned(),
            rows: if hover { lines } else { Vec::new() },
            ..Strip::default()
        };
    }
    if lines.is_empty() {
        return Strip::default();
    }
    let lead = lines.remove(0);
    Strip {
        words: lead.say.words,
        act: lead.say.act,
        middle: lead.kind.cut_in_the_middle(),
        rows: lines,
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
    fn a_waiting_assistant_is_a_still_ring_in_the_small_capsule() {
        let live = Live {
            assistant: Some(Assistant::Waiting),
            ..Live::default()
        };
        assert_eq!(live.compact_slots().lead, Some(Glyph::Assistant));
        assert!(!live.wide() && !live.assistant_moves() && !live.needs_beat());
        // Beside a song it goes to the right, and the song keeps its place.
        let song = Live {
            media: true,
            ..live
        };
        assert!(song.wide());
        assert_eq!(song.compact_slots().lead, Some(Glyph::Track));
        assert_eq!(song.compact_slots().trail, vec![Glyph::Assistant]);
    }

    #[test]
    fn a_talking_assistant_has_the_capsule_to_itself_and_gives_it_back() {
        let busy = |assistant| Live {
            recording: true,
            page: true,
            media: true,
            assistant: Some(assistant),
            ..Live::default()
        };
        for state in [
            Assistant::Listening,
            Assistant::Finding,
            Assistant::Stranger,
        ] {
            let slots = busy(state).compact_slots();
            assert_eq!((slots.lead, slots.trail), (Some(Glyph::Assistant), vec![]));
        }
        assert_eq!(
            busy(Assistant::Speaking).compact_slots().trail,
            vec![Glyph::Voice]
        );
        // The strip still has everything.
        assert_eq!(
            busy(Assistant::Speaking).slots().trail,
            vec![
                Glyph::Voice,
                Glyph::Wave,
                Glyph::Rec,
                Glyph::Page,
                Glyph::App
            ]
        );
        assert_eq!(
            busy(Assistant::Waiting).compact_slots().lead,
            Some(Glyph::Track)
        );
        assert!(!Assistant::Stranger.moves());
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
    fn the_song_leads_and_a_recording_goes_to_the_right_behind_its_wave() {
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
                lead: Some(Glyph::App),
                trail: vec![Glyph::Wave, Glyph::Rec, Glyph::Agent]
            }
        );
    }

    #[test]
    fn every_kind_has_a_sign_and_no_sign_is_shown_twice() {
        let all = Live {
            recording: true,
            page: true,
            other_page: true,
            media: true,
            agents: true,
            keep_awake: true,
            assistant: Some(Assistant::Waiting),
        };
        let slots = all.slots();
        let mut seen = slots.trail.clone();
        seen.extend(slots.lead);
        seen.sort();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "{slots:?}");
        assert_eq!(slots.lead, Some(Glyph::App));
        assert_eq!(
            slots.trail,
            vec![
                Glyph::Wave,
                Glyph::Rec,
                Glyph::Page,
                Glyph::OtherPage,
                Glyph::Agent,
                Glyph::Cup,
                Glyph::Assistant
            ]
        );
    }

    #[test]
    fn the_strip_keeps_the_song_at_its_left_and_a_timer_at_its_right_as_the_capsule_does() {
        let both = Live {
            page: true,
            media: true,
            ..Live::default()
        };
        assert_eq!(both.slots().lead, Some(Glyph::App));
        assert_eq!(both.slots().trail, vec![Glyph::Wave, Glyph::Page]);
        let timer = Live {
            page: true,
            ..Live::default()
        };
        assert_eq!(timer.slots().lead, None);
        assert_eq!(timer.slots().trail, vec![Glyph::Page]);
        let recorded = Live {
            recording: true,
            ..timer
        };
        assert_eq!(recorded.slots().lead, Some(Glyph::Rec));
        assert_eq!(recorded.slots().trail, vec![Glyph::Page]);
        // A page's sign does not move, so it asks for no beat.
        assert!(
            !Live {
                page: true,
                ..Live::default()
            }
            .needs_beat()
        );
    }

    fn compact(live: Live) -> (Option<Glyph>, Vec<Glyph>) {
        let slots = live.compact_slots();
        (slots.lead, slots.trail)
    }

    #[test]
    fn the_compact_capsule_has_the_song_at_its_left_and_a_timer_at_its_right() {
        let song = Live {
            media: true,
            ..Live::default()
        };
        let timer = Live {
            page: true,
            ..Live::default()
        };
        // The art and the title, and no wave: the capsule holds still.
        assert_eq!(compact(song), (Some(Glyph::Track), vec![]));
        assert_eq!(compact(timer), (None, vec![Glyph::Page]));
        assert_eq!(
            compact(Live { page: true, ..song }),
            (Some(Glyph::Track), vec![Glyph::Page])
        );
        assert_eq!(compact(Live::default()), (None, vec![]));
    }

    #[test]
    fn every_other_live_thing_keeps_its_sign_in_the_compact_capsule() {
        let all = Live {
            recording: true,
            page: true,
            other_page: true,
            media: true,
            agents: true,
            keep_awake: true,
            assistant: None,
        };
        assert_eq!(
            compact(all),
            (
                Some(Glyph::Track),
                vec![
                    Glyph::Rec,
                    Glyph::Page,
                    Glyph::OtherPage,
                    Glyph::Agent,
                    Glyph::Cup
                ]
            )
        );
        // Without a song the first that is not a page's sign leads.
        assert_eq!(
            compact(Live {
                media: false,
                ..all
            }),
            (
                Some(Glyph::Rec),
                vec![Glyph::Page, Glyph::OtherPage, Glyph::Agent, Glyph::Cup]
            )
        );
    }

    #[test]
    fn a_click_opens_the_page_of_the_side_it_was_on() {
        let page = |kind| match kind {
            Kind::Page => Some("timer"),
            Kind::Media => Some("music"),
            Kind::Agents => Some("agents"),
            _ => None,
        };
        let sides = |live: Live| (live.page_at(false, page), live.page_at(true, page));
        let song = Live {
            media: true,
            ..Live::default()
        };
        let timer = Live {
            page: true,
            ..Live::default()
        };
        assert_eq!(
            sides(Live { page: true, ..song }),
            (Some("music"), Some("timer"))
        );
        assert_eq!(
            sides(Live {
                agents: true,
                ..song
            }),
            (Some("music"), Some("agents"))
        );
        // With one thing on, both sides are it.
        assert_eq!(sides(song), (Some("music"), Some("music")));
        assert_eq!(sides(timer), (Some("timer"), Some("timer")));
        // A recording has no page: the next thing on its side has.
        assert_eq!(
            sides(Live {
                recording: true,
                page: true,
                ..song
            }),
            (Some("music"), Some("timer"))
        );
        assert_eq!(
            sides(Live {
                keep_awake: true,
                ..Live::default()
            }),
            (None, None)
        );
        assert_eq!(sides(Live::default()), (None, None));
    }

    #[test]
    fn a_hold_needs_no_beat() {
        let hold = Live {
            keep_awake: true,
            ..Live::default()
        };
        assert!(!hold.needs_beat());
        assert_eq!(hold.slots().lead, Some(Glyph::Cup));
    }

    fn say(words: &str, act: Option<Act>) -> Option<Say> {
        Some(Say {
            words: words.to_owned(),
            act,
        })
    }

    fn everything(kind: Kind) -> Option<Say> {
        match kind {
            Kind::Recording => say("Recording · 1:23", Some(Act::StopRecording)),
            Kind::Page => say("Tea · 12m", Some(Act::PauseTimer)),
            Kind::OtherPage => say("ubuntu.iso · 12.4 MB", None),
            Kind::Media => say("Band – Song", Some(Act::Skip)),
            Kind::Agents => say("2 agents working", None),
            Kind::KeepAwake => say("Keeping awake · 5 min", None),
            Kind::Assistant => say("Ada", None),
        }
    }

    fn words(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|line| line.say.words.as_str()).collect()
    }

    #[test]
    fn the_words_match_the_lead_sign_and_the_song_is_named_while_an_agent_works() {
        // A timer, music and an agent: the case where the strip said "2 agents working" under the timer's sign.
        let live = Live {
            page: true,
            media: true,
            agents: true,
            ..Live::default()
        };
        let strip = strip(live.lines(everything), None, true);
        assert_eq!(live.slots().lead, Some(Glyph::App));
        assert_eq!(strip.words, "Band – Song");
        assert_eq!(strip.act, Some(Act::Skip));
        assert_eq!(words(&strip.rows), ["Tea · 12m", "2 agents working"]);
        assert_eq!(strip.rows[0].say.act, Some(Act::PauseTimer));
    }

    #[test]
    fn a_lead_with_no_words_of_its_own_is_still_the_one_the_strip_names() {
        let live = Live {
            media: true,
            agents: true,
            keep_awake: true,
            ..Live::default()
        };
        let silent = |kind| match kind {
            Kind::Media | Kind::KeepAwake => None,
            other => everything(other),
        };
        let strip = strip(live.lines(silent), None, true);
        assert_eq!(strip.words, "Playing");
        assert_eq!(strip.act, None);
        // One that is not the lead just has no line.
        assert_eq!(words(&strip.rows), ["2 agents working"]);
    }

    #[test]
    fn every_live_thing_has_a_line_in_the_order_of_the_signs() {
        let all = Live {
            recording: true,
            page: true,
            other_page: true,
            media: true,
            agents: true,
            keep_awake: true,
            assistant: None,
        };
        let strip = strip(all.lines(everything), None, false);
        assert_eq!(strip.words, "Band – Song");
        assert_eq!(strip.act, Some(Act::Skip));
        assert!(!strip.middle);
        assert_eq!(
            words(&strip.rows),
            [
                "Recording · 1:23",
                "Tea · 12m",
                "ubuntu.iso · 12.4 MB",
                "2 agents working",
                "Keeping awake · 5 min"
            ]
        );
    }

    #[test]
    fn a_pages_words_are_cut_in_the_middle_so_the_number_stays() {
        let download = Live {
            page: true,
            ..Live::default()
        };
        assert!(strip(download.lines(everything), None, true).middle);
        assert!(Kind::OtherPage.cut_in_the_middle());
        assert!(!Kind::Media.cut_in_the_middle());
    }

    #[test]
    fn a_notice_takes_the_top_line_and_the_live_things_come_under_it_on_hover_only() {
        let live = Live {
            page: true,
            media: true,
            ..Live::default()
        };
        let hovered = strip(live.lines(everything), Some("Claude finished"), true);
        assert_eq!(
            (hovered.words.as_str(), hovered.act),
            ("Claude finished", None)
        );
        assert_eq!(words(&hovered.rows), ["Band – Song", "Tea · 12m"]);
        let away = strip(live.lines(everything), Some("Claude finished"), false);
        assert_eq!(away.words, "Claude finished");
        assert!(away.rows.is_empty());
    }

    #[test]
    fn nothing_live_and_no_notice_is_an_empty_strip() {
        assert_eq!(
            strip(Live::default().lines(everything), None, true),
            Strip::default()
        );
    }

    #[test]
    fn each_action_has_a_word_for_its_button() {
        let all = [
            Act::PauseTimer,
            Act::ResumeTimer,
            Act::StopStopwatch,
            Act::StopRecording,
            Act::Skip,
        ];
        assert_eq!(
            all.map(Act::label),
            ["Pause", "Resume", "Stop", "Stop", "Skip"]
        );
    }
}

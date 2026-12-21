//! The Island while a full-screen window covers the screen: it is out of sight (a video is not to be written on), and
//! only a thin strip at the top centre listens. The pointer there, or a request to open the card (a shortcut, the bus),
//! brings it back; it goes again once it is at rest and the pointer is away. No clock: it follows what it is told.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cover {
    fullscreen: bool,
    revealed: bool,
}

impl Cover {
    /// A full-screen window took the screen, or gave it back (the Island is then there as before).
    pub fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
        if !on {
            self.revealed = false;
        }
    }

    /// The person asked for the Island (the pointer at the top, a click, the card from a shortcut). Notices and banners do
    /// not: they wait.
    pub fn reveal(&mut self) {
        self.revealed = self.fullscreen;
    }

    /// The Island is at rest with the pointer away: it has nothing to be revealed for.
    pub fn settle(&mut self, at_rest: bool, pointer_in: bool) {
        if at_rest && !pointer_in {
            self.revealed = false;
        }
    }

    /// The Island is out of sight.
    pub fn covered(&self) -> bool {
        self.fullscreen && !self.revealed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_covered_until_a_window_takes_the_screen() {
        let mut cover = Cover::default();
        assert!(!cover.covered());
        cover.reveal();
        assert!(!cover.covered());
        cover.set_fullscreen(true);
        assert!(cover.covered());
        cover.set_fullscreen(false);
        assert!(!cover.covered());
    }

    #[test]
    fn the_pointer_at_the_top_brings_it_back_and_leaving_hides_it_again() {
        let mut cover = Cover::default();
        cover.set_fullscreen(true);
        cover.reveal();
        assert!(!cover.covered());
        // The strip it showed is still on, or the pointer is still there: it stays.
        cover.settle(false, false);
        cover.settle(true, true);
        assert!(!cover.covered());
        cover.settle(true, false);
        assert!(cover.covered());
    }

    #[test]
    fn an_open_card_stays_when_the_screen_is_covered_and_goes_once_it_closes() {
        let mut cover = Cover::default();
        cover.set_fullscreen(true);
        cover.reveal();
        // The card is open (not at rest) while the video starts: it is not taken from under the pointer.
        cover.settle(false, false);
        assert!(!cover.covered());
        cover.settle(true, false);
        assert!(cover.covered());
    }

    #[test]
    fn leaving_full_screen_clears_what_was_revealed() {
        let mut cover = Cover::default();
        cover.set_fullscreen(true);
        cover.reveal();
        cover.set_fullscreen(false);
        cover.set_fullscreen(true);
        assert!(cover.covered());
    }
}

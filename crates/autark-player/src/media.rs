//! Playback through GStreamer (see `csrc/play_shim.c`): open a URI, play, pause, seek, and take the newest picture
//! as packed BGRx. Used from one thread, the one that draws, which is woken when there is something to take: a
//! picture whose time has come, or something the pipeline said. Paused, nothing wakes it.

use std::ffi::{CString, c_char, c_int, c_longlong, c_void};

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn player_new(uri: *const c_char, err: *mut c_char, errlen: usize) -> *mut Raw;
    fn player_play(player: *mut Raw, playing: c_int);
    fn player_poll(player: *mut Raw, err: *mut c_char, errlen: usize) -> c_int;
    fn player_position_ms(player: *mut Raw) -> c_longlong;
    fn player_duration_ms(player: *mut Raw) -> c_longlong;
    fn player_seek_ms(player: *mut Raw, ms: c_longlong);
    fn player_volume(player: *mut Raw, volume: f64, mute: c_int);
    fn player_frame(
        player: *mut Raw,
        dst: *mut u8,
        cap: usize,
        w: *mut c_int,
        h: *mut c_int,
    ) -> c_int;
    fn player_free(player: *mut Raw);
    fn player_watch(
        player: *mut Raw,
        woken: extern "C" fn(*mut c_void),
        data: *mut c_void,
        done: extern "C" fn(*mut c_void),
    );
}

/// What the player calls when it is woken.
type Woken = Box<dyn FnMut()>;

extern "C" fn call_woken(data: *mut c_void) {
    // SAFETY: `data` is the `Box<Woken>` given to `player_watch`, alive until `drop_woken`; GLib never runs a source's
    // call inside another call of the same source, so this is the only reference while it runs.
    let woken = unsafe { &mut *data.cast::<Woken>() };
    woken();
}

extern "C" fn drop_woken(data: *mut c_void) {
    // SAFETY: called once, by GLib, when nothing will call `call_woken` again.
    drop(unsafe { Box::from_raw(data.cast::<Woken>()) });
}

/// What the pipeline has to say.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// It played to the end.
    Ended,
    Failed(String),
    /// Prerolled: the duration is known and the first picture is there.
    Ready,
}

pub struct Player {
    raw: *mut Raw,
    pixels: Vec<u8>,
    size: (u32, u32),
}

/// Text a C function wrote into a buffer.
fn text(buffer: &[u8]) -> String {
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

impl Player {
    /// Opens `uri` paused, on its first picture. `woken` is called from the main loop whenever there may be a
    /// picture to take ([`frame`](Self::frame)) or something to hear ([`poll`](Self::poll)); never while it is in a
    /// call of its own, as it runs from the main loop, not from GStreamer's threads.
    pub fn open(uri: &str, woken: impl FnMut() + 'static) -> Result<Self, String> {
        let uri = CString::new(uri).map_err(|_| "the address has a null byte in it".to_owned())?;
        let mut error = [0u8; 256];
        // SAFETY: `uri` is a C string and `error` is as long as the length says.
        let raw = unsafe { player_new(uri.as_ptr(), error.as_mut_ptr().cast(), error.len()) };
        if raw.is_null() {
            return Err(text(&error));
        }
        let woken: Box<Woken> = Box::new(Box::new(woken));
        // SAFETY: `raw` is live; the shim owns the box from here and gives it back to `drop_woken` once.
        unsafe { player_watch(raw, call_woken, Box::into_raw(woken).cast(), drop_woken) };
        Ok(Self {
            raw,
            pixels: Vec::new(),
            size: (0, 0),
        })
    }

    pub fn play(&mut self, playing: bool) {
        // SAFETY: `raw` is live until `drop`.
        unsafe { player_play(self.raw, c_int::from(playing)) }
    }

    /// The next thing the pipeline said, if it said anything.
    pub fn poll(&mut self) -> Option<Event> {
        let mut error = [0u8; 512];
        // SAFETY: as in `open`.
        match unsafe { player_poll(self.raw, error.as_mut_ptr().cast(), error.len()) } {
            1 => Some(Event::Ended),
            2 => Some(Event::Failed(text(&error))),
            3 => Some(Event::Ready),
            _ => None,
        }
    }

    pub fn position_ms(&self) -> Option<i64> {
        // SAFETY: `raw` is live until `drop`.
        Some(unsafe { player_position_ms(self.raw) }).filter(|ms| *ms >= 0)
    }

    pub fn duration_ms(&self) -> Option<i64> {
        // SAFETY: as above.
        Some(unsafe { player_duration_ms(self.raw) }).filter(|ms| *ms > 0)
    }

    pub fn seek_ms(&mut self, ms: i64) {
        // SAFETY: as above.
        unsafe { player_seek_ms(self.raw, ms) }
    }

    /// `volume` is 0 to 1.
    pub fn set_volume(&mut self, volume: f64, mute: bool) {
        // SAFETY: as above.
        unsafe { player_volume(self.raw, volume, c_int::from(mute)) }
    }

    /// Takes the newest picture if there's a new one: its width and height, with the pixels in `pixels`.
    pub fn frame(&mut self) -> Option<(u32, u32)> {
        loop {
            let (mut w, mut h): (c_int, c_int) = (0, 0);
            // SAFETY: `pixels` is as long as `capacity` says; the C side writes no more.
            let status = unsafe {
                player_frame(
                    self.raw,
                    self.pixels.as_mut_ptr(),
                    self.pixels.len(),
                    &mut w,
                    &mut h,
                )
            };
            match status {
                1 => {
                    self.size = (w as u32, h as u32);
                    return Some(self.size);
                }
                // Too small for this size: the shim keeps the picture, so make room and take it.
                -1 => self.pixels.resize(w as usize * h as usize * 4, 0),
                _ => return None,
            }
        }
    }

    /// The last picture `frame` took, packed BGRx.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels[..self.size.0 as usize * self.size.1 as usize * 4]
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `player_new` and is freed once. Dropped from inside its own `woken` (a failure
        // closes the player), GLib lets go of the closure only once that call has returned.
        unsafe { player_free(self.raw) }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gtk::glib;

    use super::*;

    /// Runs the default main loop for `ms`, or until `done`.
    fn run(ms: u64, done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end && !done() {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A second of a 30 fps clip: it wakes the main loop for each picture while playing, not at all while paused, and
    /// can be dropped from inside its own wake.
    #[test]
    #[ignore = "needs ffmpeg and GStreamer's vp8 decoder"]
    fn it_wakes_for_each_picture_and_sleeps_while_paused() {
        let dir = std::env::temp_dir().join(format!("autark-player-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.webm");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x90:rate=30",
                "-t",
                "3",
            ])
            .args(["-c:v", "libvpx"])
            .arg(&clip)
            .status()
            .expect("ffmpeg");
        assert!(made.success());
        let uri = format!("file://{}", clip.display());

        let wakes = Rc::new(Cell::new(0));
        let player: Rc<RefCell<Option<Player>>> = Rc::default();
        let pictures = Rc::new(Cell::new(0));
        let ready = Rc::new(Cell::new(false));
        let woken = {
            let (wakes, player, pictures, ready) = (
                wakes.clone(),
                player.clone(),
                pictures.clone(),
                ready.clone(),
            );
            move || {
                wakes.set(wakes.get() + 1);
                let mut player = player.borrow_mut();
                let Some(player) = player.as_mut() else {
                    return;
                };
                while let Some(event) = player.poll() {
                    if event == Event::Ready {
                        ready.set(true);
                    }
                }
                if player.frame().is_some() {
                    pictures.set(pictures.get() + 1);
                }
            }
        };
        *player.borrow_mut() = Some(Player::open(&uri, woken).expect("opens"));
        run(3000, || ready.get());
        assert!(ready.get(), "prerolled");
        assert_eq!(pictures.get(), 1, "the first picture, paused");

        player.borrow_mut().as_mut().unwrap().play(true);
        let before = pictures.get();
        run(1000, || false);
        let played = pictures.get() - before;
        assert!(
            (24..=33).contains(&played),
            "about 30 pictures in a second, got {played}"
        );

        player.borrow_mut().as_mut().unwrap().play(false);
        run(300, || false);
        let (wakes_paused, pictures_paused) = (wakes.get(), pictures.get());
        run(1000, || false);
        assert_eq!(wakes.get(), wakes_paused, "nothing wakes while paused");
        assert_eq!(pictures.get(), pictures_paused);

        // Dropped from inside its own wake: a seek wakes it, and the wake lets go of the player.
        let dropper: Rc<RefCell<Option<Player>>> = Rc::default();
        let dropped = Rc::new(Cell::new(false));
        let woken = {
            let (dropper, dropped) = (dropper.clone(), dropped.clone());
            move || {
                if let Ok(mut slot) = dropper.try_borrow_mut()
                    && slot.take().is_some()
                {
                    dropped.set(true);
                }
            }
        };
        *dropper.borrow_mut() = Some(Player::open(&uri, woken).expect("opens"));
        run(3000, || dropped.get());
        assert!(dropped.get(), "dropped from inside its own wake");
        run(200, || false);

        player.borrow_mut().take();
        run(100, || false);
        std::fs::remove_dir_all(&dir).ok();
    }
}

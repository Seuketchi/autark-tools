//! A stand-in media player for measuring the island's sound wave without a real one: it owns
//! `org.mpris.MediaPlayer2.fake` on the session bus and says it is playing a track (`fake_mpris --private-bus`), or that
//! it is paused (`fake_mpris --private-bus paused`). Its root says `DesktopEntry` `fake-player`, so the notch looks that
//! icon up. `full` gives the track lyrics (`xesam:asText`) and the player a list of tracks (the `TrackList` interface), and
//! `second` makes another player, `org.mpris.MediaPlayer2.fake2` ("Second Player"), so that there are two to choose
//! between. `stuck` makes the player ("Mozilla Firefox") take writes of `Volume` and keep its volume, 1.0, as a browser's
//! does. `odd` gives it data no player should send (an endless `Rate`, a track as long as an `i64` allows, a very long
//! title), to see that the bar takes it. It touches nothing else. It runs only on a private bus (`dbus-run-session`) and refuses the live session's,
//! where the real bar would show a player that is not there.

use std::collections::HashMap;

use zbus::{ObjectPath, OwnedVariant as OwnedValue, Variant as Value};

struct Root {
    identity: &'static str,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    #[zbus(property)]
    fn identity(&self) -> String {
        self.identity.into()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        "fake-player".into()
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
}

struct Player {
    playing: bool,
    /// `file://` URL of the cover, which `main` writes.
    art: String,
    volume: f64,
    lyrics: bool,
    shuffle: bool,
    /// Odd data: an endless `Rate`, a track as long as an `i64` allows, and a very long title.
    odd: bool,
    /// Takes a write of `Volume` and keeps the volume it had, as a browser's player does.
    stuck: bool,
}

/// The titles of the list `full` gives the player; the first is the one that plays.
const TRACKS: [&str; 4] = ["Fake Song", "Second Wind", "Third Rail", "Fourth Wall"];

fn track_path(n: usize) -> ObjectPath<'static> {
    ObjectPath::try_from(format!("/org/fake/track/{}", n + 1)).expect("a valid path")
}

/// The `TrackList` interface: the list, and the metadata of its tracks.
struct List;

#[zbus::interface(name = "org.mpris.MediaPlayer2.TrackList")]
impl List {
    #[zbus(property)]
    fn tracks(&self) -> Vec<ObjectPath<'static>> {
        (0..TRACKS.len()).map(track_path).collect()
    }

    #[zbus(property)]
    fn can_edit_tracks(&self) -> bool {
        false
    }

    fn get_tracks_metadata(&self, tracks: Vec<ObjectPath<'_>>) -> Vec<HashMap<String, OwnedValue>> {
        let owned = |value: Value<'_>| OwnedValue::try_from(value).expect("a value without fds");
        tracks
            .iter()
            .filter_map(|path| (0..TRACKS.len()).find(|n| track_path(*n).as_str() == path.as_str()))
            .map(|n| {
                HashMap::from([
                    (
                        "mpris:trackid".to_owned(),
                        owned(Value::from(track_path(n))),
                    ),
                    ("xesam:title".to_owned(), owned(Value::from(TRACKS[n]))),
                ])
            })
            .collect()
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play_pause(&self) {}
    fn next(&self) {}
    fn previous(&self) {}

    #[zbus(property)]
    fn playback_status(&self) -> String {
        if self.playing { "Playing" } else { "Paused" }.into()
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let owned = |value: Value<'_>| OwnedValue::try_from(value).expect("a value without fds");
        let mut map = HashMap::from([
            (
                "mpris:trackid".to_owned(),
                owned(Value::from(ObjectPath::from_static_str_unchecked(
                    "/org/fake/track/1",
                ))),
            ),
            (
                "xesam:title".to_owned(),
                owned(Value::from(if self.odd {
                    "Fake Song ".repeat(500)
                } else {
                    "Fake Song".to_owned()
                })),
            ),
            ("xesam:album".to_owned(), owned(Value::from("Fake Album"))),
            (
                "mpris:artUrl".to_owned(),
                owned(Value::from(self.art.clone())),
            ),
            (
                "xesam:artist".to_owned(),
                owned(Value::from(vec!["Fake Band".to_owned()])),
            ),
            (
                "mpris:length".to_owned(),
                owned(Value::from(if self.odd {
                    i64::MAX
                } else {
                    200_000_000_i64
                })),
            ),
        ]);
        if self.lyrics {
            map.insert(
                "xesam:asText".to_owned(),
                owned(Value::from(
                    "Glass on the water, a quiet town\nLights come on as the sun goes down\nNobody hurries, nobody waits\nWe leave the window open and let in the weather",
                )),
            );
        }
        map
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.volume
    }

    #[zbus(property)]
    fn set_volume(&mut self, volume: f64) {
        if !self.stuck {
            self.volume = volume;
        }
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, shuffle: bool) {
        self.shuffle = shuffle;
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        if self.odd { f64::INFINITY } else { 1.0 }
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        0
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }
}

#[path = "fake/guard.rs"]
mod guard;

/// A 1000 x 800 PNG gradient (a cover bigger than the card, and not square), written by hand (stored deflate): a cover for the card, without an image library.
fn cover_png() -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in bytes {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    const W: usize = 1000;
    const H: usize = 800;
    let mut raw = Vec::new();
    for y in 0..H {
        raw.push(0);
        for x in 0..W {
            raw.extend([(x * 255 / W) as u8, (y * 255 / H) as u8, 200]);
        }
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        z.push(u8::from(blocks.peek().is_none()));
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend(block);
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = (W as u32).to_be_bytes().to_vec();
    header.extend((H as u32).to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn main() {
    let args = guard::private_bus_only("fake_mpris", "org.mpris.MediaPlayer2.fake");
    let has = |word: &str| args.iter().any(|a| a == word);
    let second = has("second");
    let stuck = has("stuck");
    let odd = has("odd");
    let playing = !has("paused") && !second;
    let (name, identity) = if second {
        ("org.mpris.MediaPlayer2.fake2", "Second Player")
    } else if stuck {
        ("org.mpris.MediaPlayer2.fake", "Mozilla Firefox")
    } else {
        ("org.mpris.MediaPlayer2.fake", "Fake Player")
    };
    let (lyrics, list) = (has("full") && !second, has("full") && !second);
    let cover = std::env::temp_dir().join(format!("fake_mpris_cover_{}.png", std::process::id()));
    let art = match std::fs::write(&cover, cover_png()) {
        Ok(()) => format!("file://{}", cover.display()),
        Err(_) => String::new(),
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let mut builder = zbus::connection::Builder::session()
            .name(name)
            .serve_at("/org/mpris/MediaPlayer2", Root { identity })
            .serve_at(
                "/org/mpris/MediaPlayer2",
                Player {
                    playing,
                    art,
                    volume: if stuck { 1.0 } else { 0.6 },
                    lyrics,
                    shuffle: false,
                    stuck,
                    odd,
                },
            );
        if list {
            builder = builder.serve_at("/org/mpris/MediaPlayer2", List);
        }
        let _connection = builder.build().await?;
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_mpris: {error}");
        std::process::exit(1);
    }
}

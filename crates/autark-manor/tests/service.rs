//! The service against a fake wall on this computer and a fake accounts service, on a private `dbus-daemon`.
//! Everything here is made up; nothing reaches your own bus, keyring or files, or any real wall.

use std::io::{BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_io::{Timer, block_on};
use autark_accounts::model::manor;
use autark_manor::client::ManorProxy;
use autark_manor::model::{Snapshot, State};
use autark_manor::service::{self, Config};
use futures_util::StreamExt;
use zbus::object_server::SignalEmitter;

const TOKEN: &str = "fixture-token-not-real";

/// A reply in the wall's shape, with things in it that a tile has no use for.
const SUMMARY: &str = r#"{"at": 1766400000,
  "calendar": [{"date":"2026-12-22","time":"14:30","end":"15:00","title":"Dentist","allday":false,"notes":"private-note"},
               {"date":"2026-12-23","time":null,"end":null,"title":"Holiday","allday":true}],
  "chores": {"list": [{"title":"Dishes","done":false,"who":"Ada","due":"today","history":["private-note"]}],
             "done": 2, "total": 3},
  "groceries": ["Rice", {"name":"Eggs","checked":true,"qty":12}],
  "meal": {"day":"Mon","dinner":"Adobo"},
  "fridge": {"running":true,"duty":0.42,"kwh_day":1.1,"harder_pct":12,"use_soon":null},
  "power": {"watts":143.0,"at":1766399990,"peak_w":310.0,"peak_at":1766370000,
            "hourly_w":[40,41,42,43,44,45,46,47,48,49,50,51,52,null,null,null,null,null,null,null,null,null,null,null]},
  "money": {"balance": "money-7777.77"},
  "approvals": [{"what":"approval-pay-rent"}],
  "stale": false}"#;

#[derive(Clone)]
enum Answer {
    Reply(u16, String),
    /// The summary for this token, 401 for any other.
    Only(&'static str),
    /// Closes the connection without a word.
    HangUp,
    /// Keeps the connection open and says nothing.
    Silence,
    /// Each path its own status and body; 404 for any other.
    Pages(Vec<(&'static str, u16, String)>),
}

#[derive(Clone)]
struct Wall {
    address: String,
    answer: Arc<Mutex<Answer>>,
    /// The head of every request.
    requests: Arc<Mutex<Vec<String>>>,
    /// A path whose reply comes only after a while.
    slow: Arc<Mutex<Option<(&'static str, Duration)>>>,
}

impl Wall {
    fn start() -> Wall {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let wall = Wall {
            address: format!("http://{}", listener.local_addr().unwrap()),
            answer: Arc::new(Mutex::new(Answer::Reply(200, SUMMARY.to_owned()))),
            requests: Arc::default(),
            slow: Arc::default(),
        };
        let serving = wall.clone();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                serving.serve(stream.unwrap(), &mut held);
            }
        });
        wall
    }

    fn serve(&self, mut stream: TcpStream, held: &mut Vec<TcpStream>) {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
            head.push(byte[0]);
        }
        self.requests
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&head).into_owned());
        let mut answer = self.answer.lock().unwrap().clone();
        if let Answer::Pages(pages) = answer {
            let head = String::from_utf8_lossy(&head);
            let asked = path(&head);
            answer = pages.into_iter().find(|(path, ..)| *path == asked).map_or(
                Answer::Reply(404, "not found".to_owned()),
                |(_, status, body)| match status {
                    0 => Answer::Silence,
                    _ => Answer::Reply(status, body),
                },
            );
        }
        if let Answer::Only(token) = answer {
            answer = if sent(&head, token) {
                Answer::Reply(200, SUMMARY.to_owned())
            } else {
                Answer::Reply(401, "{}".to_owned())
            };
        }
        match answer {
            Answer::Reply(status, body) => {
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Location: http://127.0.0.1:1/\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let slow = *self.slow.lock().unwrap();
                let wait = slow
                    .filter(|(slow, _)| path(&String::from_utf8_lossy(&head)) == *slow)
                    .map(|(_, wait)| wait);
                // On a thread of its own when late, so the other requests are served meanwhile.
                let mut send = move || {
                    std::thread::sleep(wait.unwrap_or_default());
                    let _ = stream.write_all(reply.as_bytes());
                };
                match wait {
                    Some(_) => drop(std::thread::spawn(send)),
                    None => send(),
                }
            }
            Answer::Only(_) | Answer::Pages(_) | Answer::HangUp => {}
            Answer::Silence => held.push(stream),
        }
    }

    fn says(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }

    fn asked(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// How often `wanted` has been asked for.
    fn asked_for(&self, wanted: &str) -> usize {
        let requests = self.requests.lock().unwrap();
        requests.iter().filter(|head| path(head) == wanted).count()
    }
}

/// The path, with its query, of the request with this head.
fn path(head: &str) -> &str {
    head.split(' ').nth(1).unwrap_or_default()
}

/// What a wall without `/manor/summary` is asked for.
const PAGES: [&str; 5] = [
    "/alfred",
    "/kitchen/plan",
    "/fridge/summary",
    "/plug/history?h=1",
    "/plug/history?h=24",
];

/// The recorded pages of such a wall, with its events still to come and its plug's log ending now.
fn old_pages() -> Vec<(&'static str, u16, String)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let log = format!(r#"{{"points":[[{now},61.5]]}}"#);
    let board = include_str!("fixtures/alfred.json")
        .replace("\"2026-", "\"2099-")
        // The one that is over stays over.
        .replace("2099-12-21", "2000-12-21");
    [
        board,
        include_str!("fixtures/kitchen-plan.json").to_owned(),
        include_str!("fixtures/fridge-summary.json").to_owned(),
        log.clone(),
        log,
    ]
    .into_iter()
    .zip(PAGES)
    .map(|(body, path)| (path, 200, body))
    .collect()
}

/// `old_pages` with the reply at `path` changed.
fn old_pages_but(path: &str, status: u16, body: &str) -> Answer {
    let mut pages = old_pages();
    let page = pages.iter_mut().find(|page| page.0 == path).unwrap();
    (page.1, page.2) = (status, body.to_owned());
    Answer::Pages(pages)
}

/// Whether the request with this head carried `token`.
fn sent(head: impl AsRef<[u8]>, token: &str) -> bool {
    String::from_utf8_lossy(head.as_ref())
        .to_lowercase()
        .contains(&format!("\r\nx-wall-token: {token}\r\n"))
}

/// The accounts service as the manor service meets it.
#[derive(Clone, Default)]
struct Accounts {
    /// The manor account's address; none is no account.
    address: Arc<Mutex<Option<String>>>,
    /// What the keyring says instead of giving the token.
    keyring: Arc<Mutex<Option<&'static str>>>,
    /// The saved token; none is `TOKEN`.
    token: Arc<Mutex<Option<&'static str>>>,
    asked_for_token: Arc<AtomicUsize>,
    /// accounts.toml can't be read.
    unreadable: Arc<std::sync::atomic::AtomicBool>,
}

#[zbus::interface(name = "org.autark.Accounts1")]
impl Accounts {
    fn list(&self) -> zbus::fdo::Result<String> {
        if self.unreadable.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed(
                "Your accounts can't be read. accounts.toml: line 2: expected a value".to_owned(),
            ));
        }
        let accounts: Vec<_> = self
            .address
            .lock()
            .unwrap()
            .iter()
            .map(|address| {
                let mut account = manor("https://wall.example.org", true).unwrap();
                account.id = "wall-manor".to_owned();
                account.url.clone_from(address);
                account
            })
            .collect();
        Ok(serde_json::to_string(&accounts).unwrap())
    }

    fn credentials(&self, _id: String) -> zbus::fdo::Result<(String, String, String)> {
        self.asked_for_token.fetch_add(1, Ordering::SeqCst);
        if let Some(why) = *self.keyring.lock().unwrap() {
            return Err(zbus::fdo::Error::Failed(why.to_owned()));
        }
        let token = self.token.lock().unwrap().unwrap_or(TOKEN);
        Ok(("token".to_owned(), String::new(), token.to_owned()))
    }

    #[zbus(signal)]
    async fn accounts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Puts the fake accounts service on the bus.
fn serve_accounts(address: &str, accounts: &Accounts) -> zbus::Connection {
    block_on(
        zbus::connection::Builder::address(address)
            .name("org.autark.Accounts1")
            .serve_at("/org/autark/Accounts1", accounts.clone())
            .build(),
    )
    .unwrap()
}

/// A private bus with the fake accounts service on it, a fake wall, and a folder. The bus has no service folders,
/// so nothing installed on this computer can be started on it.
struct World {
    folder: PathBuf,
    bus: Child,
    address: String,
    wall: Wall,
    accounts: Accounts,
    accounts_connection: Mutex<zbus::Connection>,
}

impl World {
    fn start(name: &str) -> Option<World> {
        let folder = std::env::temp_dir().join(format!("manor-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let config = folder.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
                 <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                folder.display()
            ),
        )
        .unwrap();
        let mut bus = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut address = String::new();
        std::io::BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        assert!(!address.is_empty(), "the private bus didn't start");
        let wall = Wall::start();
        let accounts = Accounts::default();
        *accounts.address.lock().unwrap() = Some(wall.address.clone());
        let connection = serve_accounts(&address, &accounts);
        Some(World {
            folder,
            bus,
            address,
            wall,
            accounts,
            accounts_connection: Mutex::new(connection),
        })
    }

    /// The accounts service says something changed.
    async fn accounts_changed(&self) {
        let connection = self.accounts_connection.lock().unwrap().clone();
        let served = connection
            .object_server()
            .interface::<_, Accounts>("/org/autark/Accounts1")
            .await
            .unwrap();
        Accounts::accounts_changed(served.signal_emitter())
            .await
            .unwrap();
    }

    /// The accounts service goes and another takes its place.
    fn restart_accounts(&self) {
        let mut connection = self.accounts_connection.lock().unwrap();
        block_on(connection.clone().close()).unwrap();
        *connection = serve_accounts(&self.address, &self.accounts);
    }

    fn connect(&self) -> zbus::Connection {
        block_on(zbus::connection::Builder::address(self.address.as_str()).build()).unwrap()
    }

    fn state_file(&self) -> PathBuf {
        self.folder.join("state/autark/manor.json")
    }

    /// Short waits, so the tests are quick.
    fn config(&self) -> Config {
        Config {
            interval: Duration::from_millis(150),
            timeout: Duration::from_millis(500),
            first_retry: Duration::from_millis(50),
            longest_retry: Duration::from_millis(300),
            recheck: Duration::from_secs(60),
            state_file: self.state_file(),
            https_only: false,
        }
    }

    /// The service, running on a thread of its own until the returned connection is closed.
    fn serve(&self, config: Config) -> Service {
        let connection = self.connect();
        let served = connection.clone();
        let thread = std::thread::spawn(move || block_on(service::run(served, config)));
        let client = self.connect();
        block_on(async {
            let bus = zbus::fdo::DBusProxy::new(&client).await.unwrap();
            let name = zbus::names::BusName::try_from(service::NAME).unwrap();
            until("the service starts", async || {
                bus.name_has_owner(name.clone()).await.unwrap()
            })
            .await;
        });
        Service { connection, thread }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

struct Service {
    connection: zbus::Connection,
    thread: std::thread::JoinHandle<Result<(), String>>,
}

impl Service {
    /// Closes the service's connection: it must then end by itself.
    fn stop(self) {
        block_on(self.connection.close()).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !self.thread.is_finished() {
            assert!(Instant::now() < end, "the service outlived its bus");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.thread.join().unwrap().unwrap();
    }
}

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done().await {
        assert!(Instant::now() < end, "gave up waiting until {what}");
        Timer::after(Duration::from_millis(10)).await;
    }
}

async fn pause(milliseconds: u64) {
    Timer::after(Duration::from_millis(milliseconds)).await;
}

async fn snapshot(manor: &ManorProxy<'_>) -> Snapshot {
    serde_json::from_str(&manor.snapshot().await.unwrap()).unwrap()
}

async fn reaches(manor: &ManorProxy<'_>, state: State) -> Snapshot {
    until(&format!("the state is {state:?}"), async || {
        snapshot(manor).await.state == state
    })
    .await;
    snapshot(manor).await
}

macro_rules! world {
    ($name:literal) => {
        match World::start($name) {
            Some(world) => world,
            None => {
                eprintln!("skipped: no dbus-daemon to run a private bus");
                return;
            }
        }
    };
}

#[test]
fn a_watched_manor_gives_a_trimmed_snapshot_and_money_is_never_on_disk() {
    let world = world!("trimmed");
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        let mut changes = manor.receive_changed().await.unwrap();

        // Nobody watching: the wall isn't asked, and neither is the keyring.
        pause(500).await;
        assert_eq!(snapshot(&manor).await.state, State::Waiting);
        assert_eq!(world.wall.asked(), 0);
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 0);

        manor.watch().await.unwrap();
        let shown = reaches(&manor, State::Ok).await;
        let summary = shown.summary.clone().unwrap();
        assert!(shown.as_of.unwrap() > 1_700_000_000 && shown.problem.is_empty());
        let calendar = summary.calendar.unwrap();
        assert_eq!(calendar[0].end.as_deref(), Some("15:00"));
        assert!(calendar[1].time.is_none() && calendar[1].end.is_none() && calendar[1].allday);
        let chores = summary.chores.unwrap();
        assert_eq!((chores.done, chores.total), (Some(2), Some(3)));
        assert_eq!(chores.list.unwrap()[0].who, "Ada");
        let groceries = summary.groceries.unwrap();
        assert_eq!(groceries.len(), 2);
        assert!(groceries[1].done && groceries[1].qty == "12");
        assert_eq!(summary.meal.unwrap().dinner.as_deref(), Some("Adobo"));
        assert_eq!(summary.fridge.unwrap().harder_pct, Some(12.0));
        let power = summary.power.unwrap();
        assert_eq!((power.watts, power.peak_w), (Some(143.0), Some(310.0)));
        let hourly = power.hourly_w.unwrap();
        assert_eq!(
            (hourly.len(), hourly[12], hourly[13]),
            (24, Some(52.0), None)
        );
        let signal = changes.next().await.unwrap();
        assert!(signal.args().unwrap().snapshot.contains("Dentist"));

        // The file is written again at each read; wait for the next so it is certainly there.
        let asked = world.wall.asked();
        until("it reads again", async || world.wall.asked() > asked + 1).await;
        // The token is asked for once and kept in memory.
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 1);

        let said = manor.snapshot().await.unwrap();
        let file = std::fs::read_to_string(world.state_file()).unwrap();
        for text in [&said, &file] {
            for dropped in ["money", "approval", "private-note", "7777", TOKEN] {
                assert!(!text.contains(dropped), "{dropped} in {text}");
            }
        }
        assert!(file.contains("Dentist"));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(world.state_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        // One thing is asked of the wall, and it only reads.
        for request in world.wall.requests.lock().unwrap().iter() {
            assert!(
                request.starts_with("GET /manor/summary HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(
                request
                    .to_lowercase()
                    .contains(&format!("\r\nx-wall-token: {TOKEN}\r\n")),
                "{request}"
            );
        }
    });
    service.stop();
}

#[test]
fn a_wall_without_a_summary_is_read_from_its_old_pages() {
    let world = world!("old-wall");
    world.wall.says(Answer::Pages(old_pages()));
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        let mut changes = manor.receive_changed().await.unwrap();
        manor.watch().await.unwrap();
        let shown = reaches(&manor, State::Ok).await;
        assert!(shown.problem.is_empty());
        let summary = shown.summary.unwrap();
        let calendar = summary.calendar.unwrap();
        assert_eq!(calendar.len(), 3);
        assert_eq!(calendar[0].title, "Holiday");
        let chores = summary.chores.unwrap();
        assert_eq!(chores.list.unwrap()[1].title, "Laundry");
        assert!(chores.done.is_some() && chores.total.is_some());
        assert_eq!(summary.groceries.unwrap()[0].title, "Rice");
        assert!(summary.meal.unwrap().dinner.unwrap().starts_with("Soup "));
        let fridge = summary.fridge.unwrap();
        assert_eq!((fridge.duty, fridge.running), (Some(40.0), Some(true)));
        assert_eq!(summary.power.unwrap().watts, Some(61.5));

        // The board's money and logs are nowhere: not signalled, not handed out, not on disk.
        let signal = changes.next().await.unwrap();
        let said = manor.snapshot().await.unwrap();
        until("it is on disk", async || world.state_file().exists()).await;
        let file = std::fs::read_to_string(world.state_file()).unwrap();
        for text in [signal.args().unwrap().snapshot, &said, &file] {
            for dropped in [
                "private", "987654", "ledger", "finances", "logs", "peso", TOKEN,
            ] {
                assert!(!text.contains(dropped), "{dropped} in {text}");
            }
        }

        // Read again and again, and the summary is not asked for each time. Only these are asked, to read.
        until("it reads again", async || {
            world.wall.asked_for("/alfred") >= 3
        })
        .await;
        assert_eq!(world.wall.asked_for("/manor/summary"), 1);
        for request in world.wall.requests.lock().unwrap().iter() {
            assert!(request.starts_with("GET "), "{request}");
            let asked = path(request);
            assert!(
                asked == "/manor/summary" || PAGES.contains(&asked),
                "{request}"
            );
            assert!(sent(request, TOKEN), "{request}");
        }

        // Test tries it the same way, and no token is fine.
        let wall = world.wall.address.clone();
        assert_eq!(manor.test(&wall, "").await.unwrap(), "reachable");
    });
    service.stop();
}

#[test]
fn a_page_that_fails_costs_only_its_own_tiles() {
    let world = world!("one-page");
    world.wall.says(old_pages_but("/kitchen/plan", 500, "{}"));
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        let summary = reaches(&manor, State::Ok).await.summary.unwrap();
        assert_eq!(summary.meal, None);
        assert!(summary.calendar.is_some() && summary.chores.is_some());
        assert!(summary.groceries.is_some() && summary.fridge.is_some() && summary.power.is_some());

        // A page that fails after it was read, says it failed, or never answers: its tiles stay, marked old.
        world.wall.says(Answer::Pages(old_pages()));
        until("the dinner is read", async || {
            snapshot(&manor).await.summary.unwrap().meal.is_some()
        })
        .await;
        let good = snapshot(&manor).await.summary.unwrap();
        // An "error" that says nothing is none.
        let board = old_pages()[0].2.replacen('{', r#"{"error":"","#, 1);
        world.wall.says(old_pages_but("/alfred", 200, &board));
        let asked = world.wall.asked_for("/alfred");
        until("that board is read", async || {
            world.wall.asked_for("/alfred") > asked + 1
        })
        .await;
        assert_eq!(snapshot(&manor).await.state, State::Ok);
        for (page, status, body) in [
            ("/alfred", 200, "<html>not json"),
            ("/alfred", 200, r#"{"error":"ssh timed out"}"#),
            ("/kitchen/plan", 0, ""),
            ("/fridge/summary", 500, "{}"),
        ] {
            world.wall.says(Answer::Pages(old_pages()));
            reaches(&manor, State::Ok).await;
            world.wall.says(old_pages_but(page, status, body));
            let kept = reaches(&manor, State::Stale).await.summary.unwrap();
            assert!(kept.stale, "{page}");
            assert_eq!(kept.calendar, good.calendar, "{page}");
            assert_eq!(kept.chores, good.chores, "{page}");
            assert_eq!(kept.groceries, good.groceries, "{page}");
            assert_eq!(kept.meal, good.meal, "{page}");
            assert_eq!(kept.fridge, good.fridge, "{page}");
        }
        // And so it stays on disk.
        let file = std::fs::read_to_string(world.state_file()).unwrap();
        assert!(
            file.contains("Dentist") && file.contains("\"stale\":true"),
            "{file}"
        );

        // Not one page: that is a wall that can't be read, and what was last read stays.
        for (answer, state) in [
            (Answer::HangUp, State::Offline),
            (Answer::Reply(401, "{}".to_owned()), State::Refused),
        ] {
            world.wall.says(Answer::Pages(old_pages()));
            world.accounts_changed().await;
            let read = reaches(&manor, State::Ok).await;
            world.wall.says(answer);
            assert_eq!(reaches(&manor, state).await.summary, read.summary);
        }
    });
    service.stop();
}

#[test]
fn accounts_that_cannot_be_read_are_said_to_be_and_the_manor_is_kept() {
    let world = world!("unreadable");
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        let read = reaches(&manor, State::Ok).await;

        world.accounts.unreadable.store(true, Ordering::SeqCst);
        world.accounts_changed().await;
        let shown = reaches(&manor, State::Offline).await;
        assert!(shown.problem.contains("can't be read"), "{}", shown.problem);
        assert_eq!(shown.summary, read.summary);
    });
    service.stop();
}

#[test]
fn the_board_is_waited_for_longer_than_other_pages() {
    let world = world!("slow-board");
    world.wall.says(Answer::Pages(old_pages()));
    let config = world.config();
    // More than the other pages are given, and less than three times that.
    *world.wall.slow.lock().unwrap() = Some(("/alfred", config.timeout * 8 / 5));
    let service = world.serve(config);
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        let summary = reaches(&manor, State::Ok).await.summary.unwrap();
        assert!(summary.calendar.is_some() && summary.chores.is_some());
    });
    service.stop();
}

#[test]
fn the_summary_is_waited_for_as_long_as_the_board() {
    let world = world!("slow-summary");
    let config = world.config();
    *world.wall.slow.lock().unwrap() = Some(("/manor/summary", config.timeout * 8 / 5));
    let service = world.serve(config);
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        let summary = reaches(&manor, State::Ok).await.summary.unwrap();
        assert_eq!(summary.meal.unwrap().dinner.as_deref(), Some("Adobo"));
    });
    service.stop();
}

#[test]
fn a_summary_that_appears_later_is_used() {
    let world = world!("deployed");
    world.wall.says(Answer::Pages(old_pages()));
    let mut config = world.config();
    config.recheck = Duration::from_millis(500);
    let service = world.serve(config);
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Ok).await;

        let mut pages = old_pages();
        pages.push(("/manor/summary", 200, SUMMARY.to_owned()));
        world.wall.says(Answer::Pages(pages));
        until("the summary is read", async || {
            let summary = snapshot(&manor).await.summary.unwrap();
            summary.meal.unwrap().dinner.as_deref() == Some("Adobo")
        })
        .await;
        let old = world.wall.asked_for("/alfred");
        let asked = world.wall.asked_for("/manor/summary");
        until("it reads again", async || {
            world.wall.asked_for("/manor/summary") >= asked + 2
        })
        .await;
        assert_eq!(world.wall.asked_for("/alfred"), old);
    });
    service.stop();
}

#[test]
fn another_address_is_asked_for_its_summary_at_once() {
    let world = world!("moved");
    world.wall.says(Answer::Pages(old_pages()));
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Ok).await;

        // The account's address changes, and no signal says so.
        let other = Wall::start();
        *world.accounts.address.lock().unwrap() = Some(other.address.clone());
        until("the other wall is read", async || other.asked() > 0).await;
        assert_eq!(path(&other.requests.lock().unwrap()[0]), "/manor/summary");
    });
    service.stop();
}

#[test]
fn stale_offline_and_bad_replies_keep_what_was_last_read() {
    let world = world!("states");
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Ok).await;

        let old = SUMMARY.replace("\"stale\": false", "\"stale\": true");
        world.wall.says(Answer::Reply(200, old));
        let stale = reaches(&manor, State::Stale).await;
        assert!(stale.summary.as_ref().unwrap().stale);

        let kept = |shown: &Snapshot| {
            assert_eq!(shown.summary, stale.summary);
            assert!(shown.as_of >= stale.as_of && !shown.problem.is_empty());
        };
        world.wall.says(Answer::HangUp);
        kept(&reaches(&manor, State::Offline).await);
        world
            .wall
            .says(Answer::Reply(200, "<html>not json".to_owned()));
        kept(&reaches(&manor, State::Bad).await);
        world
            .wall
            .says(Answer::Reply(500, r#"{"error":"boom"}"#.to_owned()));
        kept(&reaches(&manor, State::Offline).await);
        world
            .wall
            .says(Answer::Reply(404, r#"{"error":"no"}"#.to_owned()));
        assert!(
            reaches(&manor, State::Bad)
                .await
                .problem
                .contains("updating")
        );
        // A redirect is not followed: the token goes nowhere else.
        world.wall.says(Answer::Reply(302, String::new()));
        until("the redirect is reported", async || {
            snapshot(&manor).await.problem.contains("302")
        })
        .await;
        // A wall that takes the request and never answers is given up on.
        world.wall.says(Answer::Silence);
        until("the read times out", async || {
            let shown = snapshot(&manor).await;
            shown.state == State::Offline && shown.problem.contains("timeout")
        })
        .await;

        // Nor is more than a mebibyte read: that is a bad reply, not a wall that's gone.
        world
            .wall
            .says(Answer::Reply(200, " ".repeat((1 << 20) + 1)));
        until("the long reply is reported", async || {
            let shown = snapshot(&manor).await;
            shown.state == State::Bad && shown.problem.contains("too long")
        })
        .await;

        world.wall.says(Answer::Reply(200, SUMMARY.to_owned()));
        let back = reaches(&manor, State::Ok).await;
        assert!(back.problem.is_empty() && !back.summary.unwrap().stale);
    });
    service.stop();
}

#[test]
fn the_cache_outlives_the_service_but_not_the_account() {
    let world = world!("cache");
    let service = world.serve(world.config());
    let first = block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Ok).await
    });
    service.stop();
    world.wall.says(Answer::HangUp);
    block_on(pause(200));
    let asked = world.wall.asked();

    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        // Read back from disk, with when it was read, and nothing asked.
        let shown = snapshot(&manor).await;
        assert_eq!(
            (shown.state, &shown.summary),
            (State::Waiting, &first.summary)
        );
        assert!(shown.as_of >= first.as_of);
        assert_eq!(world.wall.asked(), asked);

        manor.watch().await.unwrap();
        let shown = reaches(&manor, State::Offline).await;
        assert_eq!(shown.summary, first.summary);

        // The account is removed: nothing of it is shown or kept, watched or not.
        manor.unwatch().await.unwrap();
        *world.accounts.address.lock().unwrap() = None;
        let shown = snapshot(&manor).await;
        assert_eq!(
            (shown.state, shown.summary, shown.as_of),
            (State::Unconfigured, None, None)
        );
        assert!(!world.state_file().exists());
    });
    service.stop();

    // A cache from another manor than the account's is dropped before anyone sees it.
    std::fs::write(
        world.state_file(),
        r#"{"address":"https://old.example.org","as_of":1,"summary":{"groceries":[{"title":"Old"}]}}"#,
    )
    .unwrap();
    *world.accounts.address.lock().unwrap() = Some(world.wall.address.clone());
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        assert_eq!(snapshot(&manor).await.summary, None);
        assert!(!world.state_file().exists());
    });
    service.stop();
}

#[test]
fn polling_stops_with_the_last_watcher() {
    let world = world!("watchers");
    let service = world.serve(world.config());
    block_on(async {
        let first = world.connect();
        let second = world.connect();
        let manor = ManorProxy::new(&first).await.unwrap();
        let other = ManorProxy::new(&second).await.unwrap();
        manor.watch().await.unwrap();
        // Watching twice is watching once: one unwatch ends it.
        manor.watch().await.unwrap();
        other.watch().await.unwrap();
        reaches(&manor, State::Ok).await;

        manor.unwatch().await.unwrap();
        let asked = world.wall.asked();
        until("the other still has it read", async || {
            world.wall.asked() > asked + 1
        })
        .await;

        // The other leaves the bus without a word.
        second.close().await.unwrap();
        pause(300).await;
        let asked = world.wall.asked();
        pause(600).await;
        assert_eq!(world.wall.asked(), asked);

        // Watching again reads at once, however long the interval.
        manor.watch().await.unwrap();
        until("it reads again", async || world.wall.asked() > asked).await;
    });
    service.stop();
}

#[test]
fn a_refused_token_or_a_locked_keyring_waits_for_a_new_watcher() {
    let world = world!("refused");
    let mut config = world.config();
    config.longest_retry = Duration::from_secs(60);
    world
        .wall
        .says(Answer::Reply(401, r#"{"error":"token"}"#.to_owned()));
    let service = world.serve(config);
    block_on(async {
        let first = world.connect();
        let manor = ManorProxy::new(&first).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Refused).await;
        pause(600).await;
        assert_eq!(world.wall.asked(), 1);

        // The keyring is locked the next time the token is wanted: asked once, not again and again.
        *world.accounts.keyring.lock().unwrap() = Some("the keyring: the keyring is locked");
        let second = world.connect();
        let other = ManorProxy::new(&second).await.unwrap();
        other.watch().await.unwrap();
        let shown = reaches(&manor, State::Locked).await;
        assert_eq!(shown.problem, "the keyring: the keyring is locked");
        pause(600).await;
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 2);
        assert_eq!(world.wall.asked(), 1);

        *world.accounts.keyring.lock().unwrap() = None;
        world.wall.says(Answer::Reply(200, SUMMARY.to_owned()));
        let third = world.connect();
        ManorProxy::new(&third)
            .await
            .unwrap()
            .watch()
            .await
            .unwrap();
        reaches(&manor, State::Ok).await;
    });
    service.stop();
}

/// Waits so long that only the accounts' signal can explain a read.
fn patient(world: &World) -> Config {
    Config {
        interval: Duration::from_secs(60),
        longest_retry: Duration::from_secs(60),
        ..world.config()
    }
}

#[test]
fn a_change_in_the_accounts_is_taken_up_while_the_same_watcher_watches() {
    let world = world!("changed");
    *world.accounts.token.lock().unwrap() = Some("first-fixture-token");
    world.wall.says(Answer::Only("second-fixture-token"));
    let service = world.serve(patient(&world));
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Refused).await;

        // The token is put right.
        *world.accounts.token.lock().unwrap() = Some("second-fixture-token");
        world.accounts_changed().await;
        reaches(&manor, State::Ok).await;

        // Removed and added again at the same address: the old token is not used again.
        let address = world.accounts.address.lock().unwrap().take();
        world.accounts_changed().await;
        reaches(&manor, State::Unconfigured).await;
        *world.accounts.address.lock().unwrap() = address.clone();
        *world.accounts.token.lock().unwrap() = Some("third-fixture-token");
        world.wall.says(Answer::Only("third-fixture-token"));
        let asked = world.wall.asked();
        world.accounts_changed().await;
        reaches(&manor, State::Ok).await;
        assert!(sent(
            &world.wall.requests.lock().unwrap()[asked],
            "third-fixture-token"
        ));

        // The same with nobody watching: what was read goes at once, and so does the token.
        manor.unwatch().await.unwrap();
        assert!(world.state_file().exists());
        *world.accounts.address.lock().unwrap() = None;
        world.accounts_changed().await;
        until("the cache is gone", async || !world.state_file().exists()).await;
        *world.accounts.address.lock().unwrap() = address;
        *world.accounts.token.lock().unwrap() = Some("fourth-fixture-token");
        world.wall.says(Answer::Only("fourth-fixture-token"));
        world.accounts_changed().await;
        let asked = world.wall.asked();
        pause(300).await;
        assert_eq!(world.wall.asked(), asked);
        manor.watch().await.unwrap();
        reaches(&manor, State::Ok).await;
        assert!(sent(
            &world.wall.requests.lock().unwrap()[asked],
            "fourth-fixture-token"
        ));

        // A locked keyring, then an unlocked one; the accounts service having restarted in between.
        *world.accounts.keyring.lock().unwrap() = Some("the keyring: the keyring is locked");
        world.accounts_changed().await;
        reaches(&manor, State::Locked).await;
        world.restart_accounts();
        *world.accounts.keyring.lock().unwrap() = None;
        world.accounts_changed().await;
        reaches(&manor, State::Ok).await;
    });
    service.stop();
}

#[test]
fn a_held_token_that_is_refused_is_asked_for_once_more() {
    let world = world!("again");
    *world.accounts.token.lock().unwrap() = Some("first-fixture-token");
    world.wall.says(Answer::Only("first-fixture-token"));
    let mut config = patient(&world);
    config.interval = Duration::from_secs(1);
    let service = world.serve(config);
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        reaches(&manor, State::Ok).await;

        // Another token by now, and no word of it.
        *world.accounts.token.lock().unwrap() = Some("second-fixture-token");
        world.wall.says(Answer::Only("second-fixture-token"));
        until("it reads with the new token", async || {
            let requests = world.wall.requests.lock().unwrap();
            sent(requests.last().unwrap(), "second-fixture-token")
        })
        .await;
        reaches(&manor, State::Ok).await;
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 2);

        // The same token, refused: asked for once more, not sent again, and then it rests.
        let asked = world.wall.asked();
        world.wall.says(Answer::Reply(401, "{}".to_owned()));
        reaches(&manor, State::Refused).await;
        pause(1500).await;
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 3);
        assert_eq!(world.wall.asked(), asked + 1);
    });
    service.stop();
}

#[test]
fn test_tries_an_address_and_token_once_and_keeps_nothing() {
    let world = world!("test-method");
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        let wall = world.wall.address.clone();
        let tried = async |token: &str| manor.test(&wall, token).await.unwrap();

        assert_eq!(tried("another-fixture-token").await, "reachable");
        assert!(
            world.wall.requests.lock().unwrap()[0]
                .to_lowercase()
                .contains("\r\nx-wall-token: another-fixture-token\r\n")
        );
        assert_eq!(tried("").await, "reachable");
        assert!(
            !world.wall.requests.lock().unwrap()[1]
                .to_lowercase()
                .contains("x-wall-token")
        );
        for (answer, word) in [
            (Answer::Reply(401, "{}".to_owned()), "refused"),
            (Answer::Reply(403, "{}".to_owned()), "refused"),
            (Answer::Reply(500, "{}".to_owned()), "offline"),
            (Answer::Reply(200, "not json".to_owned()), "offline"),
            (Answer::HangUp, "offline"),
        ] {
            world.wall.says(answer);
            let asked = world.wall.asked();
            assert_eq!(tried(TOKEN).await, word);
            assert_eq!(world.wall.asked(), asked + 1);
        }

        // No summary, and none of the old pages either.
        world.wall.says(Answer::Reply(404, "{}".to_owned()));
        let asked = world.wall.asked();
        assert_eq!(tried(TOKEN).await, "offline");
        assert_eq!(world.wall.asked(), asked + 1 + PAGES.len());

        // A wall that never answers is given up on, and the service answers others meanwhile.
        world.wall.says(Answer::Silence);
        let meanwhile = async {
            pause(100).await;
            let asked = Instant::now();
            snapshot(&manor).await;
            assert!(asked.elapsed() < Duration::from_millis(300));
        };
        let (word, ()) = futures_util::future::join(tried(TOKEN), meanwhile).await;
        assert_eq!(word, "offline");

        let asked = world.wall.asked();
        for (address, token) in [
            ("wall.example.org", ""),
            ("https://ada:secret@wall.example.org", ""),
            ("https://wall.example.org", "secret with spaces"),
        ] {
            let why = manor.test(address, token).await.unwrap_err().to_string();
            assert!(
                why.contains("InvalidArgs") && !why.contains("secret"),
                "{why}"
            );
        }

        // None of it was a watcher or an account: nothing more is asked, shown or written.
        pause(400).await;
        assert_eq!(world.wall.asked(), asked);
        assert_eq!(snapshot(&manor).await.summary, None);
        assert!(!world.state_file().exists());
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 0);
    });
    service.stop();
}

/// A certificate authority and a wall certificate from it, for 127.0.0.1 only, made for one test. None without
/// `openssl`.
fn certificates(folder: &Path) -> Option<()> {
    let openssl = |args: &str| {
        Command::new("openssl")
            .args("req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1".split(' '))
            .args(args.split(' '))
            .current_dir(folder)
            .stderr(Stdio::null())
            .status()
            .ok()
            .map(|status| assert!(status.success(), "openssl {args}"))
    };
    openssl("-keyout ca.key -out ca.pem -subj /CN=test-ca -addext keyUsage=critical,keyCertSign")?;
    openssl(
        "-CA ca.pem -CAkey ca.key -keyout wall.key -out wall.pem -subj /CN=wall \
         -addext subjectAltName=IP:127.0.0.1 -addext basicConstraints=CA:FALSE",
    )
}

/// `openssl s_server` as a wall over TLS: it sends back the file named by the path asked for. Returns its port.
fn tls_wall(folder: &Path) -> (Child, u16) {
    std::fs::create_dir_all(folder.join("manor")).unwrap();
    let body = r#"{"at":1,"groceries":["Rice"]}"#;
    std::fs::write(
        folder.join("manor/summary"),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .unwrap();
    let mut server = Command::new("openssl")
        .args("s_server -accept 127.0.0.1:0 -cert wall.pem -key wall.key -HTTP".split(' '))
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut said = std::io::BufReader::new(server.stdout.take().unwrap()).lines();
    let port = said
        .by_ref()
        .map(|line| line.unwrap())
        .find_map(|line| {
            line.strip_prefix("ACCEPT ")?
                .rsplit(':')
                .next()?
                .parse()
                .ok()
        })
        .expect("openssl s_server didn't say where it listens");
    // It says a line for each request: read them, or it stops when the pipe is full.
    std::thread::spawn(move || said.for_each(drop));
    (server, port)
}

/// The program itself, trusting `trusted` as the computer's certificates (none: the computer's own).
fn program(world: &World, trusted: Option<&Path>) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_autark-manor"));
    command
        .env_clear()
        .env("DBUS_SESSION_BUS_ADDRESS", &world.address)
        .env("XDG_STATE_HOME", world.folder.join("state"))
        .env("HOME", &world.folder);
    if let Some(trusted) = trusted {
        command.env("SSL_CERT_FILE", trusted);
    }
    let child = command.spawn().unwrap();
    block_on(async {
        let connection = world.connect();
        let bus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        let name = zbus::names::BusName::try_from(service::NAME).unwrap();
        until("the program takes its name", async || {
            bus.name_has_owner(name.clone()).await.unwrap()
        })
        .await;
    });
    child
}

fn end(world: &World, mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
    block_on(async {
        let connection = world.connect();
        let bus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        let name = zbus::names::BusName::try_from(service::NAME).unwrap();
        until("the name is free", async || {
            !bus.name_has_owner(name.clone()).await.unwrap()
        })
        .await;
    });
}

#[test]
fn a_certificate_the_computer_trusts_is_accepted_and_no_other() {
    let world = world!("tls");
    if certificates(&world.folder).is_none() {
        eprintln!("skipped: no openssl to make certificates");
        return;
    }
    let (mut wall, port) = tls_wall(&world.folder);
    let address = format!("https://127.0.0.1:{port}");
    *world.accounts.address.lock().unwrap() = Some(address.clone());

    // With the CA among the computer's certificates.
    let trusting = program(&world, Some(&world.folder.join("ca.pem")));
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        assert_eq!(manor.test(&address, TOKEN).await.unwrap(), "reachable");
        manor.watch().await.unwrap();
        let shown = reaches(&manor, State::Ok).await;
        assert_eq!(shown.summary.unwrap().groceries.unwrap()[0].title, "Rice");
        // Trusting the signer isn't enough: the certificate has to be for the name asked.
        let other_name = format!("https://localhost:{port}");
        assert_eq!(manor.test(&other_name, TOKEN).await.unwrap(), "offline");
    });
    end(&world, trusting);
    std::fs::remove_file(world.state_file()).unwrap();

    // Without it: nothing is read, and it says why.
    let doubting = program(&world, None);
    block_on(async {
        let connection = world.connect();
        let manor = ManorProxy::new(&connection).await.unwrap();
        assert_eq!(manor.test(&address, TOKEN).await.unwrap(), "offline");
        manor.watch().await.unwrap();
        let shown = reaches(&manor, State::Offline).await;
        assert_eq!(shown.summary, None);
        assert!(shown.problem.contains("certificate"), "{}", shown.problem);
    });
    end(&world, doubting);
    let _ = wall.kill();
    let _ = wall.wait();
}

#[test]
fn there_is_nothing_to_write_with() {
    let world = world!("methods");
    let service = world.serve(world.config());
    block_on(async {
        let connection = world.connect();
        let xml = zbus::fdo::IntrospectableProxy::builder(&connection)
            .destination(service::NAME)
            .path(service::PATH)
            .build()
            .await
            .unwrap()
            .introspect()
            .await
            .unwrap();
        let start = xml.find("<interface name=\"org.autark.Manor1\">").unwrap();
        let interface = &xml[start..start + xml[start..].find("</interface>").unwrap()];
        let mut methods: Vec<&str> = interface
            .split("<method name=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        methods.sort_unstable();
        assert_eq!(
            methods,
            ["Snapshot", "Test", "Unwatch", "Watch"],
            "{interface}"
        );
        assert!(!interface.contains("<property"), "{interface}");
    });
    service.stop();
}

/// The program itself, under its own name: it takes the bus name, will not send a token over plain HTTP, and
/// ends when the bus does.
#[test]
fn the_program_serves_and_refuses_plain_http() {
    let mut world = world!("program");
    let mut program = Command::new(env!("CARGO_BIN_EXE_autark-manor"))
        .arg("daemon")
        .env_clear()
        .env("DBUS_SESSION_BUS_ADDRESS", &world.address)
        .env("XDG_STATE_HOME", world.folder.join("state"))
        .env("HOME", &world.folder)
        .spawn()
        .unwrap();
    block_on(async {
        let connection = world.connect();
        let bus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        let name = zbus::names::BusName::try_from(service::NAME).unwrap();
        until("the program takes its name", async || {
            bus.name_has_owner(name.clone()).await.unwrap()
        })
        .await;
        let manor = ManorProxy::new(&connection).await.unwrap();
        manor.watch().await.unwrap();
        let shown = reaches(&manor, State::Bad).await;
        assert!(shown.problem.contains("https://"), "{}", shown.problem);
        assert_eq!(world.wall.asked(), 0);
        assert_eq!(world.accounts.asked_for_token.load(Ordering::SeqCst), 0);
        // Nor will it try a token over plain HTTP.
        assert!(manor.test(&world.wall.address, TOKEN).await.is_err());
        assert_eq!(world.wall.asked(), 0);
    });
    world.bus.kill().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = program.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            let _ = program.kill();
            panic!("the program outlived its bus");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "{status}");
}

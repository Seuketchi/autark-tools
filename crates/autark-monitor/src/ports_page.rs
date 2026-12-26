//! The Ports page: what listens, the app behind each port and a Stop for it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use autark_common::stats::{App, Snapshot};
use gtk::pango;
use gtk::prelude::*;

use crate::actions::say;
use crate::force_quit::{Failure, cgroup_of};
use crate::ports::{Entry, Proto};
use crate::stats::model::Column;
use crate::table::{
    Glyph, List, PATIENCE, heading, identity, message, number, plain_heading, tile, words,
};
use crate::window::{ListCallbacks, View, app_icon};

/// The columns after the name, as wide as the design draws them.
const PORT: i32 = 120;
const PROTOCOL: i32 = 160;
const ADDRESS: i32 = 200;
const STOP: i32 = 120;

/// What a Stop is asked of: the process, and the port it holds.
type Asked = (u32, u16, Proto);

/// What has been asked of the listeners: who is waited on, and what to say of a Stop that did nothing.
#[derive(Default)]
struct Stops {
    /// The listeners asked to stop, and when.
    asked: BTreeMap<Asked, Instant>,
    /// Why the last Stop did nothing, and when.
    said: Option<(String, Instant)>,
}

impl Stops {
    /// Asks what holds `entry` to end.
    fn press(
        &mut self,
        entry: &Entry,
        name: &str,
        stop: impl FnOnce(&Entry) -> Result<(), Failure>,
        now: Instant,
    ) {
        self.said = None;
        match stop(entry) {
            Ok(()) => {
                if let Some(key) = stopping(entry) {
                    self.asked.insert(key, now);
                }
            }
            Err(failure) => self.said = Some((say("stop", name, &failure), now)),
        }
    }

    /// What to say of the last Stop, for as long as a row would say "Stopping…".
    fn said(&self, now: Instant) -> Option<&str> {
        let fresh = |at: Instant| now.duration_since(at) < PATIENCE;
        (self.said.as_ref())
            .filter(|(_, at)| fresh(*at))
            .map(|(said, _)| said.as_str())
    }
}

pub struct PortsPage {
    list: List,
    calls: ListCallbacks,
    /// Where /proc is (`ports::proc_root`).
    proc: PathBuf,
    stops: Rc<RefCell<Stops>>,
}

/// The picture beside a holder's name.
enum Picture {
    Icon(Box<App>),
    Sign(Glyph),
}

impl PortsPage {
    pub fn new(calls: ListCallbacks) -> Self {
        let list = List::new(&calls.on_hold);
        list.root.add_css_class("ports");
        Self {
            list,
            calls,
            proc: crate::ports::proc_root(),
            stops: Rc::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.list.root
    }

    pub fn update(&self, view: &View) {
        let headings = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.fill(view, &headings, &rows);
        self.list.show(headings, rows);
    }

    fn fill(&self, view: &View, headings: &gtk::Box, out: &gtk::Box) {
        let Some(ports) = view.ports else {
            out.append(&message("Looking…", None));
            return;
        };
        // A listener that has gone did stop.
        (self.stops.borrow_mut().asked)
            .retain(|asked, _| (ports.iter()).any(|entry| stopping(entry).as_ref() == Some(asked)));
        // Above the list: the row the words are about may be gone by this look.
        if let Some(said) = self.stops.borrow().said(Instant::now()) {
            let notice = words(said, "row-flag");
            notice.add_css_class("notice");
            out.append(&notice);
        }
        if ports.is_empty() {
            out.append(&message("No listening ports", None));
            return;
        }
        let query = view.query.to_lowercase();
        let mut found: Vec<(&Entry, String, Picture)> = ports
            .iter()
            .map(|entry| {
                let (name, picture) = holder(entry.pid, view.snapshot, &self.proc);
                (entry, name, picture)
            })
            .filter(|(entry, name, _)| {
                entry.port.to_string().contains(&query) || name.to_lowercase().contains(&query)
            })
            .collect();
        if found.is_empty() {
            let title = format!("No ports match “{}”", view.query);
            out.append(&message(&title, Some(&self.calls.on_clear_search)));
            return;
        }
        // They come by port, the smallest first, which the design marks with the arrow down; a click turns them round.
        let (_, as_read) = view.sort;
        if !as_read {
            found.reverse();
        }
        self.headings(as_read, headings);
        for (entry, name, picture) in found {
            out.append(&self.row(entry, &name, picture));
        }
    }

    fn headings(&self, as_read: bool, out: &gtk::Box) {
        let app = plain_heading("App");
        app.set_hexpand(true);
        out.append(&app);
        let arrow = if as_read { Glyph::Down } else { Glyph::Up };
        let port = heading(Column::Port, Some(arrow), &self.calls.on_sort);
        port.set_width_request(PORT);
        out.append(&port);
        for (column, width, class) in [
            (Column::Protocol, PROTOCOL, "protocol"),
            (Column::Address, ADDRESS, "address"),
        ] {
            let heading = plain_heading(column.title());
            heading.add_css_class(class);
            heading.set_width_request(width);
            out.append(&heading);
        }
        let room = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        room.set_width_request(STOP);
        out.append(&room);
    }

    fn row(&self, entry: &Entry, name: &str, picture: Picture) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.add_css_class("row");
        // Its Stop is for this socket, its holder and the holder's name: a row with others is another row.
        row.set_widget_name(&format!(
            "port:{:?}:{}:{:?}:{}:{name}",
            entry.pid, entry.port, entry.proto, entry.address
        ));
        let picture = match picture {
            Picture::Icon(app) => app_icon(&app, 20),
            Picture::Sign(sign) => tile(sign).upcast(),
        };
        let identity = identity(&picture, name);
        let asked = stopping(entry).and_then(|key| self.stops.borrow().asked.get(&key).copied());
        let waiting = asked.is_some_and(|at| at.elapsed() < PATIENCE);
        if asked.is_some() {
            let said = if waiting {
                "Stopping…"
            } else {
                "Still listening"
            };
            identity.append(&words(said, "row-flag"));
        }
        row.append(&identity);
        row.append(&number(&entry.port.to_string(), PORT));
        let protocol = words(entry.proto.label(), "protocol");
        protocol.set_width_request(PROTOCOL);
        row.append(&protocol);
        let address = match entry.address.as_str() {
            "*" => "Any",
            address => address,
        };
        let address = words(address, "address");
        address.set_width_request(ADDRESS);
        // A long IPv6 address is cut short and keeps its column.
        address.set_ellipsize(pango::EllipsizeMode::End);
        address.set_max_width_chars(1);
        address.set_tooltip_text(
            Some(&entry.address)
                .filter(|a| a.len() > 24)
                .map(String::as_str),
        );
        row.append(&address);

        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        holder.set_width_request(STOP);
        // Columns keep their width; a button that expands would take it from the others.
        holder.set_hexpand(false);
        let stop = gtk::Button::with_label("Stop");
        stop.set_widget_name("stop");
        stop.add_css_class("stop-button");
        stop.set_halign(gtk::Align::End);
        stop.set_hexpand(true);
        stop.set_valign(gtk::Align::Center);
        // Off for a desktop service and for what can't be seen, and the tip says which.
        let kept = crate::ports::kept(&self.proc, entry.pid);
        stop.set_sensitive(kept.is_none() && !waiting);
        let ask = format!("Ask {name} to end and free port {}", entry.port);
        stop.set_tooltip_text(Some(kept.unwrap_or(&ask)));
        let (stops, changed) = (self.stops.clone(), self.calls.on_changed.clone());
        let (row_entry, holder_name) = (entry.clone(), name.to_owned());
        stop.connect_clicked(move |_| {
            stops.borrow_mut().press(
                &row_entry,
                &holder_name,
                crate::ports::stop_entry,
                Instant::now(),
            );
            changed();
        });
        holder.append(&stop);
        row.append(&holder);
        row
    }
}

fn stopping(entry: &Entry) -> Option<Asked> {
    entry.pid.map(|pid| (pid, entry.port, entry.proto))
}

/// What a port's row calls its holder, and the picture beside that: the app it is a process of, else its container,
/// else its own name. With none of those to see it is the system's or another user's.
fn holder(pid: Option<u32>, snapshot: Option<&Snapshot>, proc: &Path) -> (String, Picture) {
    let system = || {
        let name = "System or another user".to_owned();
        (name, Picture::Sign(Glyph::System))
    };
    let Some(pid) = pid else {
        return system();
    };
    let cgroup = cgroup_of(proc, pid);
    let container = cgroup.as_deref().and_then(container);
    let app = snapshot.and_then(|snapshot| {
        (snapshot.apps.iter()).find(|app| app.processes.iter().any(|process| process.pid == pid))
    });
    let own_name = || {
        let comm = std::fs::read_to_string(proc.join(pid.to_string()).join("comm")).ok()?;
        Some(comm.trim().to_owned())
    };
    let name = match (app, container) {
        (Some(app), _) => app.name.clone(),
        (None, Some(id)) => format!("Container {id}"),
        (None, None) => match own_name() {
            Some(name) => name,
            None => return system(),
        },
    };
    if container.is_some() {
        return (name, Picture::Sign(Glyph::Container));
    }
    // With no app, a tile with its first letter.
    let icon = App {
        name: name.clone(),
        desktop_id: app.and_then(|app| app.desktop_id.clone()),
        ..App::default()
    };
    (name, Picture::Icon(Box::new(icon)))
}

/// The short id of the container a cgroup is in, if it is in one.
fn container(cgroup: &str) -> Option<&str> {
    cgroup.split('/').find_map(|unit| {
        let unit = unit.strip_suffix(".scope")?;
        let id = (unit.strip_prefix("docker-")).or_else(|| unit.strip_prefix("libpod-"))?;
        Some(id.get(..6).unwrap_or(id))
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use autark_common::stats::Process;

    use super::*;
    use crate::force_quit::processes_in;
    use crate::window::State;

    const USER: &str = "/user.slice/user-1000.slice/user@1000.service";

    /// A made-up /proc for a terminal's process, a container's, a desktop service's and a bare command.
    fn tree(name: &str) -> (PathBuf, Vec<u32>) {
        let cgroups = [
            format!("{USER}/app.slice/app-autark-autark\\x2dterminal-0a1b2c3d.scope"),
            format!("{USER}/user.slice/docker-4f2a9c{}.scope", "0".repeat(58)),
            format!("{USER}/app.slice/autark-bar.service"),
            "/user.slice/user-1000.slice/session-1.scope".to_owned(),
        ];
        let cgroups: Vec<&str> = cgroups.iter().map(String::as_str).collect();
        let (root, pids) = processes_in(name, &cgroups);
        std::fs::write(root.join(pids[3].to_string()).join("comm"), "http-server\n").unwrap();
        (root, pids)
    }

    fn terminal(pid: u32) -> Snapshot {
        Snapshot {
            apps: vec![App {
                id: "terminal".into(),
                name: "Terminal".into(),
                processes: vec![Process {
                    pid,
                    ..Process::default()
                }],
                ..App::default()
            }],
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_holder_is_named_by_its_app_its_container_or_its_own_name() {
        let (root, pids) = tree("holder");
        let snapshot = terminal(pids[0]);
        let named = |pid| {
            let (name, picture) = holder(pid, Some(&snapshot), &root);
            let sign = match picture {
                Picture::Sign(sign) => Some(format!("{sign:?}")),
                Picture::Icon(_) => None,
            };
            (name, sign)
        };
        let sign = |sign: &str| Some(sign.to_owned());
        assert_eq!(named(Some(pids[0])), ("Terminal".into(), None));
        assert_eq!(
            named(Some(pids[1])),
            ("Container 4f2a9c".into(), sign("Container"))
        );
        assert_eq!(named(Some(pids[3])), ("http-server".into(), None));
        let system = ("System or another user".to_owned(), sign("System"));
        assert_eq!(named(None), system);
        // Gone since the ports were read.
        assert_eq!(named(Some(9_100_000)), system);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_containers_short_id_is_the_first_six_of_it() {
        assert_eq!(
            container("/a.slice/docker-4f2a9c0011.scope"),
            Some("4f2a9c")
        );
        assert_eq!(
            container("/a.slice/libpod-abcdef12.scope/container"),
            Some("abcdef")
        );
        assert_eq!(container("/a.slice/docker.service"), None);
        assert_eq!(container("/a.slice/app-autark-kiln-1.scope"), None);
    }

    fn entry(port: u16, address: &str, pid: Option<u32>) -> Entry {
        Entry {
            proto: Proto::Tcp,
            address: address.to_owned(),
            port,
            pid,
        }
    }

    #[test]
    fn stop_hands_over_the_whole_row_and_waits_on_it() {
        let row = entry(3000, "127.0.0.1", Some(9_100_000));
        let mut stops = Stops::default();
        let mut handed = None;
        let now = Instant::now();
        stops.press(
            &row,
            "Terminal",
            |entry| {
                handed = Some(entry.clone());
                Ok(())
            },
            now,
        );
        assert_eq!(handed, Some(row));
        assert_eq!(stops.asked.get(&(9_100_000, 3000, Proto::Tcp)), Some(&now));
        assert_eq!(stops.said(now), None);
    }

    #[test]
    fn a_stop_that_does_nothing_says_why_for_a_while() {
        let row = entry(8939, "*", Some(9_100_000));
        let mut stops = Stops::default();
        let now = Instant::now();
        stops.press(&row, "Chorus", |_| Err(Failure::Gone), now);
        assert!(stops.asked.is_empty(), "nothing is waited on");
        assert_eq!(stops.said(now), Some("Chorus has already quit"));
        assert_eq!(stops.said(now + PATIENCE), None);
        stops.press(&row, "Chorus", |_| Err(Failure::Failed("no".into())), now);
        assert_eq!(stops.said(now), Some("Couldn't stop Chorus"));
        // The next Stop that is sent takes the words away.
        stops.press(&row, "Chorus", |_| Ok(()), now);
        assert_eq!(stops.said(now), None);
    }

    fn page(proc: &Path, cleared: &Rc<std::cell::Cell<u32>>) -> PortsPage {
        let cleared = cleared.clone();
        let calls = ListCallbacks {
            on_pick: Rc::new(|_| {}),
            on_activate: Rc::new(|_| {}),
            on_context: Rc::new(|_, _, _, _| {}),
            on_hold: Rc::new(|_| {}),
            on_sort: Rc::new(|_| {}),
            on_expand: Rc::new(|_| {}),
            on_clear_search: Rc::new(move || cleared.set(cleared.get() + 1)),
            on_changed: Rc::new(|| {}),
        };
        let mut page = PortsPage::new(calls);
        page.proc = proc.to_owned();
        page
    }

    fn children(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            out.push(next);
        }
        out
    }

    fn texts(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(label) = widget.upcast_ref().downcast_ref::<gtk::Label>() {
            out.push(label.label().to_string());
        }
        out.extend(children(widget).iter().flat_map(texts));
        out
    }

    /// Whether each row's Stop is on, and what it says when pointed at.
    fn stops(page: &PortsPage) -> Vec<(bool, String)> {
        children(&page.list.rows)
            .iter()
            .map(|row| {
                let stop = row.last_child().and_then(|holder| holder.first_child());
                let stop = stop.expect("a Stop");
                let tip = stop.tooltip_text().unwrap_or_default().to_string();
                (stop.is_sensitive(), tip)
            })
            .collect()
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_ports_read_as_the_design_words_them_and_sort_by_port() {
        gtk::init().expect("a display");
        let (root, pids) = tree("ports-words");
        let snapshot = terminal(pids[0]);
        let ports = [
            entry(22, "*", None),
            entry(3000, "127.0.0.1", Some(pids[0])),
            entry(8080, "*", Some(pids[2])),
        ];
        let mut state = State::default();
        state.show_page(crate::stats::model::Page::Ports);
        let page = page(&root, &Rc::default());
        let show = |state: &State| {
            page.update(&View {
                snapshot: Some(&snapshot),
                ports: Some(&ports),
                ..View::of(state)
            });
        };
        show(&state);
        assert_eq!(
            texts(&page.list.headings),
            ["App", "Port", "Protocol", "Address"]
        );
        let rows = children(&page.list.rows);
        assert_eq!(
            texts(&rows[0]),
            ["System or another user", "22", "TCP", "Any", "Stop"]
        );
        assert_eq!(
            texts(&rows[1])[1..],
            ["Terminal", "3000", "TCP", "127.0.0.1", "Stop"]
        );
        let off = "Held by the system or another user".to_owned();
        let own = "Part of Autark, so it can't be stopped here".to_owned();
        let ask = "Ask Terminal to end and free port 3000".to_owned();
        assert_eq!(stops(&page)[..2], [(false, off), (true, ask)]);
        assert_eq!(stops(&page)[2], (false, own));
        state.sort_by(Column::Port);
        show(&state);
        assert_eq!(texts(&children(&page.list.rows)[0])[1], "8080");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn an_asked_listener_says_stopping_then_still_listening() {
        gtk::init().expect("a display");
        let (root, pids) = tree("ports-stopping");
        let ports = [entry(3000, "127.0.0.1", Some(pids[3]))];
        let state = State::default();
        let page = page(&root, &Rc::default());
        let view = View {
            ports: Some(&ports),
            ..View::of(&state)
        };
        // As a click on Stop leaves it; no signal is sent here.
        let key = (pids[3], 3000, Proto::Tcp);
        page.stops.borrow_mut().asked.insert(key, Instant::now());
        page.update(&view);
        let row = page.list.rows.first_child().expect("a row");
        assert!(
            texts(&row).contains(&"Stopping…".to_owned()),
            "{:?}",
            texts(&row)
        );
        assert!(!stops(&page)[0].0);
        let long_ago = Instant::now().checked_sub(PATIENCE + Duration::from_millis(1));
        let long_ago = long_ago.expect("a clock that has run that long");
        page.stops.borrow_mut().asked.insert(key, long_ago);
        page.update(&view);
        assert!(
            texts(&row).contains(&"Still listening".to_owned()),
            "{:?}",
            texts(&row)
        );
        assert!(stops(&page)[0].0, "it can be asked again");
        // The port freed, the asking is forgotten.
        page.update(&View {
            ports: Some(&[]),
            ..View::of(&state)
        });
        assert!(page.stops.borrow().asked.is_empty());
        assert_eq!(texts(&page.list.rows), ["No listening ports"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn stop_on_a_listener_that_has_gone_says_so_above_the_list() {
        gtk::init().expect("a display");
        let (root, pids) = tree("ports-gone");
        // Past pid_max: no process has it, so the real Stop finds nothing to signal.
        assert!(pids[3] > 4_194_304);
        let ports = [entry(3000, "127.0.0.1", Some(pids[3]))];
        let state = State::default();
        let page = page(&root, &Rc::default());
        let view = View {
            ports: Some(&ports),
            ..View::of(&state)
        };
        page.update(&view);
        let row = page.list.rows.first_child().expect("a row");
        let stop = row.last_child().and_then(|holder| holder.first_child());
        let stop = stop.and_downcast::<gtk::Button>().expect("a Stop");
        stop.emit_clicked();
        page.update(&view);
        assert_eq!(texts(&page.list.rows)[0], "http-server has already quit");
        assert!(page.stops.borrow().asked.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_keyboard_stays_on_a_stop_when_words_come_in_above_the_list() {
        gtk::init().expect("a display");
        let (root, pids) = tree("ports-focus");
        let ports = [entry(3000, "127.0.0.1", Some(pids[3]))];
        let state = State::default();
        let page = page(&root, &Rc::default());
        let window = gtk::Window::new();
        window.set_child(Some(page.widget()));
        window.present();
        let view = View {
            ports: Some(&ports),
            ..View::of(&state)
        };
        page.update(&view);
        let row = page.list.rows.first_child().expect("a row");
        let stop = row.last_child().and_then(|holder| holder.first_child());
        let stop = stop.expect("a Stop");
        assert!(stop.grab_focus(), "a Stop takes the keyboard");
        page.stops.borrow_mut().said = Some(("Chorus has already quit".into(), Instant::now()));
        page.update(&view);
        assert_eq!(gtk::prelude::GtkWindowExt::focus(&window), Some(stop));
        window.close();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn before_a_look_and_on_a_search_with_nothing_the_page_says_so() {
        gtk::init().expect("a display");
        let cleared = Rc::default();
        let page = page(Path::new("/nonexistent"), &cleared);
        let mut state = State::default();
        state.show_page(crate::stats::model::Page::Ports);
        page.update(&View::of(&state));
        assert_eq!(texts(&page.list.rows), ["Looking…"]);
        state.search("9999");
        let ports = [entry(22, "*", None)];
        page.update(&View {
            ports: Some(&ports),
            ..View::of(&state)
        });
        assert_eq!(
            texts(&page.list.rows),
            ["No ports match “9999”", "Clear search"]
        );
        assert!(!page.list.headings.is_visible());
        let message = page.list.rows.first_child().expect("the message");
        let button = message.last_child().and_downcast::<gtk::Button>();
        button.expect("a button").emit_clicked();
        assert_eq!(cleared.get(), 1);
    }
}

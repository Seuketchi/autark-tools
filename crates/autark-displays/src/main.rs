//! Displays: remembers how each set of monitors was arranged (modes, scale, position, rotation) and puts it
//! back when that set is plugged in again; closing the lid with another monitor connected turns the laptop
//! panel off; if asked, the panel runs at 60 Hz on battery. `autark-displays daemon` runs it, started with
//! the session; `list` and `set` talk to it over `org.autark.Displays1`, as Settings › Display will.

mod battery;
mod heads;
mod layout;
mod lid;
mod project;
mod server;
mod trial;

use std::pin::pin;
use std::sync::{Arc, Mutex};

use futures_util::future::{Either, select};

use layout::{Head, Store};
use server::Displays;

/// How often the daemon looks whether displays.toml was changed by hand.
const FILE_CHECK: std::time::Duration = std::time::Duration::from_secs(2);

const USAGE: &str = "usage: autark-displays daemon
       autark-displays list
       autark-displays set <connector or id> [--on|--off] [--mode 2560x1600@60] [--scale 1.5] [--position X,Y] [--transform normal|90|180|270|flipped…]
       autark-displays project     the projection key: laptop screen only → both side by side → the other screen only → …";

#[zbus::proxy(
    interface = "org.autark.Displays1",
    default_service = "org.autark.Displays1",
    default_path = "/org/autark/Displays1"
)]
trait Control {
    fn list(&self) -> zbus::Result<String>;
    fn apply(&self, outputs: &str) -> zbus::Result<()>;
    fn project(&self) -> zbus::Result<String>;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("daemon") => async_io::block_on(daemon()),
        Some("list") => async_io::block_on(list()),
        Some("set") => async_io::block_on(set(&args[1..])),
        Some("project") => async_io::block_on(project()),
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return;
        }
        _ => Err(USAGE.to_owned()),
    };
    if let Err(error) = result {
        eprintln!("displays: {error}");
        std::process::exit(1);
    }
}

fn bus_error(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, ..)
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
        {
            "the displays daemon isn't running".into()
        }
        zbus::Error::MethodError(_, Some(message), _) => message,
        zbus::Error::FDO(error) => match *error {
            zbus::fdo::Error::Failed(message) => message,
            error => error.to_string(),
        },
        error => error.to_string(),
    }
}

async fn heads(proxy: &ControlProxy<'_>) -> Result<Vec<Head>, String> {
    let json = proxy.list().await.map_err(bus_error)?;
    serde_json::from_str(&json).map_err(|error| format!("the daemon's answer: {error}"))
}

async fn list() -> Result<(), String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| error.to_string())?;
    let proxy = ControlProxy::new(&connection).await.map_err(bus_error)?;
    for head in heads(&proxy).await? {
        let built_in = if head.internal() { ", built in" } else { "" };
        println!("{}  {}{built_in}", head.name, head.id());
        match (&head.mode, head.enabled) {
            (Some(mode), true) => println!(
                "  on: {} at {},{}, scale {}, {}",
                mode.text(),
                head.x,
                head.y,
                head.scale,
                head.transform
            ),
            _ => println!("  off"),
        }
        let modes: Vec<String> = head
            .modes
            .iter()
            .map(|mode| {
                if mode.preferred {
                    format!("{}*", mode.text())
                } else {
                    mode.text()
                }
            })
            .collect();
        println!("  modes: {}", modes.join(", "));
    }
    Ok(())
}

async fn set(args: &[String]) -> Result<(), String> {
    let Some(target) = args.first() else {
        return Err(USAGE.to_owned());
    };
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| error.to_string())?;
    let proxy = ControlProxy::new(&connection).await.map_err(bus_error)?;
    let heads = heads(&proxy).await?;
    let head = heads
        .iter()
        .find(|head| head.name == *target || head.id() == *target)
        .ok_or_else(|| format!("no monitor {target:?}; `autark-displays list` shows them"))?;
    let mut output = layout::current(head);
    let mut rest = args[1..].iter();
    while let Some(flag) = rest.next() {
        let mut value = || {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--on" => output.enabled = true,
            "--off" => output.enabled = false,
            "--mode" => output.mode = Some(value()?),
            "--scale" => {
                output.scale = value()?
                    .parse()
                    .map_err(|_| "--scale takes a number like 1.5".to_owned())?
            }
            "--position" => {
                let text = value()?;
                let (x, y) = text.split_once(',').ok_or("--position takes X,Y")?;
                output.position = (
                    x.trim().parse().map_err(|_| "--position takes X,Y")?,
                    y.trim().parse().map_err(|_| "--position takes X,Y")?,
                );
            }
            "--transform" => {
                let text = value()?;
                if !heads::TRANSFORMS.contains(&text.as_str()) {
                    return Err(format!(
                        "--transform takes one of {}",
                        heads::TRANSFORMS.join(", ")
                    ));
                }
                output.transform = text;
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    let json = serde_json::to_string(&[output]).map_err(|error| error.to_string())?;
    proxy.apply(&json).await.map_err(bus_error)
}

/// Goes to the next way of using the screens and prints which it is.
async fn project() -> Result<(), String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| error.to_string())?;
    let proxy = ControlProxy::new(&connection).await.map_err(bus_error)?;
    println!("{}", proxy.project().await.map_err(bus_error)?);
    Ok(())
}

/// Remembers `heads` for their set and saves; a file that can't be saved over is said on stderr (and the owner was
/// told when it was read).
fn remember(store: &mut Store, heads: &[Head], lid_closed: bool) {
    if let Err(error) = store.remember(heads, lid_closed) {
        eprintln!("displays: saving {}: {error}", layout::path().display());
    }
}

enum Event {
    Wayland(Result<(), String>),
    /// A while passed: time to look at the file again.
    Tick,
    Power(lid::Change),
    Request((server::Request, server::Reply)),
    /// A try was not kept in time.
    TrialOver,
    /// The other power source may have held long enough.
    PowerSettled,
}

async fn daemon() -> Result<(), String> {
    let mut outputs = heads::Outputs::connect()?;
    let mut store = Store::open();
    let shared = Arc::new(Mutex::new(String::from("[]")));
    // Both senders are kept here too, so neither channel closes when the lid watcher or the bus lets go.
    let (power_changes, power_changed) = async_channel::unbounded();
    let (requests, requested) = async_channel::unbounded();
    let connection = zbus::connection::Builder::session()
        .name("org.autark.Displays1")
        .serve_at(
            server::PATH,
            Displays {
                heads: shared.clone(),
                requests: requests.clone(),
            },
        )
        .build()
        .await
        .map_err(|error| {
            format!("the session bus: {error} (is another displays daemon running?)")
        })?;
    let emitter = zbus::object_server::SignalEmitter::new(&connection, server::PATH)
        .map_err(|error| error.to_string())?
        .into_owned();
    let watcher = power_changes.clone();
    let power = async move {
        lid::watch(watcher).await;
        futures_util::future::pending::<()>().await;
    };

    let main = async move {
        let _keep = (power_changes, requests);
        let mut lid_closed = false;
        // Read before the first pass, so a start on battery doesn't go to the full rate and back.
        let mut source = battery::Source::new(lid::on_battery().await);
        // The panel may be at 60 Hz because of the battery, so what it reports isn't the rate to keep.
        let mut held = false;
        let mut last_key: Option<(Vec<String>, bool)> = None;
        let mut react = true;
        // Tries at putting a set's layout back, so a compositor that won't take it isn't asked forever.
        let mut tries = 0;
        let mut trial: Option<trial::Trial> = None;
        loop {
            // An apply reads the compositor's next report in with its answer, so go round until none is waiting.
            while outputs.take_changed() || react {
                react = false;
                let heads = outputs.heads();
                let key = layout::key(&heads, lid_closed);
                let slow = source.on_battery && store.saved.battery_60hz;
                held |= slow;
                if last_key != Some((key.clone(), slow)) {
                    last_key = Some((key.clone(), slow));
                    tries = 0;
                }
                if trial
                    .as_ref()
                    .is_some_and(|trial| trial.over(std::time::Instant::now(), &key))
                {
                    trial = None;
                }
                let mains = if held {
                    battery::on_mains(&store.saved, &heads, lid_closed)
                } else {
                    heads.clone()
                };
                // While a try waits to be kept, the remembered layout is not put back over it.
                let planned = if trial.is_some() {
                    Ok(Vec::new())
                } else {
                    battery::plan(&store.saved, &mains, lid_closed, slow)
                };
                match planned {
                    Ok(plan) if layout::differs(&heads, &plan) => {
                        if tries < 3 {
                            tries += 1;
                            if let Err(error) = outputs.apply(&plan).await {
                                eprintln!("displays: {error}");
                            }
                        }
                    }
                    Ok(_) => {
                        tries = 0;
                        if store.saved.find(&key).is_none() {
                            remember(&mut store, &mains, lid_closed);
                        }
                        // Back at the full rate, once the plan for it (not a try's) is in place.
                        if trial.is_none() {
                            held = slow;
                        }
                    }
                    Err(error) => eprintln!("displays: {error}"),
                }
                let json = serde_json::to_string(&heads).unwrap_or_default();
                *shared.lock().unwrap() = json.clone();
                let _ = Displays::changed(&emitter, &json).await;
            }
            let event = {
                let wayland = pin!(outputs.dispatch());
                let power = pin!(power_changed.recv());
                let request = pin!(requested.recv());
                let tick = pin!(async_io::Timer::after(FILE_CHECK));
                let until = trial.as_ref().map(|trial| trial.until);
                let trial_over = pin!(async move {
                    match until {
                        Some(until) => async_io::Timer::at(until).await,
                        None => futures_util::future::pending().await,
                    }
                });
                let until = source.until;
                let settled = pin!(async move {
                    match until {
                        Some(until) => async_io::Timer::at(until).await,
                        None => futures_util::future::pending().await,
                    }
                });
                match select(
                    select(select(wayland, power), request),
                    select(tick, select(trial_over, settled)),
                )
                .await
                {
                    Either::Left((Either::Left((Either::Left((result, _)), _)), _)) => {
                        Event::Wayland(result)
                    }
                    Either::Left((Either::Left((Either::Right((change, _)), _)), _)) => {
                        match change {
                            Ok(change) => Event::Power(change),
                            Err(_) => continue,
                        }
                    }
                    Either::Left((Either::Right((request, _)), _)) => match request {
                        Ok(request) => Event::Request(request),
                        Err(_) => continue,
                    },
                    Either::Right((Either::Left(_), _)) => Event::Tick,
                    Either::Right((Either::Right((Either::Left(_), _)), _)) => Event::TrialOver,
                    Either::Right((Either::Right((Either::Right(_), _)), _)) => Event::PowerSettled,
                }
            };
            // A hand edit of displays.toml is taken in, and its layout put on if it is for these monitors.
            if store.refresh() {
                react = true;
            }
            match event {
                Event::Tick => {}
                Event::TrialOver => {
                    trial = None;
                    react = true;
                }
                Event::Wayland(result) => result?,
                Event::Power(lid::Change::Lid(closed)) => {
                    react |= closed != lid_closed;
                    lid_closed = closed;
                }
                Event::Power(lid::Change::OnBattery(on)) => {
                    source.report(on, std::time::Instant::now());
                }
                Event::PowerSettled => react |= source.settle(std::time::Instant::now()),
                Event::Request((request, reply)) => {
                    let heads = outputs.heads();
                    // Only set for a while, not remembered.
                    let mut trying = false;
                    // What to set, and what to tell the caller once it is.
                    let wanted = match request {
                        server::Request::Apply(wanted) => Ok((wanted, String::new())),
                        server::Request::Try(wanted) => {
                            trying = true;
                            Ok((wanted, String::new()))
                        }
                        server::Request::Keep => {
                            let result = match trial.take() {
                                Some(kept) => {
                                    remember(&mut store, &kept.tried, lid_closed);
                                    Ok(String::new())
                                }
                                None => Err("it already went back".to_owned()),
                            };
                            let _ = reply.send(result).await;
                            continue;
                        }
                        server::Request::Revert => {
                            trial = None;
                            react = true;
                            let _ = reply.send(Ok(String::new())).await;
                            continue;
                        }
                        server::Request::Project => {
                            project::next(&heads, &store.saved).map(|(way, wanted)| {
                                (
                                    wanted,
                                    way.title(heads.iter().filter(|head| !head.internal()).count())
                                        .to_owned(),
                                )
                            })
                        }
                    };
                    let result = match wanted {
                        Ok((wanted, said)) => match layout::settings(&heads, &wanted, true) {
                            Ok(settings) => match outputs.apply(&settings).await {
                                Ok(true) => {
                                    // Remembered as asked for, not as next reported: Wayfire may reset it first.
                                    let mut set = layout::applied(&heads, &settings);
                                    if held {
                                        set = battery::on_mains(&store.saved, &set, lid_closed);
                                    }
                                    if trying {
                                        trial = Some(trial::Trial::new(
                                            set,
                                            layout::key(&heads, lid_closed),
                                            std::time::Instant::now(),
                                        ));
                                    } else {
                                        // A plain apply keeps whatever a try had set too.
                                        trial = None;
                                        remember(&mut store, &set, lid_closed);
                                    }
                                    tries = 0;
                                    Ok(said)
                                }
                                Ok(false) => {
                                    Err("the monitors changed meanwhile; try again".into())
                                }
                                Err(error) => Err(error),
                            },
                            Err(error) => Err(error),
                        },
                        Err(error) => Err(error),
                    };
                    let _ = reply.send(result).await;
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), String>(())
    };
    match select(pin!(main), pin!(power)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Ok(()),
    }
}

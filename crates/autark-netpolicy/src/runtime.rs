//! The daemon: the netlink socket for the log, the threads, and the bus name.
//!
//! Nothing here is run by the tests (it needs root and a kernel with nfnetlink_log); what it decides is in
//! [`crate::engine`], [`crate::nflog`] and [`crate::gate`].

use std::os::fd::OwnedFd;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autark_common::launch::GATE_NAME;
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, netlink};

use crate::engine::{Engine, NoticeEvent};
use crate::gate::{Gate, PATH, Polkit};
use crate::host::{Paths, SystemHost};
use crate::nflog;
use crate::notice::UserBusNotifier;
use crate::render::NFLOG_GROUP;

/// How often the engine looks at the world.
const TICK: Duration = Duration::from_secs(2);

type Shared = Arc<Mutex<Engine<SystemHost>>>;

fn lock(engine: &Shared) -> std::sync::MutexGuard<'_, Engine<SystemHost>> {
    engine
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Binds a `NETLINK_NETFILTER` socket to the log group. This fails on a kernel without `NETFILTER_NETLINK_LOG`.
fn open_log() -> Result<OwnedFd, String> {
    let fd = rustix::net::socket(
        AddressFamily::NETLINK,
        SocketType::RAW,
        Some(netlink::NETFILTER),
    )
    .map_err(|err| format!("netlink socket: {err}"))?;
    rustix::net::bind(&fd, &netlink::SocketAddrNetlink::new(0, 0))
        .map_err(|err| format!("netlink bind: {err}"))?;
    let mut buf = [0u8; 4096];
    for request in nflog::config_requests(NFLOG_GROUP) {
        rustix::net::send(&fd, &request, SendFlags::empty())
            .map_err(|err| format!("nflog request: {err}"))?;
        let (read, _) = rustix::net::recv(&fd, &mut buf[..], RecvFlags::empty())
            .map_err(|err| format!("nflog reply: {err}"))?;
        if let Some(errno) = nflog::failure(&buf[..read]) {
            return Err(format!(
                "nflog: {}",
                std::io::Error::from_raw_os_error(errno)
            ));
        }
    }
    Ok(fd)
}

fn read_log(fd: OwnedFd, engine: Shared) {
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match rustix::net::recv(&fd, &mut buf[..], RecvFlags::empty()) {
            Ok((read, _)) => {
                for (tag, dest) in nflog::asks(&buf[..read]) {
                    lock(&engine).ask_packet(tag, dest);
                }
            }
            // The kernel dropped messages because we were slow: the next packet of the app asks again.
            Err(rustix::io::Errno::NOBUFS) | Err(rustix::io::Errno::INTR) => {}
            Err(err) => {
                eprintln!("autark-netpolicy: reading the log: {err}");
                std::process::exit(1);
            }
        }
    }
}

pub fn run() -> Result<(), String> {
    if !rustix::process::geteuid().is_root() {
        return Err("it has to run as root".into());
    }
    // A thread that panics would leave the engine half done: stop, and let systemd start it again.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("autark-netpolicy: {info}");
        std::process::exit(101);
    }));

    // The log first: if the kernel cannot do it, nothing has been changed yet.
    let log = open_log()?;
    let (events_tx, events_rx) = mpsc::channel::<NoticeEvent>();
    let host = SystemHost::new(Paths::default(), Box::new(UserBusNotifier::new(events_tx)));
    let engine: Shared = Arc::new(Mutex::new(Engine::new(host)));

    // Hold the engine while the bus name is taken and the rules are loaded: an `Admit` that arrives in between waits
    // for the rules instead of finding no gate and letting the app run outside them.
    let guard = lock(&engine);
    let connection = async_io::block_on(
        zbus::connection::Builder::system()
            .name(GATE_NAME)
            .serve_at(
                PATH,
                Gate {
                    engine: engine.clone(),
                    authority: Arc::new(Polkit::default()),
                    limiter: Default::default(),
                },
            )
            .build(),
    )
    .map_err(|err| format!("the bus name {GATE_NAME}: {err}"))?;
    let mut guard = guard;
    guard.start()?;
    drop(guard);

    let reader = engine.clone();
    std::thread::Builder::new()
        .name("log".into())
        .spawn(move || read_log(log, reader))
        .map_err(|e| e.to_string())?;
    let ticker = engine.clone();
    std::thread::Builder::new()
        .name("tick".into())
        .spawn(move || {
            loop {
                std::thread::sleep(TICK);
                lock(&ticker).tick();
            }
        })
        .map_err(|e| e.to_string())?;
    let answers = engine.clone();
    std::thread::Builder::new()
        .name("answers".into())
        .spawn(move || {
            for event in events_rx {
                lock(&answers).notice_event(event);
            }
        })
        .map_err(|e| e.to_string())?;

    let _keep = connection;
    loop {
        std::thread::park();
    }
}

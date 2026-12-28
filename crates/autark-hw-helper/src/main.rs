//! Root helper for autark-hw, started by D-Bus on demand as `org.autark.Hardware1` on the system bus; it exits after a
//! minute without calls. It does three things, each only for what `policy` allows and only after polkit agrees:
//!   WriteSetting  sets a power profile, a battery charge limit, charging behaviour or the CPU's temperature offset
//!   Hold          sets Cooler Boost or one of the CPU's heat limits until the caller calls Release, leaves the bus or
//!                 doesn't ask again for two minutes; then what was there is put back (see `holds`)
//!                 (`Forget` ends a hold without that, once someone has changed the setting by hand)
//!   LoadModule    loads a kernel module that drives hardware that's here
//! and answers `Loadable` for anyone: the modules that could be loaded for the hardware that's here.
//!
//! It stays while something is held. `--revert` puts back what a helper that died was holding; the unit runs it as the
//! helper stops, and another one as the laptop starts.

#[cfg(test)]
mod bus_test;
mod holds;
mod policy;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::task::Poll;
use std::time::{Duration, Instant};

use autark_hw::doctor::{self, Machine, Status};
use autark_hw::{aliases, devices};
use holds::Holds;
use zbus::message::Header;

const IDLE: Duration = Duration::from_secs(60);
/// How often holds are looked at: a lapsed lease or a caller that left is noticed within this.
const CHECK: Duration = Duration::from_secs(10);
/// How long the bus may take to say whether a caller is still on it; zbus itself would wait for ever.
const ANSWER: Duration = Duration::from_secs(2);
/// What the settings that are held now were before; the unit's StateDirectory.
const HOLDS: &str = "/var/lib/autark-hw-helper/holds";

#[zbus::proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Authority {
    fn check_authorization(
        &self,
        subject: &(&str, HashMap<&str, zbus::Variant<'_>>),
        action_id: &str,
        details: HashMap<&str, &str>,
        flags: u32,
        cancellation_id: &str,
    ) -> zbus::Result<(bool, bool, HashMap<String, String>)>;
}

/// The caller's own name on the bus, as the bus gives it.
fn sender(header: &Header<'_>) -> zbus::fdo::Result<String> {
    header
        .sender()
        .map(|sender| sender.to_string())
        .ok_or_else(|| zbus::fdo::Error::AuthFailed("no sender".to_owned()))
}

/// Asks polkit whether whoever called is allowed `action`. With `ask` it may put a password prompt in front of them, if
/// its rules say so.
async fn authorize(
    connection: &zbus::Connection,
    header: &Header<'_>,
    action: &str,
    ask: bool,
) -> zbus::fdo::Result<()> {
    let sender = sender(header)?;
    let authority = AuthorityProxy::new(connection)
        .await
        .map_err(|error| zbus::fdo::Error::Failed(format!("polkit: {error}")))?;
    let subject = (
        "system-bus-name",
        HashMap::from([("name", zbus::Variant::from(sender.as_str()))]),
    );
    let (authorized, _challenge, _details) = authority
        .check_authorization(&subject, action, HashMap::new(), u32::from(ask), "")
        .await
        .map_err(|error| zbus::fdo::Error::Failed(format!("polkit: {error}")))?;
    if authorized {
        Ok(())
    } else {
        Err(zbus::fdo::Error::AuthFailed(format!(
            "not allowed: {action}"
        )))
    }
}

/// What `future` gives, or `None` if that takes longer than `limit`.
async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Option<T> {
    let mut future = std::pin::pin!(future);
    let mut timer = std::pin::pin!(async_io::Timer::after(limit));
    std::future::poll_fn(|context| match future.as_mut().poll(context) {
        Poll::Ready(value) => Poll::Ready(Some(value)),
        Poll::Pending => timer.as_mut().poll(context).map(|_| None),
    })
    .await
}

struct Helper {
    called: Mutex<Instant>,
    /// Where `/sys` is; a test points it elsewhere.
    sys: PathBuf,
    holds: Mutex<Holds>,
}

impl Helper {
    /// Puts back first what an earlier helper was holding when it died.
    fn new(sys: &Path, holds: &Path) -> Helper {
        let mut holds = Holds::open(sys, holds);
        holds.put_back();
        Helper {
            called: Mutex::new(Instant::now()),
            sys: sys.to_owned(),
            holds: Mutex::new(holds),
        }
    }

    /// The callers that hold something and have left the bus.
    async fn gone(&self, connection: &zbus::Connection) -> zbus::Result<Vec<String>> {
        let holders = self.holds.lock().unwrap().holders();
        let mut gone = Vec::new();
        if !holders.is_empty() {
            let bus = zbus::fdo::DBusProxy::new(connection).await?;
            for name in holders {
                if !bus.name_has_owner(name.as_str().try_into()?).await? {
                    gone.push(name);
                }
            }
        }
        Ok(gone)
    }

    /// Ends the holds whose lease is over at `now`, then those whose caller has left the bus. The leases come first and
    /// the bus gets only `ANSWER` to say who is there, so one that stalls keeps no lease alive, now or the next time.
    async fn end_holds(&self, connection: &zbus::Connection, now: Instant) {
        self.holds.lock().unwrap().end(now, &[]);
        match within(ANSWER, self.gone(connection)).await {
            Some(Ok(gone)) => self.holds.lock().unwrap().end(now, &gone),
            Some(Err(error)) => eprintln!("hardware helper: who is still on the bus: {error}"),
            None => eprintln!("hardware helper: the bus doesn't say who is still on it"),
        }
    }

    /// Whether nothing is held and no one has called for a while.
    fn idle(&self) -> bool {
        self.holds.lock().unwrap().holders().is_empty()
            && self.called.lock().unwrap().elapsed() > IDLE
    }
}

/// The modules that drive hardware here and aren't loaded, by looking at this machine as root sees it.
fn loadable() -> Vec<String> {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    let devices = devices::read();
    let aliases = aliases::load(&kernel);
    let loaded = doctor::loaded_modules();
    let findings = doctor::diagnose(&Machine {
        devices: &devices,
        aliases: &aliases,
        loaded: &loaded,
        notes: &[],
        firmware_root: Path::new("/lib/firmware"),
    });
    let findings = doctor::without_blocked(findings, &autark_hw::blocklist::system());
    let mut modules: Vec<String> = findings
        .into_iter()
        .filter_map(|finding| {
            if let Status::Loadable(modules) = finding.status {
                Some(modules)
            } else {
                None
            }
        })
        .flatten()
        .collect();
    modules.sort();
    modules.dedup();
    modules
}

#[zbus::interface(name = "org.autark.Hardware1")]
impl Helper {
    /// Sets one of the settings `policy` knows, such as `/sys/firmware/acpi/platform_profile`, to a value it takes.
    async fn write_setting(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        path: String,
        value: String,
    ) -> zbus::fdo::Result<()> {
        *self.called.lock().unwrap() = Instant::now();
        let (file, text) =
            policy::setting(&self.sys, &path, &value).map_err(zbus::fdo::Error::InvalidArgs)?;
        authorize(
            connection,
            &header,
            "org.autark.hardware.write-setting",
            true,
        )
        .await?;
        let mut holds = self.holds.lock().unwrap();
        holds::write(&file, &text)?;
        holds.drop_record(&path);
        Ok(())
    }

    /// Sets one of the settings that can be held to a value it takes, for as long as the caller stays on the bus and asks
    /// again within two minutes. Asking again with the same value writes nothing, so look first whether the setting was
    /// changed by hand; `WriteSetting` on it ends the hold. Meant for a program in the background, so polkit never
    /// prompts for it.
    async fn hold(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        path: String,
        value: String,
    ) -> zbus::fdo::Result<()> {
        *self.called.lock().unwrap() = Instant::now();
        policy::hold(&self.sys, &path, &value).map_err(zbus::fdo::Error::InvalidArgs)?;
        let caller = sender(&header)?;
        authorize(
            connection,
            &header,
            "org.autark.hardware.write-setting",
            false,
        )
        .await?;
        // A caller that was restarted finds its own old hold still here.
        self.end_holds(connection, Instant::now()).await;
        self.holds
            .lock()
            .unwrap()
            .hold(&caller, &path, &value, Instant::now())
    }

    /// Puts back what a setting was before the caller held it. Only the caller that holds it can, so polkit isn't asked.
    async fn release(
        &self,
        #[zbus(header)] header: Header<'_>,
        path: String,
    ) -> zbus::fdo::Result<()> {
        *self.called.lock().unwrap() = Instant::now();
        let caller = sender(&header)?;
        self.holds.lock().unwrap().release(&caller, &path)
    }

    /// Ends the caller's own hold and leaves the setting as it is: for one that someone changed by hand while it was held,
    /// which `Release` would undo. Refused while the setting still is what the hold made it, or any program could use a
    /// hold to change it for good. Only the caller that holds it can, so polkit isn't asked.
    async fn forget(
        &self,
        #[zbus(header)] header: Header<'_>,
        path: String,
    ) -> zbus::fdo::Result<()> {
        *self.called.lock().unwrap() = Instant::now();
        let caller = sender(&header)?;
        self.holds.lock().unwrap().let_go(&caller, &path)
    }

    /// Loads `name`, but only if it's one that `Loadable` lists: hardware that's here has it for a driver.
    async fn load_module(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> zbus::fdo::Result<()> {
        *self.called.lock().unwrap() = Instant::now();
        if !policy::module_name(&name) {
            return Err(zbus::fdo::Error::InvalidArgs(
                "that isn't a module name".to_owned(),
            ));
        }
        // modprobe loads a module named outright even when a blocklist says no, so the helper says no for it.
        if autark_hw::blocklist::is_blocked(&autark_hw::blocklist::system(), &name) {
            return Err(zbus::fdo::Error::AccessDenied(
                "that driver is switched off by this system's settings".to_owned(),
            ));
        }
        let candidates = blocking::unblock(loadable).await;
        if !candidates
            .iter()
            .any(|candidate| candidate.replace('-', "_") == name.replace('-', "_"))
        {
            return Err(zbus::fdo::Error::AccessDenied(
                "no hardware here needs that module".to_owned(),
            ));
        }
        authorize(connection, &header, "org.autark.hardware.load-driver", true).await?;
        let output =
            blocking::unblock(move || Command::new("/usr/sbin/modprobe").arg(&name).output())
                .await
                .map_err(|error| zbus::fdo::Error::Failed(format!("modprobe: {error}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(zbus::fdo::Error::Failed(
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .next()
                    .unwrap_or("modprobe failed")
                    .to_owned(),
            ))
        }
    }

    /// The modules that could be loaded for the hardware that's here.
    async fn loadable(&self) -> Vec<String> {
        *self.called.lock().unwrap() = Instant::now();
        blocking::unblock(loadable).await
    }
}

fn main() {
    let (sys, holds) = (Path::new("/sys"), Path::new(HOLDS));
    if std::env::args().nth(1).as_deref() == Some("--revert") {
        std::process::exit(if Holds::open(sys, holds).put_back() {
            0
        } else {
            1
        });
    }
    let result = async_io::block_on(async {
        let helper = Helper::new(sys, holds);
        let connection = zbus::connection::Builder::system()
            .name("org.autark.Hardware1")
            .serve_at("/org/autark/Hardware1", helper)
            .build()
            .await?;
        let iface = connection
            .object_server()
            .interface::<_, Helper>("/org/autark/Hardware1")
            .await?;
        loop {
            async_io::Timer::after(CHECK).await;
            let helper = iface.get().await;
            helper.end_holds(&connection, Instant::now()).await;
            if helper.idle() {
                return zbus::Result::Ok(());
            }
        }
    });
    if let Err(error) = result {
        eprintln!("hardware helper: {error}");
        std::process::exit(1);
    }
}

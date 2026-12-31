//! A stand-in for UDisks2, for Files' USB drives: it owns `org.freedesktop.UDisks2` on a private bus
//! (`fake_udisks --private-bus [mode...]`) and serves what Files reads: an object manager with a USB
//! stick (a drive, and a block device with a file system) and a system disk (a non-removable NVMe
//! with a system volume) that Files must leave out. `Mount` makes a folder with a few files and
//! sets the mount points, `Unmount` clears them, and `PowerOff` / `Eject` make the stick disappear,
//! each with the signals the real service sends, and failures with the real error names.
//!
//! Modes: `mounted` starts with the stick mounted; `two` gives it a second volume, BACKUP; `hidden`
//! adds a hidden partition that is mounted (the drive is busy even when it is the only one);
//! `busy` makes Unmount fail with DeviceBusy and `slow` never answer (the drive stays ejecting);
//! `deny` makes Mount fail with NotAuthorized and `dismissed` with NotAuthorizedDismissed; `stuck`
//! makes PowerOff fail. `label=<name>` names the
//! stick's volume (USB STICK) and `size=<bytes>` is what every volume says it holds (16 GB).
//!
//! Mount puts a few files in an empty folder, and leaves one that holds something as it is.
//!
//! The mounts are made in `$FAKE_UDISKS_MEDIA` (default: a folder of the temporary folder); give
//! Files the same folder in `AUTARK_FILES_MEDIA`, and `DBUS_SYSTEM_BUS_ADDRESS` set to the private
//! bus's address, which is where it looks for UDisks2. The fake refuses the live session's bus, and
//! never touches a real disk.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, OwnedVariant};

#[path = "../../autark-bar/examples/fake/guard.rs"]
mod guard;

const ROOT: &str = "/org/freedesktop/UDisks2";
const STICK: &str = "/org/freedesktop/UDisks2/drives/Fake_USB_Stick";
const DISK: &str = "/org/freedesktop/UDisks2/drives/Fake_NVMe";

type Options = HashMap<String, OwnedVariant>;

/// UDisks2's errors, under their real names (`org.freedesktop.UDisks2.Error.…`).
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.UDisks2.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    AlreadyMounted(String),
    NotMounted(String),
    DeviceBusy(String),
    NotAuthorized(String),
    NotAuthorizedDismissed(String),
    Failed(String),
}

#[derive(Default)]
struct Modes {
    busy: bool,
    slow: bool,
    deny: bool,
    dismissed: bool,
    stuck: bool,
}

/// The folders the mounts are made in.
struct Media(PathBuf);

struct Drive {
    path: &'static str,
    removable: bool,
    bus: &'static str,
    can_power_off: bool,
    modes: Arc<Modes>,
    /// The block devices on it, removed with it.
    volumes: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Drive")]
impl Drive {
    #[zbus(property)]
    fn vendor(&self) -> String {
        "Fake".to_owned()
    }

    #[zbus(property)]
    fn model(&self) -> String {
        if self.removable { "USB Stick" } else { "NVMe" }.to_owned()
    }

    #[zbus(property)]
    fn removable(&self) -> bool {
        self.removable
    }

    #[zbus(property)]
    fn ejectable(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_power_off(&self) -> bool {
        self.can_power_off
    }

    #[zbus(property)]
    fn connection_bus(&self) -> String {
        self.bus.to_owned()
    }

    async fn power_off(
        &self,
        _options: Options,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> Result<(), Error> {
        eprintln!("fake_udisks: PowerOff {}", self.path);
        if self.modes.stuck {
            return Err(Error::Failed("the drive wouldn't power off".to_owned()));
        }
        let volumes: Vec<String> = self.volumes.lock().unwrap().drain(..).collect();
        for volume in volumes {
            let _ = server.remove::<Filesystem, _>(volume.as_str()).await;
            let _ = server.remove::<Block, _>(volume.as_str()).await;
        }
        // Its own path, not the stick's: the system disk can't be taken away by asking the stick.
        let _ = server.remove::<Drive, _>(self.path).await;
        Ok(())
    }

    async fn eject(
        &self,
        options: Options,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> Result<(), Error> {
        self.power_off(options, server).await
    }
}

struct Block {
    drive: String,
    label: String,
    hidden: bool,
    system: bool,
    size: u64,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Block")]
impl Block {
    #[zbus(property)]
    fn drive(&self) -> ObjectPath<'_> {
        ObjectPath::try_from(self.drive.as_str()).unwrap()
    }

    #[zbus(property)]
    fn id_label(&self) -> String {
        self.label.clone()
    }

    #[zbus(property)]
    fn id_type(&self) -> String {
        "vfat".to_owned()
    }

    #[zbus(property)]
    fn size(&self) -> u64 {
        self.size
    }

    #[zbus(property)]
    fn hint_ignore(&self) -> bool {
        self.hidden
    }

    #[zbus(property)]
    fn hint_system(&self) -> bool {
        self.system
    }
}

struct Filesystem {
    label: String,
    media: Arc<Media>,
    modes: Arc<Modes>,
    mounted: Mutex<Option<PathBuf>>,
}

impl Filesystem {
    /// What Mount does, without the modes (the hidden partition is mounted at the start).
    async fn do_mount(&self, emitter: &SignalEmitter<'_>) -> Result<String, Error> {
        if let Some(path) = self.mounted.lock().unwrap().clone() {
            return Err(Error::AlreadyMounted(format!(
                "Device is already mounted at `{}'",
                path.display()
            )));
        }
        let path = self.media.0.join(&self.label);
        let failed = |error: std::io::Error| Error::Failed(error.to_string());
        std::fs::create_dir_all(&path).map_err(failed)?;
        if std::fs::read_dir(&path).map_err(failed)?.next().is_none() {
            std::fs::create_dir(path.join("Photos")).map_err(failed)?;
            for (name, text) in [
                ("notes.txt", "from the stick\n"),
                ("Photos/cat.txt", "meow\n"),
            ] {
                let _ = std::fs::write(path.join(name), text);
            }
        }
        *self.mounted.lock().unwrap() = Some(path.clone());
        eprintln!("fake_udisks: Mount {}", path.display());
        self.mount_points_changed(emitter).await?;
        Ok(path.to_string_lossy().into_owned())
    }
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl Filesystem {
    #[zbus(property)]
    fn mount_points(&self) -> Vec<Vec<u8>> {
        self.mounted
            .lock()
            .unwrap()
            .iter()
            .map(|path| {
                let mut bytes = path.to_string_lossy().into_owned().into_bytes();
                bytes.push(0);
                bytes
            })
            .collect()
    }

    async fn mount(
        &self,
        _options: Options,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<String, Error> {
        if self.modes.dismissed {
            return Err(Error::NotAuthorizedDismissed(
                "The authentication dialog was dismissed".to_owned(),
            ));
        }
        if self.modes.deny {
            return Err(Error::NotAuthorized(
                "Not authorized to perform operation".to_owned(),
            ));
        }
        self.do_mount(&emitter).await
    }

    async fn unmount(
        &self,
        _options: Options,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        if self.modes.busy {
            return Err(Error::DeviceBusy(
                "Error unmounting: target is busy".to_owned(),
            ));
        }
        if self.modes.slow {
            eprintln!("fake_udisks: Unmount {} never ends", self.label);
            std::future::pending::<()>().await;
        }
        if self.mounted.lock().unwrap().take().is_none() {
            return Err(Error::NotMounted("Device is not mounted".to_owned()));
        }
        eprintln!("fake_udisks: Unmount {}", self.label);
        self.mount_points_changed(&emitter).await?;
        Ok(())
    }
}

/// A volume's two interfaces at `object`.
struct Volume<'a> {
    object: String,
    drive: &'a str,
    label: &'a str,
    hidden: bool,
    system: bool,
}

async fn add_volume(
    server: &zbus::ObjectServer,
    volume: &Volume<'_>,
    size: u64,
    media: &Arc<Media>,
    modes: &Arc<Modes>,
) -> zbus::Result<()> {
    let block = Block {
        drive: volume.drive.to_owned(),
        label: volume.label.to_owned(),
        hidden: volume.hidden,
        system: volume.system,
        size,
    };
    server.at(volume.object.as_str(), block).await?;
    server
        .at(
            volume.object.as_str(),
            Filesystem {
                label: volume.label.to_owned(),
                media: media.clone(),
                modes: modes.clone(),
                mounted: Mutex::new(None),
            },
        )
        .await?;
    Ok(())
}

fn main() {
    let args = guard::private_bus_only("fake_udisks", "org.freedesktop.UDisks2");
    let has = |mode: &str| args.iter().any(|arg| arg == mode);
    let modes = Arc::new(Modes {
        busy: has("busy"),
        slow: has("slow"),
        deny: has("deny"),
        dismissed: has("dismissed"),
        stuck: has("stuck"),
    });
    let media = Arc::new(Media(std::env::var_os("FAKE_UDISKS_MEDIA").map_or_else(
        || std::env::temp_dir().join(format!("fake_udisks_{}", std::process::id())),
        PathBuf::from,
    )));
    let (mounted, two, hidden) = (has("mounted"), has("two"), has("hidden"));
    let value = |key: &str| args.iter().find_map(|arg| arg.strip_prefix(key));
    let label = value("label=").unwrap_or("USB STICK").to_owned();
    let size = match value("size=").map(str::parse) {
        None => 16_000_000_000,
        Some(Ok(size)) => size,
        Some(Err(error)) => {
            eprintln!("fake_udisks: size= takes bytes: {error}");
            std::process::exit(2);
        }
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let connection = zbus::connection::Builder::session()
            .name("org.freedesktop.UDisks2")
            .build()
            .await?;
        let server = connection.object_server();
        server.at(ROOT, zbus::fdo::ObjectManager).await?;
        let block = |name: &str| format!("{ROOT}/block_devices/{name}");
        let mut volumes = vec![("sdb1", label.as_str(), false)];
        if two {
            volumes.push(("sdb2", "BACKUP", false));
        }
        if hidden {
            volumes.push(("sdb3", "HIDDEN", true));
        }
        let on_stick = Arc::new(Mutex::new(
            volumes.iter().map(|(name, _, _)| block(name)).collect(),
        ));
        server
            .at(
                STICK,
                Drive {
                    path: STICK,
                    removable: true,
                    bus: "usb",
                    can_power_off: true,
                    modes: modes.clone(),
                    volumes: on_stick,
                },
            )
            .await?;
        // The system disk: not removable, on NVMe, a system volume. Files must not list it.
        server
            .at(
                DISK,
                Drive {
                    path: DISK,
                    removable: false,
                    bus: "nvme",
                    can_power_off: false,
                    modes: modes.clone(),
                    volumes: Arc::default(),
                },
            )
            .await?;
        for (name, label, hidden) in &volumes {
            let volume = Volume {
                object: block(name),
                drive: STICK,
                label,
                hidden: *hidden,
                system: false,
            };
            add_volume(server, &volume, size, &media, &modes).await?;
        }
        let system = Volume {
            object: block("nvme0n1p2"),
            drive: DISK,
            label: "Autark",
            hidden: false,
            system: true,
        };
        add_volume(server, &system, size, &media, &modes).await?;
        // What starts mounted: the stick if asked, and always the hidden partition.
        let start: Vec<String> = [(mounted, "sdb1"), (hidden, "sdb3")]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, name)| block(name))
            .collect();
        for object in start {
            if let Ok(iface) = server.interface::<_, Filesystem>(object.as_str()).await {
                let emitter = iface.signal_emitter().clone();
                let _ = iface.get().await.do_mount(&emitter).await;
            }
        }
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_udisks: {error}");
        std::process::exit(1);
    }
}

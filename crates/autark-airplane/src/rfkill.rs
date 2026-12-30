//! The kernel's radio switch: 8-byte events written to `/dev/rfkill`, and a fake one for a fake laptop.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

/// Where radios are switched. Each write is one `struct rfkill_event`.
pub trait Rfkill: Send + Sync {
    /// Fails when radios can't be switched, so that nothing is started that could not be undone.
    fn open(&self) -> io::Result<Box<dyn Write>>;
}

/// `/dev/rfkill`.
pub struct DevRfkill(pub PathBuf);

impl Rfkill for DevRfkill {
    fn open(&self) -> io::Result<Box<dyn Write>> {
        Ok(Box::new(append(&self.0)?))
    }
}

/// For a fake laptop: keeps the events in a file and does to the fake sysfs what the kernel would.
pub struct FakeRfkill {
    pub device: PathBuf,
    pub sys: PathBuf,
}

impl Rfkill for FakeRfkill {
    fn open(&self) -> io::Result<Box<dyn Write>> {
        Ok(Box::new(FakeDevice { events: append(&self.device)?, sys: self.sys.clone() }))
    }
}

struct FakeDevice {
    events: File,
    sys: PathBuf,
}

impl Write for FakeDevice {
    fn write(&mut self, event: &[u8]) -> io::Result<usize> {
        let [a, b, c, d, _, _, soft, _] = *event else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        self.events.write_all(event)?;
        let index = u32::from_ne_bytes([a, b, c, d]);
        let file = self.sys.join(format!("class/rfkill/rfkill{index}/soft"));
        // As with the kernel, a radio that isn't there is not an error.
        if file.exists() {
            fs::write(file, if soft == 1 { "1\n" } else { "0\n" })?;
        }
        Ok(event.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn append(path: &std::path::Path) -> io::Result<File> {
    OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|error| crate::context(error, path))
}

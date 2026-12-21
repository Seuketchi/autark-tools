//! Sources: downloaded once into the sources folder, and checked against the recipe every time they're used.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use md5::Digest;

use crate::config::Config;
use crate::error::{Context, Result, fail};
use crate::recipe::{Recipe, Source};

/// The recipe's sources, each present and matching its checksum.
pub fn sources(config: &Config, recipe: &Recipe) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(&config.sources).ctx(&config.sources)?;
    recipe
        .sources
        .iter()
        .map(|source| one(config, recipe, source))
        .collect()
}

fn one(config: &Config, recipe: &Recipe, source: &Source) -> Result<PathBuf> {
    if source.checksum == "-" {
        return fail(format!(
            "{}: no checksum recorded for {}; add one to {}.sh before building",
            recipe.name, source.file, recipe.name
        ));
    }
    let path = config.sources.join(&source.file);
    if !path.exists() {
        println!("   downloading {}", source.url);
        download(&source.url, &path)?;
    }
    let actual = checksum(&path, &source.checksum)?;
    if actual != source.checksum {
        return fail(format!(
            "{}: {} doesn't match its checksum\n  recipe: {}\n  file:   {actual}\nDelete it to download again.",
            recipe.name,
            path.display(),
            source.checksum
        ));
    }
    Ok(path)
}

fn download(url: &str, path: &Path) -> Result<()> {
    let partial = path.with_extension("part");
    if url.starts_with("ftp://") {
        // ureq speaks http and https only. curl is run for ftp, restricted to it, and the checksum still decides.
        let status = std::process::Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=ftp",
                "--connect-timeout",
                "30",
                // Under a byte a second for a minute counts as stalled.
                "--speed-limit",
                "1",
                "--speed-time",
                "60",
                "--output",
            ])
            .arg(&partial)
            .arg(url)
            .status()
            .ctx("curl")?;
        if !status.success() {
            let _ = std::fs::remove_file(&partial);
            return fail(format!("{url}: curl failed ({status})"));
        }
        return std::fs::rename(&partial, path).ctx(path);
    }
    let response = agent().get(url).call().ctx(url)?;
    let reader = response.into_body().into_reader();
    let file = std::fs::File::create(&partial).ctx(&partial)?;
    if let Err(error) = copy_watched(reader, file, STALL) {
        let _ = std::fs::remove_file(&partial);
        return fail(format!("{url}: {error}"));
    }
    std::fs::rename(&partial, path).ctx(path)
}

/// How long a download may go without a byte before it's given up, so a stalled server can't hold the package lock
/// for ever.
pub const STALL: Duration = Duration::from_secs(60);

/// An HTTP client that gives up on a server that doesn't answer: connecting, and waiting for the reply's headers.
/// The body is watched by [`copy_watched`].
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(STALL))
        .build()
        .into()
}

/// Copies `reader` into `file` and flushes it, failing once no byte has come for `stall`. The copy runs on a thread
/// of its own; a stalled one is left behind, blocked, and ends with the process.
pub fn copy_watched(
    mut reader: impl Read + Send + 'static,
    mut file: std::fs::File,
    stall: Duration,
) -> std::io::Result<()> {
    let start = Instant::now();
    let last = Arc::new(AtomicU64::new(0));
    let (done, finished) = mpsc::channel();
    let progress = last.clone();
    std::thread::spawn(move || {
        let mut buffer = vec![0; 1 << 16];
        let outcome = loop {
            match reader.read(&mut buffer) {
                Ok(0) => break file.flush(),
                Ok(read) => {
                    progress.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
                    if let Err(error) = file.write_all(&buffer[..read]) {
                        break Err(error);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error),
            }
        };
        let _ = done.send(outcome);
    });
    let tick = (stall / 4).max(Duration::from_millis(10));
    loop {
        match finished.recv_timeout(tick) {
            Ok(outcome) => return outcome,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(std::io::Error::other("the download stopped"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let quiet = start.elapsed() - Duration::from_millis(last.load(Ordering::Relaxed));
                if quiet >= stall {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("no data for {} seconds; giving up", stall.as_secs()),
                    ));
                }
            }
        }
    }
}

/// The file's checksum in the same kind and form as `like` (`md5:…` or `sha256:…`).
pub fn checksum(path: &Path, like: &str) -> Result<String> {
    let mut file = std::fs::File::open(path).ctx(path)?;
    if like.starts_with("md5:") {
        Ok(format!(
            "md5:{}",
            hex(&digest::<md5::Md5>(&mut file).ctx(path)?)
        ))
    } else {
        Ok(format!(
            "sha256:{}",
            hex(&digest::<sha2::Sha256>(&mut file).ctx(path)?)
        ))
    }
}

pub fn digest<D: Digest>(reader: &mut (impl Read + ?Sized)) -> std::io::Result<Vec<u8>> {
    let mut hasher = D::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(hasher.finalize().to_vec());
        }
        hasher.update(&buffer[..read]);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A file's sha256, as the file lists record it.
pub fn sha256(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).ctx(path)?;
    Ok(hex(&digest::<sha2::Sha256>(&mut file).ctx(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends a few bytes, then nothing, like a server that stopped.
    struct Stalls(bool);

    impl Read for Stalls {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                std::thread::sleep(Duration::from_secs(30));
                return Ok(0);
            }
            buffer[..3].copy_from_slice(b"abc");
            Ok(3)
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("fetch-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_download_that_stops_sending_is_given_up() {
        let dir = scratch("stall");
        let file = std::fs::File::create(dir.join("out")).unwrap();
        let start = Instant::now();
        let error = copy_watched(Stalls(false), file, Duration::from_millis(300)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_download_that_keeps_coming_is_copied_whole() {
        let dir = scratch("whole");
        let path = dir.join("out");
        let data = vec![7u8; 200_000];
        copy_watched(
            std::io::Cursor::new(data.clone()),
            std::fs::File::create(&path).unwrap(),
            Duration::from_millis(300),
        )
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), data);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

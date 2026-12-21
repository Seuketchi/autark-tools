//! Picking a file for Kith to read: the rules, and opening it at the moment you pick it.
//!
//! Kith reads a file only when the shell's UI opened it for you and handed the open file to Kith's Gate (K4 in
//! `docs/research/kith-os-enforcement.md`, autark). Kith's cage holds no path into your home folder; the open file is
//! the grant. The rules are the ones `autark-ai` checked on paths before: a file in your home folder, never a dotfile
//! or anything in a dot-folder (keys, tokens and browser profiles live there), and never through a link that leads
//! out or into a dot-folder.
//!
//! [`open`] checks the path as written and once links are followed, then opens the real path beneath your real home
//! folder with no link followed anywhere on the way (`openat2`), so nothing can be swapped in between the check and
//! the open. What it opens must be a regular file; a FIFO doesn't hang it.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};

/// Your home folder, from `HOME`.
pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// `path` resolved under your home folder if it may be picked, else why not. See [`allowed_in`].
pub fn allowed(path: &str) -> Result<PathBuf, String> {
    allowed_in(path, &home())
}

/// `path` (`~/…`, absolute, or relative to `home`) resolved under `home` if it may be picked, else why not. The
/// check runs on the path as written and again once links are followed, so a link can't lead out.
pub fn allowed_in(path: &str, home: &Path) -> Result<PathBuf, String> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if path.starts_with('/') => PathBuf::from(path),
        None => home.join(path),
    };
    inside(&path, home)?;
    if let (Ok(real), Ok(real_home)) = (path.canonicalize(), home.canonicalize()) {
        inside(&real, &real_home)?;
    }
    Ok(path)
}

/// The part of `path` under `home`, if it is in it and has no dot-named part.
fn inside<'a>(path: &'a Path, home: &Path) -> Result<&'a Path, String> {
    let rest = path
        .strip_prefix(home)
        .map_err(|_| "it isn't in your home folder".to_owned())?;
    for part in rest.components() {
        match part {
            Component::Normal(name) if name.to_string_lossy().starts_with('.') => {
                return Err("Kith doesn't read dotfiles or dot-folders".to_owned());
            }
            Component::Normal(_) => {}
            _ => return Err("it isn't in your home folder".to_owned()),
        }
    }
    if rest.as_os_str().is_empty() {
        return Err("that's your home folder, not a file".to_owned());
    }
    Ok(rest)
}

/// `path` under your home folder written as `~/…`.
pub fn shown(path: &Path) -> String {
    shown_in(path, &home())
}

fn shown_in(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// A file picked for Kith, open for reading.
#[derive(Debug)]
pub struct Picked {
    /// As you'd write it: `~/notes/todo.md`.
    pub name: String,
    pub file: File,
    /// Its size when it was opened.
    pub bytes: u64,
}

/// Opens the file at `path` for Kith, if it may be picked: see the module doc.
pub fn open(path: &str) -> Result<Picked, String> {
    open_in(path, &home())
}

/// [`open`] with `home` as the home folder.
pub fn open_in(path: &str, home: &Path) -> Result<Picked, String> {
    let written = allowed_in(path, home)?;
    let missing = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => "there's no such file".to_owned(),
        _ => error.to_string(),
    };
    let real = written.canonicalize().map_err(missing)?;
    let real_home = home.canonicalize().map_err(|error| error.to_string())?;
    let rest = inside(&real, &real_home)?;
    let home_fd = rustix::fs::open(
        &real_home,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| error.to_string())?;
    let fd: OwnedFd = rustix::fs::openat2(
        &home_fd,
        rest,
        // Non-blocking, so a FIFO doesn't wait for a writer; it is refused below anyway.
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|error| match error {
        rustix::io::Errno::NOENT => "there's no such file".to_owned(),
        rustix::io::Errno::LOOP => "it changed into a link as it was opened".to_owned(),
        other => other.to_string(),
    })?;
    let stat = rustix::fs::fstat(&fd).map_err(|error| error.to_string())?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err("it isn't a file".to_owned());
    }
    let flags = rustix::fs::fcntl_getfl(&fd).map_err(|error| error.to_string())?;
    rustix::fs::fcntl_setfl(&fd, flags & !OFlags::NONBLOCK).map_err(|error| error.to_string())?;
    Ok(Picked {
        name: shown_in(&written, home),
        file: File::from(fd),
        bytes: stat.st_size as u64,
    })
}

/// The most of a picked file copied for Kith: a long one is cut to its end.
pub const COPY_MAX: u64 = 4 << 20;

/// A copy of a picked file for Kith, in memory and sealed: nothing done through its descriptor reaches the file.
#[derive(Debug)]
pub struct Copy {
    /// A sealed memfd, read from the start: it can't be written, grown, shrunk or unsealed.
    pub fd: OwnedFd,
    /// How much was copied.
    pub bytes: u64,
    /// When the file was longer than `max`, what was left out: `its last 4096 KB of 9000 KB`.
    pub cut: Option<String>,
}

/// Copies `file` into a sealed memfd, at most its last `max` bytes from the start of a line, read where it is so its
/// offset doesn't move. Handing Kith the file's own descriptor, even one opened read-only, would let it change the
/// file's mode, times and extended attributes; a copy has none of the file's.
pub fn sealed_copy(file: &File, max: u64) -> std::io::Result<Copy> {
    use std::os::unix::fs::FileExt;
    let size = file.metadata()?.len();
    let mut from = size.saturating_sub(max);
    let mut bytes = vec![0; (size - from) as usize];
    let mut got = 0;
    while got < bytes.len() {
        match file.read_at(&mut bytes[got..], from + got as u64) {
            Ok(0) => break,
            Ok(read) => got += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(got);
    let mut start = 0;
    if from > 0 {
        // From the next line, so the first line is whole.
        if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') {
            start = newline + 1;
        }
        from += start as u64;
    }
    let kept = &bytes[start..];
    let fd = rustix::fs::memfd_create(
        "kith-picked",
        rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
    )?;
    let copy = File::from(fd);
    // Written where it goes, so the offset Kith reads from stays at the start.
    copy.write_all_at(kept, 0)?;
    rustix::fs::fcntl_add_seals(
        &copy,
        rustix::fs::SealFlags::SHRINK
            | rustix::fs::SealFlags::GROW
            | rustix::fs::SealFlags::WRITE
            | rustix::fs::SealFlags::SEAL,
    )?;
    let cut = (from > 0).then(|| {
        format!(
            "its last {} KB of {} KB",
            (kept.len() as u64).div_ceil(1024),
            size.div_ceil(1024)
        )
    });
    Ok(Copy {
        fd: copy.into(),
        bytes: kept.len() as u64,
        cut,
    })
}

/// Who a picked file is for, as the Gate names it in a hand's `for`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    /// The answer you asked the launcher for (`ChatAnswer`, `AskFiles`).
    Answer,
    /// Kith itself, which takes it on `kith-gate.sock`, or over MCP.
    Kith,
}

impl For {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Kith => "kith",
        }
    }
}

/// What the Gate keeps for a hand.
#[derive(Clone, Debug, PartialEq)]
pub struct Handed {
    pub grant: String,
    pub name: String,
    pub bytes: u64,
}

/// Where the shell's UI hands files: `$XDG_RUNTIME_DIR/autark-approve/approve.sock`.
pub fn approve_socket() -> Result<PathBuf, String> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("autark-approve/approve.sock"))
        .ok_or_else(|| "XDG_RUNTIME_DIR isn't set, so Kith's Gate can't be reached".to_owned())
}

/// Hands `picked` to the Gate at `socket` (`approve.sock`) for `audience`, with its open file alongside the request
/// (`SCM_RIGHTS`): what the Gate keeps, or why it refused. Only the shell's UI may hand; the Gate asks the kernel.
pub fn hand(socket: &Path, picked: &Picked, audience: For) -> Result<Handed, String> {
    let request = serde_json::json!({ "hand": { "name": picked.name, "for": audience.as_str() } });
    let reply = exchange(
        socket,
        &request,
        Some(std::os::fd::AsFd::as_fd(&picked.file)),
    )?;
    match reply["grant"].as_str() {
        Some(grant) => Ok(Handed {
            grant: grant.to_owned(),
            name: reply["name"].as_str().unwrap_or(&picked.name).to_owned(),
            bytes: reply["bytes"].as_u64().unwrap_or(picked.bytes),
        }),
        None => Err("Kith's Gate gave no answer".to_owned()),
    }
}

/// Takes back the file given to Kith under `grant`, at the Gate at `socket` (`approve.sock`), before Kith takes it:
/// the file's name, or why not. A refusal is the Gate's final word (Kith took it already, its ten minutes passed,
/// it was taken back already, or it was never given); a Gate that couldn't be asked leaves the file as it was.
/// Only the shell's UI may take a file back.
pub fn revoke(socket: &Path, grant: &str) -> Result<String, NotDone> {
    let reply = exchange(
        socket,
        &serde_json::json!({ "revoke": { "grant": grant } }),
        None,
    )?;
    match reply["revoked"].as_bool() {
        Some(true) => Ok(reply["name"].as_str().unwrap_or_default().to_owned()),
        _ => Err(NotDone::Unreached("Kith's Gate gave no answer".to_owned())),
    }
}

/// Why the Gate didn't do what it was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDone {
    /// The Gate answered no, and why.
    Refused(String),
    /// The Gate couldn't be asked, or gave no answer: nothing is known to have changed.
    Unreached(String),
}

impl std::fmt::Display for NotDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) | Self::Unreached(why) => f.write_str(why),
        }
    }
}

impl From<NotDone> for String {
    fn from(not: NotDone) -> Self {
        not.to_string()
    }
}

/// One request on the Gate's `socket`, with `file` alongside it if any, and its reply, or why it wasn't answered.
fn exchange(
    socket: &Path,
    request: &serde_json::Value,
    file: Option<std::os::fd::BorrowedFd<'_>>,
) -> Result<serde_json::Value, NotDone> {
    use std::io::{BufRead, Write};
    let stream =
        std::os::unix::net::UnixStream::connect(socket).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                NotDone::Unreached("Kith isn’t running: start autark-ai.".to_owned())
            }
            _ => NotDone::Unreached(format!("Kith's Gate: {error}")),
        })?;
    let patience = Some(std::time::Duration::from_secs(5));
    stream
        .set_write_timeout(patience)
        .and_then(|()| stream.set_read_timeout(patience))
        .map_err(|error| NotDone::Unreached(format!("Kith's Gate: {error}")))?;
    let line = format!("{request}\n");
    let fds: Vec<std::os::fd::BorrowedFd<'_>> = file.into_iter().collect();
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = rustix::net::SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        control.push(rustix::net::SendAncillaryMessage::ScmRights(&fds));
    }
    // A caller the Gate doesn't trust is refused before its line is read, so a failed send still has a reply.
    if let Ok(sent) = rustix::net::sendmsg(
        &stream,
        &[std::io::IoSlice::new(line.as_bytes())],
        &mut control,
        rustix::net::SendFlags::NOSIGNAL,
    ) {
        // A file went with the first byte; the rest, if the socket took only part, follows plainly.
        let _ = (&stream).write_all(&line.as_bytes()[sent..]);
    }
    let mut reply = String::new();
    std::io::BufReader::new(&stream)
        .read_line(&mut reply)
        .map_err(|error| NotDone::Unreached(format!("Kith's Gate: {error}")))?;
    let reply: serde_json::Value = serde_json::from_str(&reply)
        .map_err(|_| NotDone::Unreached("Kith's Gate gave no answer".to_owned()))?;
    match reply["refused"].as_str() {
        Some(why) => Err(NotDone::Refused(why.to_owned())),
        None => Ok(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("pick-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home/notes")).unwrap();
        std::fs::create_dir_all(dir.join("home/.ssh")).unwrap();
        std::fs::create_dir_all(dir.join("outside")).unwrap();
        std::fs::write(dir.join("home/notes/todo.md"), "buy milk\n").unwrap();
        std::fs::write(dir.join("home/.ssh/id_ed25519"), "KEY").unwrap();
        std::fs::write(dir.join("home/.bashrc"), "rc").unwrap();
        std::fs::write(dir.join("outside/secret"), "secret").unwrap();
        dir
    }

    #[test]
    fn a_file_in_home_opens_and_reads() {
        let dir = scratch("opens");
        let home = dir.join("home");
        for written in ["~/notes/todo.md", "notes/todo.md"] {
            let mut picked = open_in(written, &home).unwrap();
            assert_eq!(picked.name, "~/notes/todo.md");
            assert_eq!(picked.bytes, 9);
            let mut text = String::new();
            picked.file.read_to_string(&mut text).unwrap();
            assert_eq!(text, "buy milk\n");
        }
        let absolute = home.join("notes/todo.md");
        assert!(open_in(absolute.to_str().unwrap(), &home).is_ok());
    }

    #[test]
    fn dotfiles_dot_folders_and_outside_are_refused() {
        let dir = scratch("refused");
        let home = dir.join("home");
        for written in [
            "~/.ssh/id_ed25519",
            "~/.bashrc",
            "~/notes/../.bashrc",
            "/etc/passwd",
            dir.join("outside/secret").to_str().unwrap(),
            "~/",
        ] {
            assert!(open_in(written, &home).is_err(), "{written} was opened");
        }
    }

    #[test]
    fn a_link_that_leads_out_or_into_a_dot_folder_is_refused() {
        let dir = scratch("links");
        let home = dir.join("home");
        std::os::unix::fs::symlink(dir.join("outside/secret"), home.join("notes/out")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), home.join("notes/key")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("keys")).unwrap();
        for written in ["~/notes/out", "~/notes/key", "~/keys/id_ed25519"] {
            let error = open_in(written, &home).unwrap_err();
            assert!(
                error.contains("home folder") || error.contains("dot"),
                "{written}: {error}"
            );
        }
        // A link that stays in home and out of dot-folders is followed, and the file it names is what opens.
        std::os::unix::fs::symlink(home.join("notes/todo.md"), home.join("todo")).unwrap();
        let picked = open_in("~/todo", &home).unwrap();
        assert_eq!(picked.name, "~/todo");
        assert_eq!(picked.bytes, 9);
    }

    #[test]
    fn folders_fifos_and_missing_files_are_refused_without_waiting() {
        let dir = scratch("kinds");
        let home = dir.join("home");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            home.join("notes/pipe"),
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .unwrap();
        assert_eq!(open_in("~/notes", &home).unwrap_err(), "it isn't a file");
        assert_eq!(
            open_in("~/notes/pipe", &home).unwrap_err(),
            "it isn't a file"
        );
        assert_eq!(
            open_in("~/notes/none.md", &home).unwrap_err(),
            "there's no such file"
        );
    }

    #[test]
    fn the_rules_on_paths_are_the_same_as_before() {
        let home = Path::new("/home/me");
        assert_eq!(
            allowed_in("~/autark/log.md", home).unwrap(),
            home.join("autark/log.md")
        );
        assert_eq!(
            allowed_in("notes/todo.md", home).unwrap(),
            home.join("notes/todo.md")
        );
        assert!(allowed_in("~/.ssh/id_ed25519", home).is_err());
        assert!(allowed_in("~/projects/.env", home).is_err());
        assert!(allowed_in("~/autark/../.config/x", home).is_err());
        assert!(allowed_in("/etc/shadow", home).is_err());
        assert!(allowed_in("~/", home).is_err());
        assert_eq!(shown_in(&home.join("a/b"), home), "~/a/b");
    }

    #[test]
    fn a_sealed_copy_holds_the_file_and_nothing_through_it_reaches_the_file() {
        use std::os::unix::fs::{FileExt, MetadataExt};
        let dir = scratch("copy");
        let path = dir.join("home/notes/todo.md");
        let file = File::open(&path).unwrap();
        let copy = sealed_copy(&file, COPY_MAX).unwrap();
        assert_eq!((copy.bytes, copy.cut.as_deref()), (9, None));
        let mut copied = File::from(copy.fd);
        let mut text = String::new();
        copied.read_to_string(&mut text).unwrap();
        assert_eq!(text, "buy milk\n");
        // Sealed: no write, no growing, no shrinking, no unsealing.
        assert!(copied.write_at(b"x", 0).is_err());
        assert!(copied.set_len(0).is_err());
        assert!(copied.set_len(100).is_err());
        assert!(rustix::fs::fcntl_add_seals(&copied, rustix::fs::SealFlags::empty()).is_err());
        // A change of mode through the copy is the copy's.
        let before = std::fs::metadata(&path).unwrap().mode();
        let _ = rustix::fs::fchmod(&copied, Mode::from_raw_mode(0o777));
        assert_eq!(std::fs::metadata(&path).unwrap().mode(), before);
    }

    #[test]
    fn a_long_file_is_copied_from_a_line_near_its_end() {
        let dir = scratch("long");
        let path = dir.join("home/notes/log.md");
        let long: String = (0..1000).map(|line| format!("line {line}\n")).collect();
        std::fs::write(&path, &long).unwrap();
        let copy = sealed_copy(&File::open(&path).unwrap(), 100).unwrap();
        let mut text = String::new();
        File::from(copy.fd).read_to_string(&mut text).unwrap();
        assert!(
            text.starts_with("line ") && text.ends_with("line 999\n"),
            "{text}"
        );
        assert!(text.len() <= 100);
        assert_eq!(copy.bytes, text.len() as u64);
        assert!(copy.cut.unwrap().starts_with("its last 1 KB of"));
    }

    /// A socket path short enough for `sun_path` (108 bytes), which one under `target/` may not be.
    fn short_socket(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pick-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("approve.sock")
    }

    /// A fake Gate on `socket`: takes one request and its file, and answers with `reply`; what it was sent, and
    /// what the file held.
    fn fake_gate(socket: &Path, reply: &'static str) -> std::thread::JoinHandle<(String, String)> {
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        std::thread::spawn(move || {
            use std::io::Write;
            let (mut stream, _) = listener.accept().unwrap();
            let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = rustix::net::RecvAncillaryBuffer::new(&mut space);
            let mut line = [0u8; 256];
            let got = rustix::net::recvmsg(
                &stream,
                &mut [std::io::IoSliceMut::new(&mut line)],
                &mut control,
                rustix::net::RecvFlags::CMSG_CLOEXEC,
            )
            .unwrap();
            let fd = control.drain().find_map(|message| match message {
                rustix::net::RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
                _ => None,
            });
            let mut text = String::new();
            if let Some(fd) = fd {
                File::from(fd).read_to_string(&mut text).unwrap();
            }
            writeln!(stream, "{reply}").unwrap();
            (
                String::from_utf8_lossy(&line[..got.bytes]).into_owned(),
                text,
            )
        })
    }

    #[test]
    fn a_hand_sends_the_open_file_with_who_it_is_for() {
        let dir = scratch("hand");
        let home = dir.join("home");
        let socket = short_socket("hand");
        let gate = fake_gate(
            &socket,
            r#"{"grant":"0123456789abcdef0123456789abcdef","name":"~/notes/todo.md","bytes":9}"#,
        );
        let picked = open_in("~/notes/todo.md", &home).unwrap();
        let handed = hand(&socket, &picked, For::Kith).unwrap();
        assert_eq!(
            handed,
            Handed {
                grant: "0123456789abcdef0123456789abcdef".to_owned(),
                name: "~/notes/todo.md".to_owned(),
                bytes: 9,
            }
        );
        let (line, text) = gate.join().unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap(),
            serde_json::json!({ "hand": { "name": "~/notes/todo.md", "for": "kith" } })
        );
        assert!(line.ends_with('\n'));
        assert_eq!(text, "buy milk\n");
    }

    #[test]
    fn a_refused_hand_says_why() {
        let dir = scratch("refused-hand");
        let socket = short_socket("refused");
        let gate = fake_gate(&socket, r#"{"refused":"that isn't the shell's UI"}"#);
        let picked = open_in("~/notes/todo.md", &dir.join("home")).unwrap();
        assert_eq!(
            hand(&socket, &picked, For::Answer).unwrap_err(),
            "that isn't the shell's UI"
        );
        let (line, _) = gate.join().unwrap();
        assert!(line.contains("\"for\":\"answer\""), "{line}");
        assert_eq!(
            hand(&socket.with_file_name("none.sock"), &picked, For::Kith).unwrap_err(),
            "Kith isn’t running: start autark-ai."
        );
    }

    #[test]
    fn a_revoke_names_the_grant_and_passes_on_the_answer() {
        let socket = short_socket("revoke");
        let gate = fake_gate(&socket, r#"{"revoked":true,"name":"~/notes/todo.md"}"#);
        assert_eq!(
            revoke(&socket, "0123456789abcdef0123456789abcdef"),
            Ok("~/notes/todo.md".to_owned())
        );
        let (line, text) = gate.join().unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap(),
            serde_json::json!({ "revoke": { "grant": "0123456789abcdef0123456789abcdef" } })
        );
        assert_eq!(text, "", "a revoke sends no file");
        let socket = short_socket("revoke-refused");
        let gate = fake_gate(&socket, r#"{"refused":"Kith has taken it already"}"#);
        assert_eq!(
            revoke(&socket, "0123456789abcdef0123456789abcdef").unwrap_err(),
            NotDone::Refused("Kith has taken it already".to_owned())
        );
        gate.join().unwrap();
        // No Gate to ask is not a refusal: the file may still wait.
        let gone = short_socket("revoke-gone");
        assert!(matches!(
            revoke(&gone, "0123456789abcdef0123456789abcdef"),
            Err(NotDone::Unreached(_))
        ));
    }
}

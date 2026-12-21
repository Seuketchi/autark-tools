//! The Gate's two sockets, one JSON object a line, one request a connection, each alone in a folder of its own:
//! `$XDG_RUNTIME_DIR/autark-gate/kith-gate.sock` and `$XDG_RUNTIME_DIR/autark-approve/approve.sock`.
//!
//! `kith-gate.sock` is where actions, a fact to remember or a task are proposed. It is the one socket Kith's cage
//! may reach:
//!
//! ```text
//! → {"propose": [{"action": "wifi", "on": false}], "reason": "you asked me to save battery"}
//! → {"remember": "Works late on Fridays", "reason": "you said so"}   ·   {"task": {"name": …, "when": …, …}}
//! ← {"id": "<32 hex>", "card": ["Turn Wi-Fi off"]}            or  {"refused": "why"}
//! ← {"outcome": "ran", "results": [""]}  ·  {"outcome": "denied"}  ·  {"outcome": "expired"}
//! ```
//!
//! It is also where Kith reads a file you picked for it (K4). It never names a path: it asks what is waiting for it,
//! and takes one by its grant, once, within ten minutes. What comes alongside the reply line (`SCM_RIGHTS`) is a
//! copy of the file in a sealed memfd, at most `pick::COPY_MAX` bytes from its end (`cut` says so), never the file's
//! own descriptor, through which its mode, times and attributes could be changed. The launcher hands a file for Kith
//! when you press Ctrl+K on it (K4b), and files for the answer you asked for as you ask.
//!
//! ```text
//! → {"handed": true}       ← {"files": [{"grant": "<32 hex>", "name": "~/notes/plan.md", "bytes": 812}]}
//! → {"take": "<32 hex>"}   ← {"file": "~/notes/plan.md", "bytes": 812} + the copy   or  {"refused": "why"}
//! ```
//!
//! The proposal shows as a card in Kith's conversation. `approve.sock` is where the shell's UI answers a card, and
//! only the UI: the Gate asks the kernel who connected (see `peer` and `gate::Approvers`). A card is named by its
//! conversation `entry`, or by the proposal's `id`; `chosen` picks places among its actions, all of them if left out.
//! A plain conversation card (actions you asked for in the launcher), a suggestion's offer, and a fact, skill or task
//! Kith proposed in the conversation are approved here too: nothing else saves to Kith's memory, keeps a skill or
//! creates a task. A fact, skill or task may carry your `edit` (its text, its name, the whole task); actions never.
//!
//! ```text
//! → {"approve": {"entry": 12, "chosen": [0, 2]}}    ← {"results": ["", "why not"]}   or  {"refused": "why"}
//! → {"approve": {"entry": 14, "edit": "Likes tea"}} ← {"results": [""]}
//! → {"approve": {"entry": 15}}  (a task)            ← {"results": [""], "unit": "autark-task@….timer", "next": µs}
//! → {"deny": {"id": "<32 hex>"}}                     ← {"denied": true}               or  {"refused": "why"}
//! ```
//!
//! The UI hands the Gate a file you picked here too, opened at the moment you picked it, with the descriptor
//! alongside the line, for the answer you asked for (`ChatAnswer`, `AskFiles`) or for Kith on `kith-gate.sock`.
//! Only a hand carries a descriptor, and exactly one:
//!
//! ```text
//! → {"hand": {"name": "~/notes/plan.md", "for": "answer"}} + the file   ← {"grant": "<32 hex>", "name": …, "bytes": 812}
//! ```
//!
//! It takes back a file it gave Kith, as long as Kith hasn't taken it:
//!
//! ```text
//! → {"revoke": {"grant": "<32 hex>"}}   ← {"revoked": true, "name": "~/notes/plan.md"}   or  {"refused": "why"}
//! ```

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_io::block_on;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zbus::object_server::InterfaceRef;

use crate::gate::{Audience, Outcome};
use crate::peer::Peer;
use crate::route::Action;
use crate::server::Ai;

pub const GATE: &str = "kith-gate.sock";
pub const APPROVE: &str = "approve.sock";

/// How long a peer has to send its request, and to take a reply.
const PATIENCE: Duration = Duration::from_secs(5);

/// The longest request line read.
const LINE_MAX: u64 = 64 * 1024;

/// Where the sockets are, each alone in a folder of its own (mode 0700): `kith-gate.sock` in
/// `$XDG_RUNTIME_DIR/autark-gate`, the folder Kith's cage is given, and `approve.sock` in
/// `$XDG_RUNTIME_DIR/autark-approve`, so that handing the cage one folder never hands it the other socket.
#[derive(Clone, Debug)]
pub struct Places {
    pub gate: PathBuf,
    pub approve: PathBuf,
}

impl Places {
    pub fn in_runtime_dir() -> Option<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)?;
        Some(Self::under(&runtime))
    }

    /// The two folders under `runtime`.
    pub fn under(runtime: &Path) -> Self {
        Self {
            gate: runtime.join("autark-gate"),
            approve: runtime.join("autark-approve"),
        }
    }
}

/// A request on `kith-gate.sock`.
#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Propose {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub propose: Option<Vec<Action>>,
    /// A fact for memory.toml.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remember: Option<String>,
    /// A task, with its timer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Box<crate::tasks::Task>>,
    #[serde(default)]
    pub reason: String,
}

impl Propose {
    /// What it offers: exactly one of actions, a fact or a task.
    pub fn offer(self) -> Result<crate::gate::Offer, String> {
        use crate::gate::Offer;
        match (self.propose, self.remember, self.task) {
            (Some(actions), None, None) => Ok(Offer::Actions(actions)),
            (None, Some(text), None) => Ok(Offer::Remember(text)),
            (None, None, Some(task)) => Ok(Offer::Task(task)),
            _ => Err(
                "propose one of actions (`propose`), a fact (`remember`) or a task (`task`)"
                    .to_owned(),
            ),
        }
    }
}

/// A request on `approve.sock`.
#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    Approve(Card),
    Deny(Card),
}

/// Which card, and which of its actions.
#[derive(Deserialize, Serialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct Card {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<Vec<u32>>,
    /// Your edit, for a fact (its text), a skill (its name) or a task (the whole task). Actions are never edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<Value>,
}

/// A file the UI hands on `approve.sock`.
#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Hand {
    pub hand: Named,
}

#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Named {
    pub name: String,
    #[serde(rename = "for")]
    pub audience: crate::gate::Audience,
}

/// The UI taking back, on `approve.sock`, a file it gave Kith.
#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Revoke {
    pub revoke: Granted,
}

#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Granted {
    pub grant: String,
}

/// What Kith asks of the files handed to it on `kith-gate.sock`.
#[derive(Deserialize, Debug)]
#[serde(untagged)]
enum Files {
    Handed(Listing),
    Take(Take),
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Listing {
    handed: bool,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Take {
    take: String,
}

/// One connection to a Gate socket, from the client's side.
pub struct Client {
    reader: BufReader<UnixStream>,
}

impl Client {
    pub fn connect(path: &Path) -> Result<Self, String> {
        let stream =
            UnixStream::connect(path).map_err(|err| format!("{}: {err}", path.display()))?;
        stream
            .set_write_timeout(Some(PATIENCE))
            .map_err(|err| err.to_string())?;
        Ok(Self {
            reader: BufReader::new(stream),
        })
    }

    pub fn send(&mut self, message: &Value) -> Result<(), String> {
        let stream = self.reader.get_mut();
        writeln!(stream, "{message}")
            .and_then(|()| stream.flush())
            .map_err(|err| format!("sending to the Gate: {err}"))
    }

    /// The next line, waiting at most `patience`.
    pub fn read(&mut self, patience: Duration) -> Result<Value, String> {
        self.reader
            .get_ref()
            .set_read_timeout(Some(patience))
            .map_err(|err| err.to_string())?;
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err("the Gate closed the connection".to_owned()),
            Ok(_) => serde_json::from_str(&line).map_err(|err| format!("not JSON: {err}")),
            Err(err) => Err(format!("reading from the Gate: {err}")),
        }
    }
}

/// Proposes `actions` on `kith-gate.sock` and waits for how it ended: the outcome's line, or the refusal.
pub fn propose_and_wait(path: &Path, actions: &[Action], reason: &str) -> Result<Value, String> {
    let mut client = Client::connect(path)?;
    client.send(&json!({ "propose": actions, "reason": reason }))?;
    let proposed = client.read(PATIENCE)?;
    if let Some(why) = proposed["refused"].as_str() {
        return Err(why.to_owned());
    }
    client.read(crate::gate::LIFETIME + PATIENCE)
}

/// The files handed for Kith and waiting, from `kith-gate.sock` at `path`.
pub fn handed(path: &Path) -> Result<Vec<crate::gate::Handed>, String> {
    let mut client = Client::connect(path)?;
    client.send(&json!({ "handed": true }))?;
    let listed = client.read(PATIENCE)?;
    if let Some(why) = listed["refused"].as_str() {
        return Err(why.to_owned());
    }
    Ok(listed["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|file| crate::gate::Handed {
            grant: file["grant"].as_str().unwrap_or_default().to_owned(),
            name: file["name"].as_str().unwrap_or_default().to_owned(),
            bytes: file["bytes"].as_u64().unwrap_or_default(),
        })
        .collect())
}

/// Takes the file under `grant` from `kith-gate.sock` at `path`: its name, and its sealed copy to read.
pub fn take(path: &Path, grant: &str) -> Result<(String, std::fs::File), String> {
    let mut client = Client::connect(path)?;
    client.send(&json!({ "take": grant }))?;
    let stream = client.reader.get_ref();
    stream
        .set_read_timeout(Some(PATIENCE))
        .map_err(|err| err.to_string())?;
    let (line, fds) = receive(stream)?;
    let taken: Value = serde_json::from_str(&line).map_err(|err| format!("not JSON: {err}"))?;
    if let Some(why) = taken["refused"].as_str() {
        return Err(why.to_owned());
    }
    let mut fds = fds.into_iter();
    match (fds.next(), fds.next()) {
        (Some(fd), None) => Ok((
            taken["file"].as_str().unwrap_or_default().to_owned(),
            std::fs::File::from(fd),
        )),
        _ => Err("the Gate didn't send the one file it took".to_owned()),
    }
}

/// Reads one request line of at most [`LINE_MAX`] bytes.
fn request(stream: &UnixStream) -> Result<String, String> {
    stream
        .set_read_timeout(Some(PATIENCE))
        .and_then(|()| stream.set_write_timeout(Some(PATIENCE)))
        .map_err(|err| err.to_string())?;
    let mut line = String::new();
    BufReader::new(stream.take(LINE_MAX))
        .read_line(&mut line)
        .map_err(|err| format!("reading the request: {err}"))?;
    Ok(line)
}

fn reply(mut stream: &UnixStream, message: &Value) {
    let _ = writeln!(stream, "{message}").and_then(|()| stream.flush());
}

/// The most descriptors taken with one line, across every read of it; more mean the line is refused.
const FDS_MAX: usize = 4;

/// One line of at most [`LINE_MAX`] bytes, with the descriptors that came with it.
fn receive(stream: &UnixStream) -> Result<(String, Vec<std::os::fd::OwnedFd>), String> {
    use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags};
    stream
        .set_read_timeout(Some(PATIENCE))
        .and_then(|()| stream.set_write_timeout(Some(PATIENCE)))
        .map_err(|err| err.to_string())?;
    let mut line = Vec::new();
    let mut fds = Vec::new();
    let mut truncated = false;
    while !line.contains(&b'\n') && (line.len() as u64) < LINE_MAX {
        // A line comes whole in practice; whatever follows its newline is dropped, as one request a connection.
        let mut buffer = [0u8; 4096];
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS_MAX))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let received = rustix::net::recvmsg(
            stream,
            &mut [std::io::IoSliceMut::new(&mut buffer)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        )
        .map_err(|err| format!("reading the request: {err}"))?;
        truncated |= received.flags.contains(ReturnFlags::CTRUNC);
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(more) = message {
                fds.extend(more);
            }
        }
        if received.bytes == 0 {
            break;
        }
        line.extend_from_slice(&buffer[..received.bytes]);
    }
    if truncated || fds.len() > FDS_MAX {
        // Dropped here, so closed: none is kept.
        return Err(format!(
            "more than {FDS_MAX} descriptors came with one line"
        ));
    }
    let end = line
        .iter()
        .position(|&byte| byte == b'\n')
        .unwrap_or(line.len());
    line.truncate(end.min(LINE_MAX as usize));
    String::from_utf8(line)
        .map(|line| (line, fds))
        .map_err(|_| "the request isn't text".to_owned())
}

/// How a reply with a descriptor went.
#[derive(Debug, PartialEq)]
enum Sent {
    /// Nothing went out, so the descriptor didn't either.
    Not(String),
    /// The line went out, and the descriptor with its first bytes.
    Delivered,
    /// The descriptor went out with the line's first bytes, but the rest of the line didn't.
    Partly(String),
}

/// What a send of `line` came to: `first` is what `sendmsg`, with the descriptor, returned; `rest` writes what it
/// left. Once a byte went, the descriptor did too.
fn sent(
    first: rustix::io::Result<usize>,
    line: &[u8],
    rest: impl FnOnce(&[u8]) -> std::io::Result<()>,
) -> Sent {
    match first {
        Err(err) => Sent::Not(err.to_string()),
        Ok(0) => Sent::Not("nothing could be sent".to_owned()),
        Ok(sent) if sent >= line.len() => Sent::Delivered,
        Ok(sent) => match rest(&line[sent..]) {
            Ok(()) => Sent::Delivered,
            Err(err) => Sent::Partly(err.to_string()),
        },
    }
}

/// `message` and the file `fd` beside it: how it went.
fn reply_with(stream: &UnixStream, message: &Value, fd: std::os::fd::BorrowedFd<'_>) -> Sent {
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
    let line = format!("{message}\n");
    let fds = [fd];
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&fds));
    let first = rustix::net::sendmsg(
        stream,
        &[std::io::IoSlice::new(line.as_bytes())],
        &mut control,
        SendFlags::NOSIGNAL,
    );
    sent(first, line.as_bytes(), |rest| (&*stream).write_all(rest))
}

/// At most this many connections are served at once on each socket; more are closed at once.
const CONNECTIONS_MAX: usize = 32;

/// Serves both sockets in `dir`, each connection on a thread of its own, answered by `ai`, whose actions run over
/// `connection` (the session bus).
pub fn serve(
    places: &Places,
    ai: InterfaceRef<Ai>,
    connection: zbus::Connection,
) -> std::io::Result<()> {
    private_dir(&places.gate)?;
    private_dir(&places.approve)?;
    let gate = bind(&places.gate.join(GATE))?;
    let approve = bind(&places.approve.join(APPROVE))?;
    let proposals = ai.clone();
    listen(gate, "ai-gate", move |stream| proposed(&stream, &proposals))?;
    listen(approve, "ai-approve", move |stream| {
        answered(&stream, &ai, &connection)
    })?;
    Ok(())
}

/// `dir`, made if need be: a real folder (not a link), yours, and closed to everyone else.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    let metadata = std::fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no preconditions.
    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} isn't a folder of yours", dir.display()),
        ));
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// A listening socket at `path`, only you able to connect. One left by an earlier run is replaced, but not one
/// that answers: that is another `autark-ai`.
fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if UnixStream::connect(path).is_ok() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            format!("{} is served already", path.display()),
        ));
    }
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn listen(
    listener: UnixListener,
    name: &str,
    serve: impl Fn(UnixStream) + Send + Sync + 'static,
) -> std::io::Result<()> {
    let serve = Arc::new(serve);
    let busy = Arc::new(AtomicUsize::new(0));
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                if busy.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS_MAX {
                    busy.fetch_sub(1, Ordering::SeqCst);
                    continue;
                }
                let (serve, busy) = (serve.clone(), busy.clone());
                let started = std::thread::Builder::new().spawn(move || {
                    serve(stream);
                    busy.fetch_sub(1, Ordering::SeqCst);
                });
                if let Err(err) = started {
                    eprintln!("ai: a thread for the Gate: {err}");
                }
            }
        })
        .map(drop)
}

fn refuse(stream: &UnixStream, why: &str) {
    reply(stream, &json!({ "refused": why }));
}

/// A connection to `kith-gate.sock`: one proposal, its card, and later how it ended.
fn proposed(stream: &UnixStream, ai: &InterfaceRef<Ai>) {
    let emitter = ai.signal_emitter();
    let peer = match Peer::of(stream) {
        Ok(peer) => peer,
        Err(err) => return refuse(stream, &format!("who connected isn't known: {err}")),
    };
    let Ok(line) = request(stream) else { return };
    if let Some(files) = files_asked(&line) {
        return files_at_gate(stream, ai, &peer, files);
    }
    let asked = serde_json::from_str::<Propose>(&line)
        .map_err(|err| {
            format!("not a proposal of actions from the catalog, a fact or a task: {err}")
        })
        .and_then(|mut asked| {
            let reason = std::mem::take(&mut asked.reason);
            Ok((asked.offer()?, reason))
        });
    let (offer, reason) = match asked {
        Ok(asked) => asked,
        Err(why) => {
            block_on(async {
                ai.get()
                    .await
                    .gate()
                    .record("refused", "", &peer.cgroup, &why)
            });
            return refuse(stream, &why);
        }
    };
    let proposal = block_on(async { ai.get().await.propose(emitter, &peer, offer, &reason).await });
    let proposal = match proposal {
        Ok(proposal) => proposal,
        Err(why) => return refuse(stream, &why),
    };
    reply(stream, &json!({ "id": proposal.id, "card": proposal.card }));
    let outcome = match proposal.outcome.recv_timeout(crate::gate::LIFETIME) {
        Ok(outcome) => outcome,
        Err(_) => {
            // Its minute is up: dropped now, unless it was approved just in time and is running.
            block_on(async { ai.get().await.prune(emitter).await });
            proposal.outcome.recv().unwrap_or(Outcome::Expired)
        }
    };
    reply(
        stream,
        &match outcome {
            Outcome::Ran(results) => json!({ "outcome": "ran", "results": results }),
            Outcome::Denied => json!({ "outcome": "denied" }),
            Outcome::Expired => json!({ "outcome": "expired" }),
        },
    );
}

/// What Kith asks of its files, if the line is about them: it names `handed` or `take` and no proposal.
fn files_asked(line: &str) -> Option<Result<Files, String>> {
    let value: Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    if !object.contains_key("handed") && !object.contains_key("take") {
        return None;
    }
    Some(serde_json::from_value(value).map_err(|_| {
        "ask for the files handed to you with {\"handed\": true}, or take one with {\"take\": \"<grant>\"}"
            .to_owned()
    }))
}

/// Kith asking what files wait for it, or taking one: never by a path.
fn files_at_gate(
    stream: &UnixStream,
    ai: &InterfaceRef<Ai>,
    peer: &Peer,
    files: Result<Files, String>,
) {
    let who = &peer.cgroup;
    let ai = block_on(ai.get());
    let gate = ai.gate();
    match files {
        Ok(Files::Handed(Listing { handed: true })) => {
            let files: Vec<Value> = gate
                .handed(Audience::Kith)
                .into_iter()
                .map(|file| json!({ "grant": file.grant, "name": file.name, "bytes": file.bytes }))
                .collect();
            reply(stream, &json!({ "files": files }));
        }
        Ok(Files::Take(Take { take })) => {
            let taken = match gate.take_grant(&take, Audience::Kith, who) {
                Ok(taken) => taken,
                Err(why) => return refuse(stream, &why),
            };
            // A copy, never the file's own descriptor; if it can't be made, or nothing of it is sent, the file
            // waits again. Once the descriptor went out, it was delivered, whatever became of the line's end.
            let copy =
                match autark_common::pick::sealed_copy(taken.file(), autark_common::pick::COPY_MAX)
                {
                    Ok(copy) => copy,
                    Err(err) => {
                        let why = format!("copying it: {err}");
                        gate.give_back(taken, who, &why);
                        return refuse(stream, &why);
                    }
                };
            let mut line = json!({ "file": taken.name(), "bytes": copy.bytes });
            if let Some(cut) = &copy.cut {
                line["cut"] = json!(cut);
            }
            match reply_with(stream, &line, std::os::fd::AsFd::as_fd(&copy.fd)) {
                Sent::Delivered => gate.delivered(taken),
                Sent::Not(why) => gate.give_back(taken, who, &why),
                Sent::Partly(why) => {
                    gate.record(
                        "note",
                        taken.grant(),
                        who,
                        &format!("delivered, but not the end of its reply line: {why}"),
                    );
                    gate.delivered(taken);
                }
            }
        }
        Ok(Files::Handed(Listing { handed: false })) | Err(_) => {
            let why = match files {
                Err(why) => why,
                Ok(_) => "ask with {\"handed\": true}".to_owned(),
            };
            gate.record("refused", "", who, &why);
            refuse(stream, &why);
        }
    }
}

/// A connection to `approve.sock`: one answer to a card, from the shell's UI.
fn answered(stream: &UnixStream, ai: &InterfaceRef<Ai>, connection: &zbus::Connection) {
    let peer = match Peer::of(stream) {
        Ok(peer) => peer,
        Err(err) => return refuse(stream, &format!("who connected isn't known: {err}")),
    };
    // Who it is comes first: a caller that isn't the shell's UI is refused before a byte of its request is read.
    if let Err(why) = block_on(async { ai.get().await.gate().approver(&peer) }) {
        return refuse(stream, &why);
    }
    let (line, mut fds) = match receive(stream) {
        Ok(received) => received,
        Err(why) => return refuse(stream, &why),
    };
    let asked_to_hand = serde_json::from_str::<Value>(&line)
        .is_ok_and(|value| value.get("hand").is_some())
        .then(|| serde_json::from_str::<Hand>(&line));
    if let Some(Err(err)) = asked_to_hand {
        return refuse(
            stream,
            &format!("a hand names the file and who it is for, \"answer\" or \"kith\": {err}"),
        );
    }
    if let Some(Ok(Hand { hand })) = asked_to_hand {
        let ai = block_on(ai.get());
        let gate = ai.gate();
        let handed = match (fds.len(), fds.pop()) {
            (1, Some(fd)) => gate.hand(peer.program(), &hand.name, hand.audience, fd),
            _ => {
                let why = "a hand comes with exactly one open file".to_owned();
                gate.record("refused", "", peer.program(), &format!("hand: {why}"));
                Err(why)
            }
        };
        return match handed {
            Ok(handed) => reply(
                stream,
                &json!({ "grant": handed.grant, "name": handed.name, "bytes": handed.bytes }),
            ),
            Err(why) => refuse(stream, &why),
        };
    }
    if !fds.is_empty() {
        return refuse(stream, "only a hand comes with a file");
    }
    if let Ok(Revoke { revoke }) = serde_json::from_str::<Revoke>(&line) {
        let ai = block_on(ai.get());
        return match ai.gate().revoke(&revoke.grant, peer.program()) {
            Ok(name) => reply(stream, &json!({ "revoked": true, "name": name })),
            Err(why) => refuse(stream, &why),
        };
    }
    let answer = block_on(async {
        ai.get()
            .await
            .answer_card(connection, ai.signal_emitter(), &peer, &line)
            .await
    });
    match answer {
        Ok(answer) => reply(stream, &answer),
        Err(why) => refuse(stream, &why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Once a byte went, the descriptor went with it: that is delivered, even if the line's end then fails.
    #[test]
    fn a_reply_is_delivered_once_its_first_bytes_went() {
        let line = b"{\"file\":\"~/a\"}\n";
        let unused = |_: &[u8]| -> std::io::Result<()> { panic!("nothing was left to write") };
        assert_eq!(sent(Ok(line.len()), line, unused), Sent::Delivered);
        assert_eq!(
            sent(Ok(3), line, |rest| {
                assert_eq!(rest, &line[3..]);
                Ok(())
            }),
            Sent::Delivered
        );
        assert!(matches!(
            sent(Ok(3), line, |_| Err(std::io::ErrorKind::BrokenPipe.into())),
            Sent::Partly(_)
        ));
        assert!(matches!(
            sent(Err(rustix::io::Errno::PIPE), line, unused),
            Sent::Not(_)
        ));
        assert!(matches!(sent(Ok(0), line, unused), Sent::Not(_)));
    }
}

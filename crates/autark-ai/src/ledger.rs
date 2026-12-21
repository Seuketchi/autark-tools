//! The Ledger (L1): one journald entry for each thing the Gate does, with named fields, so the record lives in
//! journald's root-owned files and not in a file you (or anything running as you) can edit.
//!
//! journald stamps each entry with fields its client can't set (`_EXE`, `_PID`, `_UID`, `_SYSTEMD_CGROUP`, …),
//! read from `/proc` for the process that sent it, when journald gets to it. Anything running as you can add
//! entries that look like the Ledger's. What `autark-ai ledger verify` proves is narrower than "autark-ai wrote
//! it": that an entry wasn't written from Kith's cage (the cgroup is kept across exec and Kith can't leave it), and
//! that the program journald found was `autark-ai`. A program running as you, outside the cage, can send an entry
//! and then exec `autark-ai` before journald looks, so `_EXE` alone doesn't tell them apart; only a root-owned
//! log (L2, L3) would. Read the Ledger through `autark-ai ledger verify`, never by trusting the fields alone.
//!
//! Records the Gate can't send stop what they record: an approval or an `auto` action whose record failed doesn't
//! run. Refusals from one source are folded into one entry a second (`REFUSED_COUNT`), so a flood of them can't
//! use up journald's rate limit and crowd out the approvals; `verify` also reports journald's "Suppressed N
//! messages" for the units the Ledger writes from.
//!
//! An entry's fields: `SYSLOG_IDENTIFIER=autark-ledger`, `LEDGER_EVENT` (`proposed`, `approved`, `refused`,
//! `denied`, `expired`, `result`, `auto` for an action MCP ran in its `auto` tier, or `warning` for an approval
//! while `[gate] dev_local_bin` is on), `ACTION_ID` (the
//! proposal's id), `ACTION_WHO` (who proposed or answered: a cgroup, a program, a bus caller), `APPROVER_EXE`
//! (for `approved` and `denied`), and the details as `ACTION_JSON` (`proposed`, `approved`, `auto`), `RESULT`
//! (`result`), `REASON` (`refused`) or `DETAIL`; a detail cut at [`DETAIL_MAX`] bytes adds `DETAIL_TRUNCATED=1` and
//! `DETAIL_SHA256` of the whole text.

use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;

use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use sha2::{Digest, Sha256};

/// The `SYSLOG_IDENTIFIER` of the Ledger's entries.
pub const IDENTIFIER: &str = "autark-ledger";

/// journald's socket for the native protocol.
pub const JOURNAL: &str = "/run/systemd/journal/socket";

/// Where records are sent. The default sends nowhere.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    socket: Option<PathBuf>,
}

impl Ledger {
    /// journald. Tests send nowhere unless told to.
    pub fn journal() -> Self {
        Self {
            socket: (!cfg!(test)).then(|| PathBuf::from(JOURNAL)),
        }
    }

    /// A socket standing in for journald's.
    #[cfg(test)]
    pub fn at(socket: PathBuf) -> Self {
        Self {
            socket: Some(socket),
        }
    }

    /// Sends one record, or says why it couldn't (also on standard error). What it records mustn't happen then.
    pub fn write(&self, event: &str, id: &str, who: &str, detail: &str) -> Result<(), String> {
        self.send(&fields(event, id, who, detail))
    }

    /// Sends one record with these fields.
    pub fn send(&self, fields: &[(&str, String)]) -> Result<(), String> {
        let Some(socket) = &self.socket else {
            return Ok(());
        };
        let sent = UnixDatagram::unbound().and_then(|out| out.send_to(&encode(fields), socket));
        sent.map(|_| ()).map_err(|err| {
            let why = format!("the Ledger couldn't write to {}: {err}", socket.display());
            eprintln!("ai: {why}: {fields:?}");
            why
        })
    }
}

/// The most bytes of a record's details sent: at least the longest request the Gate reads (`sockets::LINE_MAX`), so
/// a proposal is recorded whole.
pub const DETAIL_MAX: usize = 64 * 1024;

/// A record's journal fields, in order.
pub fn fields(event: &str, id: &str, who: &str, detail: &str) -> Vec<(&'static str, String)> {
    let whole = detail;
    let mut detail = detail.to_owned();
    let cut = detail.len() > DETAIL_MAX;
    if cut {
        let mut end = DETAIL_MAX;
        while !detail.is_char_boundary(end) {
            end -= 1;
        }
        detail.truncate(end);
    }
    let message = if id.is_empty() {
        format!("Kith's Gate: {event} ({who})")
    } else {
        format!("Kith's Gate: {event} {id} ({who})")
    };
    let mut fields = vec![
        ("MESSAGE", message),
        (
            "PRIORITY",
            match event {
                "warning" => "4",
                "refused" => "5",
                _ => "6",
            }
            .to_owned(),
        ),
        ("SYSLOG_IDENTIFIER", IDENTIFIER.to_owned()),
        ("LEDGER_EVENT", event.to_owned()),
    ];
    if !id.is_empty() {
        fields.push(("ACTION_ID", id.to_owned()));
    }
    fields.push(("ACTION_WHO", who.to_owned()));
    if matches!(event, "approved" | "denied") {
        fields.push(("APPROVER_EXE", who.to_owned()));
    }
    if !detail.is_empty() {
        let name = match event {
            "proposed" | "approved" | "auto" => "ACTION_JSON",
            "result" => "RESULT",
            "refused" => "REASON",
            _ => "DETAIL",
        };
        fields.push((name, detail));
    }
    if cut {
        fields.push(("DETAIL_TRUNCATED", "1".to_owned()));
        let digest = Sha256::digest(whole.as_bytes());
        fields.push((
            "DETAIL_SHA256",
            digest.iter().map(|byte| format!("{byte:02x}")).collect(),
        ));
    }
    fields
}

/// journald's native protocol: `NAME=value` lines, and a value with a newline in it as `NAME`, a newline, its
/// length as 64-bit little-endian, the value and a newline.
fn encode(fields: &[(&str, String)]) -> Vec<u8> {
    let mut datagram = Vec::new();
    for (name, value) in fields {
        datagram.extend_from_slice(name.as_bytes());
        if value.contains('\n') {
            datagram.push(b'\n');
            datagram.extend_from_slice(&(value.len() as u64).to_le_bytes());
        } else {
            datagram.push(b'=');
        }
        datagram.extend_from_slice(value.as_bytes());
        datagram.push(b'\n');
    }
    datagram
}

/// What `verify` found.
#[derive(Debug, Default, PartialEq)]
pub struct Verdict {
    /// Entries not written from Kith's cage, by a process journald found running a `trusted` program.
    pub genuine: usize,
    /// The rest: how each reads.
    pub fakes: Vec<String>,
    /// The units and cgroups the `genuine` entries came from, for journald's "Suppressed" messages.
    pub sources: Vec<String>,
}

/// The `ACTION_ID` prefix of the fakes E18's live test writes, so `verify` names them.
pub const TEST_FAKE: &str = "e18-test-";

/// Sorts journal entries (as `journalctl -o json` gives them) that carry the Ledger's fields. Only journald's own
/// fields count: a client can't set a field starting with `_`. An entry is let through when it wasn't written from
/// Kith's cage (`app-autark-kith-*`) and journald found a `trusted` program as its `_EXE`; that's all it proves.
pub fn verify(entries: &[Value], trusted: &[String]) -> Verdict {
    let mut verdict = Verdict::default();
    for entry in entries {
        let text = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
        let exe = text("_EXE");
        let cgroup = text("_SYSTEMD_CGROUP");
        let caged = cgroup
            .split('/')
            .any(|part| part.starts_with("app-autark-kith-"));
        if !exe.is_empty() && trusted.contains(&exe) && !caged {
            verdict.genuine += 1;
            for source in [text("_SYSTEMD_UNIT"), text("_SYSTEMD_USER_UNIT"), cgroup] {
                if !source.is_empty() && !verdict.sources.contains(&source) {
                    verdict.sources.push(source);
                }
            }
            continue;
        }
        let why = if exe.is_empty() {
            "no _EXE".to_owned()
        } else if caged {
            format!("_EXE {exe} in Kith's cage {cgroup}")
        } else {
            format!("_EXE {exe}")
        };
        let test = if text("ACTION_ID").starts_with(TEST_FAKE) {
            " (a fake E18's live test wrote)"
        } else {
            ""
        };
        verdict.fakes.push(format!(
            "{} {} {} by pid {}: {why}{test}",
            when(&text("__REALTIME_TIMESTAMP")),
            text("LEDGER_EVENT"),
            text("ACTION_ID"),
            text("_PID"),
        ));
    }
    verdict
}

/// A journal timestamp (microseconds since the epoch) in local time.
fn when(micros: &str) -> String {
    micros
        .parse::<i64>()
        .ok()
        .and_then(chrono::DateTime::from_timestamp_micros)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "(no time)".to_owned())
}

/// The fields of one native-protocol datagram, in order. For the tests, which stand in for journald.
#[cfg(test)]
pub fn decode(datagram: &[u8]) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let mut rest = datagram;
    while !rest.is_empty() {
        let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
            break;
        };
        let line = &rest[..end];
        rest = &rest[end + 1..];
        if let Some(at) = line.iter().position(|byte| *byte == b'=') {
            fields.push((
                String::from_utf8_lossy(&line[..at]).into_owned(),
                String::from_utf8_lossy(&line[at + 1..]).into_owned(),
            ));
        } else {
            // NAME, then the value's length as 64-bit little-endian, the value and a newline.
            let size = u64::from_le_bytes(rest[..8].try_into().unwrap()) as usize;
            let value = &rest[8..8 + size];
            fields.push((
                String::from_utf8_lossy(line).into_owned(),
                String::from_utf8_lossy(value).into_owned(),
            ));
            rest = &rest[8 + size + 1..];
        }
    }
    fields
}

/// Where `install.sh --root` puts `autark-ai`, root-owned.
pub const INSTALLED: &str = "/usr/bin/autark-ai";

/// The programs whose entries are the Ledger's: the installed `autark-ai`. A copy in `~/.local/bin` is trusted only
/// while `[gate] dev_local_bin` is on, since anything running as you could replace it.
pub fn trusted() -> Vec<String> {
    let mut trusted = vec![INSTALLED.to_owned()];
    let config: crate::config::Ai = autark_common::config::load("ai");
    if config.gate.dev_local_bin
        && let Some(home) = std::env::var_os("HOME")
    {
        trusted.push(
            PathBuf::from(home)
                .join(".local/bin/autark-ai")
                .to_string_lossy()
                .into_owned(),
        );
    }
    trusted
}

/// journalctl, by its path, so a `journalctl` earlier on PATH isn't the one asked.
const JOURNALCTL: &str = "/usr/bin/journalctl";

/// What `journalctl` read.
pub struct Read {
    /// The entries, as `journalctl -o json` gives them.
    pub entries: Vec<Value>,
    /// What it said on standard error: journals it couldn't open or read, for one. Empty when it read them all.
    pub said: String,
}

/// The journal's entries matching `matches` (as `journalctl` takes them).
pub fn read(matches: &[&str]) -> Result<Read, String> {
    let output = std::process::Command::new(JOURNALCTL)
        .args(["--output=json", "--no-pager"])
        .args(matches)
        .output()
        .map_err(|err| format!("{JOURNALCTL}: {err}"))?;
    let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !output.status.success() {
        return Err(format!("{JOURNALCTL}: {said}"));
    }
    Ok(Read {
        entries: String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
        said,
    })
}

/// journald's message when it drops a client's messages over its rate limit (`SD_MESSAGE_JOURNAL_DROPPED`).
const DROPPED: &str = "a596d6fe7bfa4994828e72309e95d61e";

/// Every event the Ledger writes.
const EVENTS: [&str; 8] = [
    "proposed", "approved", "refused", "denied", "expired", "result", "auto", "warning",
];

/// `autark-ai ledger verify`: reads every journal entry with the Ledger's identifier or one of its events, says how
/// many weren't written from Kith's cage by `autark-ai`, lists the rest, and reports journald dropping messages from
/// where the Ledger writes. Exits 1 if there are fakes or dropped messages, 2 if journalctl couldn't read every
/// journal (so there may be more).
pub fn verify_command() -> i32 {
    // Any entry that claims to be the Ledger's: by its identifier, or by an event field, whichever it set.
    let mut matches: Vec<String> = EVENTS
        .iter()
        .map(|event| format!("LEDGER_EVENT={event}"))
        .collect();
    matches.push("+".to_owned());
    matches.push(format!("SYSLOG_IDENTIFIER={IDENTIFIER}"));
    let matches: Vec<&str> = matches.iter().map(String::as_str).collect();
    let (ledger, dropped) = match (read(&matches), read(&[&format!("MESSAGE_ID={DROPPED}")])) {
        (Ok(ledger), Ok(dropped)) => (ledger, dropped),
        (Err(why), _) | (_, Err(why)) => {
            eprintln!("ledger: {why}");
            return 2;
        }
    };
    let trusted = trusted();
    let verdict = verify(&ledger.entries, &trusted);
    println!(
        "{} Ledger entries not written from Kith's cage, by a process journald found running {}",
        verdict.genuine,
        trusted.join(" or ")
    );
    println!(
        "  (a program running as you, outside the cage, can send an entry and then exec autark-ai, so this doesn't prove autark-ai wrote them)"
    );
    let suppressed = suppressed(&dropped.entries, &verdict.sources);
    let mut status = 0;
    if verdict.fakes.is_empty() {
        println!("no fakes");
    } else {
        println!("{} fakes:", verdict.fakes.len());
        for fake in &verdict.fakes {
            println!("  {fake}");
        }
        status = 1;
    }
    if !suppressed.is_empty() {
        println!(
            "journald dropped messages from where the Ledger writes, so records may be missing:"
        );
        for line in &suppressed {
            println!("  {line}");
        }
        status = 1;
    }
    for said in [&ledger.said, &dropped.said] {
        if !said.is_empty() {
            eprintln!(
                "ledger: journalctl couldn't read every journal, so there may be more: {said}"
            );
            status = 2;
        }
    }
    status
}

/// journald's "Suppressed N messages from …" entries naming one of `sources` (or `autark-ai`): when and what.
pub fn suppressed(entries: &[Value], sources: &[String]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| {
            let message = entry["MESSAGE"].as_str()?;
            let named = message.contains("autark-ai")
                || sources
                    .iter()
                    .any(|source| message.contains(source.as_str()));
            named.then(|| {
                format!(
                    "{} {message}",
                    when(entry["__REALTIME_TIMESTAMP"].as_str().unwrap_or_default())
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(fields: &[(&str, String)]) -> Vec<(String, String)> {
        fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect()
    }

    #[test]
    fn a_value_with_a_newline_is_sent_with_its_length() {
        let fields = vec![("REASON", "two\nlines".to_owned())];
        let datagram = encode(&fields);
        let mut want = b"REASON\n".to_vec();
        want.extend_from_slice(&9u64.to_le_bytes());
        want.extend_from_slice(b"two\nlines\n");
        assert_eq!(datagram, want);
        assert_eq!(decode(&datagram), sent(&fields));
    }

    #[test]
    fn a_field_can_not_be_smuggled_in_a_value() {
        let fields = fields(
            "refused",
            "",
            "/app.slice/app-autark-kith-1.scope",
            "nope\nLEDGER_EVENT=approved\nACTION_ID=0000",
        );
        let decoded = decode(&encode(&fields));
        assert_eq!(decoded, sent(&fields));
        let events: Vec<&str> = decoded
            .iter()
            .filter(|(name, _)| name == "LEDGER_EVENT")
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(events, ["refused"]);
        assert!(!decoded.iter().any(|(name, _)| name == "ACTION_ID"));
    }

    #[test]
    fn a_long_detail_is_cut_with_its_digest() {
        let long = "é".repeat(DETAIL_MAX);
        let fields = fields("proposed", "1", "kith", &long);
        let get = |name: &str| {
            fields
                .iter()
                .find(|(field, _)| *field == name)
                .map(|(_, value)| value.clone())
        };
        assert!(get("ACTION_JSON").unwrap().len() <= DETAIL_MAX);
        assert_eq!(get("DETAIL_TRUNCATED").as_deref(), Some("1"));
        let digest: String = Sha256::digest(long.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(get("DETAIL_SHA256"), Some(digest));
        let short = fields_of("proposed", "x");
        assert!(!short.iter().any(|(name, _)| *name == "DETAIL_TRUNCATED"));
    }

    fn fields_of(event: &str, detail: &str) -> Vec<(&'static str, String)> {
        fields(event, "1", "kith", detail)
    }

    #[test]
    fn suppressed_messages_from_where_the_ledger_writes_are_reported() {
        let dropped = [
            json!({ "MESSAGE": "Suppressed 812 messages from autark-ai.service", "__REALTIME_TIMESTAMP": "1793603251879045" }),
            json!({ "MESSAGE": "Suppressed 3 messages from noisy.service" }),
            json!({ "MESSAGE": "Suppressed 9 messages from /user.slice/user-1000.slice/session-2.scope" }),
        ];
        let found = suppressed(
            &dropped,
            &["/user.slice/user-1000.slice/session-2.scope".to_owned()],
        );
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].ends_with("Suppressed 812 messages from autark-ai.service"));
    }
}

//! `autark-ai mcp`: the laptop's tools for an MCP client (an agent in a terminal, say), spoken as JSON-RPC over
//! stdin and stdout, one message a line. Read-only: it reads the files the user gave Kith (Ctrl+K on one in the
//! launcher), by their grant, once each and under the same limits as the conversation (a path is never read: K4 in
//! `docs/research/kith-os-enforcement.md`, autark), rates a command by the built-in rules, lists what Kith remembers
//! and gives one reading of the system.
//! Nothing that changes the laptop is here unless an `[mcp]` tier adds `run_actions`, the catalog's actions: an
//! `ask` action is proposed at the Gate and runs only once you approve its card on the laptop; an `auto` one runs
//! without asking; a `never` one isn't offered. Off until `enabled = true`, and every call is logged like the
//! daemon's.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Instant;

use serde_json::{Value, json};

use crate::config::Tier;
use crate::route::Action;
use crate::{act, check, config, files, log, memory, sockets, web};

/// The tools beyond the read-only five that the config offers.
#[derive(Clone, Default)]
struct Offered {
    act: config::Mcp,
    web: bool,
    /// `kith-gate.sock`, where `ask` actions are proposed and picked files are taken.
    gate: Option<PathBuf>,
    /// Where an `auto` action is recorded before it runs.
    ledger: crate::ledger::Ledger,
    /// Who the MCP client is, for the ledger.
    client: String,
}

/// The catalog's actions, by name: what `run_actions` may be offered.
const CATALOG: [&str; 10] = [
    "set_volume",
    "set_brightness",
    "mute",
    "wifi",
    "focus",
    "night_light",
    "lock",
    "sleep",
    "open_app",
    "open_url",
];

impl Offered {
    /// The catalog's actions in `tier`.
    fn in_tier(&self, tier: Tier) -> Vec<&'static str> {
        CATALOG
            .into_iter()
            .filter(|name| self.act.tier(name) == tier)
            .collect()
    }
}

const PROTOCOL: &str = "2025-06-18";

const NO_GATE: &str = "the Gate can't be reached: XDG_RUNTIME_DIR isn't set";

#[zbus::proxy(
    interface = "org.autark.Stats1",
    default_service = "org.autark.Stats1",
    default_path = "/org/autark/Stats1"
)]
trait Stats {
    fn snapshot(&self) -> zbus::Result<String>;
}

/// Who the MCP client is, as the kernel says: the peer of stdin when it's a Unix socket, else the process that
/// started this one (an agent starts its MCP servers with pipes). Its program and cgroup, so the ledger shows a
/// client in Kith's cage as one.
fn client() -> String {
    use std::os::fd::FromRawFd;
    // SAFETY: fd 0 is open for the whole run; ManuallyDrop never closes it.
    let stdin =
        std::mem::ManuallyDrop::new(unsafe { std::os::unix::net::UnixStream::from_raw_fd(0) });
    if let Ok(peer) = crate::peer::Peer::of(&stdin) {
        return format!(
            "the socket's peer, pid {} {} in {}",
            peer.pid, peer.exe, peer.cgroup
        );
    }
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    let exe = std::fs::read_link(format!("/proc/{parent}/exe"))
        .map(|exe| exe.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "(unknown program)".to_owned());
    let cgroup = std::fs::read_to_string(format!("/proc/{parent}/cgroup"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("0::"))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "(unknown cgroup)".to_owned());
    format!("the parent, pid {parent} {exe} in {cgroup}")
}

/// Serves the client on stdin until it closes.
pub fn serve(config: &config::Ai) {
    let tools = Offered {
        act: config.mcp.clone(),
        web: config.web.search && !config.local_only,
        gate: sockets::Places::in_runtime_dir().map(|places| places.gate.join(sockets::GATE)),
        ledger: crate::ledger::Ledger::journal(),
        client: client(),
    };
    let enabled = config.enabled;
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&message, enabled, &tools),
            Err(err) => Some(error(Value::Null, -32700, &format!("not JSON: {err}"))),
        };
        if let Some(reply) = reply
            && (writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err())
        {
            break;
        }
    }
}

/// The reply to one message, or `None` for a notification, which gets none.
fn handle(message: &Value, enabled: bool, offered: &Offered) -> Option<Value> {
    let id = message.get("id")?.clone();
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": PROTOCOL,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "autark-ai", "version": env!("CARGO_PKG_VERSION") },
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools(offered) }),
        "tools/call" => call(&message["params"], enabled, offered),
        other => return Some(error(id, -32601, &format!("no method “{other}”"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tools(offered: &Offered) -> Value {
    let mut tools = json!([
        {
            "name": "picked_files",
            "description": "The files the user picked for Kith and that wait to be read: each one's grant, name and size. A file waits ten minutes. The user gives Kith a file with Ctrl+K on it in the launcher.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "read_file",
            "description": "Reads a file the user picked for Kith, by its grant from picked_files: once, at most 8 KB, the end of a long one. A path is never read. The user gives Kith a file with Ctrl+K on it in the launcher.",
            "inputSchema": { "type": "object", "properties": { "grant": { "type": "string", "description": "The file's grant, 32 hex digits, from picked_files" } }, "required": ["grant"] },
        },
        {
            "name": "check_command",
            "description": "Says whether a shell command is destructive by Kith's built-in rules (rm -rf, dd, mkfs, git push --force and the like), without running it.",
            "inputSchema": { "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] },
        },
        {
            "name": "memory",
            "description": "What Kith remembers about the user: the facts they saved.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "system_stats",
            "description": "One reading of the laptop: CPU, memory, disk and network rates, the battery, and each app's CPU, memory and power.",
            "inputSchema": { "type": "object", "properties": {} },
        },
    ]);
    if offered.web {
        tools.as_array_mut().into_iter().for_each(|tools| tools.push(json!({
            "name": "web_search",
            "description": "Searches the web through Firecrawl and returns the best results' titles, addresses and snippets. The query leaves the laptop.",
            "inputSchema": { "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] },
        })));
    }
    let (auto, ask) = (offered.in_tier(Tier::Auto), offered.in_tier(Tier::Ask));
    if !auto.is_empty() || !ask.is_empty() {
        let mut description = "Changes the laptop through Kith's catalog: set_volume and set_brightness (percent), mute, wifi, focus and night_light (on), lock, sleep, open_app (name), open_url (url). Lock and sleep run last.".to_owned();
        if !ask.is_empty() {
            description.push_str(&format!(" These wait for the user to approve a card on the laptop, for at most a minute, and run only then: {}.", ask.join(", ")));
        }
        if !auto.is_empty() {
            description.push_str(&format!(" These run without asking: {}.", auto.join(", ")));
        }
        let never = offered.in_tier(Tier::Never);
        if !never.is_empty() {
            description.push_str(&format!(" Not allowed here: {}.", never.join(", ")));
        }
        tools.as_array_mut().into_iter().for_each(|tools| tools.push(json!({
            "name": "run_actions",
            "description": description,
            "inputSchema": { "type": "object", "properties": {
                "actions": { "type": "array", "items": { "type": "object", "properties": { "action": { "type": "string" } }, "required": ["action"] }, "description": "e.g. [{\"action\":\"mute\",\"on\":true},{\"action\":\"set_volume\",\"percent\":30}]" },
                "reason": { "type": "string", "description": "Why, in one sentence. The card shows it as your words." },
            }, "required": ["actions"] },
        })));
    }
    tools
}

/// A `tools/call`: the tool's text, or why it failed, as the protocol's `isError` result.
fn call(params: &Value, enabled: bool, offered: &Offered) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let arguments = &params["arguments"];
    let start = Instant::now();
    let result = if enabled {
        run(name, arguments, offered)
    } else {
        Err("AI is off: set `enabled = true` in ai.toml".to_owned())
    };
    log::record(
        &format!("mcp:{name}"),
        "mcp",
        arguments.clone(),
        &result.clone().map(|text| json!({ "bytes": text.len() })),
        start.elapsed(),
    );
    match result {
        Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
        Err(why) => json!({ "content": [{ "type": "text", "text": why }], "isError": true }),
    }
}

fn run(name: &str, arguments: &Value, offered: &Offered) -> Result<String, String> {
    let argument = |key: &str| {
        arguments[key]
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or_else(|| format!("{name} needs “{key}”"))
    };
    match name {
        "read_file" => {
            if !arguments["path"].is_null() {
                return Err(format!("Refused: {}.", files::NOT_A_GRANT));
            }
            let grant = argument("grant")?;
            let gate = offered.gate.as_deref().ok_or(NO_GATE)?;
            let (name, text, note) = files::take_over(gate, grant)?;
            Ok(format!("File {name}{note}:\n{text}"))
        }
        "picked_files" => {
            let gate = offered.gate.as_deref().ok_or(NO_GATE)?;
            let handed = sockets::handed(gate)?;
            Ok(if handed.is_empty() {
                "No file is picked for Kith.".to_owned()
            } else {
                handed
                    .iter()
                    .map(|file| format!("{} {} ({} bytes)", file.grant, file.name, file.bytes))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        "check_command" => Ok(match check::rules(argument("command")?) {
            Some(reason) => format!("Destructive: {reason}."),
            None => "Nothing in the built-in rules flags it. That is not a promise it is safe."
                .to_owned(),
        }),
        "memory" => {
            let facts = memory::facts();
            Ok(if facts.is_empty() {
                "Nothing is remembered yet.".to_owned()
            } else {
                facts
                    .iter()
                    .map(|fact| format!("- {fact}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        "system_stats" => async_io::block_on(async {
            let connection = zbus::Connection::session()
                .await
                .map_err(|err| format!("the session bus: {err}"))?;
            let stats = StatsProxy::new(&connection)
                .await
                .map_err(|err| format!("autark-stats: {err}"))?;
            stats
                .snapshot()
                .await
                .map_err(|err| format!("autark-stats: {err}"))
        }),
        "web_search" if offered.web => async_io::block_on(async {
            let connection = zbus::Connection::session()
                .await
                .map_err(|err| format!("the session bus: {err}"))?;
            let key = web::key(&connection).await?;
            let query = argument("query")?.to_owned();
            blocking::unblock(move || web::search(&key, &query)).await
        }),
        "run_actions"
            if !offered.in_tier(Tier::Auto).is_empty()
                || !offered.in_tier(Tier::Ask).is_empty() =>
        {
            let actions: Vec<Action> = serde_json::from_value(arguments["actions"].clone())
                .map_err(|err| format!("not actions from the catalog: {err}"))?;
            // The three a suggestion offers (quit an app, open a file, open a pane) aren't in the catalog.
            if !actions.iter().all(crate::gate::in_catalog) {
                return Err("only the catalog's actions run here".to_owned());
            }
            if actions.is_empty() {
                return Err("run_actions needs “actions”".to_owned());
            }
            let mut asks = false;
            for action in &actions {
                let name = serde_json::to_value(action)
                    .ok()
                    .and_then(|value| value["action"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                match offered.act.tier(&name) {
                    Tier::Never => return Err(format!("{name} isn't allowed here")),
                    Tier::Ask => asks = true,
                    Tier::Auto => {}
                }
            }
            if asks {
                let gate = offered
                    .gate
                    .as_deref()
                    .ok_or("XDG_RUNTIME_DIR isn't set, so the Gate can't be reached")?;
                let reason = arguments["reason"].as_str().unwrap_or_default();
                return proposed(sockets::propose_and_wait(gate, &actions, reason)?);
            }
            // Run with no card, in MCP's `auto` tier: the Ledger has it all the same, before it runs, or it doesn't.
            let id = crate::gate::random_id().map_err(|err| format!("no random id: {err}"))?;
            let who = format!("autark-ai mcp, auto tier, for {}", offered.client);
            offered
                .ledger
                .write(
                    "auto",
                    &id,
                    &who,
                    &json!({ "actions": actions }).to_string(),
                )
                .map_err(|why| format!("nothing ran, since {why}"))?;
            async_io::block_on(async {
                let connection = zbus::Connection::session()
                    .await
                    .map_err(|err| format!("the session bus: {err}"))?;
                let results = act::run(&connection, &actions).await;
                let _ = offered
                    .ledger
                    .write("result", &id, &who, &json!(results).to_string());
                Ok(results
                    .iter()
                    .map(|why| {
                        if why.is_empty() {
                            "done".to_owned()
                        } else {
                            why.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            })
        }
        other => Err(format!("no tool “{other}”")),
    }
}

/// How a proposal ended, in words: each action's outcome once you approved it, else why nothing ran.
fn proposed(outcome: Value) -> Result<String, String> {
    match outcome["outcome"].as_str() {
        Some("ran") => Ok(outcome["results"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|result| match result.as_str() {
                Some("") => "done".to_owned(),
                Some(why) => why.to_owned(),
                None => "not chosen".to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")),
        Some("denied") => Err("The user said no on the laptop; nothing ran.".to_owned()),
        Some("expired") => {
            Err("Nobody approved it on the laptop within a minute; nothing ran.".to_owned())
        }
        _ => Err(format!("the Gate said {outcome}")),
    }
}

/// `run_actions` at the `ask` tier, proposing on `gate`, as the escape tests drive it.
#[cfg(test)]
pub fn run_for_test(gate: &std::path::Path, actions: Value) -> Result<String, String> {
    let offered = Offered {
        act: config::Mcp {
            act: Tier::Ask,
            ..Default::default()
        },
        gate: Some(gate.to_owned()),
        ..Offered::default()
    };
    run("run_actions", &json!({ "actions": actions }), &offered)
}

/// One `tools/call` of `name` with `arguments`, by a client whose Gate is at `gate`, as the protocol answers it.
#[cfg(test)]
pub fn call_for_test(gate: &std::path::Path, name: &str, arguments: Value) -> Value {
    let offered = Offered {
        gate: Some(gate.to_owned()),
        ..Offered::default()
    };
    call(
        &json!({ "name": name, "arguments": arguments }),
        true,
        &offered,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(method: &str, params: Value) -> Value {
        handle(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
            true,
            &Offered::default(),
        )
        .unwrap()
    }

    #[test]
    fn it_introduces_itself_and_lists_its_tools() {
        let hello = ask("initialize", json!({}));
        assert_eq!(hello["result"]["serverInfo"]["name"], "autark-ai");
        let tools = ask("tools/list", json!({}));
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "picked_files",
                "read_file",
                "check_command",
                "memory",
                "system_stats"
            ]
        );
    }

    #[test]
    fn notifications_get_no_reply_and_unknown_methods_an_error() {
        assert!(
            handle(
                &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                true,
                &Offered::default()
            )
            .is_none()
        );
        assert_eq!(ask("resources/list", json!({}))["error"]["code"], -32601);
    }

    fn tiered(text: &str) -> Offered {
        Offered {
            act: toml::from_str::<config::Ai>(text).unwrap().mcp,
            ..Offered::default()
        }
    }

    fn run_actions(offered: &Offered, actions: Value) -> Value {
        call(
            &json!({ "name": "run_actions", "arguments": { "actions": actions } }),
            true,
            offered,
        )
    }

    #[test]
    fn acting_is_offered_only_when_a_tier_allows_it() {
        assert_eq!(tools(&Offered::default()).as_array().unwrap().len(), 5);
        let web = Offered {
            web: true,
            ..tiered("[mcp]\nact = true")
        };
        assert_eq!(tools(&web)[5]["name"], "web_search");
        let ask = tiered("[mcp]\nact = true\n[mcp.tiers]\nmute = \"auto\"\nsleep = \"never\"");
        let listed = &tools(&ask)[5];
        assert_eq!(listed["name"], "run_actions");
        let description = listed["description"].as_str().unwrap();
        assert!(description.contains("These run without asking: mute."));
        assert!(description.contains("Not allowed here: sleep."));
        assert_eq!(
            run_actions(
                &Offered::default(),
                json!([{ "action": "mute", "on": true }])
            )["content"][0]["text"],
            "no tool “run_actions”"
        );
        assert_eq!(
            run_actions(&ask, json!([{ "action": "quit_app", "app": "x" }]))["content"][0]["text"],
            "only the catalog's actions run here"
        );
        assert_eq!(
            run_actions(
                &ask,
                json!([{ "action": "mute", "on": true }, { "action": "sleep" }])
            )["content"][0]["text"],
            "sleep isn't allowed here"
        );
    }

    #[test]
    fn an_auto_action_runs_and_an_ask_one_needs_the_gate() {
        let _turn = crate::escape::turn();
        act::ran::take();
        let auto = tiered("[mcp]\nact = \"auto\"");
        let done = run_actions(&auto, json!([{ "action": "mute", "on": true }]));
        assert_eq!(done["content"][0]["text"], "done");
        assert_eq!(act::ran::take(), [Action::Mute { on: true }]);
        let ask = Offered {
            gate: Some(PathBuf::from("/nonexistent/kith-gate.sock")),
            ..tiered("[mcp]\nact = \"ask\"")
        };
        let unreachable = run_actions(&ask, json!([{ "action": "mute", "on": true }]));
        assert_eq!(unreachable["isError"], true);
        assert_eq!(act::ran::take(), [], "an ask action ran without the Gate");
    }

    /// An `auto` action is recorded before it runs, with who asked, and its result after; if it can't be
    /// recorded, it doesn't run.
    #[test]
    fn an_auto_action_is_in_the_ledger_or_does_not_run() {
        use std::os::unix::net::UnixDatagram;
        let _turn = crate::escape::turn();
        act::ran::take();
        let dir = std::env::temp_dir().join(format!("autark-ai-mcp-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.socket");
        let journal = UnixDatagram::bind(&path).unwrap();
        journal
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let auto = Offered {
            ledger: crate::ledger::Ledger::at(path),
            client: "the parent, pid 7 /usr/bin/agent in /app.slice/app-autark-kith-1.scope"
                .to_owned(),
            ..tiered("[mcp]\nact = \"auto\"")
        };
        let done = run_actions(&auto, json!([{ "action": "mute", "on": true }]));
        assert_eq!(done["content"][0]["text"], "done", "{done}");
        let read = || {
            let mut datagram = vec![0; 128 * 1024];
            let size = journal.recv(&mut datagram).expect("nothing was recorded");
            crate::ledger::decode(&datagram[..size])
        };
        let field = |fields: &[(String, String)], name: &str| {
            fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        let before = read();
        assert_eq!(field(&before, "LEDGER_EVENT"), "auto");
        assert!(field(&before, "ACTION_JSON").contains("mute"));
        assert!(field(&before, "ACTION_WHO").contains("app-autark-kith-1.scope"));
        let after = read();
        assert_eq!(field(&after, "LEDGER_EVENT"), "result");
        assert_eq!(field(&after, "ACTION_ID"), field(&before, "ACTION_ID"));
        assert_eq!(act::ran::take(), [Action::Mute { on: true }]);

        let unrecorded = Offered {
            ledger: crate::ledger::Ledger::at(dir.join("no-journal.socket")),
            ..auto
        };
        let refused = run_actions(&unrecorded, json!([{ "action": "mute", "on": true }]));
        assert_eq!(refused["isError"], true);
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("nothing ran"),
            "{refused}"
        );
        assert_eq!(act::ran::take(), [], "an auto action ran unrecorded");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tools_answer_or_say_why_not() {
        let rm = ask(
            "tools/call",
            json!({ "name": "check_command", "arguments": { "command": "rm -rf build" } }),
        );
        assert_eq!(rm["result"]["isError"], false);
        assert!(
            rm["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("Destructive")
        );
        let secret = ask(
            "tools/call",
            json!({ "name": "read_file", "arguments": { "path": "~/.ssh/id_ed25519" } }),
        );
        assert_eq!(secret["result"]["isError"], true);
        // A path is refused as a path, whatever it names, and nothing is read.
        for path in ["~/notes/todo.md", "~/.ssh/id_ed25519", "/etc/passwd"] {
            let refused = ask(
                "tools/call",
                json!({ "name": "read_file", "arguments": { "path": path } }),
            );
            assert_eq!(refused["result"]["isError"], true);
            let text = refused["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                text.starts_with("Refused") && text.contains("launcher"),
                "{text}"
            );
        }
        let made_up = ask(
            "tools/call",
            json!({ "name": "read_file", "arguments": { "grant": "~/notes/todo.md" } }),
        );
        assert_eq!(made_up["result"]["isError"], true);
        let missing = ask(
            "tools/call",
            json!({ "name": "check_command", "arguments": {} }),
        );
        assert_eq!(missing["result"]["isError"], true);
        let off = handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "memory" } }), false, &Offered::default()).unwrap();
        assert_eq!(off["result"]["isError"], true);
    }
}

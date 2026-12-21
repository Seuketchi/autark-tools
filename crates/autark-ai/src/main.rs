//! Kith's local daemon (org.autark.AI1): routing, Jev and Ollama, laptop MCP tools, tasks, memory.
//!
//! So far: `Route`, `Rank`, `Check`, `Ask`, `AskFiles` and `Models`, answered by Ollama; the Gate (`gate`, `sockets`),
//! where actions, facts and tasks are proposed and run or saved only once the shell's UI approves their card (`Act`,
//! `Remember`, `SaveSkill` and `CreateTask` refuse them); and the conversation (`Chat`, `ChatAnswer`, `History`),
//! which proposes facts for memory.toml, skills and tasks; `autark-ai task <id>` runs one. Suggestions come from what code notices
//! (`events`), rated by Ollama (`suggest`). ai.toml is reread when it changes. Jev answers `Check`, `Route`, `Rank` and `Urgent` for the `[jev]` switches that are on; `autark-ai mcp` is the MCP server.
//! The Gate's record is journald's (`ledger`); `autark-ai ledger verify` flags entries another program wrote.

mod act;
mod agent;
mod board;
mod calendar;
mod chat;
mod check;
mod config;
mod events;
mod files;
mod gate;
mod jev;
mod ledger;
mod log;
mod mail;
mod mcp;
mod memory;
mod ollama;
mod peer;
mod recall;
mod route;
mod runner;
mod schedule;
mod senses;
mod server;
mod skills;
mod sockets;
mod soul;
mod suggest;
mod tasks;
mod web;

#[cfg(test)]
mod escape;

fn main() {
    // `autark-ai task <id>` is one run of a task, as its timer starts it.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [verb, id] = args.as_slice()
        && verb == "task"
    {
        if let Err(err) = runner::run(id) {
            eprintln!("ai: task {id}: {err}");
            std::process::exit(1);
        }
        return;
    }
    // `autark-ai ledger verify` checks the Gate's record in the journal for entries another program wrote.
    if args == ["ledger", "verify"] {
        std::process::exit(ledger::verify_command());
    }
    let config: config::Ai = autark_common::config::load("ai");
    // `autark-ai mcp` serves an MCP client on stdin and stdout, as the client starts it.
    if args == ["mcp"] {
        mcp::serve(&config);
        return;
    }
    // SIGTERM and SIGINT are taken by a thread of their own (below), so the Ledger's held-back refusal counts are
    // written before exiting. Blocked here, before any other thread starts, so every thread inherits that.
    let stopping = stop_signals();
    if !config.enabled {
        eprintln!(
            "ai: AI is off; only Check's built-in rules answer (set `enabled = true` in ai.toml)"
        );
    }
    let result = async_io::block_on(async {
        let connection = zbus::connection::Builder::session()
            .name("org.autark.AI1")
            .serve_at(server::PATH, server::Ai::new(config))
            .build()
            .await?;
        let suggestions = suggest::watch(connection.clone());
        // Settings and hand edits apply at once.
        let ai = connection
            .object_server()
            .interface::<_, server::Ai>(server::PATH)
            .await?;
        let gate = ai.get().await.gate_handle();
        std::thread::spawn(move || {
            let signal = stopping.wait();
            gate.write_folds(true);
            std::process::exit(128 + signal);
        });
        // The Gate: where actions are proposed, and where the shell's UI approves them.
        match sockets::Places::in_runtime_dir() {
            Some(places) => {
                if let Err(err) = sockets::serve(&places, ai.clone(), connection.clone()) {
                    eprintln!("ai: the Gate's sockets in {places:?}: {err}");
                }
            }
            None => {
                eprintln!("ai: XDG_RUNTIME_DIR isn't set, so nothing can be proposed or approved")
            }
        }
        let reloads = async {
            match autark_common::changes::Changes::config("ai") {
                Ok(mut changes) => {
                    while changes.next().await.is_ok() {
                        ai.get().await.reload(autark_common::config::load("ai"));
                    }
                }
                Err(err) => eprintln!("ai: watching ai.toml: {err}"),
            }
            std::future::pending::<()>().await
        };
        futures_util::future::join(reloads, suggestions).await;
        Ok::<(), zbus::Error>(())
    });
    if let Err(err) = result {
        eprintln!("ai: {err}");
        std::process::exit(1);
    }
}

/// SIGTERM and SIGINT, blocked so that only `wait` takes them.
struct Stopping(libc::sigset_t);

impl Stopping {
    /// Waits for one, and says which.
    fn wait(&self) -> i32 {
        let mut signal = 0;
        // SAFETY: the set is initialised, and `signal` is valid for the write.
        unsafe { libc::sigwait(&self.0, &mut signal) };
        signal
    }
}

fn stop_signals() -> Stopping {
    // SAFETY: a zeroed sigset_t is initialised by sigemptyset before use, and both signals are valid.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        Stopping(set)
    }
}

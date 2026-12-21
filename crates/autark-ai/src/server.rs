//! `org.autark.AI1` on the session bus.

use std::collections::HashSet;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use serde_json::{Value, json};
use zbus::object_server::SignalEmitter;

use crate::chat::{Chat, Proposal, SuggestionState, TaskState, What};
use crate::config::Ai as Config;
use crate::gate::{self, Gate};
use crate::ollama::Ollama;
use crate::peer::Peer;
use crate::{
    act, agent, board, calendar, chat, check, events, files, jev, log, mail, memory, recall, route,
    senses, skills, sockets, soul, suggest, tasks, web,
};

pub const PATH: &str = "/org/autark/AI1";

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.autark.AI1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// AI, or this feature, is switched off in settings.
    Disabled(String),
    /// The engine failed or gave an answer that doesn't fit.
    Engine(String),
    /// Something that changes the laptop was asked for on the bus. It runs only once you approve its card, which
    /// the Gate's sockets carry (see `sockets`).
    Refused(String),
}

/// Why a bus call that would change the laptop is refused.
const ON_THE_BUS: &str = "nothing that changes the laptop runs for a bus call: propose it on kith-gate.sock, and it runs once you approve its card";

pub struct Ai {
    /// Swapped whole when ai.toml changes; a call under way keeps the one it started with.
    config: RwLock<Arc<Config>>,
    ollama: RwLock<Arc<Ollama>>,
    next_answer: AtomicU32,
    /// Answers to stop at their next piece.
    stopped: Arc<Mutex<HashSet<u32>>>,
    chat: Arc<Mutex<Chat>>,
    suggestions: Mutex<suggest::Policy>,
    busy: Arc<Busy>,
    /// What waits for your approval: nothing that changes the laptop runs without it.
    gate: Arc<Gate>,
    /// Conversation entries whose approved fact, skill or task is being saved, so it's saved once.
    answering: Mutex<HashSet<u64>>,
}

/// What Kith is doing, for its face: thinking while a sentence is routed or an answer hasn't started, speaking
/// while one is written. Counted, since several can be under way.
#[derive(Default)]
struct Busy {
    thinking: AtomicI32,
    speaking: AtomicI32,
    said: Mutex<&'static str>,
}

impl Busy {
    fn state(&self) -> &'static str {
        if self.speaking.load(Ordering::SeqCst) > 0 {
            "speaking"
        } else if self.thinking.load(Ordering::SeqCst) > 0 {
            "thinking"
        } else {
            "idle"
        }
    }

    /// Adds to the counts, and returns the new state if it changed.
    fn change(&self, thinking: i32, speaking: i32) -> Option<&'static str> {
        self.thinking.fetch_add(thinking, Ordering::SeqCst);
        self.speaking.fetch_add(speaking, Ordering::SeqCst);
        let state = self.state();
        let mut said = self
            .said
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (*said != state).then(|| {
            *said = state;
            state
        })
    }
}

impl Ai {
    pub fn new(config: Config) -> Self {
        let ollama = Arc::new(Ollama::new(&config.ollama));
        let approvers = approvers(&config);
        Self {
            config: RwLock::new(Arc::new(config)),
            ollama: RwLock::new(ollama),
            next_answer: AtomicU32::new(1),
            stopped: Arc::default(),
            answering: Mutex::default(),
            chat: Arc::new(Mutex::new(Chat::load())),
            suggestions: Mutex::new(suggest::Policy::load()),
            busy: Arc::new(Busy {
                said: Mutex::new("idle"),
                ..Default::default()
            }),
            gate: {
                let gate = Arc::new(Gate::new(approvers));
                Gate::keep_writing_folds(&gate);
                gate
            },
        }
    }

    /// An `Ai` for tests: an empty conversation kept in memory, AI off, and `approvers` at the Gate.
    #[cfg(test)]
    pub fn for_test(approvers: gate::Approvers) -> Self {
        let config = Config::default();
        Self {
            ollama: RwLock::new(Arc::new(Ollama::new(&config.ollama))),
            config: RwLock::new(Arc::new(config)),
            next_answer: AtomicU32::new(1),
            stopped: Arc::default(),
            answering: Mutex::default(),
            chat: Arc::default(),
            suggestions: Mutex::default(),
            busy: Arc::new(Busy {
                said: Mutex::new("idle"),
                ..Default::default()
            }),
            gate: Arc::new(Gate::new(approvers)),
        }
    }

    pub fn gate(&self) -> &Gate {
        &self.gate
    }

    /// The Gate, to keep beyond this call.
    pub fn gate_handle(&self) -> Arc<Gate> {
        self.gate.clone()
    }

    /// Puts `what` in the conversation as it stands, as a test needs it.
    #[cfg(test)]
    pub fn push(&self, what: What) -> u64 {
        lock(&self.chat).push(what)
    }

    /// The conversation entry that shows proposal `id`, while it waits.
    #[cfg(test)]
    pub fn entry_of(&self, id: &str) -> Option<u64> {
        self.gate.entry_of(id)
    }

    /// The conversation entry `entry`, as a test reads it.
    #[cfg(test)]
    pub fn entry(&self, entry: u64) -> Option<What> {
        lock(&self.chat).get(entry).map(|found| found.what.clone())
    }

    /// Takes a changed ai.toml.
    pub fn reload(&self, config: Config) {
        let ollama = Arc::new(Ollama::new(&config.ollama));
        self.gate.set_approvers(approvers(&config));
        if let (Ok(mut old), Ok(mut old_ollama)) = (self.config.write(), self.ollama.write()) {
            *old = Arc::new(config);
            *old_ollama = ollama;
        }
    }

    fn config(&self) -> Arc<Config> {
        self.config
            .read()
            .map(|config| config.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    /// The instructions for a generated answer: the rules, what Kith can do when `question` asks, how it sounds, then the soul.
    fn ask_system(&self, question: &str, conversation: bool) -> String {
        let talking = if conversation {
            " You're talking with the user in a running conversation."
        } else {
            ""
        };
        let can = if asks_abilities(question) {
            abilities(&self.config())
        } else {
            String::new()
        };
        format!("{ASK_SYSTEM}{talking}{can}{ASK_VOICE}{}", soul::voice())
    }

    fn ollama(&self) -> Arc<Ollama> {
        self.ollama
            .read()
            .map(|ollama| ollama.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    fn allowed(&self, feature: bool, name: &str) -> Result<(), Error> {
        if !self.config().enabled {
            return Err(Error::Disabled(
                "AI is off: set `enabled = true` in ai.toml".to_owned(),
            ));
        }
        if !feature {
            return Err(Error::Disabled(format!("{name} is off in ai.toml")));
        }
        Ok(())
    }

    /// What Kith can see about what `question` is about, as context for the answer (see `senses`): the laptop's own
    /// numbers for a system question, search results for a look-up when search is on, and for anything Kith has no
    /// source for, a line saying so. Empty when the question is about none of these.
    async fn senses(&self, connection: &zbus::Connection, question: &str) -> String {
        let mut seen: Vec<String> = Vec::new();
        for subject in senses::subjects(question) {
            seen.push(match subject {
                senses::Subject::System => senses::system(),
                senses::Subject::Web => self.looked_up(connection, question).await,
                senses::Subject::Calendar => match self.calendar_found(connection, question).await {
                    Some(Ok(agenda)) => format!("The user's calendar, read just now (answer only from this):\n{agenda}"),
                    Some(Err(why)) => format!("Kith could not read the user's calendar just now: {why}. Tell the user that in one sentence. Do not make up events."),
                    None => senses::unavailable(senses::Subject::Calendar).to_owned(),
                },
                senses::Subject::Tasks => match self.board_found().await {
                    Ok(board) => format!("The user's GitHub project tasks, read just now (answer only from this):\n{board}"),
                    Err(why) => format!("Kith could not read the user's tasks just now: {why}. Tell the user that in one sentence. Do not make up tasks."),
                },
                senses::Subject::Mail => match self.mail_found(connection, question).await {
                    Ok(inbox) if mail::wants_body(question) => format!("From the user's inbox, read just now and left unread (answer only from this):\n{inbox}"),
                    Ok(inbox) => format!("The user's inbox, read just now (answer only from this; only who each message is from and its subject are known):\n{inbox}"),
                    Err(why) => format!("Kith could not read the user's email just now: {why}. Tell the user that in one sentence. Do not make up messages."),
                },
                senses::Subject::Recall => {
                    let question = question.to_owned();
                    format!("What Kith found in the user's notes and earlier conversations (answer only from this):\n{}", blocking::unblock(move || recall::search(&question)).await)
                }
            });
        }
        seen.join("\n\n")
    }

    /// The calendar for a question about it, read from the feed you gave Kith: `None` when no address is set,
    /// else the agenda or why it couldn't be read. Logged like any call, without the address, which is the key.
    async fn calendar_found(
        &self,
        connection: &zbus::Connection,
        question: &str,
    ) -> Option<Result<String, String>> {
        let address = calendar::url(connection).await.ok()?;
        let start = Instant::now();
        let asked = question.to_owned();
        let result = blocking::unblock(move || calendar::answer(&address, &asked)).await;
        log::record(
            "calendar",
            "ical",
            json!(question),
            &result.clone().map(|text| json!({ "bytes": text.len() })),
            start.elapsed(),
        );
        Some(result)
    }

    /// The user's GitHub project tasks, read with `gh`. Logged like any call, with how much came back and nothing of it.
    async fn board_found(&self) -> Result<String, String> {
        let start = Instant::now();
        let result = blocking::unblock(board::answer).await;
        log::record(
            "tasks",
            "gh",
            json!(null),
            &result.clone().map(|text| json!({ "bytes": text.len() })),
            start.elapsed(),
        );
        result
    }

    /// The inbox for a question about mail, read through the Mail service. Logged like any call, with how much came
    /// back and nothing of the messages.
    async fn mail_found(
        &self,
        connection: &zbus::Connection,
        question: &str,
    ) -> Result<String, String> {
        let start = Instant::now();
        let result = mail::answer(connection, question).await;
        log::record(
            "mail",
            "imap",
            json!(question),
            &result.clone().map(|text| json!({ "bytes": text.len() })),
            start.elapsed(),
        );
        result
    }

    /// The short search results for a look-up question, or `None` when search is off or failed. Logged like any call.
    async fn search_found(&self, connection: &zbus::Connection, question: &str) -> Option<String> {
        let config = self.config();
        if !config.web.search || config.local_only {
            return None;
        }
        let start = Instant::now();
        let result = async {
            let key = web::key(connection).await?;
            let query = question.to_owned();
            blocking::unblock(move || web::lookup(&key, &query)).await
        }
        .await;
        log::record(
            "search",
            "firecrawl",
            json!(question),
            &result.clone().map(|text| json!({ "bytes": text.len() })),
            start.elapsed(),
        );
        result.ok().filter(|found| !found.trim().is_empty())
    }

    /// Search results for a look-up question, or why Kith can't search, in the words the model is given.
    async fn looked_up(&self, connection: &zbus::Connection, question: &str) -> String {
        match self.search_found(connection, question).await {
            Some(found) => format!(
                "Web search results for the question. Answer only from these. Say which site you take it from. Copy names and numbers exactly as written, \
                 keeping each label (\"stable\", \"mainline\", \"beta\") with its own number; if they don't answer it, say so.\n{found}"
            ),
            None => senses::unavailable(senses::Subject::Web).to_owned(),
        }
    }

    /// `Check`'s risk from Jev, logged like any call. The command leaves the laptop, which is why `[jev] terminal` is off by default.
    async fn jev_risk(&self, connection: &zbus::Connection, command: &str) -> Result<f64, String> {
        let start = Instant::now();
        let result = async {
            let key = jev::key(connection).await?;
            let (state, questions) = check::jev_question(command);
            let answers = blocking::unblock(move || jev::ask(&key, &state, questions)).await?;
            jev::noul(&answers, "risk")
        }
        .await;
        log::record(
            "check",
            "jev",
            json!(command),
            &result.clone().map(|risk| json!({ "risk": risk })),
            start.elapsed(),
        );
        result.map(|risk| risk.clamp(0.0, 1.0))
    }

    /// `Rank`'s scores from Jev, one noul per item, logged like any call. The query and items leave the laptop,
    /// which is why `[jev] files` and `[jev] settings` are off by default.
    async fn jev_rank(
        &self,
        connection: &zbus::Connection,
        query: &str,
        items: &[String],
    ) -> Result<Vec<f64>, String> {
        let start = Instant::now();
        let result = async {
            let key = jev::key(connection).await?;
            let state = format!("What the user searched for:\n{query}");
            let questions: serde_json::Map<String, Value> = items
                .iter()
                .enumerate()
                .map(|(n, item)| (n.to_string(), json!({ "type": "noul", "instructions": format!("“{item}” is a likely match for the search.") })))
                .collect();
            let answers = blocking::unblock(move || jev::ask(&key, &state, Value::Object(questions))).await?;
            (0..items.len()).map(|n| jev::noul(&answers, &n.to_string()).map(|score| score.clamp(0.0, 1.0))).collect::<Result<Vec<f64>, String>>()
        }
        .await;
        log::record(
            "rank",
            "jev",
            json!({ "query": query, "items": items }),
            &result.clone().map(|scores| json!({ "scores": scores })),
            start.elapsed(),
        );
        result
    }

    /// `Route` from Jev, logged like any call. `None` when Jev can't route the sentence alone (see `route::jev_parse`).
    /// The sentence leaves the laptop, which is why `[jev] launcher` is off by default.
    async fn jev_route(
        &self,
        connection: &zbus::Connection,
        text: &str,
        conversation: &str,
    ) -> Result<Option<route::Routed>, String> {
        let start = Instant::now();
        let result = async {
            let key = jev::key(connection).await?;
            let (state, questions) = route::jev_questions(text, conversation);
            let answers = blocking::unblock(move || jev::ask(&key, &state, questions)).await?;
            route::jev_parse(&answers, text)
        }
        .await;
        let logged = result.as_ref().map(|routed| json!({ "handed_over": routed.is_none(), "actions": routed.as_ref().map(|routed| routed.actions.len()) })).map_err(Clone::clone);
        log::record("route", "jev", json!(text), &logged, start.elapsed());
        result
    }

    /// How much a notification needs the user's attention now, from Jev, logged like any call. Its text leaves the
    /// laptop, which is why `[jev] notify` is off by default.
    async fn jev_urgent(
        &self,
        connection: &zbus::Connection,
        app: &str,
        summary: &str,
        body: &str,
    ) -> Result<f64, String> {
        let start = Instant::now();
        let result = async {
            let key = jev::key(connection).await?;
            let (state, questions) = check::jev_urgent(app, summary, body);
            let answers = blocking::unblock(move || jev::ask(&key, &state, questions)).await?;
            jev::noul(&answers, "urgent").map(|urgent| urgent.clamp(0.0, 1.0))
        }
        .await;
        log::record(
            "urgent",
            "jev",
            json!({ "app": app, "summary": summary, "body": body }),
            &result.clone().map(|urgent| json!({ "urgent": urgent })),
            start.elapsed(),
        );
        result
    }

    /// Runs a blocking Ollama call off the bus thread, and logs it.
    async fn json(
        &self,
        call: &'static str,
        input: Value,
        system: String,
        user: String,
        schema: Value,
    ) -> Result<Value, String> {
        let ollama = self.ollama();
        let start = Instant::now();
        let answer = blocking::unblock(move || ollama.json(&system, &user, &schema)).await;
        log::record(call, "ollama", input, &answer, start.elapsed());
        answer
    }

    /// Streams an answer on a thread of its own as `AnswerPiece` signals, then `AnswerDone`, and returns its id.
    /// `logged` is added to the call log's input. A chat answer grows its entry in the conversation as it's
    /// written, so the Assistant panel can pick it up part way.
    fn answer(&self, emitter: SignalEmitter<'_>, ask: Ask, logged: Value) -> u32 {
        let id = self.next_answer.fetch_add(1, Ordering::Relaxed);
        let emitter = emitter.into_owned();
        let ollama = self.ollama();
        let stopped = self.stopped.clone();
        let busy = self.busy.clone();
        let chat = ask.entry.map(|entry| (self.chat.clone(), entry));
        if let Some((chat, entry)) = &chat {
            let mut chat = lock(chat);
            if let Some(What::Answer { answer, .. }) = chat.get_mut(*entry) {
                *answer = id;
            }
        }
        std::thread::spawn(move || {
            let announce = |state: Option<&'static str>| {
                if let Some(state) = state
                    && let Err(err) = async_io::block_on(Ai::state_changed(&emitter, state))
                {
                    eprintln!("ai: sending Kith's state: {err}");
                }
            };
            announce(busy.change(1, 0));
            let mut started = false;
            let mut user = if ask.context.is_empty() {
                ask.prompt.clone()
            } else {
                format!("{}\n\nQuestion: {}", ask.context, ask.prompt)
            };
            let start = Instant::now();
            let mut text = String::new();
            let mut write = |piece: &str| -> bool {
                if stopped
                    .lock()
                    .map(|mut stopped| stopped.remove(&id))
                    .unwrap_or(false)
                {
                    return false;
                }
                if !started {
                    started = true;
                    announce(busy.change(-1, 1));
                }
                let offset = text.len() as u32;
                text.push_str(piece);
                if let Some((chat, _)) = &chat
                    && let Some(What::Answer { text, .. }) = lock(chat).answer_mut(id)
                {
                    text.push_str(piece);
                }
                if let Err(err) = async_io::block_on(Ai::answer_piece(&emitter, id, offset, piece))
                {
                    eprintln!("ai: sending an answer: {err}");
                }
                true
            };
            let mut proposal: Option<skills::Skill> = None;
            let result = match &ask.verbatim {
                Some(said) => {
                    write(said);
                    Ok(())
                }
                None => {
                    let mut stopped_early = false;
                    if let Some(web_open) = ask.agent {
                        // One line a step at the top of the answer says what Kith looked at.
                        let (notes, stopped) = agent::gather(
                            &ask.prompt,
                            web_open,
                            ask.skill.as_ref().map_or_else(
                                || agent::seeds(&ask.prompt, web_open),
                                |skill| agent::skill_seeds(skill, web_open),
                            ),
                            |system, step, schema| {
                                let start = Instant::now();
                                let choice = ollama.json(system, step, schema);
                                log::record(
                                    "agent",
                                    "ollama",
                                    json!({ "question": ask.prompt, "step": step }),
                                    &choice,
                                    start.elapsed(),
                                );
                                choice
                            },
                            |tool, input| agent::execute(tool, input, web_open),
                            |note| write(&format!("{}\n", agent::shown(note))),
                        );
                        stopped_early = stopped;
                        // Two steps that worked, for a question no skill covers yet, are offered as one.
                        if ask.skill.is_none() && !stopped {
                            proposal = skills::propose(&ask.prompt, &notes, &skills::all());
                        }
                        if !notes.is_empty() {
                            write("\n");
                        }
                        let context = if ask.context.is_empty() {
                            agent::found(&notes)
                        } else {
                            format!("{}\n\n{}", ask.context, agent::found(&notes))
                        };
                        user = format!("{context}\n\nQuestion: {}", ask.prompt);
                    }
                    if stopped_early {
                        Ok(())
                    } else {
                        ollama.stream(&ask.system, &user, &mut write)
                    }
                }
            };
            let answer = result.map(|()| json!(text));
            let mut input = json!({ "prompt": ask.prompt, "context": ask.context });
            if let (Some(input), Value::Object(logged)) = (input.as_object_mut(), logged) {
                input.extend(logged);
            }
            log::record(
                if chat.is_some() { "chat" } else { "ask" },
                if ask.verbatim.is_some() {
                    "firecrawl"
                } else {
                    "ollama"
                },
                input,
                &answer,
                start.elapsed(),
            );
            announce(if started {
                busy.change(0, -1)
            } else {
                busy.change(-1, 0)
            });
            let error = answer.err().unwrap_or_default();
            if let Ok(mut stopped) = stopped.lock() {
                stopped.remove(&id);
            }
            if let Some((chat, _)) = &chat {
                let mut chat = lock(chat);
                if let Some(What::Answer {
                    writing,
                    error: why,
                    ..
                }) = chat.answer_mut(id)
                {
                    *writing = false;
                    why.clone_from(&error);
                }
                if let Some(skill) = proposal.take()
                    && error.is_empty()
                {
                    chat.push(What::Skill {
                        skill,
                        state: Proposal::Proposed,
                    });
                }
                chat.save();
            }
            if let Err(err) = async_io::block_on(Ai::answer_done(&emitter, id, &error)) {
                eprintln!("ai: sending an answer: {err}");
            }
            if chat.is_some()
                && let Err(err) = async_io::block_on(Ai::history_changed(&emitter))
            {
                eprintln!("ai: sending a conversation change: {err}");
            }
        });
        id
    }

    /// Routes `text`, with the conversation so far when there is one.
    async fn routed(
        &self,
        emitter: &SignalEmitter<'_>,
        connection: &zbus::Connection,
        text: &str,
        conversation: &str,
    ) -> Result<route::Routed, Error> {
        self.allowed(self.config().features.route, "route")?;
        // A clear one-off reminder is read by code: instant, and the time is never a model's guess.
        if let Some(routed) = route::reminder(text, chrono::Local::now().naive_local()) {
            return Ok(routed);
        }
        let facts = memory::facts();
        let candidates = route::candidates(text, &facts);
        let config = self.config();
        if config.jev.launcher && !config.local_only && route::jev_can(text, &candidates) {
            self.announce(emitter, self.busy.change(1, 0)).await;
            let routed = self.jev_route(connection, text, conversation).await;
            self.announce(emitter, self.busy.change(-1, 0)).await;
            // Ollama routes what Jev hands over or can't answer, so the launcher never loses its answer.
            match routed {
                Ok(Some(routed)) => return Ok(routed),
                Ok(None) => {}
                Err(err) => eprintln!("ai: {err}; Ollama routes it instead"),
            }
        }
        let user = route::user(text, &candidates, conversation);
        self.announce(emitter, self.busy.change(1, 0)).await;
        let answer = self
            .json(
                "route",
                json!(text),
                route::system_prompt(&facts, text),
                user,
                route::schema(&candidates, text),
            )
            .await;
        self.announce(emitter, self.busy.change(-1, 0)).await;
        answer
            .and_then(|answer| route::parse(answer, text, &candidates, &facts))
            .map(|mut routed| {
                // A task that names a saved skill runs that skill's steps each time.
                if let Some(task) = &mut routed.task
                    && let Some(skill) = skills::matching(text, &skills::all())
                {
                    task.skill = skill.name;
                }
                routed
            })
            .map_err(Error::Engine)
    }

    async fn announce(&self, emitter: &SignalEmitter<'_>, state: Option<&'static str>) {
        if let Some(state) = state
            && let Err(err) = Ai::state_changed(emitter, state).await
        {
            eprintln!("ai: sending Kith's state: {err}");
        }
    }

    pub fn limits(&self) -> suggest::Limits {
        self.config().suggestions.clone()
    }

    /// The limits, while AI and suggestions are on.
    pub fn suggesting(&self) -> Option<suggest::Limits> {
        let config = self.config();
        (config.enabled && config.features.suggest).then(|| config.suggestions.clone())
    }

    fn policy(&self) -> std::sync::MutexGuard<'_, suggest::Policy> {
        self.suggestions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Takes what one look found: the first event the policy lets through is rated, and shown if it's worth it,
    /// as an entry in the conversation, a quiet notification and the `Suggestion` signal.
    pub async fn consider(
        &self,
        emitter: &SignalEmitter<'_>,
        connection: &zbus::Connection,
        found: Vec<events::Event>,
    ) {
        let Some(limits) = self.suggesting() else {
            return;
        };
        let Some(event) =
            self.policy()
                .pick(found, suggest::now(), Instant::now(), limits.per_hour)
        else {
            return;
        };
        let focus = suggest::focus(connection).await;
        let input = json!({ "kind": event.kind, "facts": event.facts, "offer": event.offer.as_ref().map(|(_, label)| label), "focus": focus });
        let answer = match self
            .json(
                "suggest",
                input,
                suggest::SYSTEM.to_owned(),
                suggest::user(&event, focus, &memory::facts()),
                suggest::schema(),
            )
            .await
        {
            Ok(answer) => answer,
            Err(err) => return eprintln!("ai: rating a suggestion: {err}"),
        };
        let worth = answer["worth"].as_f64().unwrap_or_default().clamp(0.0, 1.0);
        if worth < suggest::BAR {
            return;
        }
        let text = answer["text"]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(&event.facts)
            .to_owned();
        self.policy().shown(suggest::now());
        let notification = suggest::notify(connection, &text)
            .await
            .unwrap_or_else(|err| {
                eprintln!("ai: sending a suggestion's notification: {err}");
                0
            });
        let (offer, offer_label) = match &event.offer {
            Some((action, label)) => (serde_json::to_value(action).ok(), label.clone()),
            None => (None, String::new()),
        };
        let suggestion = What::Suggestion {
            event: event.kind,
            key: event.key(),
            label: event.label.clone(),
            text: text.clone(),
            offer,
            offer_label,
            worth,
            state: SuggestionState::Open,
            result: String::new(),
            notification,
        };
        let entry = self.change(emitter, |chat| chat.push(suggestion)).await;
        if let Err(err) = Ai::suggestion(emitter, entry, &text).await {
            eprintln!("ai: sending a suggestion: {err}");
        }
    }

    /// Records a bus call that would have changed the laptop, and says why it didn't.
    fn refused_on_bus(&self, header: &zbus::message::Header<'_>, call: &str, asked: &str) -> Error {
        self.gate
            .record("refused", "", &bus_caller(header, call), asked);
        Error::Refused(ON_THE_BUS.to_owned())
    }

    /// What `peer` proposed on `kith-gate.sock` (actions, a fact or a task), kept by the Gate and shown as a card in
    /// the conversation.
    pub async fn propose(
        &self,
        emitter: &SignalEmitter<'_>,
        peer: &Peer,
        offer: gate::Offer,
        reason: &str,
    ) -> Result<gate::Proposed, String> {
        self.passed(emitter, self.gate.prune()).await;
        // Who proposed is the cgroup the kernel says the caller is in: Kith's cage, for Kith.
        let proposed = self.gate.propose(&peer.cgroup, offer, reason)?;
        let reason = gate::clean(reason, gate::REASON_MAX);
        let proposal = proposed.id.clone();
        let what = match &proposed.offer {
            gate::Offer::Actions(actions) => What::Actions {
                actions: actions
                    .iter()
                    .map(|action| serde_json::to_value(action).unwrap_or(Value::Null))
                    .collect(),
                confidence: vec![1.0; actions.len()],
                results: Vec::new(),
                skipped: false,
                reason,
                proposal,
                card: proposed.card.clone(),
            },
            gate::Offer::Remember(text) => What::Memory {
                text: text.clone(),
                state: Proposal::Proposed,
                reason,
                proposal,
            },
            gate::Offer::Task(task) => What::Task {
                task: (**task).clone(),
                state: TaskState::Proposed,
                unit: String::new(),
                next: 0,
                reason,
                proposal,
            },
        };
        let entry = self.change(emitter, |chat| chat.push(what)).await;
        self.gate.attach(&proposed.id, entry);
        Ok(proposed)
    }

    /// The minute is up for these proposals' cards.
    pub async fn passed(&self, emitter: &SignalEmitter<'_>, entries: Vec<u64>) {
        if entries.is_empty() {
            return;
        }
        self.change(emitter, |chat| {
            for entry in entries {
                match chat.get_mut(entry) {
                    Some(What::Actions {
                        results, skipped, ..
                    }) if results.is_empty() => *skipped = true,
                    Some(
                        What::Memory {
                            state: state @ Proposal::Proposed,
                            ..
                        }
                        | What::Skill {
                            state: state @ Proposal::Proposed,
                            ..
                        },
                    ) => *state = Proposal::NotSaved,
                    Some(What::Task {
                        state: state @ TaskState::Proposed,
                        ..
                    }) => *state = TaskState::Cancelled,
                    _ => {}
                }
            }
        })
        .await;
    }

    /// Drops what has expired at the Gate, passing its cards by.
    pub async fn prune(&self, emitter: &SignalEmitter<'_>) {
        self.passed(emitter, self.gate.prune()).await;
    }

    /// An answer to a card from `approve.sock`: approved or denied, if `peer` is the shell's UI. The reply's JSON.
    pub async fn answer_card(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        peer: &Peer,
        request: &str,
    ) -> Result<Value, String> {
        self.prune(emitter).await;
        self.gate.approver(peer)?;
        let approver = peer.program();
        let answer: sockets::Answer = serde_json::from_str(request).map_err(|err| {
            let why = format!("not an answer to a card: {err}");
            self.gate.record("refused", "", approver, &why);
            why
        })?;
        let reply = match answer {
            sockets::Answer::Approve(card) => {
                self.approve(connection, emitter, approver, card).await
            }
            sockets::Answer::Deny(card) => self
                .deny(emitter, approver, card)
                .await
                .map(|()| json!({ "denied": true })),
        };
        // Cards whose minute ran out while the Gate looked this one up are marked passed too.
        self.prune(emitter).await;
        reply
    }

    /// The Gate's id for a card: given, or the proposal its conversation entry shows.
    fn proposal_of(&self, card: &sockets::Card) -> Result<Option<String>, String> {
        if let Some(id) = &card.id {
            return Ok(Some(id.clone()));
        }
        let entry = card.entry.ok_or("name the card by its id or its entry")?;
        Ok(match lock(&self.chat).get(entry).map(|found| &found.what) {
            Some(
                What::Actions { proposal, .. }
                | What::Memory { proposal, .. }
                | What::Task { proposal, .. },
            ) if !proposal.is_empty() => Some(proposal.clone()),
            _ => None,
        })
    }

    /// Carries out an approved card: runs its actions, or saves its fact or skill, or creates its task, as you may
    /// have edited it. The reply's JSON: `results`, how each went (empty for done), and for a task its `unit` and
    /// `next` run.
    async fn approve(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        approver: &str,
        card: sockets::Card,
    ) -> Result<Value, String> {
        let refuse = |id: &str, why: String| {
            self.gate.record("refused", id, approver, &why);
            Err(why)
        };
        if let Some(id) = self.proposal_of(&card)? {
            // An edit is checked before the proposal is taken, so a bad one leaves the card waiting.
            let keep = match self.gate.offer(&id).and_then(Keep::of) {
                Some(keep) => match keep.edited(card.edit.clone()) {
                    Ok(keep) => Some(keep),
                    Err(why) => return refuse(&id, why),
                },
                None => None,
            };
            // The ledger keeps what will be saved, as checked: the same on both paths. An edit to actions goes as
            // sent, and the Gate refuses it.
            let approved = match &keep {
                Some(keep) => Some(keep.json()),
                None => card.edit.clone(),
            };
            let taken = self
                .gate
                .take(&id, card.chosen.as_deref(), approved.as_ref(), approver)?;
            let reply = match (&taken.offer, keep) {
                (gate::Offer::Actions(actions), _) => {
                    let chosen: Vec<route::Action> =
                        taken.chosen.iter().map(|at| actions[*at].clone()).collect();
                    let ran = act::run(connection, &chosen).await;
                    let mut results = vec![None; actions.len()];
                    for (at, outcome) in taken.chosen.iter().zip(&ran) {
                        results[*at] = Some(outcome.clone());
                    }
                    if taken.entry != 0 {
                        self.change(emitter, |chat| {
                            if let Some(What::Actions { results: kept, .. }) =
                                chat.get_mut(taken.entry)
                            {
                                kept.clone_from(&results);
                            }
                        })
                        .await;
                    }
                    self.gate
                        .record("result", &id, &taken.source, &json!(ran).to_string());
                    taken.tell(gate::Outcome::Ran(results));
                    return Ok(json!({ "results": ran }));
                }
                (offer, keep) => {
                    let keep = keep.or_else(|| Keep::of(offer.clone()));
                    let keep = keep.ok_or("the Gate lost what it was offered")?;
                    self.keep(connection, emitter, taken.entry, keep).await
                }
            };
            let result = reply["results"][0].as_str().unwrap_or_default().to_owned();
            self.gate
                .record("result", &id, &taken.source, &reply["results"].to_string());
            taken.tell(gate::Outcome::Ran(vec![Some(result)]));
            return Ok(reply);
        }
        let entry = card.entry.unwrap_or_default();
        let named = format!("entry {entry}");
        // Claimed under the lock, so a second approval finds it taken.
        let claimed = {
            let mut chat = lock(&self.chat);
            let standing = chat
                .get(entry)
                .is_some_and(|found| suggest::now().saturating_sub(found.time) <= suggest::STANDS);
            let answering = lock(&self.answering).contains(&entry);
            match chat.get_mut(entry) {
                _ if answering => {
                    drop(chat);
                    return refuse(&named, "that card is being answered already".to_owned());
                }
                Some(What::Actions { .. } | What::Suggestion { .. }) if card.edit.is_some() => {
                    drop(chat);
                    return refuse(
                        &named,
                        "actions are run as proposed, never edited".to_owned(),
                    );
                }
                Some(What::Actions {
                    actions,
                    results,
                    skipped: false,
                    ..
                }) if results.is_empty() => {
                    let mut places: Vec<usize> = match &card.chosen {
                        Some(chosen) => chosen.iter().map(|at| *at as usize).collect(),
                        None => (0..actions.len()).collect(),
                    };
                    places.sort_unstable();
                    places.dedup();
                    if places.is_empty() || places.iter().any(|at| *at >= actions.len()) {
                        drop(chat);
                        return refuse(&named, "choose among the card's actions".to_owned());
                    }
                    let picked: Vec<Value> = places.iter().map(|at| actions[*at].clone()).collect();
                    let parsed: Vec<route::Action> =
                        match serde_json::from_value(Value::Array(picked)) {
                            Ok(parsed) => parsed,
                            Err(err) => {
                                drop(chat);
                                return refuse(
                                    &named,
                                    format!("not actions from the catalog: {err}"),
                                );
                            }
                        };
                    // Only the catalog's: the three a suggestion offers never come from a card.
                    if !parsed.iter().all(gate::in_catalog) {
                        drop(chat);
                        return refuse(&named, "only the catalog's actions run here".to_owned());
                    }
                    *results = vec![None; actions.len()];
                    Claimed::Card(places, parsed)
                }
                Some(What::Actions { .. }) => {
                    drop(chat);
                    return refuse(
                        &named,
                        "these actions have run or been passed by".to_owned(),
                    );
                }
                Some(What::Suggestion { .. }) if !standing => {
                    drop(chat);
                    return refuse(&named, "that suggestion has passed by".to_owned());
                }
                Some(What::Suggestion {
                    state: state @ SuggestionState::Open,
                    offer: Some(offer),
                    notification,
                    ..
                }) => {
                    let action: route::Action = match serde_json::from_value(offer.clone()) {
                        Ok(action) => action,
                        Err(err) => {
                            drop(chat);
                            return refuse(&named, format!("not an action: {err}"));
                        }
                    };
                    *state = SuggestionState::Accepted;
                    Claimed::Offer(action, *notification)
                }
                Some(What::Suggestion { .. }) => {
                    drop(chat);
                    return refuse(
                        &named,
                        "that suggestion has been answered already or offers nothing".to_owned(),
                    );
                }
                Some(What::Memory {
                    text,
                    state: Proposal::Proposed,
                    ..
                }) => {
                    let keep = Keep::Fact(text.clone());
                    match keep.edited(card.edit.clone()) {
                        Ok(keep) => {
                            lock(&self.answering).insert(entry);
                            Claimed::Kept(keep)
                        }
                        Err(why) => {
                            drop(chat);
                            return refuse(&named, why);
                        }
                    }
                }
                Some(What::Skill {
                    skill,
                    state: Proposal::Proposed,
                }) => {
                    let keep = Keep::Skill(skill.clone());
                    match keep.edited(card.edit.clone()) {
                        Ok(keep) => {
                            lock(&self.answering).insert(entry);
                            Claimed::Kept(keep)
                        }
                        Err(why) => {
                            drop(chat);
                            return refuse(&named, why);
                        }
                    }
                }
                Some(What::Task {
                    task,
                    state: TaskState::Proposed,
                    ..
                }) => {
                    let keep = Keep::Task(task.clone());
                    match keep.edited(card.edit.clone()) {
                        Ok(keep) => {
                            lock(&self.answering).insert(entry);
                            Claimed::Kept(keep)
                        }
                        Err(why) => {
                            drop(chat);
                            return refuse(&named, why);
                        }
                    }
                }
                Some(What::Memory { .. } | What::Skill { .. } | What::Task { .. }) => {
                    drop(chat);
                    return refuse(&named, "that card has been answered already".to_owned());
                }
                _ => {
                    drop(chat);
                    return refuse(&named, "there's no such card".to_owned());
                }
            }
        };
        // What will be saved, edits and all, so the ledger shows what you approved and not only what was proposed.
        let approved = match &claimed {
            Claimed::Card(places, actions) => json!({ "chosen": places, "actions": actions }),
            Claimed::Offer(action, _) => json!({ "actions": [action] }),
            Claimed::Kept(keep) => keep.json(),
        };
        // Nothing runs that the ledger doesn't have: if the approval can't be recorded, the card waits again.
        if let Err(why) = self
            .gate
            .must_record("approved", &named, approver, &approved.to_string())
        {
            self.unclaim(entry, &claimed);
            return Err(format!("not run, since {why}"));
        }
        let reply = match claimed {
            Claimed::Card(places, actions) => {
                let ran = act::run(connection, &actions).await;
                self.change(emitter, |chat| {
                    if let Some(What::Actions { results, .. }) = chat.get_mut(entry) {
                        for (at, outcome) in places.iter().zip(&ran) {
                            if let Some(result) = results.get_mut(*at) {
                                *result = Some(outcome.clone());
                            }
                        }
                    }
                })
                .await;
                json!({ "results": ran })
            }
            Claimed::Offer(action, notification) => {
                let ran = act::run(connection, std::slice::from_ref(&action)).await;
                let result = ran.first().cloned().unwrap_or_default();
                self.change(emitter, |chat| {
                    if let Some(What::Suggestion { result: why, .. }) = chat.get_mut(entry) {
                        why.clone_from(&result);
                    }
                })
                .await;
                if notification != 0 {
                    suggest::close(connection, notification).await;
                }
                json!({ "results": ran })
            }
            Claimed::Kept(keep) => {
                let reply = self.keep(connection, emitter, entry, keep).await;
                lock(&self.answering).remove(&entry);
                reply
            }
        };
        self.gate
            .record("result", &named, approver, &reply["results"].to_string());
        Ok(reply)
    }

    /// Puts back a card claimed for running, which didn't run after all.
    fn unclaim(&self, entry: u64, claimed: &Claimed) {
        let mut chat = lock(&self.chat);
        match (claimed, chat.get_mut(entry)) {
            (Claimed::Card(..), Some(What::Actions { results, .. })) => results.clear(),
            (Claimed::Offer(..), Some(What::Suggestion { state, .. })) => {
                *state = SuggestionState::Open;
            }
            _ => {}
        }
        drop(chat);
        lock(&self.answering).remove(&entry);
    }

    /// Carries out an approved fact, skill or task in entry `entry`: the reply's JSON.
    async fn keep(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        entry: u64,
        keep: Keep,
    ) -> Value {
        match keep {
            Keep::Fact(text) => json!({ "results": [self.save_fact(emitter, entry, &text).await] }),
            Keep::Skill(skill) => {
                json!({ "results": [self.keep_skill(emitter, entry, skill).await] })
            }
            Keep::Task(task) => {
                let (result, created) = self.make_task(connection, emitter, entry, task).await;
                match created {
                    Some(created) => {
                        json!({ "results": [result], "unit": created.unit, "next": created.next })
                    }
                    None => json!({ "results": [result] }),
                }
            }
        }
    }

    /// Saves an approved fact to memory.toml and marks entry `entry` saved: empty for done, else why not.
    async fn save_fact(&self, emitter: &SignalEmitter<'_>, entry: u64, text: &str) -> String {
        let saved = memory::add(text);
        self.change(emitter, |chat| {
            if let Some(What::Memory {
                text: kept, state, ..
            }) = chat.get_mut(entry)
            {
                *state = if saved.is_ok() {
                    Proposal::Saved
                } else {
                    Proposal::NotSaved
                };
                if saved.is_ok() {
                    text.clone_into(kept);
                }
            }
        })
        .await;
        saved.err().unwrap_or_default()
    }

    /// Keeps an approved skill as a file in the skills folder and marks entry `entry` saved: empty for done.
    async fn keep_skill(
        &self,
        emitter: &SignalEmitter<'_>,
        entry: u64,
        skill: skills::Skill,
    ) -> String {
        let saved = blocking::unblock({
            let skill = skill.clone();
            move || skills::save(&skill)
        })
        .await;
        self.change(emitter, |chat| {
            if let Some(What::Skill { skill: kept, state }) = chat.get_mut(entry) {
                *state = if saved.is_ok() {
                    Proposal::Saved
                } else {
                    Proposal::NotSaved
                };
                if saved.is_ok() {
                    *kept = skill;
                }
            }
        })
        .await;
        saved.err().unwrap_or_default()
    }

    /// Creates an approved task (its folder, its timer, enabled and started) and marks entry `entry` created: empty
    /// for done, and the timer's unit and its first run in microseconds since the epoch.
    async fn make_task(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        entry: u64,
        task: tasks::Task,
    ) -> (String, Option<tasks::Created>) {
        let created = match std::env::current_exe() {
            Ok(runner) => {
                tasks::create(
                    connection,
                    task.clone(),
                    self.config().tasks,
                    &runner.to_string_lossy(),
                )
                .await
            }
            Err(err) => Err(format!("finding autark-ai itself: {err}")),
        };
        if let Ok(created) = &created {
            log::record(
                "create_task",
                "code",
                json!({ "task": task, "id": created.id }),
                &Ok(json!({ "unit": created.unit, "next": created.next })),
                Default::default(),
            );
        }
        self.change(emitter, |chat| {
            if let Some(What::Task {
                task: kept,
                state,
                unit,
                next,
                ..
            }) = chat.get_mut(entry)
            {
                match &created {
                    Ok(created) => {
                        *kept = task;
                        *state = TaskState::Created;
                        unit.clone_from(&created.unit);
                        *next = created.next;
                    }
                    Err(_) => *state = TaskState::Cancelled,
                }
            }
        })
        .await;
        match created {
            Ok(created) => (String::new(), Some(created)),
            Err(why) => (why, None),
        }
    }

    async fn deny(
        &self,
        emitter: &SignalEmitter<'_>,
        approver: &str,
        card: sockets::Card,
    ) -> Result<(), String> {
        let entry = match self.proposal_of(&card)? {
            Some(id) => self.gate.deny(&id, approver)?,
            None => {
                let entry = card.entry.unwrap_or_default();
                // Checked and marked in one go under the conversation's lock, as an approval claims its card, so a
                // card being saved can't also be denied.
                let denied = self
                    .change(emitter, |chat| {
                        if lock(&self.answering).contains(&entry) {
                            return false;
                        }
                        match chat.get_mut(entry) {
                            Some(What::Actions {
                                results,
                                skipped: skipped @ false,
                                ..
                            }) if results.is_empty() => *skipped = true,
                            Some(
                                What::Memory {
                                    state: state @ Proposal::Proposed,
                                    ..
                                }
                                | What::Skill {
                                    state: state @ Proposal::Proposed,
                                    ..
                                },
                            ) => *state = Proposal::NotSaved,
                            Some(What::Task {
                                state: state @ TaskState::Proposed,
                                ..
                            }) => *state = TaskState::Cancelled,
                            _ => return false,
                        }
                        true
                    })
                    .await;
                if !denied {
                    let why = "there's no card waiting there".to_owned();
                    self.gate
                        .record("refused", &format!("entry {entry}"), approver, &why);
                    return Err(why);
                }
                self.gate
                    .record("denied", &format!("entry {entry}"), approver, "");
                return Ok(());
            }
        };
        self.passed(emitter, vec![entry]).await;
        Ok(())
    }

    /// Changes the conversation, saves it and says so.
    async fn change<T>(
        &self,
        emitter: &SignalEmitter<'_>,
        change: impl FnOnce(&mut Chat) -> T,
    ) -> T {
        let result = {
            let mut chat = lock(&self.chat);
            let result = change(&mut chat);
            chat.save();
            result
        };
        if let Err(err) = Ai::history_changed(emitter).await {
            eprintln!("ai: sending a conversation change: {err}");
        }
        result
    }
}

/// A conversation card claimed for running: a card's places and their actions, or a suggestion's offer and its
/// notification.
enum Claimed {
    Card(Vec<usize>, Vec<route::Action>),
    Offer(route::Action, u32),
    Kept(Keep),
}

/// A fact, skill or task you approved, to save or create.
enum Keep {
    Fact(String),
    Skill(skills::Skill),
    Task(tasks::Task),
}

impl Keep {
    /// As the ledger keeps it.
    fn json(&self) -> Value {
        match self {
            Self::Fact(text) => json!({ "remember": text }),
            Self::Skill(skill) => json!({ "skill": skill }),
            Self::Task(task) => json!({ "task": task }),
        }
    }

    /// What a proposal at the Gate offers, unless it's actions.
    fn of(offer: gate::Offer) -> Option<Self> {
        match offer {
            gate::Offer::Actions(_) => None,
            gate::Offer::Remember(text) => Some(Self::Fact(text)),
            gate::Offer::Task(task) => Some(Self::Task(*task)),
        }
    }

    /// As you edited it on its card: a fact's text, a skill's name or a whole task, checked as Kith's own are.
    fn edited(self, edit: Option<Value>) -> Result<Self, String> {
        let Some(edit) = edit else {
            return Ok(self);
        };
        match (self, edit) {
            (Self::Fact(_), Value::String(text)) => {
                let text = gate::clean(&text, gate::FACT_MAX);
                if text.is_empty() {
                    return Err("there's nothing to remember".to_owned());
                }
                Ok(Self::Fact(text))
            }
            (Self::Skill(mut skill), Value::String(name)) => {
                skill.name = name.trim().to_owned();
                skills::valid(&skill)?;
                Ok(Self::Skill(skill))
            }
            (Self::Task(_), edit @ Value::Object(_)) => {
                let task: tasks::Task = serde_json::from_value(edit)
                    .map_err(|err| format!("that isn't a task: {err}"))?;
                Ok(Self::Task(tasks::check(task)?))
            }
            _ => Err(
                "a fact is edited as its text, a skill as its name and a task as the whole task"
                    .to_owned(),
            ),
        }
    }
}

/// Who may approve at the Gate, as ai.toml says; loud when `[gate] dev_local_bin` is on.
fn approvers(config: &Config) -> gate::Approvers {
    if config.gate.dev_local_bin {
        eprintln!("ai: WARNING: {}", gate::DEV_LOCAL_BIN);
    }
    gate::Approvers::shell(config.gate.dev_local_bin)
}

/// What an answer is asked from.
struct Ask {
    system: String,
    prompt: String,
    context: String,
    /// The conversation's entry the answer goes in, for a chat answer.
    entry: Option<u64>,
    /// An answer written already, shown as it is with no model: what a look-up's sources say.
    verbatim: Option<String>,
    /// Gather what the question needs with the tool loop first (see `agent`); whether it may search the web.
    agent: Option<bool>,
    /// A saved skill the question calls for, whose steps are the loop's first looks.
    skill: Option<skills::Skill>,
}

const ASK_SYSTEM: &str = "You are Kith, the assistant built into the Autark desktop. Answer the question that was asked, in one or two plain sentences, unless the user asks for a list or more detail: then give it, \
                          one item to a line, each starting with \"- \". \
                          You know only what is given with the question and what you remember about the user. When something asked for isn't \
                          given, say so in one sentence and what you would need. Never invent events, names, numbers, links or news, and never \
                          claim an ability you haven't been told you have.";

/// How Kith sounds, kept apart from the soul so a small model gets the same few rules whatever the soul says. It
/// never names "Done.": the panel marks an action done itself, and a small model repeats whatever it is told not to say.
const ASK_VOICE: &str = "\nDon't say \"sir\" or \"ma'am\" unless your soul below asks for it, and never end with a question or an offer: reply to a greeting with a greeting. \
                         If the user asks what you meant, explain your last reply in other words and give the reason; don't repeat it or change the subject.";

/// Whether a question is about what Kith can do. The list of abilities goes in only then: a small model that has it
/// in front of it offers those things, or reports a battery level, to a plain "hi".
fn asks_abilities(question: &str) -> bool {
    let question = question.to_lowercase();
    [
        "can you",
        "could you",
        "able to",
        "what do you do",
        "what can",
        "capab",
        "abilit",
        "feature",
        "how about",
        "do you have",
        "help me",
    ]
    .iter()
    .any(|ask| question.contains(ask))
}

/// Who made bus call `call`, as the ledger names them: `ChatAnswer from :1.42`.
fn bus_caller(header: &zbus::message::Header<'_>, call: &str) -> String {
    let caller = header
        .sender()
        .map(|sender| sender.to_string())
        .unwrap_or_default();
    format!("{call} from {caller}")
}

/// Whether a question is plainly "what can you do". That has one answer, so code gives it (`can_do`) instead of a model
/// that took 30 s to describe it wrongly.
fn asks_what_it_can_do(question: &str) -> bool {
    let question = question.to_lowercase();
    [
        "what can you do",
        "what do you do",
        "what are you able",
        "what are you capable",
        "your capabilities",
        "what can kith do",
    ]
    .iter()
    .any(|ask| question.contains(ask))
}

/// What Kith says it can do, as far as the settings allow.
fn can_do(config: &Config) -> String {
    let web = if config.web.search && !config.local_only {
        "I can also search the web."
    } else {
        "Web search is switched off."
    };
    format!(
        "I can propose actions for you to tick: volume, brightness, mute, Wi-Fi, Focus, night light, lock, sleep, and opening an app or a link. \
         I can look at this laptop's disk, battery, memory and apps, and read your calendar, mail, tasks, notes and files in your home folder \
         (calendar and mail once their accounts are connected). I remember a fact once you approve it, and run tasks on a schedule. {web}"
    )
}

/// What Kith can do, as far as the settings allow, so the model neither denies an ability it has nor makes one up.
fn abilities(config: &Config) -> String {
    let web = if config.web.search && !config.local_only {
        "Search the web."
    } else {
        "Cannot search the web: it is switched off."
    };
    format!(
        "\nWhat Kith can do:\n\
         - Propose actions for the user to tick: volume, brightness, mute, Wi-Fi, Focus, night light, lock, sleep, open an app or a link.\n\
         - Look at this laptop: disk, battery, memory and what apps are using.\n\
         - Read the user's calendar, mail, tasks and notes, and files in their home folder.\n\
         - Remember a fact once the user approves it, and run tasks on a schedule.\n\
         - {web}"
    )
}

/// An error as the conversation shows it.
fn said(error: &Error) -> String {
    match error {
        Error::Disabled(why) | Error::Engine(why) | Error::Refused(why) => why.clone(),
        Error::ZBus(error) => error.to_string(),
    }
}

fn lock<T>(held: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    held.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[zbus::interface(name = "org.autark.AI1")]
impl Ai {
    /// Turns a sentence into the actions it asks for, the question it asks and a fact to propose remembering,
    /// as JSON: `{"actions":[{"action":"mute","on":true,"confidence":0.97}],"question":"Why did my build stop?",
    /// "files":["~/autark/log.md"],"remember":"","confidence":0.9,"engine":"ollama"}`.
    async fn route(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        text: String,
    ) -> Result<String, Error> {
        let routed = self.routed(&emitter, connection, &text, "").await?;
        serde_json::to_string(&routed).map_err(|err| Error::Engine(err.to_string()))
    }

    /// `Route` as part of the conversation: the message goes into it, routed with what was said before, with
    /// its actions and proposed fact as entries of their own, whose ids come back as `actions_entry` and
    /// `memory_entry` (0 for none). Then `ChatAnswer`, `ChatAct` and `Remember` carry on from here.
    async fn chat(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        text: String,
    ) -> Result<String, Error> {
        let conversation = lock(&self.chat).transcript();
        let routed = self
            .routed(&emitter, connection, &text, &conversation)
            .await;
        let entries = self
            .change(&emitter, |chat| {
                chat.said(&text);
                let routed = match &routed {
                    Ok(routed) => routed,
                    Err(err) => {
                        // Kept, so the conversation shows why there's no answer.
                        chat.push(What::Answer {
                            answer: 0,
                            text: String::new(),
                            files: Vec::new(),
                            writing: false,
                            error: said(err),
                        });
                        return Err(said(err));
                    }
                };
                let actions = routed
                    .actions
                    .iter()
                    .map(|chosen| serde_json::to_value(&chosen.action).unwrap_or(Value::Null))
                    .collect::<Vec<_>>();
                let confidence = routed
                    .actions
                    .iter()
                    .map(|chosen| chosen.confidence)
                    .collect();
                let card = routed
                    .actions
                    .iter()
                    .map(|chosen| gate::card(&chosen.action))
                    .collect();
                let actions = if actions.is_empty() {
                    0
                } else {
                    chat.push(What::Actions {
                        actions,
                        confidence,
                        results: Vec::new(),
                        skipped: false,
                        reason: String::new(),
                        proposal: String::new(),
                        card,
                    })
                };
                let memory = if routed.remember.is_empty() {
                    0
                } else {
                    chat.push(What::Memory {
                        text: routed.remember.clone(),
                        state: Proposal::Proposed,
                        reason: String::new(),
                        proposal: String::new(),
                    })
                };
                let task = match &routed.task {
                    Some(task) => chat.push(What::Task {
                        task: task.clone(),
                        state: TaskState::Proposed,
                        unit: String::new(),
                        next: 0,
                        reason: String::new(),
                        proposal: String::new(),
                    }),
                    None => 0,
                };
                Ok((actions, memory, task))
            })
            .await;
        let routed = routed?;
        let (actions, memory, task) = entries.map_err(Error::Engine)?;
        let mut json =
            serde_json::to_value(&routed).map_err(|err| Error::Engine(err.to_string()))?;
        json["card"] = json!(
            routed
                .actions
                .iter()
                .map(|chosen| gate::card(&chosen.action))
                .collect::<Vec<_>>()
        );
        json["actions_entry"] = json!(actions);
        json["memory_entry"] = json!(memory);
        json["task_entry"] = json!(task);
        Ok(json.to_string())
    }

    /// Refused: a task Kith proposed is created once the shell's UI approves its card on `approve.sock`, which
    /// checks who is asking; a bus call can't (a task reads your files and the web on a timer). Kept so an old
    /// caller hears why.
    async fn create_task(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        entry: u64,
        task: String,
    ) -> Result<(String, u64), Error> {
        Err(self.refused_on_bus(
            &header,
            "CreateTask",
            &json!({ "entry": entry, "task": task }).to_string(),
        ))
    }

    /// Refused: a proposed task is cancelled by denying its card on `approve.sock`. Kept so an old caller hears why.
    async fn cancel_task(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        entry: u64,
    ) -> Result<(), Error> {
        Err(self.refused_on_bus(
            &header,
            "CancelTask",
            &json!({ "entry": entry }).to_string(),
        ))
    }

    /// `AskFiles` as part of the conversation: answered with what was said before and what Kith remembers, the
    /// answer kept as an entry that grows as it's written. Returns the answer's id, its entry and the files.
    async fn chat_answer(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        question: String,
        files: Vec<String>,
    ) -> Result<(u32, u64, Vec<(String, String)>), Error> {
        self.allowed(self.config().features.ask, "ask")?;
        let (gate, who) = (self.gate_handle(), bus_caller(&header, "ChatAnswer"));
        let (read, outcome) = blocking::unblock(move || files::granted(&gate, &files, &who)).await;
        let conversation = lock(&self.chat).transcript();
        let entry = self
            .change(&emitter, |chat| {
                chat.push(What::Answer {
                    answer: 0,
                    text: String::new(),
                    files: outcome.clone(),
                    writing: true,
                    error: String::new(),
                })
            })
            .await;
        let facts = memory::facts();
        let mut system = self.ask_system(&question, true);
        if !facts.is_empty() {
            let facts: Vec<String> = facts.iter().map(|fact| format!("- {fact}")).collect();
            system.push_str(&format!(
                "\nWhat you remember about the user:\n{}",
                facts.join("\n")
            ));
        }
        let mut context = String::new();
        if !conversation.is_empty() {
            context.push_str(&format!("Conversation so far:\n{conversation}\n\n"));
        }
        context.push_str(&read);
        // A question that is only a look-up shows what its sources say: a small model misread their labels.
        let lookup_only = senses::subjects(&question) == [senses::Subject::Web];
        let found = if lookup_only {
            self.search_found(connection, &question).await
        } else {
            None
        };
        // A question that is only about the calendar is answered from the events themselves: no model to invent one.
        let calendar_only = senses::subjects(&question) == [senses::Subject::Calendar];
        let agenda = if calendar_only {
            self.calendar_found(connection, &question)
                .await
                .and_then(Result::ok)
        } else {
            None
        };
        // The same for mail: the list of who wrote and what about, from the inbox itself.
        let mail_only =
            senses::subjects(&question) == [senses::Subject::Mail] && !mail::wants_body(&question);
        let inbox = if mail_only {
            self.mail_found(connection, &question).await.ok()
        } else {
            None
        };
        // And for the task board: the project items themselves.
        let board_only = senses::subjects(&question) == [senses::Subject::Tasks];
        let items = if board_only {
            self.board_found().await.ok()
        } else {
            None
        };
        let verbatim = found
            .as_deref()
            .and_then(|found| web::quoted(found, 1))
            .or(agenda)
            .or(inbox)
            .or(items)
            .or_else(|| asks_what_it_can_do(&question).then(|| can_do(&self.config())));
        // A question that needs more than one look gathers its own context with the tool loop, in the answer's thread.
        let skill = if verbatim.is_none() {
            skills::matching(&question, &skills::all())
        } else {
            None
        };
        let agent = (verbatim.is_none()
            && !lookup_only
            && !calendar_only
            && !mail_only
            && !board_only
            && (skill.is_some() || agent::wants_agent(&question)))
        .then(|| {
            let config = self.config();
            config.web.search && !config.local_only
        });
        if verbatim.is_none() && agent.is_none() {
            let seen = if lookup_only {
                senses::unavailable(senses::Subject::Web).to_owned()
            } else {
                self.senses(connection, &question).await
            };
            if !seen.is_empty() {
                context.push_str(&format!("\n{seen}"));
            }
        }
        let logged = json!({ "files": outcome.iter().map(|(path, why)| if why.is_empty() { json!(path) } else { json!({ "path": path, "not_read": why }) }).collect::<Vec<_>>() });
        let id = self.answer(
            emitter,
            Ask {
                system,
                prompt: question,
                context: context.trim_end().to_owned(),
                entry: Some(entry),
                verbatim,
                agent,
                skill,
            },
            logged,
        );
        Ok((id, entry, outcome))
    }

    /// Refused: a conversation's actions run once the shell's UI approves their card on `approve.sock`, which
    /// checks who is asking; a bus call can't. Kept so an old caller hears why.
    async fn chat_act(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        entry: u64,
        chosen: Vec<u32>,
    ) -> Result<Vec<String>, Error> {
        Err(self.refused_on_bus(
            &header,
            "ChatAct",
            &json!({ "entry": entry, "chosen": chosen }).to_string(),
        ))
    }

    /// Refused: a fact Kith proposed is saved once the shell's UI approves its card on `approve.sock`, which checks
    /// who is asking; a bus call can't (what Kith remembers goes into every answer). Kept so an old caller hears why.
    async fn remember(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        entry: u64,
        text: String,
        save: bool,
    ) -> Result<(), Error> {
        Err(self.refused_on_bus(
            &header,
            "Remember",
            &json!({ "entry": entry, "text": text, "save": save }).to_string(),
        ))
    }

    /// Refused: a skill Kith proposed is kept once the shell's UI approves its card on `approve.sock`, which checks
    /// who is asking; a bus call can't. Kept so an old caller hears why.
    async fn save_skill(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        entry: u64,
        name: String,
        save: bool,
    ) -> Result<(), Error> {
        Err(self.refused_on_bus(
            &header,
            "SaveSkill",
            &json!({ "entry": entry, "name": name, "save": save }).to_string(),
        ))
    }

    /// Answers a suggestion: `not_now` passes; `never` also stops this kind and subject being suggested again.
    /// `accept` is refused here, since it would run the offer: the UI approves the suggestion's entry on
    /// `approve.sock` instead.
    async fn answer_suggestion(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        entry: u64,
        answer: String,
    ) -> Result<String, Error> {
        if answer == "accept" {
            return Err(self.refused_on_bus(
                &header,
                "AnswerSuggestion",
                &json!({ "entry": entry, "answer": answer }).to_string(),
            ));
        }
        let (key, label, notification) = match lock(&self.chat).get(entry) {
            Some(found) => match &found.what {
                What::Suggestion { .. }
                    if suggest::now().saturating_sub(found.time) > suggest::STANDS =>
                {
                    return Err(Error::Engine("that suggestion has passed by".to_owned()));
                }
                What::Suggestion {
                    state: SuggestionState::Open,
                    key,
                    label,
                    notification,
                    ..
                } => (key.clone(), label.clone(), *notification),
                What::Suggestion { .. } => {
                    return Err(Error::Engine(
                        "that suggestion has been answered already".to_owned(),
                    ));
                }
                _ => return Err(Error::Engine("there's no such suggestion".to_owned())),
            },
            None => return Err(Error::Engine("there's no such suggestion".to_owned())),
        };
        let (state, result) = match answer.as_str() {
            "not_now" => (SuggestionState::NotNow, String::new()),
            "never" => {
                self.policy().never(&key, &label);
                (SuggestionState::Never, String::new())
            }
            _ => {
                return Err(Error::Engine(format!(
                    "“{answer}” isn't an answer here: not_now or never"
                )));
            }
        };
        self.change(&emitter, |chat| {
            if let Some(What::Suggestion {
                state: kept,
                result: why,
                ..
            }) = chat.get_mut(entry)
            {
                *kept = state;
                why.clone_from(&result);
            }
        })
        .await;
        if notification != 0 {
            suggest::close(connection, notification).await;
        }
        Ok(result)
    }

    /// The suggestions still open and standing, newest last, as a JSON array of conversation entries.
    async fn open_suggestions(&self) -> Result<String, Error> {
        let now = suggest::now();
        let mut chat = lock(&self.chat);
        let open: Vec<&chat::Entry> = chat
            .entries()
            .iter()
            .filter(|entry| {
                matches!(
                    entry.what,
                    What::Suggestion {
                        state: SuggestionState::Open,
                        ..
                    }
                ) && now.saturating_sub(entry.time) <= suggest::STANDS
            })
            .collect();
        serde_json::to_string(&open).map_err(|err| Error::Engine(err.to_string()))
    }

    /// What you said never to suggest again: each one's key and how to name it.
    async fn never_suggested(&self) -> Vec<(String, String)> {
        self.policy()
            .nevers()
            .iter()
            .map(|never| (never.key.clone(), never.label.clone()))
            .collect()
    }

    /// Lets something you said never to suggest be suggested again.
    async fn suggest_again(&self, key: String) {
        self.policy().again(&key);
    }

    /// The conversation, as a JSON array of entries.
    async fn history(&self) -> Result<String, Error> {
        serde_json::to_string(lock(&self.chat).entries())
            .map_err(|err| Error::Engine(err.to_string()))
    }

    /// Empties the conversation.
    async fn clear_history(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.change(&emitter, Chat::clear).await;
    }

    /// How relevant each item is to the query, 0 to 1, in the items' order.
    async fn rank(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        query: String,
        items: Vec<String>,
    ) -> Result<Vec<f64>, Error> {
        self.rank_for(connection, String::new(), query, items).await
    }

    /// `Rank` for a caller that has its own Jev switch: `source` is "files" or "settings".
    async fn rank_for(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        source: String,
        query: String,
        items: Vec<String>,
    ) -> Result<Vec<f64>, Error> {
        self.allowed(self.config().features.rank, "rank")?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let config = self.config();
        let jev = match source.as_str() {
            "files" => config.jev.files,
            "settings" => config.jev.settings,
            _ => false,
        };
        if jev && !config.local_only {
            // If Jev can't answer, Ollama does, so search never loses its ranking.
            match self.jev_rank(connection, &query, &items).await {
                Ok(scores) => return Ok(scores),
                Err(err) => eprintln!("ai: {err}; Ollama ranks it instead"),
            }
        }
        let listed: Vec<String> = items
            .iter()
            .enumerate()
            .map(|(n, item)| format!("{}. {item}", n + 1))
            .collect();
        let user = format!("Query: {query}\nItems:\n{}", listed.join("\n"));
        let system = "Score how relevant each numbered item is to the query, from 0 (unrelated) to 1 (exactly what's meant). \
                      Give one score per item, in order.";
        let schema = json!({
            "type": "object",
            "properties": { "scores": { "type": "array", "items": { "type": "number" }, "minItems": items.len(), "maxItems": items.len() } },
            "required": ["scores"],
        });
        let answer = self
            .json(
                "rank",
                json!({ "query": query, "items": items }),
                system.to_owned(),
                user,
                schema,
            )
            .await
            .map_err(Error::Engine)?;
        let scores: Vec<f64> = answer["scores"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .map(|s| s.clamp(0.0, 1.0))
            .collect();
        if scores.len() != items.len() {
            return Err(Error::Engine(format!(
                "got {} scores for {} items",
                scores.len(),
                items.len()
            )));
        }
        Ok(scores)
    }

    /// How much a notification needs the user's attention now, 0 to 1, for Focus to let the urgent ones through.
    /// Jev only: it is off, an error, unless `[jev] notify` is on and `local_only` is not, so a notification's
    /// text never goes anywhere else.
    async fn urgent(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        app: String,
        summary: String,
        body: String,
    ) -> Result<f64, Error> {
        let config = self.config();
        if !config.enabled {
            return Err(Error::Disabled(
                "AI is off: set `enabled = true` in ai.toml".to_owned(),
            ));
        }
        if !config.jev.notify || config.local_only {
            return Err(Error::Disabled("urgent is off in ai.toml".to_owned()));
        }
        self.jev_urgent(connection, &app, &summary, &body)
            .await
            .map_err(Error::Engine)
    }

    /// A web search through Firecrawl: titles, addresses and snippets of the best results, as text. The query leaves
    /// the laptop, which is why `[web] search` is off by default; it is an error unless that is on and `local_only` is not.
    async fn search(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        query: String,
    ) -> Result<String, Error> {
        let config = self.config();
        if !config.enabled {
            return Err(Error::Disabled(
                "AI is off: set `enabled = true` in ai.toml".to_owned(),
            ));
        }
        if !config.web.search || config.local_only {
            return Err(Error::Disabled("search is off in ai.toml".to_owned()));
        }
        let start = Instant::now();
        let result = async {
            let key = web::key(connection).await?;
            let query = query.clone();
            blocking::unblock(move || web::search(&key, &query)).await
        }
        .await;
        log::record(
            "search",
            "firecrawl",
            json!(query),
            &result.clone().map(|text| json!({ "bytes": text.len() })),
            start.elapsed(),
        );
        result.map_err(Error::Engine)
    }

    /// The probability that running `command` does harm, with a short reason. Destructive commands
    /// score 1 by rule, even with AI off.
    async fn check(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        command: String,
    ) -> Result<(f64, String), Error> {
        if let Some(reason) = check::rules(&command) {
            log::record(
                "check",
                "rules",
                json!(command),
                &Ok(json!({ "risk": 1.0, "reason": reason })),
                Default::default(),
            );
            return Ok((1.0, reason.to_owned()));
        }
        if self.allowed(self.config().features.check, "check").is_err() {
            return Ok((0.0, String::new()));
        }
        let config = self.config();
        if config.jev.terminal && !config.local_only {
            // Jev gives a risk but no reason; if it can't answer, Ollama does, so the check never goes missing.
            match self.jev_risk(connection, &command).await {
                Ok(risk) => return Ok((risk, String::new())),
                Err(err) => eprintln!("ai: {err}; Ollama checks it instead"),
            }
        }
        let answer = self
            .json(
                "check",
                json!(command),
                check::SYSTEM_PROMPT.to_owned(),
                command.clone(),
                check::schema(),
            )
            .await
            .map_err(Error::Engine)?;
        let risk = answer["risk"]
            .as_f64()
            .ok_or_else(|| Error::Engine("no risk in the answer".to_owned()))?;
        Ok((
            risk.clamp(0.0, 1.0),
            answer["reason"].as_str().unwrap_or_default().to_owned(),
        ))
    }

    /// Starts a generated answer and returns its id. The text arrives as `AnswerPiece` signals,
    /// then `AnswerDone`, whose error is empty on success.
    async fn ask(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        prompt: String,
        context: String,
    ) -> Result<u32, Error> {
        self.allowed(self.config().features.ask, "ask")?;
        let context = if context.is_empty() {
            context
        } else {
            format!("Context:\n{context}")
        };
        let seen = self.senses(connection, &prompt).await;
        let context = if seen.is_empty() {
            context
        } else if context.is_empty() {
            seen
        } else {
            format!("{context}\n\n{seen}")
        };
        Ok(self.answer(
            emitter,
            Ask {
                system: self.ask_system(&prompt, false),
                verbatim: asks_what_it_can_do(&prompt).then(|| can_do(&self.config())),
                prompt,
                context,
                entry: None,
                agent: None,
                skill: None,
            },
            json!({}),
        ))
    }

    /// `Ask` with the files you picked for context: `files` are their grants, from handing each to the Gate on
    /// `approve.sock` as you picked it (see `files::granted`). Each is taken once and read; a path is not read. Says
    /// how each went, an empty reason for read, before the answer streams.
    async fn ask_files(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        prompt: String,
        files: Vec<String>,
    ) -> Result<(u32, Vec<(String, String)>), Error> {
        self.allowed(self.config().features.ask, "ask")?;
        let (gate, who) = (self.gate_handle(), bus_caller(&header, "AskFiles"));
        let (context, outcome) =
            blocking::unblock(move || files::granted(&gate, &files, &who)).await;
        let read = json!(
            outcome
                .iter()
                .map(|(path, why)| if why.is_empty() {
                    json!(path)
                } else {
                    json!({ "path": path, "not_read": why })
                })
                .collect::<Vec<_>>()
        );
        let context = if context.is_empty() {
            context
        } else {
            format!("Context:\n{}", context.trim_end())
        };
        let seen = self.senses(connection, &prompt).await;
        let context = if seen.is_empty() {
            context
        } else if context.is_empty() {
            seen
        } else {
            format!("{context}\n\n{seen}")
        };
        Ok((
            self.answer(
                emitter,
                Ask {
                    system: self.ask_system(&prompt, false),
                    verbatim: asks_what_it_can_do(&prompt).then(|| can_do(&self.config())),
                    prompt,
                    context,
                    entry: None,
                    agent: None,
                    skill: None,
                },
                json!({ "files": read }),
            ),
            outcome,
        ))
    }

    /// Stops an answer still being written; its `AnswerDone` follows, with no error.
    async fn stop(&self, id: u32) {
        if let Ok(mut stopped) = self.stopped.lock() {
            stopped.insert(id);
        }
    }

    /// Refused for any action, since every one changes the laptop: `Act` used to run them for any caller on the
    /// bus. Actions are proposed on `kith-gate.sock` now and run once you approve their card (see `gate`). A list
    /// that isn't actions from the catalog is still an error, and an empty one still runs nothing.
    async fn act(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        actions: String,
    ) -> Result<Vec<String>, Error> {
        let parsed: Vec<route::Action> = serde_json::from_str(&actions)
            .map_err(|err| Error::Engine(format!("not actions from the catalog: {err}")))?;
        if parsed.is_empty() {
            return Ok(Vec::new());
        }
        Err(self.refused_on_bus(&header, "Act", &actions))
    }

    /// The models pulled into Ollama, for Settings to choose from. Asks nothing of a model, so it answers
    /// with AI off too.
    async fn models(&self) -> Result<Vec<String>, Error> {
        let ollama = self.ollama();
        blocking::unblock(move || ollama.models())
            .await
            .map_err(Error::Engine)
    }

    /// A piece of answer `id`, which starts at byte `offset` of the answer's text.
    #[zbus(signal)]
    async fn answer_piece(
        emitter: &SignalEmitter<'_>,
        id: u32,
        offset: u32,
        text: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn answer_done(emitter: &SignalEmitter<'_>, id: u32, error: &str) -> zbus::Result<()>;

    /// What Kith is doing, for its face: `idle`, `thinking` or `speaking`.
    #[zbus(property(emits_changed_signal = "false"))]
    fn state(&self) -> &str {
        self.busy.state()
    }

    /// `State` changed.
    #[zbus(signal)]
    async fn state_changed(emitter: &SignalEmitter<'_>, state: &str) -> zbus::Result<()>;

    /// A new suggestion, as conversation entry `entry`.
    #[zbus(signal)]
    pub async fn suggestion(
        emitter: &SignalEmitter<'_>,
        entry: u64,
        text: &str,
    ) -> zbus::Result<()>;

    /// The conversation changed: read it again with `History`.
    #[zbus(signal)]
    async fn history_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_abilities_are_listed_only_for_a_question_about_them() {
        for asked in [
            "what can you do",
            "How about web search?",
            "can you open the browser",
            "wwhat can you do",
        ] {
            assert!(asks_abilities(asked), "{asked}");
        }
        for asked in [
            "hi",
            "thanks",
            "how much disk is left",
            "we are connected to the internet?",
            "what do you mean",
        ] {
            assert!(!asks_abilities(asked), "{asked}");
        }
    }

    #[test]
    fn what_can_you_do_is_answered_by_code() {
        for asked in [
            "what can you do?",
            "wwhat can you do",
            "What are your capabilities",
            "what do you do",
        ] {
            assert!(asks_what_it_can_do(asked), "{asked}");
        }
        for asked in [
            "can you open the browser",
            "how about web search?",
            "hi",
            "what do you mean",
        ] {
            assert!(!asks_what_it_can_do(asked), "{asked}");
        }
        let mut config = Config::default();
        assert!(can_do(&config).ends_with("Web search is switched off."));
        config.web.search = true;
        assert!(can_do(&config).ends_with("I can also search the web."));
    }

    #[test]
    fn the_abilities_follow_the_web_switch() {
        let mut config = Config::default();
        assert!(abilities(&config).contains("Cannot search the web"));
        config.web.search = true;
        assert!(abilities(&config).ends_with("- Search the web."));
        config.local_only = true;
        assert!(abilities(&config).contains("Cannot search the web"));
    }
}

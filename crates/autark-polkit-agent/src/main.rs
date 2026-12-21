//! `autark-polkit-agent`: the session's polkit authentication agent. It registers with polkitd for the user's session
//! and, when something in the session needs an administrator's password (connecting a VPN, for one), asks for it in a
//! layer-shell dialog and checks it through polkit's setuid helper. Started with the session by its user unit; it has
//! no idle timer and stays as long as the session does.
//!
//! `autark-polkit-agent preview [--error]`: the dialog for a made-up request, with no bus and no helper, for looking at
//! it; `--error` shows it after a wrong password, `--failed` after polkit's helper failed. Cancel or Escape closes it.
//!
//! See docs/polkit-agent.md.

use std::rc::Rc;

use autark_polkit_agent::agent::{self, Agent, Request};
use autark_polkit_agent::auth::{Outcome, Retry, Ui};
use autark_polkit_agent::helper::Helper;
use gtk::glib;
use zeroize::Zeroizing;

mod dialog;

/// How long a failure of polkit's helper stays in the dialog when nobody closes it.
const SHOW_FAILURE: std::time::Duration = std::time::Duration::from_secs(8);

use dialog::{Dialog, Reply, Shown};

/// What an authentication's thread tells the dialog.
enum Event {
    Ask {
        prompt: String,
        echo: bool,
    },
    Say {
        text: String,
        error: bool,
    },
    Retry(Retry),
    /// It is over; with why, when the helper failed and the person should hear it.
    Done(Option<String>),
}

/// The dialog, as an authentication's thread sees it: events go to the main thread, answers come back. A closed
/// answer channel is a cancel: the person's, or polkitd's (see `show`).
struct DialogUi {
    events: async_channel::Sender<Event>,
    answers: async_channel::Receiver<Zeroizing<String>>,
}

impl Ui for DialogUi {
    fn ask(&mut self, prompt: &str, echo: bool) -> Option<Zeroizing<String>> {
        self.events
            .send_blocking(Event::Ask {
                prompt: prompt.to_owned(),
                echo,
            })
            .ok()?;
        self.answers.recv_blocking().ok()
    }

    fn say(&mut self, text: &str, error: bool) {
        let _ = self.events.send_blocking(Event::Say {
            text: text.to_owned(),
            error,
        });
    }

    fn retry(&mut self, why: Retry) {
        let _ = self.events.send_blocking(Event::Retry(why));
    }
}

/// Asks one request in the dialog and answers polkitd; returns once it has ended.
async fn show(dialog: &Rc<Dialog>, request: Request) {
    if request.cancel.is_cancelled() {
        request.finish(Outcome::Withdrawn);
        return;
    }
    let (events, heard) = async_channel::unbounded();
    let (answer, answers) = async_channel::bounded::<Zeroizing<String>>(1);
    // polkitd withdrawing it closes the answers too, so a question waiting for one returns.
    let closer = answer.clone();
    request.cancel.on_cancel(move || {
        closer.close();
    });
    let replies = answer.clone();
    // Closed when the person cancels, so a failure shown to them can be put away at once.
    let (gone, put_away) = async_channel::bounded::<()>(1);
    dialog.open(
        &Shown {
            icon: &request.icon_name,
            message: &request.message,
            action_id: &request.action_id,
            asker: request.asker.as_deref(),
            user: &request.user,
        },
        move |reply| match reply {
            Reply::Answer(text) => {
                let _ = replies.try_send(text);
            }
            Reply::Cancel => {
                replies.close();
                gone.close();
            }
        },
    );
    let done = events.clone();
    std::thread::spawn(move || {
        let mut ui = DialogUi { events, answers };
        let outcome = request.authenticate(&mut ui);
        let failed = match &outcome {
            Outcome::Failed(why) => Some(why.clone()),
            _ => None,
        };
        request.finish(outcome);
        let _ = done.send_blocking(Event::Done(failed));
    });
    while let Ok(event) = heard.recv().await {
        match event {
            Event::Ask { prompt, echo } => dialog.ask(&prompt, echo),
            Event::Say { text, error } => dialog.say(&text, error),
            Event::Retry(why) => dialog.retry(why),
            Event::Done(failed) => {
                if failed.is_some() {
                    // The helper failed: said in the dialog, not closed without a word. It goes on Cancel or by itself.
                    dialog.failed();
                    let _ = glib::future_with_timeout(SHOW_FAILURE, put_away.recv()).await;
                }
                break;
            }
        }
    }
    answer.close();
    dialog.close();
}

fn run() -> Result<(), String> {
    gtk::init().map_err(|error| format!("no display: {error}"))?;
    let system = zbus::block_on(zbus::Connection::system())
        .map_err(|error| format!("the system bus: {error}"))?;
    // SAFETY: getpid and getuid have no failure and touch no memory.
    let (pid, uid) = unsafe { (libc::getpid() as u32, libc::getuid()) };
    let session = zbus::block_on(agent::session_id(&system, pid, uid))?;
    let (requests, incoming) = async_channel::unbounded();
    zbus::block_on(agent::serve(
        &system,
        Agent::new(requests, Helper::system()),
    ))
    .map_err(|error| format!("serving the agent: {error}"))?;
    if let Err(error) = zbus::block_on(agent::register(&system, &session)) {
        if agent::already_registered(&error) {
            // Another agent (polkit-gnome, lxpolkit, ...) asks for this session: nothing to do, and nothing a restart
            // would change, so this ends as a success and systemd leaves it be.
            eprintln!(
                "autark-polkit-agent: session {session} has an authentication agent already; not starting"
            );
            std::process::exit(0);
        }
        return Err(format!(
            "registering with polkitd for session {session}: {error}"
        ));
    }
    eprintln!("autark-polkit-agent: the authentication agent for session {session}");

    let context = glib::MainContext::default();
    context.spawn_local(agent::keep_registered(system.clone(), session));
    let dialog = Dialog::new();
    // One request at a time; the rest wait their turn on the channel.
    context.spawn_local(async move {
        while let Ok(request) = incoming.recv().await {
            show(&dialog, request).await;
        }
    });
    glib::MainLoop::new(None, false).run();
    Ok(())
}

/// The dialog for a made-up request, with nothing behind it.
fn preview(args: &[String]) -> Result<(), String> {
    gtk::init().map_err(|error| format!("no display: {error}"))?;
    let (error, failed) = match args {
        [] => (false, false),
        [flag] if flag == "--error" => (true, false),
        [flag] if flag == "--failed" => (false, true),
        _ => return Err("usage: autark-polkit-agent preview [--error | --failed]".to_owned()),
    };
    // SAFETY: getuid has no failure and touches no memory.
    let user = agent::user_name(unsafe { libc::getuid() }).unwrap_or_else(|| "you".to_owned());
    let main_loop = glib::MainLoop::new(None, false);
    let dialog = Dialog::new();
    let quit = main_loop.clone();
    dialog.open(
        &Shown {
            icon: "",
            message: "Authentication is required to connect a VPN",
            action_id: "org.autark.vpn.connect",
            asker: Some("autark-settings (process 4242)"),
            user: &user,
        },
        move |reply| {
            if matches!(reply, Reply::Cancel) {
                quit.quit();
            }
        },
    );
    dialog.ask("Password: ", false);
    if error {
        dialog.retry(Retry::Failed);
    }
    if failed {
        dialog.failed();
    }
    main_loop.run();
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("preview") => preview(&args[1..]),
        None => run(),
        Some(_) => Err("usage: autark-polkit-agent [preview [--error | --failed]]".to_owned()),
    };
    if let Err(error) = result {
        eprintln!("autark-polkit-agent: {error}");
        std::process::exit(1);
    }
}

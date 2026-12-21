//! One conversation with polkit's setuid helper, `polkit-agent-helper-1`. The agent never checks a password itself: the
//! helper runs PAM as root and, when PAM agrees, tells polkitd so with the cookie polkitd gave the agent. The agent
//! only carries what the helper asks to the person and their answers back.
//!
//! The helper's protocol (polkit 121 and later, as `polkit-agent-helper-1` 127 reads it):
//!   argv     the helper, then the user name to authenticate as; nothing else
//!   stdin    the cookie on the first line, then one line per answer; it must not be a terminal
//!   stdout   one line per thing to say: `PAM_PROMPT_ECHO_OFF <prompt>`, `PAM_PROMPT_ECHO_ON <prompt>`,
//!            `PAM_ERROR_MSG <text>`, `PAM_TEXT_INFO <text>`, and last `SUCCESS` or `FAILURE`
//! A password goes to its stdin from memory that is zeroed afterwards; it is never on argv, in the environment or in a log.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Where polkit installs its helper.
pub const SYSTEM_HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

/// Locale variables the helper is given, so PAM's prompts are in the person's language. Nothing else of the agent's
/// environment reaches it.
const LOCALE: [&str; 3] = ["LANG", "LC_ALL", "LC_MESSAGES"];

/// The length an answer must stay under, in bytes.
pub const MAX_ANSWER: usize = 512;

/// The helper to run.
#[derive(Clone, Debug)]
pub struct Helper {
    pub path: PathBuf,
    /// More environment for it on top of the locale, for a test's fake helper; empty for the real one.
    pub env: Vec<(OsString, OsString)>,
}

impl Helper {
    /// polkit's own helper.
    pub fn system() -> Helper {
        Helper {
            path: PathBuf::from(SYSTEM_HELPER),
            env: Vec::new(),
        }
    }
}

/// One line of what the helper says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// It wants an answer; `echo` says whether what is typed may be shown (a user name, not a password).
    Ask {
        prompt: String,
        echo: bool,
    },
    Info(String),
    Error(String),
    Success,
    Failure,
}

/// What a line of the helper's output says, or none for a line that isn't in the protocol.
pub fn parse(line: &str) -> Option<Said> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let text = |word: &str| -> Option<String> {
        let rest = line.strip_prefix(word)?;
        if rest.is_empty() {
            return Some(String::new());
        }
        rest.strip_prefix(' ').map(unescape)
    };
    if let Some(prompt) = text("PAM_PROMPT_ECHO_OFF") {
        return Some(Said::Ask {
            prompt,
            echo: false,
        });
    }
    if let Some(prompt) = text("PAM_PROMPT_ECHO_ON") {
        return Some(Said::Ask { prompt, echo: true });
    }
    if let Some(message) = text("PAM_ERROR_MSG") {
        return Some(Said::Error(message));
    }
    if let Some(message) = text("PAM_TEXT_INFO") {
        return Some(Said::Info(message));
    }
    match line {
        "SUCCESS" => Some(Said::Success),
        "FAILURE" => Some(Said::Failure),
        _ => None,
    }
}

/// Undoes the helper's escapes. It writes PAM's text with `g_strescape`: `\n`, `\t`, `\\`, `\"` and the like, and every
/// other byte from 0x01 to 0x1f and from 0x7f up as `\NNN` in octal (so a UTF-8 "ñ" comes as `\303\261`). The bytes are
/// put back together first, then read as UTF-8, with anything that isn't shown as U+FFFD.
pub fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let Some(&next) = bytes.get(at) else {
            out.push(b'\\');
            break;
        };
        if (b'0'..=b'7').contains(&next) {
            // One to three octal digits are one byte, as g_strcompress reads them.
            let mut value: u32 = 0;
            let mut digits = 0;
            while digits < 3 && at < bytes.len() && (b'0'..=b'7').contains(&bytes[at]) {
                value = value * 8 + u32::from(bytes[at] - b'0');
                at += 1;
                digits += 1;
            }
            out.push(value as u8);
            continue;
        }
        at += 1;
        out.push(match next {
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            b'b' => 0x08,
            b'f' => 0x0c,
            b'v' => 0x0b,
            other => other,
        });
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Cancels an authentication from another thread: polkitd withdrew it, or the agent is going. It ends the helper that
/// is running, if one is, and runs what was asked to run on cancel (a front end closing its channels, so a blocked
/// question returns).
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    /// The running helper's pid; cleared before it is reaped, so a cancel never signals a pid that was reused.
    pid: Option<i32>,
    wake: Vec<Box<dyn FnOnce() + Send>>,
}

impl Cancel {
    pub fn cancel(&self) {
        let wake = {
            let mut state = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.cancelled {
                return;
            }
            state.cancelled = true;
            if let Some(pid) = state.pid {
                terminate(pid);
            }
            std::mem::take(&mut state.wake)
        };
        for wake in wake {
            wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cancelled
    }

    /// Runs `wake` when this is cancelled, or now if it already is.
    pub fn on_cancel(&self, wake: impl FnOnce() + Send + 'static) {
        {
            let mut state = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !state.cancelled {
                state.wake.push(Box::new(wake));
                return;
            }
        }
        wake();
    }

    /// Notes the running helper, so a cancel can end it; false if this is cancelled already.
    fn attach(&self, pid: i32) -> bool {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pid = Some(pid);
        !state.cancelled
    }

    /// The helper is about to be reaped: a cancel must not signal its pid any more.
    fn detach(&self) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pid = None;
    }
}

/// Ends the helper. It is setuid root but keeps the agent's real uid, so the agent may signal it, as polkit's own agent
/// library does.
fn terminate(pid: i32) {
    // SAFETY: kill only sends a signal; the pid is a child not yet reaped (see `CancelState::pid`).
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}

/// A running helper.
pub struct Conversation {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    cancel: Cancel,
}

impl Conversation {
    /// Starts `helper` for `user` and hands it `cookie`.
    pub fn start(helper: &Helper, user: &str, cookie: &str, cancel: &Cancel) -> io::Result<Self> {
        if user.is_empty() || user.starts_with('-') || cookie.contains(['\n', '\0']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a user name or cookie for the helper",
            ));
        }
        let mut command = Command::new(&helper.path);
        command.arg(user).env_clear();
        for name in LOCALE {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .envs(helper.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().expect("stdout is piped"));
        let mut conversation = Conversation {
            child,
            stdin,
            out,
            cancel: cancel.clone(),
        };
        let pid = i32::try_from(conversation.child.id()).map_err(io::Error::other)?;
        if !cancel.attach(pid) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        // The cookie goes on stdin, not argv, where any process could read it.
        conversation.write_line(cookie.as_bytes())?;
        Ok(conversation)
    }

    /// The next thing the helper says; none once it has ended its output.
    pub fn read(&mut self) -> io::Result<Option<Said>> {
        let mut line = String::new();
        if self.out.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        parse(&line).map(Some).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "a line outside the helper's protocol",
            )
        })
    }

    /// Gives the helper an answer to what it asked. An answer it would misread is refused (`InvalidInput`) and never
    /// sent: one with a line break or a NUL in it would be read as more than one answer or cut short, and one of
    /// [`MAX_ANSWER`] bytes or more is longer than any password and than what the helper reads in one line.
    pub fn answer(&mut self, reply: &str) -> io::Result<()> {
        if reply.contains(['\n', '\r', '\0']) || reply.len() >= MAX_ANSWER {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an answer with a line break or a NUL in it, or too long",
            ));
        }
        self.write_line(reply.as_bytes())
    }

    /// `bytes` and a line break, written straight to the pipe: no buffer of ours keeps a copy.
    fn write_line(&mut self, bytes: &[u8]) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
        stdin.write_all(bytes)?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }
}

impl Drop for Conversation {
    /// Ends the helper if it is still running, and reaps it. Closing its stdin first ends a helper waiting for an
    /// answer on its own.
    fn drop(&mut self) {
        self.stdin.take();
        self.cancel.detach();
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_of_the_protocol_is_read() {
        assert_eq!(
            parse("PAM_PROMPT_ECHO_OFF Password: \n"),
            Some(Said::Ask {
                prompt: "Password: ".to_owned(),
                echo: false
            })
        );
        assert_eq!(
            parse("PAM_PROMPT_ECHO_ON login:"),
            Some(Said::Ask {
                prompt: "login:".to_owned(),
                echo: true
            })
        );
        assert_eq!(
            parse("PAM_ERROR_MSG Authentication failure\n"),
            Some(Said::Error("Authentication failure".to_owned()))
        );
        assert_eq!(
            parse("PAM_TEXT_INFO Place your finger on the reader\n"),
            Some(Said::Info("Place your finger on the reader".to_owned()))
        );
        assert_eq!(parse("SUCCESS\n"), Some(Said::Success));
        assert_eq!(parse("FAILURE\n"), Some(Said::Failure));
        // A prompt with nothing after the word is still a prompt.
        assert_eq!(
            parse("PAM_PROMPT_ECHO_OFF\n"),
            Some(Said::Ask {
                prompt: String::new(),
                echo: false
            })
        );
    }

    #[test]
    fn a_line_outside_the_protocol_is_not_read() {
        assert_eq!(parse("SUCCESSFUL\n"), None);
        assert_eq!(parse("PAM_PROMPT_ECHO_OFFPassword"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("hello"), None);
    }

    #[test]
    fn escaped_text_is_shown_as_meant() {
        assert_eq!(unescape(r"two\nlines"), "two\nlines");
        assert_eq!(unescape(r#"a\tb \\ c \"d\""#), "a\tb \\ c \"d\"");
        assert_eq!(
            parse(r"PAM_TEXT_INFO one\ntwo"),
            Some(Said::Info("one\ntwo".to_owned()))
        );
        // A lone backslash at the end stays.
        assert_eq!(unescape("end\\"), "end\\");
    }

    #[test]
    fn octal_escapes_are_bytes_and_bytes_are_utf8() {
        // The helper escapes with g_strescape: every byte from 0x01 to 0x1f and from 0x7f up is \NNN in octal.
        assert_eq!(
            parse("PAM_PROMPT_ECHO_OFF Contrase\\303\\261a:\n"),
            Some(Said::Ask {
                prompt: "Contraseña:".to_owned(),
                echo: false
            })
        );
        assert_eq!(unescape(r"\001x"), "\u{1}x");
        assert_eq!(unescape(r"\4"), "\u{4}");
        assert_eq!(unescape(r"\0101"), "\u{8}1");
        // Bytes that aren't UTF-8 are shown, not dropped or allowed to fail the line.
        assert_eq!(unescape(r"a\377b"), "a\u{fffd}b");
    }

    #[test]
    fn a_cancel_wakes_whoever_waits_once_even_if_asked_after() {
        let cancel = Cancel::default();
        let woken = Arc::new(Mutex::new(0));
        let count = woken.clone();
        cancel.on_cancel(move || *count.lock().unwrap() += 1);
        assert!(!cancel.is_cancelled());
        cancel.cancel();
        cancel.cancel();
        assert!(cancel.is_cancelled());
        assert_eq!(*woken.lock().unwrap(), 1);
        let count = woken.clone();
        cancel.on_cancel(move || *count.lock().unwrap() += 1);
        assert_eq!(*woken.lock().unwrap(), 2);
    }
}

//! openvpn's management protocol, the part a client needs: what its `>` lines say, and what to answer when it asks for a
//! login, a private key's password or a 2FA code. Answers hold secrets: they are built here, written to openvpn's socket
//! and nowhere else, and never logged.

/// A static challenge (`static-challenge` in the profile): a code asked for with the password, every time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticChallenge {
    pub echo: bool,
    /// Sent as the password followed by the code, not as SCRV1.
    pub concat: bool,
    pub text: String,
}

/// A dynamic challenge (CRV1): the server turned the login down and asks for a code before it takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicChallenge {
    pub echo: bool,
    pub state_id: String,
    pub username: String,
    pub text: String,
}

/// openvpn asks for something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    /// What for: `Auth`, `Private Key`, `HTTP Proxy` …
    pub kind: String,
    /// It wants a username as well as a password.
    pub username: bool,
    pub challenge: Option<StaticChallenge>,
}

/// What one `>` line from openvpn says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Need(Need),
    /// A login was turned down, with the server's challenge if it sent one.
    Failed {
        kind: String,
        challenge: Option<DynamicChallenge>,
    },
    /// `>STATE:`: CONNECTING, AUTH, CONNECTED, RECONNECTING, EXITING …, and its description.
    State {
        state: String,
        detail: String,
    },
    Hold,
    Fatal(String),
    Other,
}

fn decode_base64(text: &str) -> Option<String> {
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The text between the first pair of single quotes.
fn quoted(text: &str) -> Option<(&str, &str)> {
    let start = text.find('\'')? + 1;
    let len = text[start..].find('\'')?;
    Some((&text[start..start + len], &text[start + len + 1..]))
}

fn parse_crv1(text: &str) -> Option<DynamicChallenge> {
    let start = text.find("['CRV1:")? + "['CRV1:".len();
    let end = text.rfind("']")?;
    let mut parts = text.get(start..end)?.splitn(4, ':');
    let flags = parts.next()?;
    let state_id = parts.next()?.to_owned();
    let username = decode_base64(parts.next()?)?;
    let text = parts.next()?.to_owned();
    Some(DynamicChallenge {
        echo: flags.split(',').any(|flag| flag == "E"),
        state_id,
        username,
        text,
    })
}

/// Reads one line openvpn sent.
pub fn parse(line: &str) -> Message {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix(">PASSWORD:") {
        if let Some(rest) = rest.strip_prefix("Need ") {
            let Some((kind, after)) = quoted(rest) else {
                return Message::Other;
            };
            let after = after.trim_start();
            let challenge = after.find("SC:").and_then(|at| {
                let (flags, text) = after[at + 3..].split_once(',')?;
                let flags: u32 = flags.parse().ok()?;
                Some(StaticChallenge {
                    echo: flags & 1 != 0,
                    concat: flags & 2 != 0,
                    text: text.to_owned(),
                })
            });
            return Message::Need(Need {
                kind: kind.to_owned(),
                username: after.starts_with("username/password"),
                challenge,
            });
        }
        if let Some(rest) = rest.strip_prefix("Verification Failed: ") {
            let Some((kind, after)) = quoted(rest) else {
                return Message::Other;
            };
            return Message::Failed {
                kind: kind.to_owned(),
                challenge: parse_crv1(after),
            };
        }
        return Message::Other;
    }
    if let Some(rest) = line.strip_prefix(">STATE:") {
        let mut fields = rest.split(',');
        let _time = fields.next();
        let state = fields.next().unwrap_or("").to_owned();
        let detail = fields.next().unwrap_or("").to_owned();
        return Message::State { state, detail };
    }
    if line.starts_with(">HOLD:") {
        return Message::Hold;
    }
    if let Some(rest) = line.strip_prefix(">FATAL:") {
        return Message::Fatal(rest.to_owned());
    }
    Message::Other
}

/// What a tunnel waits for an answer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    Need(Need),
    /// openvpn asks for the login again after a CRV1 challenge; the code is the answer.
    Challenge(DynamicChallenge),
}

/// A login saved with `autark-vpn login`: the username and the password, never a code.
#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Login {{ username: {:?}, password: … }}", self.username)
    }
}

impl Login {
    /// The `auth` file autark-vpn.sh writes: the username on its first line, the password on its second.
    pub fn from_file(bytes: &[u8]) -> Option<Login> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = text.lines();
        let username = lines.next()?.to_owned();
        let password = lines.next()?.to_owned();
        if username.is_empty() || password.is_empty() {
            return None;
        }
        Some(Login { username, password })
    }
}

/// What the GUI is asked for: fields from `username`, `password` and `code`, and whether the code may be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub kind: String,
    pub prompt: String,
    pub fields: Vec<String>,
    pub echo: bool,
}

/// What to ask the person for, or `None` when the saved login answers it all.
pub fn ask(pending: &Pending, saved: Option<&Login>) -> Option<Request> {
    let fields = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    match pending {
        Pending::Challenge(challenge) => Some(Request {
            kind: "challenge".to_owned(),
            prompt: challenge.text.clone(),
            fields: fields(&["code"]),
            echo: challenge.echo,
        }),
        Pending::Need(need) if need.kind == "Auth" => {
            let saved = saved.is_some();
            match (&need.challenge, saved) {
                (None, true) => None,
                (None, false) => Some(Request {
                    kind: "login".to_owned(),
                    prompt: "Username and password".to_owned(),
                    fields: fields(&["username", "password"]),
                    echo: false,
                }),
                (Some(challenge), true) => Some(Request {
                    kind: "challenge".to_owned(),
                    prompt: challenge.text.clone(),
                    fields: fields(&["code"]),
                    echo: challenge.echo,
                }),
                (Some(challenge), false) => Some(Request {
                    kind: "login".to_owned(),
                    prompt: challenge.text.clone(),
                    fields: fields(&["username", "password", "code"]),
                    echo: challenge.echo,
                }),
            }
        }
        Pending::Need(need) => Some(Request {
            kind: if need.kind == "Private Key" {
                "private-key".to_owned()
            } else {
                "login".to_owned()
            },
            prompt: format!("{} password", need.kind),
            fields: if need.username {
                fields(&["username", "password"])
            } else {
                fields(&["password"])
            },
            echo: false,
        }),
    }
}

/// A value as the management protocol takes it: in double quotes, `\` and `"` escaped. A line break would end the
/// command and start another, so it's refused.
pub fn quote(value: &str) -> Result<String, String> {
    if value.contains(['\n', '\r', '\0']) {
        return Err("an answer can't hold a line break".to_owned());
    }
    let mut out = String::from("\"");
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Ok(out)
}

/// The command lines that answer `pending`, from the saved login and the person's `values` (in the order `ask` gave).
pub fn answer(
    pending: &Pending,
    saved: Option<&Login>,
    values: &[String],
) -> Result<Vec<String>, String> {
    let expected = ask(pending, saved).map_or(0, |request| request.fields.len());
    if values.len() != expected {
        return Err(format!("expected {expected} answers, got {}", values.len()));
    }
    let pair = |kind: &str, username: &str, password: &str| -> Result<Vec<String>, String> {
        let kind = quote(kind)?;
        Ok(vec![
            format!("username {kind} {}", quote(username)?),
            format!("password {kind} {}", quote(password)?),
        ])
    };
    match pending {
        Pending::Challenge(challenge) => pair(
            "Auth",
            &challenge.username,
            &format!("CRV1::{}::{}", challenge.state_id, values[0]),
        ),
        Pending::Need(need) if need.kind == "Auth" => {
            let (username, password, code) = match saved {
                Some(login) => (
                    login.username.as_str(),
                    login.password.as_str(),
                    values.first(),
                ),
                None => (values[0].as_str(), values[1].as_str(), values.get(2)),
            };
            let password = match (&need.challenge, code) {
                (Some(challenge), Some(code)) if challenge.concat => format!("{password}{code}"),
                (Some(_), Some(code)) => format!(
                    "SCRV1:{}:{}",
                    encode_base64(password.as_bytes()),
                    encode_base64(code.as_bytes())
                ),
                _ => password.to_owned(),
            };
            pair("Auth", username, &password)
        }
        Pending::Need(need) if need.username => pair(&need.kind, &values[0], &values[1]),
        Pending::Need(need) => Ok(vec![format!(
            "password {} {}",
            quote(&need.kind)?,
            quote(&values[0])?
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn base64_round_trips() {
        for text in ["", "a", "ab", "abc", "abcd", "pässwörd"] {
            assert_eq!(
                decode_base64(&encode_base64(text.as_bytes())).unwrap(),
                text
            );
        }
        assert_eq!(encode_base64(b"ab"), "YWI=");
        assert_eq!(decode_base64("Y3Ix").unwrap(), "cr1");
    }

    #[test]
    fn reads_prompts() {
        assert_eq!(
            parse(">PASSWORD:Need 'Auth' username/password\r\n"),
            Message::Need(Need {
                kind: "Auth".into(),
                username: true,
                challenge: None
            })
        );
        assert_eq!(
            parse(">PASSWORD:Need 'Auth' username/password SC:1,Enter your code, please"),
            Message::Need(Need {
                kind: "Auth".into(),
                username: true,
                challenge: Some(StaticChallenge {
                    echo: true,
                    concat: false,
                    text: "Enter your code, please".into()
                })
            })
        );
        assert_eq!(
            parse(">PASSWORD:Need 'Auth' username/password SC:2,PIN"),
            Message::Need(Need {
                kind: "Auth".into(),
                username: true,
                challenge: Some(StaticChallenge {
                    echo: false,
                    concat: true,
                    text: "PIN".into()
                })
            })
        );
        assert_eq!(
            parse(">PASSWORD:Need 'Private Key' password"),
            Message::Need(Need {
                kind: "Private Key".into(),
                username: false,
                challenge: None
            })
        );
    }

    #[test]
    fn reads_failures_states_and_the_rest() {
        assert_eq!(
            parse(">PASSWORD:Verification Failed: 'Auth'"),
            Message::Failed {
                kind: "Auth".into(),
                challenge: None
            }
        );
        assert_eq!(
            parse(
                ">PASSWORD:Verification Failed: 'Auth' ['CRV1:R,E:Om01u7Fh4LrGBS7uh0SWmzwabUiGiW6l:Y3Ix:Please enter token PIN: now']"
            ),
            Message::Failed {
                kind: "Auth".into(),
                challenge: Some(DynamicChallenge {
                    echo: true,
                    state_id: "Om01u7Fh4LrGBS7uh0SWmzwabUiGiW6l".into(),
                    username: "cr1".into(),
                    text: "Please enter token PIN: now".into()
                })
            }
        );
        assert_eq!(
            parse(">STATE:1700000000,CONNECTED,SUCCESS,10.8.0.6,1.2.3.4,1194,,"),
            Message::State {
                state: "CONNECTED".into(),
                detail: "SUCCESS".into()
            }
        );
        assert_eq!(parse(">HOLD:Waiting for hold release:0"), Message::Hold);
        assert_eq!(
            parse(">FATAL:cannot open tun"),
            Message::Fatal("cannot open tun".into())
        );
        assert_eq!(parse(">PASSWORD:Auth-Token:secret"), Message::Other);
        assert_eq!(parse("SUCCESS: hold release succeeded"), Message::Other);
        assert_eq!(parse(">PASSWORD:Need nothing"), Message::Other);
    }

    fn auth(challenge: Option<StaticChallenge>) -> Pending {
        Pending::Need(Need {
            kind: "Auth".into(),
            username: true,
            challenge,
        })
    }

    fn saved() -> Login {
        Login {
            username: "me".into(),
            password: "pw".into(),
        }
    }

    #[test]
    fn a_saved_login_is_used_and_only_a_code_is_asked() {
        assert_eq!(ask(&auth(None), Some(&saved())), None);
        assert_eq!(
            answer(&auth(None), Some(&saved()), &[]).unwrap(),
            s(&[r#"username "Auth" "me""#, r#"password "Auth" "pw""#])
        );
        let sc = StaticChallenge {
            echo: true,
            concat: false,
            text: "Code".into(),
        };
        let request = ask(&auth(Some(sc.clone())), Some(&saved())).unwrap();
        assert_eq!(request.fields, s(&["code"]));
        assert!(request.echo);
        assert_eq!(
            answer(&auth(Some(sc)), Some(&saved()), &s(&["123"])).unwrap(),
            s(&[
                r#"username "Auth" "me""#,
                r#"password "Auth" "SCRV1:cHc=:MTIz""#
            ])
        );
    }

    #[test]
    fn without_a_saved_login_everything_is_asked() {
        assert_eq!(
            ask(&auth(None), None).unwrap().fields,
            s(&["username", "password"])
        );
        assert_eq!(
            answer(&auth(None), None, &s(&["a\"b", "c\\d"])).unwrap(),
            s(&[r#"username "Auth" "a\"b""#, r#"password "Auth" "c\\d""#])
        );
        let concat = StaticChallenge {
            echo: false,
            concat: true,
            text: "PIN".into(),
        };
        assert_eq!(
            ask(&auth(Some(concat.clone())), None).unwrap().fields,
            s(&["username", "password", "code"])
        );
        assert_eq!(
            answer(&auth(Some(concat)), None, &s(&["u", "p", "42"])).unwrap(),
            s(&[r#"username "Auth" "u""#, r#"password "Auth" "p42""#])
        );
    }

    #[test]
    fn answers_a_dynamic_challenge_and_a_private_key() {
        let challenge = Pending::Challenge(DynamicChallenge {
            echo: false,
            state_id: "abc".into(),
            username: "cr1".into(),
            text: "PIN".into(),
        });
        assert_eq!(ask(&challenge, None).unwrap().fields, s(&["code"]));
        assert_eq!(
            answer(&challenge, Some(&saved()), &s(&["9"])).unwrap(),
            s(&[
                r#"username "Auth" "cr1""#,
                r#"password "Auth" "CRV1::abc::9""#
            ])
        );
        let key = Pending::Need(Need {
            kind: "Private Key".into(),
            username: false,
            challenge: None,
        });
        assert_eq!(ask(&key, Some(&saved())).unwrap().kind, "private-key");
        assert_eq!(
            answer(&key, None, &s(&["k"])).unwrap(),
            s(&[r#"password "Private Key" "k""#])
        );
    }

    #[test]
    fn refuses_wrong_counts_and_line_breaks() {
        assert!(answer(&auth(None), None, &s(&["only one"])).is_err());
        assert!(answer(&auth(None), None, &s(&["u", "p\nsignal SIGTERM"])).is_err());
        assert!(answer(&auth(None), Some(&saved()), &s(&["extra"])).is_err());
        assert_eq!(Login::from_file(b"me\npw\n"), Some(saved()));
        assert_eq!(Login::from_file(b"me\n"), None);
        assert!(!format!("{:?}", saved()).contains("pw"));
    }
}

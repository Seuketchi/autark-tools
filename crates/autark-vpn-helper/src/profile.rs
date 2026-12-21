//! Turning a user's `.ovpn` into a config root can run. The user wrote it and openvpn runs as root, so it is read the way
//! openvpn reads it and only directives known to be safe for a client are kept: anything that runs a program, loads code,
//! writes a file, or is the helper's own to set is refused by name, as is anything this list doesn't know. A few that are
//! harmless but in the way (`user`, `group`, `setenv`) are dropped. Files it names are listed, to be copied next to the
//! config root writes, and renamed there.

/// Why a profile can't be used: the line, and what's wrong with it.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// One thing a config says.
#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    /// A directive and its arguments, as openvpn would split them.
    Directive { line: usize, words: Vec<String> },
    /// `<tag>` … `</tag>`: a file's contents given in place.
    Inline {
        line: usize,
        tag: String,
        body: String,
    },
    /// `<connection>` … `</connection>`: one way to reach the server.
    Connection { line: usize, items: Vec<Item> },
}

/// A config root can hand openvpn, and the files it names.
#[derive(Debug, PartialEq, Eq)]
pub struct Sanitised {
    pub config: String,
    /// (the name it has next to the config, the path the profile gave it: relative to the profile's folder, or
    /// absolute, for `files::Dir::name_in` to place)
    pub files: Vec<(String, String)>,
}

/// The longest line openvpn reads whole: it reads a file through a 256-byte buffer, and the rest of a longer line
/// would come back as a line of its own, unseen by a check that read it as one. Kept well under, so no line can be cut.
pub const MAX_LINE: usize = 250;

/// `isspace` in the C locale, less what `check_line` refuses before.
fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

/// Refuses a line openvpn might read differently from this module: too long to read whole, or holding a control
/// character (a NUL ends a line early for openvpn, a vertical tab is a space to it).
fn check_line(text: &str, line: usize) -> Result<(), Refusal> {
    if text.len() > MAX_LINE {
        return Err(Refusal {
            line,
            message: format!("the line is longer than {MAX_LINE} bytes, which openvpn would split"),
        });
    }
    if text.chars().any(|c| c.is_control() && !space(c)) {
        return Err(Refusal {
            line,
            message: "the line holds a control character".to_owned(),
        });
    }
    Ok(())
}

enum Word {
    Between,
    Bare,
    Quoted,
    SingleQuoted,
}

/// Splits one line into words by the rules of openvpn's `parse_line` (options.c), so a word here is the word openvpn
/// reads: spaces and tabs part words; a `"` or `'` opens a quote only where a word starts, unless a `\` comes before it,
/// and its closing quote ends the word there and then (`"down"-pre` is two words); `\` makes the next character plain,
/// a space included, everywhere but inside `'…'`; and a `#` or `;` where a word would start begins a comment, even
/// after a `\`. A quote left open, or a line ending in a `\`, is refused rather than guessed at.
fn words(text: &str, line: usize) -> Result<Vec<String>, Refusal> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut state = Word::Between;
    let mut backslash = false;
    // openvpn's loop sees the line's closing NUL too, as a space.
    for c in text.chars().chain(std::iter::once('\0')) {
        let blank = c == '\0' || space(c);
        if !backslash && c == '\\' && !matches!(state, Word::SingleQuoted) {
            backslash = true;
            continue;
        }
        let done = match state {
            Word::Between => {
                if !blank {
                    if c == '#' || c == ';' {
                        break;
                    }
                    if !backslash && c == '"' {
                        state = Word::Quoted;
                    } else if !backslash && c == '\'' {
                        state = Word::SingleQuoted;
                    } else {
                        word.push(c);
                        state = Word::Bare;
                    }
                }
                false
            }
            Word::Bare => {
                if !backslash && blank {
                    true
                } else {
                    word.push(c);
                    false
                }
            }
            Word::Quoted => {
                if !backslash && c == '"' {
                    true
                } else {
                    word.push(c);
                    false
                }
            }
            Word::SingleQuoted => {
                if c == '\'' {
                    true
                } else {
                    word.push(c);
                    false
                }
            }
        };
        if done {
            words.push(std::mem::take(&mut word));
            state = Word::Between;
        }
        backslash = false;
    }
    if !matches!(state, Word::Between) {
        return Err(Refusal {
            line,
            message: "a quote or a backslash isn't closed".to_owned(),
        });
    }
    // openvpn takes `--name` in a file as `name`.
    if let Some(first) = words.first_mut()
        && let Some(rest) = first.strip_prefix("--")
    {
        *first = rest.to_owned();
    }
    Ok(words)
}

/// Reads a config into what it says.
pub fn parse(text: &str) -> Result<Vec<Item>, Refusal> {
    // openvpn skips a byte-order mark at the start.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<(usize, &str)> = text
        .split('\n')
        .enumerate()
        .map(|(i, l)| (i + 1, l))
        .collect();
    for (number, text) in &lines {
        check_line(text, *number)?;
    }
    parse_lines(&lines, false)
}

fn tag_of(word: &str) -> Option<&str> {
    let inner = word.strip_prefix('<')?.strip_suffix('>')?;
    if inner.is_empty() || inner.starts_with('/') {
        None
    } else {
        Some(inner)
    }
}

/// Reads numbered lines into items; `nested` inside a `<connection>`, which can't hold another.
fn parse_lines(lines: &[(usize, &str)], nested: bool) -> Result<Vec<Item>, Refusal> {
    let mut items = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let (number, text) = lines[at];
        at += 1;
        let words = words(text, number)?;
        let Some(first) = words.first() else {
            continue;
        };
        let Some(tag) = tag_of(first).filter(|_| words.len() == 1) else {
            items.push(Item::Directive {
                line: number,
                words,
            });
            continue;
        };
        let tag = tag.to_owned();
        // openvpn takes the block to end at the first line that starts with its closing tag, whatever follows, and
        // a <connection>'s lines are read as a config of their own only after that: so it's found here the same way.
        let close = format!("</{tag}>");
        let start = at;
        loop {
            let Some((end_number, text)) = lines.get(at) else {
                return Err(Refusal {
                    line: number,
                    message: format!("<{tag}> isn't closed"),
                });
            };
            at += 1;
            if let Some(rest) = text.trim_start_matches(space).strip_prefix(&close) {
                if !rest.trim_matches(space).is_empty() {
                    return Err(Refusal {
                        line: *end_number,
                        message: format!("something follows {close} on its line"),
                    });
                }
                break;
            }
        }
        let body = &lines[start..at - 1];
        if tag == "connection" {
            if nested {
                return Err(Refusal {
                    line: number,
                    message: "a <connection> can't hold another".to_owned(),
                });
            }
            items.push(Item::Connection {
                line: number,
                items: parse_lines(body, true)?,
            });
        } else {
            let mut text = String::new();
            for (_, line) in body {
                text.push_str(line);
                text.push('\n');
            }
            items.push(Item::Inline {
                line: number,
                tag,
                body: text,
            });
        }
    }
    Ok(items)
}

/// Client directives that do no more than they say: none runs or loads anything, or opens a path.
const SAFE: &[&str] = &[
    "allow-compression",
    "allow-pull-fqdn",
    "auth",
    "auth-nocache",
    "auth-retry",
    "bind",
    "block-ipv6",
    "block-outside-dns",
    "cipher",
    "client",
    "comp-lzo",
    "compress",
    "connect-retry",
    "connect-retry-max",
    "connect-timeout",
    "data-ciphers",
    "data-ciphers-fallback",
    "dev",
    "dev-type",
    "dhcp-option",
    "disable-dco",
    "dns",
    "down-pre",
    "ecdh-curve",
    "explicit-exit-notify",
    "fast-io",
    "float",
    "fragment",
    "hand-window",
    "http-proxy-option",
    "http-proxy-retry",
    "http-proxy-timeout",
    "ifconfig",
    "ifconfig-ipv6",
    "ignore-unknown-option",
    "inactive",
    "ip-win32",
    "keepalive",
    "key-direction",
    "key-method",
    "link-mtu",
    "local",
    "lport",
    "mlock",
    "mssfix",
    "mtu-disc",
    "mute",
    "mute-replay-warnings",
    "ncp-ciphers",
    "ncp-disable",
    "nobind",
    "ns-cert-type",
    "passtos",
    "peer-fingerprint",
    "persist-key",
    "persist-local-ip",
    "persist-remote-ip",
    "persist-tun",
    "ping",
    "ping-exit",
    "ping-restart",
    "ping-timer-rem",
    "port",
    "proto",
    "pull",
    "pull-filter",
    "push-peer-info",
    "rcvbuf",
    "redirect-gateway",
    "redirect-private",
    "register-dns",
    "remote",
    "remote-cert-eku",
    "remote-cert-ku",
    "remote-cert-tls",
    "remote-random",
    "remote-random-hostname",
    "reneg-bytes",
    "reneg-pkts",
    "reneg-sec",
    "replay-window",
    "resolv-retry",
    "route",
    "route-delay",
    "route-gateway",
    "route-ipv6",
    "route-ipv6-gateway",
    "route-method",
    "route-metric",
    "route-nopull",
    "rport",
    "server-poll-timeout",
    "single-session",
    "sndbuf",
    "static-challenge",
    "tcp-nodelay",
    "tls-cert-profile",
    "tls-cipher",
    "tls-ciphersuites",
    "tls-client",
    "tls-exit",
    "tls-groups",
    "tls-timeout",
    "tls-version-max",
    "tls-version-min",
    "topology",
    "tran-window",
    "tun-ipv6",
    "tun-mtu",
    "tun-mtu-extra",
    "txqueuelen",
    "up-delay",
    "verify-x509-name",
    "x509-track",
    "x509-username-field",
];

/// Directives whose first argument is a file (or `[inline]`).
const FILES: &[&str] = &[
    "ca",
    "cert",
    "crl-verify",
    "extra-certs",
    "key",
    "pkcs12",
    "secret",
    "tls-auth",
    "tls-crypt",
    "tls-crypt-v2",
];

/// Directives that run a program or load code, each refused with why.
const RUNS_CODE: &[&str] = &[
    "auth-user-pass-verify",
    "client-connect",
    "client-disconnect",
    "dns-updown",
    "down",
    "engine",
    "ipchange",
    "iproute",
    "learn-address",
    "pkcs11-providers",
    "plugin",
    "providers",
    "route-pre-down",
    "route-up",
    "tls-crypt-v2-verify",
    "tls-export-cert",
    "tls-verify",
    "up",
];

/// Directives that open or write a path as root, or that the helper sets itself.
const HELPERS_OWN: &[&str] = &[
    "capath",
    "cd",
    "chroot",
    "config",
    "daemon",
    "dev-node",
    "dh",
    "ifconfig-pool-persist",
    "log",
    "log-append",
    "machine-readable-output",
    "management",
    "management-client",
    "management-client-auth",
    "management-client-group",
    "management-client-user",
    "management-external-cert",
    "management-external-key",
    "management-forget-disconnect",
    "management-hold",
    "management-log-cache",
    "management-query-passwords",
    "management-query-proxy",
    "management-query-remote",
    "management-signal",
    "management-up-down",
    "replay-persist",
    "status",
    "status-version",
    "syslog",
    "tmp-dir",
    "writepid",
];

/// Inline blocks that hold a key or a certificate, and nothing openvpn runs. A login is never one: it would sit in the
/// profile in the clear, and the saved login (autark-vpn login) or the GUI's prompt is where it comes from.
const INLINE: &[&str] = &[
    "ca",
    "cert",
    "crl-verify",
    "extra-certs",
    "key",
    "peer-fingerprint",
    "pkcs12",
    "secret",
    "tls-auth",
    "tls-crypt",
    "tls-crypt-v2",
];

/// A login given in the profile, by a file or inline: refused, pointing at where a login comes from instead.
fn login_refusal(line: usize, name: &str) -> Refusal {
    refuse(
        line,
        format!(
            "“{name}” names a file root would read; leave it without one, and the login is asked for or comes from autark-vpn login"
        ),
    )
}

/// What to do with one directive.
enum Verdict {
    Keep(Vec<String>),
    Drop,
}

fn refuse(line: usize, message: String) -> Refusal {
    Refusal { line, message }
}

/// Checks one directive: what to write in its place, or why not.
fn judge(
    line: usize,
    words: &[String],
    files: &mut Vec<(String, String)>,
) -> Result<Verdict, Refusal> {
    let name = words[0].as_str();
    let args = &words[1..];
    if RUNS_CODE.contains(&name) {
        return Err(refuse(
            line,
            format!("“{name}” runs a program or loads code as root, so this profile isn't used"),
        ));
    }
    if HELPERS_OWN.contains(&name) || name.starts_with("management") {
        return Err(refuse(
            line,
            format!(
                "“{name}” opens a file as root or is the helper's to set, so this profile isn't used"
            ),
        ));
    }
    match name {
        "user" | "group" | "setenv-safe" => Ok(Verdict::Drop),
        "setenv" => {
            // `setenv opt X` has openvpn apply X if it knows X and skip it if not, so X is judged as if it stood alone:
            // kept if it's safe, and dropped otherwise (a refused X would be applied, so it can't stay). Any other
            // setenv only sets a variable for scripts, and the one script, dns-updown, mustn't have its environment
            // chosen by a user, so it's dropped.
            if args.first().map(String::as_str) == Some("opt") && args.len() > 1 {
                match judge(line, &args[1..], files) {
                    Ok(verdict) => Ok(verdict),
                    Err(_) => Ok(Verdict::Drop),
                }
            } else {
                Ok(Verdict::Drop)
            }
        }
        // The helper sets both after the profile: script-security 2, for its own dns-updown (every hook a profile
        // could name is refused above, whatever level it asks for), and verb 3, so what the server pushes and the
        // routes it adds are in the journal (more than 4 would dump packets). The profile's are left out.
        "script-security" | "verb" => Ok(Verdict::Drop),
        "auth-user-pass" | "askpass" => {
            if args.is_empty() {
                Ok(Verdict::Keep(words.to_vec()))
            } else {
                Err(login_refusal(line, name))
            }
        }
        "http-proxy" | "socks-proxy" => match args.get(2).map(String::as_str) {
            None | Some("auto" | "auto-nct" | "stdin") => Ok(Verdict::Keep(words.to_vec())),
            Some(_) => Err(refuse(
                line,
                format!(
                    "“{name}” names a login file root would read; leave it out and the login is asked for"
                ),
            )),
        },
        name if FILES.contains(&name) => {
            let Some(path) = args.first() else {
                return Err(refuse(line, format!("“{name}” needs a file")));
            };
            if name == "crl-verify" && args.get(1).map(String::as_str) == Some("dir") {
                return Err(refuse(
                    line,
                    "“crl-verify … dir” reads a folder root would follow; use one file".to_owned(),
                ));
            }
            let mut kept = words.to_vec();
            if path != "[inline]" {
                // An absolute path is checked against the folder when it's read (files::Dir::name_in).
                if path.starts_with('/') {
                    crate::files::plain_absolute(path).map_err(|why| refuse(line, why))?;
                } else {
                    crate::files::plain_parts(path).map_err(|why| refuse(line, why))?;
                }
                let copy = match files.iter().find(|(_, original)| original == path) {
                    Some((copy, _)) => copy.clone(),
                    None => {
                        let copy = format!("file-{}", files.len());
                        files.push((copy.clone(), path.clone()));
                        copy
                    }
                };
                kept[1] = copy;
            }
            Ok(Verdict::Keep(kept))
        }
        name if SAFE.contains(&name) => Ok(Verdict::Keep(words.to_vec())),
        _ => Err(refuse(
            line,
            format!(
                "“{name}” isn't one the helper knows is safe for a client, so this profile isn't used"
            ),
        )),
    }
}

/// A word as openvpn reads it back: bare if it's plain, else quoted.
fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/@+=,-[]".contains(c))
    {
        return word.to_owned();
    }
    let mut out = String::from("\"");
    for c in word.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn write_items(
    items: &[Item],
    out: &mut String,
    files: &mut Vec<(String, String)>,
) -> Result<(), Refusal> {
    for item in items {
        match item {
            Item::Directive { line, words } => {
                if let Verdict::Keep(words) = judge(*line, words, files)? {
                    let words: Vec<String> = words.iter().map(|w| quote(w)).collect();
                    out.push_str(&words.join(" "));
                    out.push('\n');
                }
            }
            Item::Inline { line, tag, body } => {
                if matches!(tag.as_str(), "auth-user-pass" | "http-proxy-user-pass") {
                    return Err(login_refusal(*line, tag));
                }
                if !INLINE.contains(&tag.as_str()) {
                    return Err(refuse(
                        *line,
                        format!(
                            "<{tag}> isn't one the helper knows is safe for a client, so this profile isn't used"
                        ),
                    ));
                }
                out.push_str(&format!("<{tag}>\n{body}</{tag}>\n"));
            }
            Item::Connection { items, .. } => {
                out.push_str("<connection>\n");
                write_items(items, out, files)?;
                out.push_str("</connection>\n");
            }
        }
    }
    Ok(())
}

/// `text` with each word of a directive that `rename` gives a new name for replaced by it, that directive written again
/// as openvpn reads it back (its comment dropped); every other line, an inline block's included, is as it was. An
/// import's copy names the files it brings by their names in the profile's own folder this way.
pub fn rename_files(
    text: &str,
    rename: impl Fn(&str) -> Option<String>,
) -> Result<String, Refusal> {
    fn directives<'a>(items: &'a [Item], out: &mut Vec<(usize, &'a [String])>) {
        for item in items {
            match item {
                Item::Directive { line, words } => out.push((*line, words)),
                Item::Connection { items, .. } => directives(items, out),
                Item::Inline { .. } => {}
            }
        }
    }
    let mut found = Vec::new();
    let items = parse(text)?;
    directives(&items, &mut found);
    let mut renamed = std::collections::HashMap::new();
    for (line, words) in found {
        if words.iter().any(|word| rename(word).is_some()) {
            let words: Vec<String> = words
                .iter()
                .map(|word| quote(&rename(word).unwrap_or_else(|| word.clone())))
                .collect();
            renamed.insert(line, words.join(" "));
        }
    }
    // Numbered as `parse` numbers them.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    Ok(text
        .split('\n')
        .enumerate()
        .map(|(at, line)| renamed.get(&(at + 1)).map_or(line, String::as_str))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The config root may run for `text`, or the first reason it may not.
pub fn sanitise(text: &str) -> Result<Sanitised, Refusal> {
    let items = parse(text)?;
    let mut config = String::new();
    let mut files = Vec::new();
    write_items(&items, &mut config, &mut files)?;
    // Quoting can lengthen a line; what root hands openvpn must be read as it is written too.
    if let Some(line) = config.lines().position(|line| line.len() > MAX_LINE) {
        return Err(refuse(
            line + 1,
            format!("a line of the config would be longer than {MAX_LINE} bytes"),
        ));
    }
    Ok(Sanitised { config, files })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn splits_words_as_openvpn_does() {
        assert_eq!(
            words(r#"  remote "my host" 1194 udp # a comment"#, 1).unwrap(),
            w(&["remote", "my host", "1194", "udp"])
        );
        assert_eq!(
            words(r#"verify-x509-name 'CN=a b' name"#, 1).unwrap(),
            w(&["verify-x509-name", "CN=a b", "name"])
        );
        assert_eq!(words(r"ca my\ ca.crt", 1).unwrap(), w(&["ca", "my ca.crt"]));
        assert_eq!(words(r#"x "a\"b\\c""#, 1).unwrap(), w(&["x", r#"a"b\c"#]));
        assert_eq!(words("; all comment", 1).unwrap(), Vec::<String>::new());
        assert_eq!(words("--up evil.sh", 1).unwrap(), w(&["up", "evil.sh"]));
        assert!(words(r#"remote "open"#, 3).is_err());
        assert!(words("remote a\\", 3).is_err());
    }

    #[test]
    fn words_end_where_openvpn_ends_them() {
        // A closing quote ends the word; a quote inside a bare word is just a character.
        assert_eq!(
            words(r#""down"-pre x"#, 1).unwrap(),
            w(&["down", "-pre", "x"])
        );
        assert_eq!(words(r#"a"b c""#, 1).unwrap(), w(&["a\"b", "c\""]));
        assert_eq!(words("'a'b", 1).unwrap(), w(&["a", "b"]));
        // An escaped # between words is still a comment to openvpn.
        assert_eq!(words(r"\#up x", 1).unwrap(), Vec::<String>::new());
        assert_eq!(words(r"x\#y", 1).unwrap(), w(&["x#y"]));
        // Only ASCII blanks part words, as isspace does.
        assert_eq!(words("a\u{a0}b", 1).unwrap(), w(&["a\u{a0}b"]));
    }

    #[test]
    fn nothing_can_be_slipped_past_the_check() {
        // A directive glued to a quoted word is a directive of its own to openvpn.
        assert!(refused("\"down\"-pre x\n").contains("runs a program"));
        assert!(refused("\"up\"-delay\n").contains("runs a program"));
        // openvpn ends a block at the first line that starts with its closing tag.
        assert!(refused("<ca>\n</ca>x\nup /tmp/evil.sh\n</ca>\n").contains("follows </ca>"));
        assert!(refused("<ca>\n  </ca> up x\n").contains("follows </ca>"));
        assert!(refused("<connection>\nremote a\n<ca>\n</connection>\nup /tmp/evil.sh\n</ca>\n</connection>\n").contains("<ca> isn't closed"));
        // A long line is cut by openvpn, and its rest read as a line of its own.
        let long = format!("# {}up /tmp/evil.sh\n", "a".repeat(260));
        assert!(refused(&long).contains("longer than"));
        assert!(refused("client\0\nup x\n").contains("control character"));
        assert!(refused("client\u{b}up\n").contains("control character"));
        // An indented closing tag closes, as it does for openvpn; a byte-order mark is skipped.
        assert!(sanitise("<ca>\nX\n  </ca>\n").is_ok());
        assert_eq!(sanitise("\u{feff}client\r\n").unwrap().config, "client\n");
        // What's written is read back the same.
        let out = sanitise("remote \"a b\" 1\n<connection>\nremote c\n</connection>\n").unwrap();
        assert_eq!(sanitise(&out.config).unwrap().config, out.config);
    }

    #[test]
    fn reads_inline_blocks_and_connections() {
        let items = parse(
            "client\n<ca>\n-----BEGIN-----\nabc\n</ca>\n<connection>\nremote a 1\n</connection>\n",
        )
        .unwrap();
        assert_eq!(
            items,
            vec![
                Item::Directive {
                    line: 1,
                    words: w(&["client"])
                },
                Item::Inline {
                    line: 2,
                    tag: "ca".into(),
                    body: "-----BEGIN-----\nabc\n".into()
                },
                Item::Connection {
                    line: 6,
                    items: vec![Item::Directive {
                        line: 7,
                        words: w(&["remote", "a", "1"])
                    }]
                },
            ]
        );
        assert!(parse("<ca>\nabc\n").is_err());
        assert!(parse("<connection>\nremote a\n").is_err());
        assert!(parse("<connection>\n<connection>\n</connection>\n</connection>\n").is_err());
    }

    #[test]
    fn keeps_a_usual_client_profile_and_renames_its_files() {
        let profile = "\
client
dev tun
proto udp
remote vpn.example.com 1194
resolv-retry infinite
nobind
user nobody
group nogroup
persist-key
persist-tun
ca ca.crt
cert keys/me.crt
key keys/me.key
tls-auth ta.key 1
remote-cert-tls server
cipher AES-256-GCM
auth-user-pass
static-challenge \"Enter code\" 1
setenv CLIENT_CERT 0
setenv opt block-outside-dns
verb 9
<tls-crypt>
KEY
</tls-crypt>
";
        let out = sanitise(profile).unwrap();
        assert_eq!(
            out.files,
            vec![
                ("file-0".to_owned(), "ca.crt".to_owned()),
                ("file-1".to_owned(), "keys/me.crt".to_owned()),
                ("file-2".to_owned(), "keys/me.key".to_owned()),
                ("file-3".to_owned(), "ta.key".to_owned()),
            ]
        );
        assert_eq!(
            out.config,
            "\
client
dev tun
proto udp
remote vpn.example.com 1194
resolv-retry infinite
nobind
persist-key
persist-tun
ca file-0
cert file-1
key file-2
tls-auth file-3 1
remote-cert-tls server
cipher AES-256-GCM
auth-user-pass
static-challenge \"Enter code\" 1
block-outside-dns
<tls-crypt>
KEY
</tls-crypt>
"
        );
    }

    fn refused(profile: &str) -> String {
        sanitise(profile).expect_err(profile).message
    }

    #[test]
    fn refuses_whatever_runs_code() {
        for line in [
            "up /tmp/x.sh",
            "down x.sh",
            "route-up x",
            "route-pre-down x",
            "ipchange x",
            "plugin /lib/evil.so",
            "tls-verify x",
            "auth-user-pass-verify x via-env",
            "iproute /tmp/ip",
            "dns-updown /tmp/x",
            "providers legacy",
            "engine dynamic",
            "pkcs11-providers /lib/x.so",
            "--up x",
        ] {
            // A profile's script-security never lets a hook through: the hook itself is refused.
            let message = refused(&format!("client\nscript-security 2\n{line}\n"));
            assert!(message.contains("program"), "{line}: {message}");
        }
    }

    #[test]
    fn a_profiles_script_security_and_verb_are_dropped() {
        // The helper sets its own (2, for dns-updown alone, and 3), and every script hook is refused by name, so the
        // profile's level is left out rather than turning the profile down. NetworkManager's exports carry it.
        for level in ["0", "1", "2", "3"] {
            assert_eq!(
                sanitise(&format!("client\nscript-security {level}\n"))
                    .unwrap()
                    .config,
                "client\n"
            );
        }
        assert_eq!(
            sanitise("setenv opt script-security 3\n").unwrap().config,
            ""
        );
        assert_eq!(
            sanitise("verb 1\nclient\nverb 9\n").unwrap().config,
            "client\n"
        );
    }

    #[test]
    fn refuses_what_opens_a_path_or_is_the_helpers() {
        for line in [
            "config other.ovpn",
            "cd /",
            "log /etc/shadow",
            "log-append /etc/passwd",
            "status /etc/x",
            "writepid /etc/x",
            "management 127.0.0.1 7505",
            "management-client-user root",
            "daemon",
            "chroot /tmp",
            "dev-node /dev/sda",
            "replay-persist /etc/x",
            "capath /etc",
        ] {
            assert!(refused(line).contains("helper's to set"), "{line}");
        }
    }

    #[test]
    fn refuses_files_outside_the_folder_and_login_files() {
        assert!(refused("ca ../other/ca.crt\n").contains("isn't a file in the profile's folder"));
        for bad in ["/", "/etc/../x", "/a//b", "/a/./b", "/a/"] {
            assert!(
                refused(&format!("ca {bad}\n")).contains("isn't a file in the profile's folder"),
                "{bad}"
            );
        }
        assert!(refused("auth-user-pass /etc/shadow\n").contains("names a file"));
        assert!(refused("askpass pw.txt\n").contains("names a file"));
        assert!(refused("http-proxy p 8080 /etc/shadow\n").contains("login file"));
        // A login inline is refused like one in a file: it comes from the saved login or the prompt.
        for tag in ["auth-user-pass", "http-proxy-user-pass"] {
            let message = refused(&format!("client\n<{tag}>\nme\npw\n</{tag}>\n"));
            assert!(
                message.contains(&format!("“{tag}” names a file")),
                "{message}"
            );
            assert!(message.contains("autark-vpn login"), "{message}");
        }
        assert!(refused("crl-verify crls dir\n").contains("dir"));
        assert!(refused("ca\n").contains("needs a file"));
        assert!(sanitise("http-proxy p 8080 auto\n").is_ok());
        assert!(sanitise("ca [inline]\n").is_ok());
    }

    #[test]
    fn an_absolute_path_is_kept_for_the_helper_to_place() {
        // Exports often name their files by absolute path; whether one is in the profile's folder is for the helper to
        // settle against the folder it opened (files::Dir::name_in), so it is passed on as it was written.
        let out = sanitise(
            "ca /home/me/.config/openvpn/work/ca.pem\ncert 'ca.pem'\ntls-crypt /etc/shadow\n",
        )
        .unwrap();
        assert_eq!(
            out.files,
            vec![
                (
                    "file-0".to_owned(),
                    "/home/me/.config/openvpn/work/ca.pem".to_owned()
                ),
                ("file-1".to_owned(), "ca.pem".to_owned()),
                ("file-2".to_owned(), "/etc/shadow".to_owned()),
            ]
        );
        assert_eq!(out.config, "ca file-0\ncert file-1\ntls-crypt file-2\n");
    }

    #[test]
    fn renames_files_and_leaves_every_other_line_as_it_was() {
        let text = "\u{feff}client # hi\r\nca \"/d l/ca.pem\"\n<ca>\n/d l/ca.pem\n</ca>\n<connection>\n--tls-auth /d/ta.key 1 # c\n</connection>\nsetenv opt cert /d/ca.pem\n";
        let rename = |path: &str| match path {
            "/d l/ca.pem" => Some("ca.pem".to_owned()),
            "/d/ta.key" => Some("ta key".to_owned()),
            _ => None,
        };
        assert_eq!(
            rename_files(text, rename).unwrap(),
            "client # hi\r\nca ca.pem\n<ca>\n/d l/ca.pem\n</ca>\n<connection>\ntls-auth \"ta key\" 1\n</connection>\nsetenv opt cert /d/ca.pem\n"
        );
        assert!(rename_files("ca \"open\n", rename).is_err());
    }

    #[test]
    fn refuses_what_it_doesnt_know_and_server_modes() {
        for line in [
            "mode server",
            "server 10.8.0.0 255.255.255.0",
            "tls-server",
            "frobnicate",
        ] {
            assert!(
                refused(line).contains("isn't one the helper knows"),
                "{line}"
            );
        }
        assert!(refused("<tls-verify>\nx\n</tls-verify>\n").contains("isn't one the helper knows"));
        // `setenv opt X` has openvpn apply X when it knows X, so a refused X behind it is dropped, never kept: openvpn
        // knows `up`, and would run it.
        assert_eq!(sanitise("setenv opt up evil.sh\n").unwrap().config, "");
    }

    #[test]
    fn quotes_what_needs_quoting() {
        let out = sanitise("verify-x509-name \"CN=a \\\"b\\\"\" name\n").unwrap();
        assert_eq!(out.config, "verify-x509-name \"CN=a \\\"b\\\"\" name\n");
        assert_eq!(
            parse(&out.config).unwrap()[0],
            Item::Directive {
                line: 1,
                words: w(&["verify-x509-name", "CN=a \"b\"", "name"])
            }
        );
        // A newline can't sneak a second directive in: lines are split first, so it never reaches a word.
        assert_eq!(quote("a#b"), "\"a#b\"");
    }
}

//! A stand-in for openvpn in the helper's end-to-end test: it takes the same arguments, serves the management socket,
//! asks for a login with a static challenge, says it's connected once answered, and leaves on `signal SIGTERM`. What it
//! was given goes to `<cd>/../<dev>.log`, for the test to read after the tunnel's folder is gone.
//!
//! It reads the answer as openvpn 2.7.8 does (manage.c, checked against the real one): a command line is split into
//! words by `parse_line`, `username`/`password` are taken only while a login is asked for and only for its type, the
//! login is complete once both are non-empty, and with `SC:1` the password must be `SCRV1:<base64>:<base64>`. Anything
//! else is logged as `invalid:` and turned down, as a server would. A `signal SIGTERM` while the login is asked for
//! ends it as openvpn does, with `>FATAL:ERROR: could not read Auth username/password/ok/string from management
//! interface`. The test's logins are made up, so they are logged. With `remote fatal.invalid 1194` in the profile it
//! fails as openvpn does when it can't go on, with a `>FATAL:` of its own, once the hold is released. With
//! `remote garbled.invalid 1194` it first sends a line that isn't UTF-8, as a server's text can be; with
//! `remote mute.invalid 1194` it closes the socket once the hold is released and runs on for a minute, as openvpn
//! runs on when no one is listening.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;

/// openvpn's `parse_line` (options.c): blanks part words; `"…"` and `'…'` quote; outside single quotes a backslash
/// takes the next character as it is.
fn words(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => {
                out.push(word.take().unwrap_or_default());
                quote = None;
            }
            (Some('\''), c) => word.get_or_insert_with(String::new).push(c),
            (_, '\\') => {
                let next = chars.next().ok_or("a backslash ends the line")?;
                word.get_or_insert_with(String::new).push(next);
            }
            (Some(_), c) => word.get_or_insert_with(String::new).push(c),
            (None, '"' | '\'') if word.is_none() => {
                quote = Some(c);
                word = Some(String::new());
            }
            (None, c) if c.is_ascii_whitespace() => {
                if let Some(done) = word.take() {
                    out.push(done);
                }
            }
            (None, c) => word.get_or_insert_with(String::new).push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote isn't closed".to_owned());
    }
    out.extend(word);
    Ok(out)
}

/// Strict base64, as openvpn_base64_decode takes it.
fn base64(text: &str) -> Result<String, String> {
    if !text.len().is_multiple_of(4) {
        return Err(format!("{text:?} isn't base64"));
    }
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = Vec::new();
    let body = text.trim_end_matches('=');
    if text.len() - body.len() > 2 {
        return Err(format!("{text:?} isn't base64"));
    }
    for c in body.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("{text:?} isn't base64")),
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("{text:?} isn't text"))
}

/// What the server would get, or why the answer isn't one.
fn scrv1(password: &str) -> Result<(String, String), String> {
    let rest = password
        .strip_prefix("SCRV1:")
        .ok_or("the password isn't SCRV1")?;
    let (password, response) = rest.split_once(':').ok_or("SCRV1 has no response")?;
    Ok((base64(password)?, base64(response)?))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
            .unwrap_or_else(|| panic!("no {flag}"))
    };
    let cd = PathBuf::from(value("--cd"));
    let config = std::fs::read_to_string(value("--config")).expect("config");
    let log_path = cd.parent().unwrap().join(format!("{}.log", value("--dev")));
    let mut log = std::fs::File::create(&log_path).expect("log");
    writeln!(log, "args: {}", args.join(" ")).unwrap();
    writeln!(
        log,
        "env: {:?}",
        std::env::vars().map(|(k, _)| k).collect::<Vec<_>>()
    )
    .unwrap();
    for line in config.lines() {
        writeln!(log, "config: {line}").unwrap();
    }
    if let Ok(file) = std::fs::read_to_string(cd.join("file-0")) {
        writeln!(log, "file-0: {}", file.trim()).unwrap();
    }

    let listener = UnixListener::bind(value("--management")).expect("socket");
    let (stream, _) = listener.accept().expect("accept");
    let mut out = stream.try_clone().unwrap();
    out.write_all(b">INFO:OpenVPN Management Interface Version 6 -- type 'help' for more info\r\n>HOLD:Waiting for hold release:0\r\n")
        .unwrap();
    let mut held = true;
    // The login asked for, while it is: (username, password) as given so far.
    let mut asking: Option<(String, String)> = None;
    for line in BufReader::new(stream).lines() {
        let line = line.unwrap();
        writeln!(log, "got: {line}").unwrap();
        let words = match words(&line) {
            Ok(words) => words,
            Err(why) => {
                writeln!(log, "invalid: {why}").unwrap();
                out.write_all(format!("ERROR: {why}\r\n").as_bytes())
                    .unwrap();
                continue;
            }
        };
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["hold", "release"] => {
                out.write_all(b"SUCCESS: hold release succeeded\r\n")
                    .unwrap();
                if held
                    && config
                        .lines()
                        .any(|line| line == "remote fatal.invalid 1194")
                {
                    out.write_all(
                        b">FATAL:Cannot open TUN/TAP dev /dev/net/tun: No such device\r\n",
                    )
                    .unwrap();
                    std::process::exit(1);
                }
                if held
                    && config
                        .lines()
                        .any(|line| line == "remote mute.invalid 1194")
                {
                    out.shutdown(std::net::Shutdown::Both).unwrap();
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    std::process::exit(0);
                }
                if held
                    && config
                        .lines()
                        .any(|line| line == "remote garbled.invalid 1194")
                {
                    out.write_all(b">INFO:Bienvenue \xe0 \xff\xfe bord\r\n")
                        .unwrap();
                }
                if held {
                    held = false;
                    asking = Some(Default::default());
                    out.write_all(b">PASSWORD:Need 'Auth' username/password SC:1,Enter code\r\n")
                        .unwrap();
                }
            }
            ["state", "on"] => out
                .write_all(b"SUCCESS: real-time state notification set to ON\r\n")
                .unwrap(),
            [which @ ("username" | "password"), kind, given] => {
                let Some(login) = asking.as_mut() else {
                    writeln!(log, "invalid: no {which} is needed now").unwrap();
                    out.write_all(
                        format!("ERROR: no {which} is currently needed at this time\r\n")
                            .as_bytes(),
                    )
                    .unwrap();
                    continue;
                };
                if *kind != "Auth" {
                    writeln!(log, "invalid: {which} of type '{kind}'").unwrap();
                    out.write_all(
                        format!(
                            "ERROR: {which} of type '{kind}' entered, but we need one of type 'Auth'\r\n"
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                    continue;
                }
                if *which == "username" {
                    login.0 = given.to_string();
                } else {
                    login.1 = given.to_string();
                }
                out.write_all(
                    format!("SUCCESS: 'Auth' {which} entered, but not yet verified\r\n").as_bytes(),
                )
                .unwrap();
                if login.0.is_empty() || login.1.is_empty() {
                    continue;
                }
                let (username, password) = asking.take().unwrap();
                match scrv1(&password) {
                    Ok((password, response)) => {
                        writeln!(
                            log,
                            "login: username={username:?} password={password:?} response={response:?}"
                        )
                        .unwrap();
                        out.write_all(
                            b">STATE:1,AUTH,,,,,,\r\n>STATE:2,CONNECTED,SUCCESS,10.8.0.2,192.0.2.1,1194,,\r\n",
                        )
                        .unwrap();
                    }
                    Err(why) => {
                        writeln!(log, "invalid: {why}").unwrap();
                        out.write_all(b">PASSWORD:Verification Failed: 'Auth'\r\n")
                            .unwrap();
                    }
                }
            }
            ["signal", "SIGTERM"] => {
                out.write_all(b"SUCCESS: signal SIGTERM thrown\r\n")
                    .unwrap();
                if asking.is_some() {
                    out.write_all(b">FATAL:ERROR: could not read Auth username/password/ok/string from management interface\r\n")
                        .unwrap();
                    std::process::exit(1);
                }
                out.write_all(b">STATE:3,EXITING,SIGTERM,,,,,\r\n").unwrap();
                return;
            }
            _ => {
                writeln!(log, "invalid: unknown command").unwrap();
                out.write_all(b"ERROR: unknown command, enter 'help' for more options\r\n")
                    .unwrap();
            }
        }
    }
}

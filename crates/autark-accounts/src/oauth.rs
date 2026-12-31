//! OAuth 2 for an app on your own computer (RFC 8252, 7636): the sign-in page opens in your browser, the
//! provider sends the browser back to a port on this computer with a code, and the code is traded for a refresh
//! token. PKCE keeps a stolen code useless. The client's secret, which Google issues to desktop apps, isn't
//! treated as secret by the provider either, but is kept in `accounts.toml` readable only by you.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::model::Client;

/// Where a provider's OAuth lives, and what to ask for.
pub struct Provider {
    pub auth_url: &'static str,
    pub token_url: &'static str,
    pub userinfo_url: &'static str,
    pub scopes: &'static [&'static str],
    /// Extra sign-in page parameters this provider wants.
    pub extra: &'static [(&'static str, &'static str)],
    /// The host the browser is sent back to (the port is picked at sign-in). Google takes the address;
    /// Microsoft's desktop-app guidance is `localhost`.
    pub redirect_host: &'static str,
    /// Where this provider's `id_token`s come from: its `iss` must start with this (a `/`-ended prefix) or
    /// be exactly it.
    pub issuer: &'static str,
}

pub const GOOGLE: Provider = Provider {
    auth_url: "https://accounts.google.com/o/oauth2/v2/auth",
    token_url: "https://oauth2.googleapis.com/token",
    userinfo_url: "https://openidconnect.googleapis.com/v1/userinfo",
    // Mail over IMAP and SMTP, contacts, and the address that signed in.
    scopes: &[
        "https://mail.google.com/",
        "https://www.googleapis.com/auth/carddav",
        "openid",
        "email",
    ],
    // Without these Google sends a refresh token only the first time an app is approved.
    extra: &[("access_type", "offline"), ("prompt", "consent")],
    redirect_host: "127.0.0.1",
    issuer: "https://accounts.google.com",
};

/// Outlook.com, Hotmail and Microsoft 365 mail, through the Microsoft identity platform v2.0 (`common`: work,
/// school and personal accounts). The access token is for Outlook's own resource, so the address that signed
/// in is read from the `id_token` (`openid`, `email`), not from a userinfo page.
pub const OUTLOOK: Provider = Provider {
    auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    userinfo_url: "",
    scopes: &[
        "https://outlook.office.com/IMAP.AccessAsUser.All",
        "https://outlook.office.com/SMTP.Send",
        "offline_access",
        "openid",
        "email",
    ],
    // `offline_access` is what gets the refresh token; nothing else is needed.
    extra: &[],
    redirect_host: "localhost",
    issuer: "https://login.microsoftonline.com/",
};

pub fn provider(name: &str) -> Result<&'static Provider, String> {
    match name {
        "google" => Ok(&GOOGLE),
        "outlook" => Ok(&OUTLOOK),
        other => Err(format!("OAuth sign-in isn't set up for “{other}”")),
    }
}

/// A fresh access token and when it stops working.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub token: String,
    pub expires_in: u64,
    /// The address the provider's `id_token` names, when it sent one.
    pub email: Option<String>,
}

/// Everything but the unreserved characters (RFC 3986).
const RESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn encode(text: &str) -> String {
    utf8_percent_encode(text, RESERVED).to_string()
}

fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn random_bytes(count: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0u8; count];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|err| format!("no randomness: {err}"))?;
    Ok(bytes)
}

/// A PKCE verifier and its challenge.
pub fn pkce() -> Result<(String, String), String> {
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes(48)?);
    let challenge = challenge(&verifier);
    Ok((verifier, challenge))
}

pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The page to open in the browser.
pub fn authorize_url(
    provider: &Provider,
    client: &Client,
    redirect: &str,
    state: &str,
    challenge: &str,
) -> String {
    let scope = provider.scopes.join(" ");
    let mut fields = vec![
        ("client_id", client.client_id.as_str()),
        ("redirect_uri", redirect),
        ("response_type", "code"),
        ("scope", &scope),
        ("state", state),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    fields.extend_from_slice(provider.extra);
    let query = form(&fields);
    format!("{}?{query}", provider.auth_url)
}

/// What the browser asked the local port for: `GET /?code=…&state=… HTTP/1.1`.
pub fn parse_redirect(request_line: &str) -> Result<(String, String), String> {
    let target = request_line
        .split_whitespace()
        .nth(1)
        .ok_or("the browser sent nothing readable")?;
    let query = target
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default();
    let mut code = None;
    let mut state = String::new();
    let mut error = None;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = percent_decode_str(&value.replace('+', " "))
            .decode_utf8_lossy()
            .into_owned();
        match key {
            "code" => code = Some(value),
            "state" => state = value,
            "error" => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(format!("the sign-in was refused: {error}"));
    }
    Ok((code.ok_or("the browser came back without a code")?, state))
}

/// Waits on `listener` for the redirect, answers the browser with a page saying to close the tab, and returns
/// the code if the state matches. Requests for anything else (a favicon) are answered and ignored.
pub fn wait_for_code(
    listener: &TcpListener,
    state: &str,
    timeout: Duration,
) -> Result<String, String> {
    listener
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    let end = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(result) = answer(stream, state) {
                    return result;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() > end {
                    return Err("the sign-in wasn't finished in time".to_owned());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

fn answer(mut stream: TcpStream, state: &str) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = [0u8; 4096];
    let read = stream.read(&mut request).ok()?;
    let first = String::from_utf8_lossy(&request[..read])
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    let page = |text: &str| {
        format!(
            "<!doctype html><meta charset=utf-8><title>Autark</title><body style=\"font:16px system-ui;margin:3em\"><p>{text}</p>"
        )
    };
    if !first.contains("code=") && !first.contains("error=") {
        let body = page("Waiting for the sign-in.");
        let _ = stream.write_all(format!("HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        return None;
    }
    let result = parse_redirect(&first).and_then(|(code, got)| {
        if got == state {
            Ok(code)
        } else {
            Err("the sign-in came back with the wrong state; try again".to_owned())
        }
    });
    let body = page(if result.is_ok() {
        "Signed in. You can close this tab."
    } else {
        "The sign-in didn't work. You can close this tab."
    });
    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
    Some(result)
}

/// The client's fields for the token page. A client with no secret (Microsoft's desktop apps have none; PKCE
/// stands in for it) sends none: an empty one is refused.
fn client_fields<'a>(client: &'a Client, fields: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut all = fields.to_vec();
    all.push(("client_id", &client.client_id));
    if !client.client_secret.is_empty() {
        all.push(("client_secret", &client.client_secret));
    }
    all
}

/// Why a new token was not had.
#[derive(Debug, PartialEq, Eq)]
pub enum Failed {
    /// `invalid_grant`: the provider no longer honours what was sent. For a refresh token, only signing in again helps.
    GrantRefused(String),
    /// Anything else, such as no network: it may work another time.
    Other(String),
}

impl Failed {
    /// What to say of it.
    pub fn why(self) -> String {
        match self {
            Failed::GrantRefused(why) | Failed::Other(why) => why,
        }
    }
}

impl From<String> for Failed {
    fn from(why: String) -> Self {
        Failed::Other(why)
    }
}

fn token_request(url: &str, fields: &[(&str, &str)]) -> Result<Value, Failed> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        // Unit tests answer on this computer, in the clear.
        .https_only(!cfg!(test))
        .build()
        .into();
    let response = agent
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form(fields))
        .map_err(|err| format!("{url}: {err}"))?;
    let status = response.status();
    let text = response
        .into_body()
        .read_to_string()
        .map_err(|err| format!("{url}: {err}"))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| format!("{url}: the answer isn't JSON ({status})"))?;
    if !status.is_success() {
        let why = value["error_description"]
            .as_str()
            .or(value["error"].as_str())
            .unwrap_or("refused");
        let why = format!("sign-in refused: {why}");
        return Err(match value["error"].as_str() {
            Some("invalid_grant") => Failed::GrantRefused(why),
            _ => Failed::Other(why),
        });
    }
    Ok(value)
}

/// Trades the code for tokens: the access token now and the refresh token to keep.
pub fn exchange(
    provider: &Provider,
    client: &Client,
    code: &str,
    redirect: &str,
    verifier: &str,
) -> Result<(Access, String), String> {
    let reply = token_request(
        provider.token_url,
        &client_fields(
            client,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect),
                ("code_verifier", verifier),
            ],
        ),
    )
    .map_err(Failed::why)?;
    let (access, refresh) = read_tokens(&reply, provider, client)?;
    let refresh = refresh.ok_or("the provider sent no refresh token; remove the app's access in your account settings and try again")?;
    Ok((access, refresh))
}

/// A new access token from the refresh token, and the new refresh token when the provider rotated it (Microsoft
/// does, and the old one then stops working: it has to be kept).
pub fn refresh(
    provider: &Provider,
    client: &Client,
    refresh_token: &str,
) -> Result<(Access, Option<String>), Failed> {
    let reply = token_request(
        provider.token_url,
        &client_fields(
            client,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ],
        ),
    )?;
    Ok(read_refreshed(&reply, provider, client, refresh_token)?)
}

/// What a refresh reply holds: the access token, and a refresh token only if it is a different one.
fn read_refreshed(
    reply: &Value,
    provider: &Provider,
    client: &Client,
    old: &str,
) -> Result<(Access, Option<String>), String> {
    let (access, new) = read_tokens(reply, provider, client)?;
    Ok((access, new.filter(|new| !new.is_empty() && new != old)))
}

fn read_tokens(
    reply: &Value,
    provider: &Provider,
    client: &Client,
) -> Result<(Access, Option<String>), String> {
    let token = reply["access_token"]
        .as_str()
        .ok_or("the provider sent no access token")?
        .to_owned();
    let expires_in = reply["expires_in"].as_u64().unwrap_or(3600);
    let email = reply["id_token"]
        .as_str()
        .and_then(|id_token| email_in_id_token(id_token, &client.client_id, provider.issuer));
    Ok((
        Access {
            token,
            expires_in,
            email,
        },
        reply["refresh_token"].as_str().map(str::to_owned),
    ))
}

/// The address an `id_token` names (`email`, else `preferred_username`), if the token is for this app
/// (`aud` is `audience`, the client id) and from this provider (`iss` is `issuer`: see
/// [`Provider::issuer`]) and the address is a plausible one. The token came straight from the provider's token
/// page over TLS, so its signature is not checked (OpenID Connect Core 3.1.3.7); anything else about it that
/// does not fit gives `None`, and the caller asks the provider another way or refuses.
fn email_in_id_token(id_token: &str, audience: &str, issuer: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let from_issuer = claims["iss"].as_str().is_some_and(|iss| {
        iss.starts_with(issuer) && (issuer.ends_with('/') || iss.len() == issuer.len())
    });
    let for_us = !audience.is_empty()
        && match &claims["aud"] {
            Value::String(aud) => aud == audience,
            Value::Array(list) => list.iter().any(|aud| aud.as_str() == Some(audience)),
            _ => false,
        };
    if !from_issuer || !for_us {
        return None;
    }
    ["email", "preferred_username"]
        .iter()
        .filter_map(|key| claims[key].as_str())
        .find(|address| crate::model::valid_email(address))
        .map(str::to_owned)
}

/// The address that signed in.
pub fn email_of(provider: &Provider, access: &str) -> Result<String, String> {
    if provider.userinfo_url.is_empty() {
        return Err("the provider didn't say which address signed in".to_owned());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .https_only(true)
        .build()
        .into();
    let response = agent
        .get(provider.userinfo_url)
        .header("Authorization", format!("Bearer {access}"))
        .call()
        .map_err(|err| format!("{}: {err}", provider.userinfo_url))?;
    let text = response
        .into_body()
        .read_to_string()
        .map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| "the provider's answer about you isn't JSON".to_owned())?;
    value["email"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "the provider didn't say which address signed in".to_owned())
}

/// Where the provider sends the browser back to: the local port the sign-in listens on, under the host the
/// provider wants. The listener is on 127.0.0.1; a browser that tries `localhost` as `::1` first falls back to it.
pub fn redirect_uri(provider: &Provider, port: u16) -> String {
    format!("http://{}:{port}", provider.redirect_host)
}

/// The whole sign-in: opens the browser, waits, and returns the first access token and the refresh token.
/// `open` shows the URL to the user (the caller decides how).
pub fn sign_in(
    provider: &Provider,
    client: &Client,
    open: impl FnOnce(&str),
) -> Result<(Access, String), String> {
    if client.client_id.is_empty() {
        return Err(
            "no OAuth client is set up: add client_id to this provider's section of accounts.toml \
             (client_secret too, where the provider issues one; Microsoft's desktop apps have none)"
                .to_owned(),
        );
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|err| format!("no port to listen on: {err}"))?;
    let redirect = redirect_uri(
        provider,
        listener.local_addr().map_err(|err| err.to_string())?.port(),
    );
    let (verifier, challenge) = pkce()?;
    let state = URL_SAFE_NO_PAD.encode(random_bytes(18)?);
    open(&authorize_url(
        provider, client, &redirect, &state, &challenge,
    ));
    let code = wait_for_code(&listener, &state, Duration::from_secs(300))?;
    exchange(provider, client, &code, &redirect, &verifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pkce_example_from_the_rfc() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (verifier, challenge_text) = pkce().unwrap();
        assert!(verifier.len() >= 43 && challenge(&verifier) == challenge_text);
    }

    #[test]
    fn the_sign_in_url_asks_for_what_it_needs() {
        let client = Client {
            client_id: "id 1".into(),
            client_secret: "s".into(),
        };
        let url = authorize_url(&GOOGLE, &client, "http://127.0.0.1:5000", "st", "ch");
        // The whole page address, so a change to it is a decision and not an accident.
        assert_eq!(
            url,
            "https://accounts.google.com/o/oauth2/v2/auth?client_id=id%201\
             &redirect_uri=http%3A%2F%2F127.0.0.1%3A5000&response_type=code\
             &scope=https%3A%2F%2Fmail.google.com%2F%20https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcarddav%20openid%20email\
             &state=st&code_challenge=ch&code_challenge_method=S256&access_type=offline&prompt=consent"
        );
        assert_eq!(redirect_uri(&GOOGLE, 5000), "http://127.0.0.1:5000");
    }

    #[test]
    fn outlook_signs_in_at_microsofts_v2_pages_with_its_mail_scopes() {
        let provider = provider("outlook").unwrap();
        assert_eq!(
            provider.auth_url,
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
        );
        assert_eq!(
            provider.token_url,
            "https://login.microsoftonline.com/common/oauth2/v2.0/token"
        );
        let client = Client {
            client_id: "app-1".into(),
            client_secret: String::new(),
        };
        let url = authorize_url(provider, &client, "http://127.0.0.1:5000", "st", "ch");
        assert!(url.starts_with(&format!("{}?client_id=app-1&", provider.auth_url)));
        for needle in [
            "code_challenge_method=S256",
            "https%3A%2F%2Foutlook.office.com%2FIMAP.AccessAsUser.All",
            "https%3A%2F%2Foutlook.office.com%2FSMTP.Send",
            "offline_access",
            "openid",
        ] {
            assert!(url.contains(needle), "{needle} missing from {url}");
        }
        // Google's parameters are not Microsoft's.
        assert!(
            !url.contains("access_type") && !url.contains("prompt="),
            "{url}"
        );
        // Microsoft's desktop-app guidance: `localhost`.
        assert_eq!(redirect_uri(provider, 5000), "http://localhost:5000");
        let sent = authorize_url(provider, &client, &redirect_uri(provider, 5000), "st", "ch");
        assert!(
            sent.contains("redirect_uri=http%3A%2F%2Flocalhost%3A5000"),
            "{sent}"
        );
    }

    #[test]
    fn a_client_without_a_secret_sends_none() {
        let public = Client {
            client_id: "app".into(),
            client_secret: String::new(),
        };
        let with = client_fields(&public, &[("grant_type", "refresh_token")]);
        assert!(with.contains(&("client_id", "app")));
        assert!(with.iter().all(|(key, _)| *key != "client_secret"));
        let private = Client {
            client_id: "app".into(),
            client_secret: "s".into(),
        };
        assert!(client_fields(&private, &[]).contains(&("client_secret", "s")));
    }

    /// An unsigned `id_token` with these claims.
    fn id_token(claims: &str) -> String {
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims))
    }

    const MS_ISSUER: &str = "https://login.microsoftonline.com/";

    fn ms_claims(extra: &str) -> String {
        format!(
            r#"{{"iss":"https://login.microsoftonline.com/9188040d/v2.0","aud":"app-1",{extra}}}"#
        )
    }

    #[test]
    fn the_address_comes_from_the_id_token() {
        let client = Client {
            client_id: "app-1".into(),
            client_secret: String::new(),
        };
        let with_email = serde_json::json!({
            "access_token": "at",
            "id_token": id_token(&ms_claims(r#""email":"ada@outlook.com","preferred_username":"x@y.z""#)),
        });
        assert_eq!(
            read_tokens(&with_email, &OUTLOOK, &client)
                .unwrap()
                .0
                .email
                .as_deref(),
            Some("ada@outlook.com")
        );
        let from = |claims: String| email_in_id_token(&id_token(&claims), "app-1", MS_ISSUER);
        assert_eq!(
            from(ms_claims(r#""preferred_username":"ada@contoso.com""#)).as_deref(),
            Some("ada@contoso.com")
        );
        // A user id that is not an address is no address.
        assert_eq!(from(ms_claims(r#""preferred_username":"ada""#)), None);
        assert_eq!(email_in_id_token("not a token", "app-1", MS_ISSUER), None);
        let no_id_token = serde_json::json!({"access_token": "at"});
        assert_eq!(
            read_tokens(&no_id_token, &OUTLOOK, &client)
                .unwrap()
                .0
                .email,
            None
        );
        assert!(email_of(&OUTLOOK, "t").is_err());
    }

    #[test]
    fn an_id_token_for_another_app_or_from_another_issuer_names_no_one() {
        let ok = ms_claims(r#""email":"ada@outlook.com""#);
        assert!(email_in_id_token(&id_token(&ok), "app-1", MS_ISSUER).is_some());
        // Another app's token.
        assert_eq!(email_in_id_token(&id_token(&ok), "app-2", MS_ISSUER), None);
        assert_eq!(email_in_id_token(&id_token(&ok), "", MS_ISSUER), None);
        let no_aud =
            r#"{"iss":"https://login.microsoftonline.com/t/v2.0","email":"ada@outlook.com"}"#;
        assert_eq!(
            email_in_id_token(&id_token(no_aud), "app-1", MS_ISSUER),
            None
        );
        // aud may be a list.
        let list = r#"{"iss":"https://login.microsoftonline.com/t/v2.0","aud":["x","app-1"],"email":"ada@outlook.com"}"#;
        assert!(email_in_id_token(&id_token(list), "app-1", MS_ISSUER).is_some());
        // Another issuer, including one that only starts like Microsoft's.
        for iss in [
            "https://accounts.google.com",
            "https://login.microsoftonline.com.evil.example/t/v2.0",
            "http://login.microsoftonline.com/t/v2.0",
        ] {
            let claims = format!(r#"{{"iss":"{iss}","aud":"app-1","email":"ada@outlook.com"}}"#);
            assert_eq!(
                email_in_id_token(&id_token(&claims), "app-1", MS_ISSUER),
                None,
                "{iss}"
            );
        }
        // Google's issuer is the exact address, not a prefix.
        let google = |iss: &str| {
            let claims = format!(r#"{{"iss":"{iss}","aud":"app-1","email":"ada@gmail.com"}}"#);
            email_in_id_token(&id_token(&claims), "app-1", GOOGLE.issuer)
        };
        assert!(google("https://accounts.google.com").is_some());
        assert_eq!(google("https://accounts.google.com.evil.example"), None);
    }

    #[test]
    fn an_address_with_control_characters_or_too_long_is_refused() {
        let named = |address: &str| {
            let claims = serde_json::json!({
                "iss": "https://login.microsoftonline.com/t/v2.0",
                "aud": "app-1",
                "email": address,
            })
            .to_string();
            email_in_id_token(&id_token(&claims), "app-1", MS_ISSUER)
        };
        for address in [
            "ada\x00@outlook.com",
            "ada\n@outlook.com",
            "ada\x1b[2J@outlook.com",
        ] {
            assert_eq!(named(address), None, "{address:?}");
        }
        let long = format!("{}@outlook.com", "a".repeat(250));
        assert!(long.len() > 254);
        assert_eq!(named(&long), None);
        // 254 is the most an address can be.
        let longest = format!("{}@x.org", "a".repeat(254 - 6));
        assert_eq!(longest.len(), 254);
        assert_eq!(named(&longest), Some(longest));
    }

    #[test]
    fn a_rotated_refresh_token_is_handed_back_and_the_same_one_is_not() {
        let client = Client {
            client_id: "app-1".into(),
            client_secret: String::new(),
        };
        let rotated =
            serde_json::json!({"access_token": "at2", "expires_in": 3600, "refresh_token": "new"});
        let (access, kept) = read_refreshed(&rotated, &OUTLOOK, &client, "old").unwrap();
        assert_eq!(
            (access.token.as_str(), kept.as_deref()),
            ("at2", Some("new"))
        );
        // Google keeps the refresh token; a reply that repeats it, or has none, changes nothing.
        let same = serde_json::json!({"access_token": "at2", "refresh_token": "old"});
        assert_eq!(
            read_refreshed(&same, &OUTLOOK, &client, "old").unwrap().1,
            None
        );
        let none = serde_json::json!({"access_token": "at2"});
        assert_eq!(
            read_refreshed(&none, &OUTLOOK, &client, "old").unwrap().1,
            None
        );
        let empty = serde_json::json!({"access_token": "at2", "refresh_token": ""});
        assert_eq!(
            read_refreshed(&empty, &OUTLOOK, &client, "old").unwrap().1,
            None
        );
        assert!(read_refreshed(&serde_json::json!({}), &OUTLOOK, &client, "old").is_err());
    }

    #[test]
    fn redirects_are_read() {
        assert_eq!(
            parse_redirect("GET /?code=4%2Fabc&state=xyz&scope=a+b HTTP/1.1").unwrap(),
            ("4/abc".to_owned(), "xyz".to_owned())
        );
        assert!(
            parse_redirect("GET /?error=access_denied&state=x HTTP/1.1")
                .unwrap_err()
                .contains("access_denied")
        );
        assert!(parse_redirect("GET / HTTP/1.1").is_err());
    }

    #[test]
    fn the_local_port_hands_over_the_code_only_with_the_right_state() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let browser = std::thread::spawn(move || {
            for path in [
                "/favicon.ico",
                "/?code=wrong&state=nope",
                "/?code=right&state=good",
            ] {
                let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                stream
                    .write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                    .unwrap();
                let mut reply = String::new();
                let _ = stream.read_to_string(&mut reply);
            }
        });
        // The wrong state ends the wait with an error, as it must: the code is not trusted.
        assert!(
            wait_for_code(&listener, "good", Duration::from_secs(5))
                .unwrap_err()
                .contains("wrong state")
        );
        assert_eq!(
            wait_for_code(&listener, "good", Duration::from_secs(5)).unwrap(),
            "right"
        );
        browser.join().unwrap();
    }

    #[test]
    fn tokens_are_read_from_replies() {
        let reply =
            serde_json::json!({ "access_token": "at", "expires_in": 3599, "refresh_token": "rt" });
        let client = Client::default();
        assert_eq!(
            read_tokens(&reply, &GOOGLE, &client).unwrap(),
            (
                Access {
                    token: "at".into(),
                    expires_in: 3599,
                    email: None
                },
                Some("rt".to_owned())
            )
        );
        assert!(read_tokens(&serde_json::json!({}), &GOOGLE, &client).is_err());
        let refused = sign_in(&OUTLOOK, &Client::default(), |_| {}).unwrap_err();
        assert!(
            refused.contains("client_id") && refused.contains("Microsoft"),
            "{refused}"
        );
    }
}

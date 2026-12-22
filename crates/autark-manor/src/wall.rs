//! What is asked of the wall: `GET` alone, so nothing there is changed.

use std::time::Duration;

use serde_json::Value;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

use crate::model::Summary;
use crate::old;

#[derive(Debug)]
pub enum Failure {
    /// No answer, or the wall is in trouble.
    Offline(String),
    /// The token is wrong or missing.
    Refused,
    /// An answer that isn't a summary.
    Bad(String),
}

/// The most of a reply that is read.
const LIMIT: u64 = 1 << 20;

const SUMMARY: &str = "/manor/summary";

const NEEDS_UPDATING: &str = "the manor has no /manor/summary: its server needs updating";

/// Who may have signed the wall's certificate: the public roots, and whatever this computer trusts besides (a
/// private CA added to it). Read at each request, so one added later needs no restart. `SSL_CERT_FILE` and
/// `SSL_CERT_DIR`, when set, stand in for the computer's store.
fn roots() -> RootCerts {
    let system = rustls_native_certs::load_native_certs();
    for err in &system.errors {
        eprintln!("manor: the system's certificates: {err}");
    }
    let certificates: Vec<Certificate<'static>> = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .chain(&system.certs)
        .map(|der| Certificate::from_der(der).to_owned())
        .collect();
    RootCerts::new_with_certs(&certificates)
}

/// What a read gave.
pub struct Reading {
    pub summary: Summary,
    /// Made from the old pages: the wall has no `/manor/summary`, or it was not asked for it.
    pub old: bool,
    /// Why each old page failed, in the order of `old::PAGES`; none for one that was read.
    pub failures: [Option<Failure>; 5],
}

/// The wall's summary. A wall that has no `/manor/summary` yet (404) has it made from its old pages, as has one not
/// asked for it (`ask_summary` off): there a page that fails keeps what it gave in `last`. No redirect is followed: the token goes to the manor's address and nowhere else.
pub fn fetch(
    address: &str,
    token: Option<&str>,
    timeout: Duration,
    https_only: bool,
    ask_summary: bool,
    last: Option<&Summary>,
) -> Result<Reading, Failure> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .https_only(https_only)
        .tls_config(TlsConfig::builder().root_certs(roots()).build())
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into();
    let wall = Wall {
        agent,
        address,
        token,
        timeout,
    };
    if ask_summary && let Some(body) = wall.get(SUMMARY)? {
        let summary = Summary::from_wall(&body).map_err(Failure::Bad)?;
        return Ok(Reading {
            summary,
            old: false,
            failures: Default::default(),
        });
    }
    wall.old_pages(last)
}

struct Wall<'a> {
    agent: ureq::Agent,
    address: &'a str,
    token: Option<&'a str>,
    timeout: Duration,
}

impl Wall<'_> {
    /// The body of `GET <address><path>`; none for a 404.
    fn get(&self, path: &str) -> Result<Option<String>, Failure> {
        let mut request = self
            .agent
            .get(format!("{}{path}", self.address))
            .header("Accept", "application/json");
        if let Some(token) = self.token {
            request = request.header("X-Wall-Token", token);
        }
        // A board nobody asked for lately takes seconds, and the summary is made from it: the wall itself gives its
        // read of it 25 s.
        if path == old::BOARD || path == SUMMARY {
            let longer = self.timeout * 3;
            request = request.config().timeout_global(Some(longer)).build();
        }
        let no_answer =
            |err: ureq::Error| Failure::Offline(format!("the manor didn't answer: {err}"));
        let response = request.call().map_err(no_answer)?;
        match response.status().as_u16() {
            200 => {}
            401 | 403 => return Err(Failure::Refused),
            404 => return Ok(None),
            status @ 500.. => {
                return Err(Failure::Offline(format!("the manor answered {status}")));
            }
            status => return Err(Failure::Bad(format!("the manor answered {status}"))),
        }
        response
            .into_body()
            .with_config()
            .limit(LIMIT)
            .read_to_string()
            .map(Some)
            .map_err(|err| match err {
                ureq::Error::BodyExceedsLimit(_) => {
                    Failure::Bad("the manor's reply is too long".to_owned())
                }
                err => no_answer(err),
            })
    }

    fn page(&self, path: &str) -> Result<Value, Failure> {
        let body = self
            .get(path)?
            .ok_or_else(|| Failure::Bad(NEEDS_UPDATING.to_owned()))?;
        let page: Value = serde_json::from_str(&body)
            .map_err(|_| Failure::Bad("the reply isn't JSON".to_owned()))?;
        // The wall couldn't make it: its board, when alfred doesn't answer.
        if old::said(&page["error"]) {
            return Err(Failure::Offline(
                "the manor answered with an error".to_owned(),
            ));
        }
        Ok(page)
    }

    /// The summary made from the old pages. A page that fails leaves its tiles as `last` had them, marked stale; only
    /// when all of them fail is it the read that failed.
    fn old_pages(&self, last: Option<&Summary>) -> Result<Reading, Failure> {
        // Together, so a slow or silent wall costs one timeout and not one for each page.
        let replies = std::thread::scope(|scope| {
            old::PAGES
                .map(|path| scope.spawn(move || self.page(path)))
                .map(|read| read.join().expect("reading a page"))
        });
        if replies.iter().all(Result::is_err)
            && let [Err(failure), ..] = replies
        {
            return Err(failure);
        }
        let mut failures: [Option<Failure>; 5] = Default::default();
        let mut pages: [Option<Value>; 5] = Default::default();
        for ((reply, page), failure) in replies.into_iter().zip(&mut pages).zip(&mut failures) {
            match reply {
                Ok(read) => *page = Some(read),
                Err(why) => *failure = Some(why),
            }
        }
        let now = chrono::Local::now().fixed_offset();
        let mut summary = old::summary(pages, now);
        if let Some(last) = last {
            let failed = failures.each_ref().map(Option::is_some);
            old::keep(&mut summary, last, failed, now);
        }
        Ok(Reading {
            summary,
            old: true,
            failures,
        })
    }
}

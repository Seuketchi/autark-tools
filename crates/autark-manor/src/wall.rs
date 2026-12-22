//! The one request made of the wall.

use std::time::Duration;

use ureq::tls::{Certificate, RootCerts, TlsConfig};

use crate::model::Summary;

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

/// `GET <address>/manor/summary`, following no redirect: the token goes to the manor's address and nowhere else.
pub fn fetch(
    address: &str,
    token: Option<&str>,
    timeout: Duration,
    https_only: bool,
) -> Result<Summary, Failure> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .https_only(https_only)
        .tls_config(TlsConfig::builder().root_certs(roots()).build())
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into();
    let mut request = agent
        .get(format!("{address}/manor/summary"))
        .header("Accept", "application/json");
    if let Some(token) = token {
        request = request.header("X-Wall-Token", token);
    }
    let no_answer = |err: ureq::Error| Failure::Offline(format!("the manor didn't answer: {err}"));
    let response = request.call().map_err(no_answer)?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(Failure::Refused),
        404 => {
            return Err(Failure::Bad(
                "the manor has no /manor/summary: its server needs updating".to_owned(),
            ));
        }
        status @ 500.. => {
            return Err(Failure::Offline(format!("the manor answered {status}")));
        }
        status => return Err(Failure::Bad(format!("the manor answered {status}"))),
    }
    let body = response
        .into_body()
        .with_config()
        .limit(LIMIT)
        .read_to_string()
        .map_err(|err| match err {
            ureq::Error::BodyExceedsLimit(_) => {
                Failure::Bad("the manor's reply is too long".to_owned())
            }
            err => no_answer(err),
        })?;
    Summary::from_wall(&body).map_err(Failure::Bad)
}

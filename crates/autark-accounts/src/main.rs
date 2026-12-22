//! `autark-accounts`: the accounts service (`org.autark.Accounts1`), and a small command line for it:
//! `autark-accounts list`, `add-google`, `add-outlook`, `add-manor <https-address>` (the token, if it asks for one, from
//! `AUTARK_ACCOUNT_TOKEN` when set, else typed unseen or the first line on standard input; empty for none), `unlock` (asks the keyring to unlock, with its own prompt), `add <provider> <email> [json]` (the password from
//! `AUTARK_ACCOUNT_PASSWORD`, else the first line on standard input; `json` overrides servers: `{"carddav":"https://…"}`), `remove <id>`.

use std::io::{BufRead, IsTerminal};

use autark_accounts::client::AccountsProxy;
use autark_accounts::{model, server};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = if args.is_empty() || args == ["daemon"] {
        serve()
    } else {
        async_io::block_on(command(&args))
    };
    if let Err(err) = result {
        eprintln!("accounts: {err}");
        std::process::exit(1);
    }
}

fn serve() -> Result<(), String> {
    async_io::block_on(async {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.Accounts1")
            .serve_at(server::PATH, server::Accounts::new())
            .build()
            .await
            .map_err(|err| err.to_string())?;
        std::future::pending::<()>().await;
        Ok(())
    })
}

/// A secret, never taken from the command line: the variable `name`, else the first line on standard input.
fn secret(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(secret) if !secret.is_empty() => Ok(secret),
        _ => Ok(std::io::stdin().lock().lines().next().transpose().map_err(|err| err.to_string())?.unwrap_or_default()),
    }
}

/// A manor's token: `AUTARK_ACCOUNT_TOKEN` when it is set (empty for none), else asked for on a terminal without
/// showing it, or the first line piped in.
fn manor_token() -> Result<String, String> {
    const NAME: &str = "AUTARK_ACCOUNT_TOKEN";
    if let Some(token) = std::env::var_os(NAME) {
        return token.into_string().map_err(|_| format!("{NAME} isn't text"));
    }
    if !std::io::stdin().is_terminal() {
        return secret(NAME);
    }
    let echo = |mode: &str| std::process::Command::new("stty").arg(mode).status().is_ok_and(|status| status.success());
    if !echo("-echo") {
        return Err(format!("can't hide what you type: set {NAME}, or pipe the token in"));
    }
    eprint!("Token (empty for none): ");
    let token = secret(NAME);
    echo("echo");
    eprintln!();
    token
}

async fn command(args: &[String]) -> Result<(), String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|err| format!("the session bus: {err}"))?;
    let accounts = AccountsProxy::new(&connection)
        .await
        .map_err(|err| err.to_string())?;
    let said = |err: zbus::Error| err.to_string();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["list"] => {
            let list: Vec<model::Account> = serde_json::from_str(&accounts.list().await.map_err(said)?).map_err(|err| err.to_string())?;
            if list.is_empty() {
                println!("No accounts yet. Try: autark-accounts add-google");
            }
            for account in list {
                if account.is_manor() {
                    println!("{}\t{}\t{}", account.id, account.provider, account.url);
                    continue;
                }
                println!("{}\t{}\t{}\t{}", account.id, account.provider, account.email, if account.has_mail() { "mail" } else { "" });
            }
        }
        ["add-google"] => println!("{}", accounts.add_oauth("google").await.map_err(said)?),
        ["add-outlook"] => println!("{}", accounts.add_oauth("outlook").await.map_err(said)?),
        ["unlock"] => accounts.unlock().await.map_err(said)?,
        ["add", provider, email, rest @ ..] => {
            let password = secret("AUTARK_ACCOUNT_PASSWORD")?;
            println!("{}", accounts.add_password(provider, email, password.trim_end(), rest.first().copied().unwrap_or_default()).await.map_err(said)?);
        }
        ["add-manor", address] => println!("{}", accounts.add_manor(address, &manor_token()?).await.map_err(said)?),
        ["remove", id] => accounts.remove(id).await.map_err(said)?,
        _ => return Err("usage: autark-accounts [daemon | list | add-google | add-outlook | add-manor <https-address> | unlock | add <provider> <email> [json] | remove <id>]".to_owned()),
    }
    Ok(())
}

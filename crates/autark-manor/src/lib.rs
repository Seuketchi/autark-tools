//! Manor: what the home wall shows, for Autark's widgets (`org.autark.Manor1`). Read-only: it asks the wall with
//! `GET` alone and changes nothing there.
//!
//! It asks for `/manor/summary`. A wall whose server has none yet (404) is read from pages it does have (`/alfred`,
//! `/kitchen/plan`, `/fridge/summary` and `/plug/history`), and asked for its summary again every half hour. Of those
//! replies only what a tile shows is taken: the board also carries money and logs, which are dropped as they are read.
//! A page that fails leaves its tiles as they were last read, and the summary says it is stale.
//!
//! The wall's address and token are a `manor` account of `autark-accounts`, which hands the token to the program
//! called `autark-manor` and no other. The wall is asked only while somebody is watching. What it last said is
//! kept in `$XDG_STATE_HOME/autark/manor.json`, readable only by you; the summary carries no money or approvals,
//! and anything else the wall sends is dropped.
//!
//! The session bus is the only fence around what was read: any program in your session can call `Snapshot()`,
//! hear `Changed` (calendar titles, chores and groceries among them) and call `Test()`. Accepted for v1: it
//! stays in your session and holds no money.
//!
//! The wall is asked over HTTPS alone, its certificate checked against the public roots and the ones this
//! computer trusts, so a wall with a private CA works once that CA is added to the system.
//!
//! A widget uses [`client::ManorProxy`]: `watch()` while it is shown, `snapshot()` once, then the `changed`
//! signal, and `unwatch()` when hidden. Both give a [`model::Snapshot`] as JSON. Settings calls `test()` to try an
//! address and token before it makes an account of them.

mod cache;
pub mod client;
pub mod model;
mod old;
pub mod service;
mod wall;

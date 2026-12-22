//! Manor: what the home wall shows, for Autark's widgets (`org.autark.Manor1`). Read-only: it asks the wall for
//! `GET /manor/summary` and changes nothing there.
//!
//! The wall's address and token are a `manor` account of `autark-accounts`, which hands the token to the program
//! called `autark-manor` and no other. The wall is asked only while somebody is watching. What it last said is
//! kept in `$XDG_STATE_HOME/autark/manor.json`, readable only by you; the summary carries no money or approvals,
//! and anything else the wall sends is dropped.
//!
//! A widget uses [`client::ManorProxy`]: `watch()` while it is shown, `snapshot()` once, then the `changed`
//! signal, and `unwatch()` when hidden. Both give a [`model::Snapshot`] as JSON. Settings calls `test()` to try an
//! address and token before it makes an account of them.

mod cache;
pub mod client;
pub mod model;
pub mod service;
mod wall;

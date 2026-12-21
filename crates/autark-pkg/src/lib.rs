//! The recipe reader, which the `autark-pkg` command (`main.rs`, the `cli` feature) and Settings both use. This part
//! needs no other crate, so Settings and its root helper link a parser and nothing that downloads or unpacks.

pub mod error;
pub mod recipe;

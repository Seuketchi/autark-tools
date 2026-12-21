//! Free up space: the user-side AUTO tier, driven by reclaim.d/*.toml.
//!
//! This deletes the owner's files, so it is built to say no:
//!
//! - [`never`]: what is never deleted (the home folder itself, Documents and the other user folders, keys, keyrings,
//!   password stores, git repositories), whatever a contract says.
//! - [`fsx`]: deleting through directory file descriptors with `unlinkat`, never following a link, so a link swapped
//!   in during a run cannot redirect a delete.
//! - [`contract`]: `reclaim.d/*.toml`, which names the places worth looking at.
//! - [`plan`]: what those places offer, in the AUTO tier (what the timer may delete) and the ASK tier.
//! - [`run`]: deleting, with every check made again, a dry run by default, a confirm for each ASK item, and a log.
//! - Nothing here runs as root, and nothing is outside the home folder.

pub mod contract;
pub mod fsx;
pub mod never;
pub mod plan;
pub mod run;

#[cfg(test)]
mod scenarios;

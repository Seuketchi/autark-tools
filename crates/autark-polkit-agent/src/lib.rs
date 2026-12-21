//! The session's polkit authentication agent, below its window: the conversation with polkit's setuid helper
//! (`helper`), one authentication with its retries (`auth`), and the D-Bus side polkitd talks to (`agent`). The
//! dialog is in the binary (`main.rs`, `dialog.rs`). See docs/polkit-agent.md.

pub mod agent;
pub mod auth;
pub mod helper;

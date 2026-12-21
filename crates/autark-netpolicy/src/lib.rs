//! Per-app outbound network policy: an nft verdict map keyed by cgroup on the app scopes.
//!
//! Every app that `autark_common::launch` starts is in its own scope, `app-autark-<id>-<random>.scope`, in its user's
//! `app.slice`. This daemon (`autark-netpolicy`, root, `org.autark.NetPolicy1`) adds its objects (all named `app_*`) to the
//! nft table `inet autark` (`data/autark-app.nft`), whose output hook looks up the socket's scope (`socket cgroupv2 level 5`) in a verdict map
//! and applies that scope's policy: allow, local network only, tailnet only or block (`policy`, read from
//! `/etc/autark/net.d`). The README has the whole story; the parts to know:
//!
//! - **Admit** ([`engine::Engine::admit`]) is what the launcher calls, with the scope held, before the app runs. Its
//!   reply means the scope's rules are loaded. The call is believed only after the caller's executable, the scope's
//!   spelling, the process's cgroup (it has to be that scope, in the caller's own `app.slice`) and its owner are
//!   checked ([`cgroup`]).
//! - **Fail closed.** A scope in an `app.slice` that was not admitted falls to the chain `app_unadmitted`, which drops.
//!   This covers only the `app.slice`s the daemon has seen; see the README.
//! - **Ask on first connect.** An app with no policy is admitted to its own `app_ask_<tag>` chain, which logs the first
//!   packets to nflog ([`nflog`]) and drops them; the daemon shows a notice ([`notice`]): Allow, Local only or Block.
//!   The answer is saved in `00-asked.toml`. A notice that is closed, dismissed or ignored saves nothing.
//! - **When the daemon is not running**, the table stays and nothing opens it: admitted apps keep their verdict and
//!   `app-autark-*` scopes that were never admitted stay dropped. Only sockets under a user's `app.slice` are looked
//!   at, so the session, services and ssh are untouched. Recover with `systemctl restart autark-netpolicy` or, as
//!   root, `nft flush chain inet autark app_output` (never delete the table: it is the base firewall's too).

pub mod cgroup;
pub mod engine;
pub mod gate;
pub mod host;
pub mod nflog;
pub mod notice;
pub mod policy;
pub mod render;
pub mod runtime;

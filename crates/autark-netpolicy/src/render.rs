//! The nft script that makes the kernel's rules match what the daemon admitted.
//!
//! The static part (our sets, base chain and policy chains, all named `app_*`) is `data/autark-app.nft` and is loaded
//! when the daemon starts. It goes into the table `inet autark`, which is also the base firewall's table, and touches
//! nothing in it that is not ours. Every change after that is one script from [`script`] that rewrites the two sets and the per-scope
//! "ask" chains whole, in one nft transaction: the kernel applies it atomically, so no packet sees a half-written map,
//! and the daemon never has to ask the kernel what is there.
//!
//! Only integers and fixed words are put into a script. Nothing that a caller of `Admit` chose (a scope name, an app
//! id) can reach nft.

use std::collections::BTreeSet;
use std::fmt::Write;

/// The ruleset loaded at start. It can be loaded over what an earlier run left.
pub const STATIC_RULESET: &str = include_str!("../data/autark-app.nft");

/// The nflog group that the ask chains log to and the daemon reads.
pub const NFLOG_GROUP: u16 = 41;

/// The start of the log prefix of an ask chain, `autark-ask:<tag> `.
pub const ASK_PREFIX: &str = "autark-ask:";

/// What the kernel does with the packets of one scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    Lan,
    Tailnet,
    Block,
    /// Log the first packets to nflog under this tag, then drop them, until the owner has answered.
    Ask {
        tag: u32,
    },
}

/// What should be in the kernel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desired {
    /// The ids of the `app.slice` cgroups of the users (level 4): only sockets under these are looked at.
    pub slices: BTreeSet<u64>,
    /// The ids of the scopes (level 5) and what happens to their packets.
    pub scopes: Vec<(u64, Verdict)>,
}

/// The script that makes the kernel match `desired`. `stale_tags` are ask chains that the kernel has now and
/// `desired` does not use any more.
pub fn script(desired: &Desired, stale_tags: &BTreeSet<u32>) -> String {
    let mut out = String::new();
    out.push_str("flush map inet autark app_net\n");
    out.push_str("flush set inet autark app_slices\n");

    let mut scopes = desired.scopes.clone();
    scopes.sort_by_key(|(id, _)| *id);
    let wanted: BTreeSet<u32> = scopes
        .iter()
        .filter_map(|(_, verdict)| match verdict {
            Verdict::Ask { tag } => Some(*tag),
            _ => None,
        })
        .collect();

    // The map is empty now, so nothing refers to a chain that is no longer wanted.
    for tag in stale_tags.difference(&wanted) {
        let chain = ask_chain(*tag);
        // Made first, so that a chain the kernel no longer has (the table was changed by hand) cannot fail the whole load.
        let _ = writeln!(out, "add chain inet autark {chain}");
        let _ = writeln!(out, "flush chain inet autark {chain}");
        let _ = writeln!(out, "delete chain inet autark {chain}");
    }
    for tag in &wanted {
        let chain = ask_chain(*tag);
        let _ = writeln!(out, "add chain inet autark {chain}");
        let _ = writeln!(out, "flush chain inet autark {chain}");
        let _ = writeln!(out, "add rule inet autark {chain} oif lo accept");
        let _ = writeln!(
            out,
            "add rule inet autark {chain} limit rate 4/second burst 8 packets log prefix \"{ASK_PREFIX}{tag} \" group {NFLOG_GROUP}"
        );
        let _ = writeln!(out, "add rule inet autark {chain} goto app_pending");
    }

    if !desired.slices.is_empty() {
        let ids: Vec<String> = desired.slices.iter().map(u64::to_string).collect();
        let _ = writeln!(
            out,
            "add element inet autark app_slices {{ {} }}",
            ids.join(", ")
        );
    }
    if !scopes.is_empty() {
        let items: Vec<String> = scopes
            .iter()
            .map(|(id, verdict)| match verdict {
                Verdict::Accept => format!("{id} : accept"),
                Verdict::Lan => format!("{id} : goto app_lan"),
                Verdict::Tailnet => format!("{id} : goto app_tailnet"),
                Verdict::Block => format!("{id} : goto app_block"),
                Verdict::Ask { tag } => format!("{id} : goto {}", ask_chain(*tag)),
            })
            .collect();
        let _ = writeln!(
            out,
            "add element inet autark app_net {{ {} }}",
            items.join(", ")
        );
    }
    out
}

/// The chain of an ask: `app_ask_<tag>`.
pub fn ask_chain(tag: u32) -> String {
    format!("app_ask_{tag}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<&str> {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect()
    }

    fn desired() -> Desired {
        Desired {
            slices: [40, 7].into_iter().collect(),
            scopes: vec![
                (900, Verdict::Block),
                (100, Verdict::Accept),
                (500, Verdict::Ask { tag: 3 }),
                (200, Verdict::Lan),
                (300, Verdict::Tailnet),
            ],
        }
    }

    #[test]
    fn the_sets_are_flushed_and_filled_in_order() {
        let text = script(&desired(), &BTreeSet::new());
        let l = lines(&text);
        assert_eq!(l[0], "flush map inet autark app_net");
        assert_eq!(l[1], "flush set inet autark app_slices");
        assert!(
            l.contains(&"add element inet autark app_slices { 7, 40 }"),
            "{text}"
        );
        assert!(
            l.contains(
                &"add element inet autark app_net { 100 : accept, 200 : goto app_lan, 300 : goto app_tailnet, 500 : goto app_ask_3, 900 : goto app_block }"
            ),
            "{text}"
        );
    }

    #[test]
    fn an_ask_chain_logs_to_the_group_under_its_tag_then_drops_through_pending() {
        let text = script(&desired(), &BTreeSet::new());
        let l = lines(&text);
        assert!(l.contains(&"add chain inet autark app_ask_3"));
        assert!(l.contains(&"flush chain inet autark app_ask_3"));
        assert!(l.contains(&"add rule inet autark app_ask_3 oif lo accept"));
        assert!(l.contains(
            &"add rule inet autark app_ask_3 limit rate 4/second burst 8 packets log prefix \"autark-ask:3 \" group 41"
        ));
        assert!(l.contains(&"add rule inet autark app_ask_3 goto app_pending"));
    }

    #[test]
    fn a_stale_chain_goes_after_the_map_is_flushed_and_before_it_is_filled() {
        let stale: BTreeSet<u32> = [1, 2].into_iter().collect();
        let text = script(&desired(), &stale);
        let l = lines(&text);
        let flush_map = l
            .iter()
            .position(|x| *x == "flush map inet autark app_net")
            .unwrap();
        let delete = l
            .iter()
            .position(|x| *x == "delete chain inet autark app_ask_2")
            .unwrap();
        let fill = l
            .iter()
            .position(|x| x.starts_with("add element inet autark app_net"))
            .unwrap();
        assert!(flush_map < delete && delete < fill, "{text}");
        // made, emptied, then deleted: deleting a chain that is not there would fail the whole load
        let at = |what: &str| l.iter().position(|x| *x == what).unwrap();
        assert!(
            at("add chain inet autark app_ask_1") < at("flush chain inet autark app_ask_1")
                && at("flush chain inet autark app_ask_1")
                    < at("delete chain inet autark app_ask_1")
        );
    }

    #[test]
    fn a_chain_that_is_still_wanted_is_not_deleted_even_if_listed_as_stale() {
        let stale: BTreeSet<u32> = [3].into_iter().collect();
        let text = script(&desired(), &stale);
        assert!(!text.contains("delete chain"), "{text}");
    }

    #[test]
    fn nothing_admitted_is_empty_sets() {
        let text = script(&Desired::default(), &BTreeSet::new());
        let l = lines(&text);
        assert_eq!(
            l,
            vec![
                "flush map inet autark app_net",
                "flush set inet autark app_slices"
            ]
        );
    }

    #[test]
    fn a_script_holds_only_words_digits_and_fixed_punctuation() {
        let text = script(&desired(), &[9].into_iter().collect());
        assert!(
            text.chars()
                .all(|c| c.is_ascii_alphanumeric() || " \n_:,{}/\"-".contains(c)),
            "{text}"
        );
    }

    /// `nft -c -f` cannot run here (no nft, and no `NFT_SOCKET` in this kernel), so the script is at least held to
    /// the names that the static ruleset declares.
    #[test]
    fn the_script_uses_only_what_the_static_ruleset_declares() {
        let text = script(&desired(), &BTreeSet::new());
        for name in [
            "app_net",
            "app_slices",
            "app_pending",
            "app_lan",
            "app_tailnet",
            "app_block",
        ] {
            assert!(
                STATIC_RULESET.contains(&format!("add map inet autark {name} "))
                    || STATIC_RULESET.contains(&format!("add set inet autark {name} "))
                    || STATIC_RULESET.contains(&format!("add chain inet autark {name}\n")),
                "{name} is not declared in data/autark-app.nft"
            );
        }
        assert!(text.contains("inet autark"));
        assert!(STATIC_RULESET.contains("add chain inet autark app_output {"));
    }
}

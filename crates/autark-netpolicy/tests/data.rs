//! The files that ship with the daemon (`data/`) agree with each other and with the code. `nft -c -f` is the real check
//! of the ruleset and needs the M1.3 kernel; this is what can be held to without it.

use autark_common::launch::GATE_NAME;
use autark_netpolicy::gate::{PATH, SET_POLICY_ACTION};
use autark_netpolicy::policy::PolicySet;
use autark_netpolicy::render::{NFLOG_GROUP, STATIC_RULESET};

const UNIT: &str = include_str!("../data/autark-netpolicy.service");
const POLKIT_POLICY: &str = include_str!("../data/org.autark.netpolicy.policy");
const BUS_CONF: &str = include_str!("../data/org.autark.NetPolicy1.conf");
const EXAMPLE: &str = include_str!("../data/net.d/00-example.toml.example");

/// The rules of one chain of the static ruleset (`add rule inet autark <chain> <rule>`), the rule only.
fn chain(name: &str) -> Vec<String> {
    assert!(
        STATIC_RULESET.contains(&format!("add chain inet autark {name}")),
        "no chain {name}"
    );
    let prefix = format!("add rule inet autark {name} ");
    STATIC_RULESET
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix))
        .map(|rule| rule.trim().to_string())
        .collect()
}

/// `inet autark` is the table of the base firewall too (input drop, forward drop): the ruleset may add to it and
/// empty its own objects, and must not touch anything else.
#[test]
fn the_ruleset_touches_only_its_own_objects_of_the_shared_table() {
    let mut commands = 0;
    for line in STATIC_RULESET
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        commands += 1;
        let ok = line == "table inet autark"
            || (["add set", "add map", "add chain", "add rule", "flush chain"]
                .iter()
                .any(|verb| line.starts_with(&format!("{verb} inet autark app_"))));
        assert!(ok, "touches something that is not ours: {line}");
    }
    assert!(commands > 10);
    for forbidden in ["delete", "flush ruleset", "flush table", "destroy"] {
        assert!(
            !STATIC_RULESET
                .lines()
                .any(|l| !l.starts_with('#') && l.contains(forbidden)),
            "{forbidden}"
        );
    }
    // and the generated script is held to the same
    let text = autark_netpolicy::render::script(
        &autark_netpolicy::render::Desired {
            slices: [1].into(),
            scopes: vec![(2, autark_netpolicy::render::Verdict::Ask { tag: 3 })],
        },
        &[4].into(),
    );
    for line in text.lines() {
        assert!(line.contains("inet autark app_"), "{line}");
    }
}

#[test]
fn nothing_opens_the_table_when_the_daemon_stops() {
    // Fail closed: the table, with its drops, stays in the kernel while the daemon is down. Recovery is by hand.
    let commands: Vec<&str> = UNIT
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter(|line| line.contains("nft") || line.starts_with("ExecStopPost"))
        .collect();
    assert!(commands.is_empty(), "{commands:?}");
}

#[test]
fn the_unit_tells_how_to_recover() {
    assert!(UNIT.contains("systemctl restart autark-netpolicy"));
    // Not `delete table`: inet autark is also the base firewall's table.
    assert!(UNIT.contains("nft flush chain inet autark app_output"));
    assert!(!UNIT.contains("delete table"));
}

#[test]
fn only_the_chains_the_owner_chose_or_the_open_ones_drop() {
    // `drop` is only in the chain for scopes nobody admitted, the end of the ask chains, and the three policies. Never in
    // the base chain, so a socket outside a watched app.slice is never dropped.
    let mut dropping = Vec::new();
    for name in [
        "app_output",
        "app_scopes",
        "app_unadmitted",
        "app_pending",
        "app_lan",
        "app_tailnet",
        "app_block",
    ] {
        if chain(name).iter().any(|line| line.contains("drop")) {
            dropping.push(name);
        }
    }
    assert_eq!(
        dropping,
        vec![
            "app_unadmitted",
            "app_pending",
            "app_lan",
            "app_tailnet",
            "app_block"
        ]
    );
}

#[test]
fn an_unadmitted_scope_falls_to_the_chain_that_drops_it_and_the_base_chain_accepts() {
    assert_eq!(
        chain("app_scopes"),
        vec![
            "socket cgroupv2 level 5 vmap @app_net",
            "goto app_unadmitted"
        ]
    );
    assert!(STATIC_RULESET.contains("type filter hook output priority filter; policy accept;"));
    assert!(
        chain("app_output")
            .iter()
            .any(|line| line == "socket cgroupv2 level 4 @app_slices jump app_scopes")
    );
}

#[test]
fn every_policy_chain_lets_the_loopback_through_first() {
    for name in ["app_unadmitted", "app_lan", "app_tailnet", "app_block"] {
        assert_eq!(
            chain(name).first().map(String::as_str),
            Some("oif lo accept"),
            "{name}"
        );
    }
}

#[test]
fn the_ruleset_can_be_loaded_again_over_itself() {
    // It is loaded at every start of the daemon, over what the last run left: every chain it fills is made (so that
    // the flush cannot fail) and emptied before its rules are added.
    let code: String = STATIC_RULESET
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| format!("{line}\n"))
        .collect();
    for line in code.lines().filter(|l| l.starts_with("add rule")) {
        let chain = line.split_whitespace().nth(4).unwrap();
        let made = code
            .find(&format!("add chain inet autark {chain}"))
            .unwrap();
        let emptied = code
            .find(&format!("flush chain inet autark {chain}\n"))
            .unwrap();
        let filled = code.find(line).unwrap();
        assert!(made < emptied && emptied < filled, "{chain}");
    }
    assert!(
        STATIC_RULESET.contains(&format!("nflog group {NFLOG_GROUP}")),
        "the comment says which group the ask chains log to"
    );
}

#[test]
fn the_unit_and_the_bus_policy_name_the_same_service() {
    assert!(UNIT.contains(&format!("BusName={GATE_NAME}")));
    assert!(BUS_CONF.contains(&format!("own=\"{GATE_NAME}\"")));
    assert!(BUS_CONF.contains(&format!("send_destination=\"{GATE_NAME}\"")));
    assert!(BUS_CONF.contains(&format!("send_interface=\"{GATE_NAME}\"")));
    assert!(BUS_CONF.contains("send_member=\"Admit\""));
    assert!(BUS_CONF.contains("send_member=\"SetPolicy\""));
    assert_eq!(PATH, "/org/autark/NetPolicy1");
    // Nobody but root owns the name.
    assert!(BUS_CONF.contains("<policy user=\"root\">"));
}

/// Only the two methods are open to callers; nothing else of the interface is.
#[test]
fn the_bus_conf_opens_admit_and_set_policy_and_nothing_else() {
    let members: Vec<&str> = BUS_CONF
        .lines()
        .filter_map(|line| line.trim().strip_prefix("send_member=\""))
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert_eq!(members, ["Admit", "SetPolicy"]);
}

#[test]
fn the_polkit_action_is_the_one_the_daemon_asks_about() {
    assert!(POLKIT_POLICY.contains(&format!("<action id=\"{SET_POLICY_ACTION}\">")));
    assert_eq!(POLKIT_POLICY.matches("<action ").count(), 1);
    // An administrator's password, remembered for a while only for someone at the machine.
    assert!(POLKIT_POLICY.contains("<allow_active>auth_admin_keep</allow_active>"));
    assert!(POLKIT_POLICY.contains("<allow_any>auth_admin</allow_any>"));
    assert!(POLKIT_POLICY.contains("<allow_inactive>auth_admin</allow_inactive>"));
}

#[test]
fn the_service_starts_before_any_user_session_and_restarts() {
    assert!(UNIT.contains("Before=systemd-user-sessions.service"));
    assert!(UNIT.contains("Restart=always"));
    assert!(UNIT.contains("Type=dbus"));
}

#[test]
fn the_example_is_a_valid_empty_policy() {
    let (set, problems) = PolicySet::from_files(&[("00-example.toml".into(), EXAMPLE.into())]);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(set.foreign_allowed());
    // with the comments taken off, the examples say what they say
    let uncommented: String = EXAMPLE
        .lines()
        .map(|line| {
            line.strip_prefix("# ")
                .filter(|rest| rest.contains(" = \""))
                .unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (set, problems) = PolicySet::from_files(&[("00-example.toml".into(), uncommented)]);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(
        set.get("firefox").is_some()
            && set.get("org.gnome.Calculator").is_some()
            && set.get("syncthing").is_some()
    );
}

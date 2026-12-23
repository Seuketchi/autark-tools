//! A profile's name: its folder's under `~/.config/openvpn` or `~/.config/wireguard` (never both), and the end of its
//! tunnel's, `vpn-<name>`. Kept to what autark-vpn.sh takes, so the two agree on which profiles there are.

/// Says why `name` can't be a profile's name, if it can't.
pub fn check(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(format!(
            "“{name}” isn't a profile name (lowercase letters, digits, - and _)"
        ));
    }
    // vpn-<name> is the tunnel's name, and Linux holds 15 bytes of one.
    if name.len() > 10 {
        return Err(format!(
            "“{name}” is too long: the tunnel is named vpn-{name}, and Linux limits a name to 15 characters"
        ));
    }
    Ok(())
}

/// The tunnel a profile gets.
pub fn tunnel(name: &str) -> String {
    format!("vpn-{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_what_the_script_takes() {
        for name in ["work", "a", "home-2", "x_y", "0123456789"] {
            assert_eq!(check(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn refuses_anything_that_could_be_a_path_or_too_long() {
        for name in [
            "",
            "Work",
            "../etc",
            "a/b",
            ".",
            "..",
            "a b",
            "a\0",
            "é",
            "01234567890",
        ] {
            assert!(check(name).is_err(), "{name:?}");
        }
        assert_eq!(tunnel("work"), "vpn-work");
    }
}

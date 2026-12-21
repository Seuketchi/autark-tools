//! Reading where a process is, from `/proc/<pid>/cgroup`.
//!
//! An app's scope is `/user.slice/user-<uid>.slice/user@<uid>.service/app.slice/<scope>.scope`, which makes the scope
//! the ancestor of its sockets at level 5 and `app.slice` the one at level 4 (the root cgroup is level 0).

/// Where a scope is, taken from a cgroup path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeLocation {
    /// The user whose manager owns the scope.
    pub uid: u32,
    /// The unit name, `app-autark-firefox-1a2b3c4d.scope`.
    pub scope: String,
    /// The cgroup of `app.slice`, without the leading `/`.
    pub app_slice: String,
    /// The cgroup of the scope, without the leading `/`.
    pub path: String,
}

/// The cgroup (v2) line of a `/proc/<pid>/cgroup`, as an absolute path. `None` where the process is in no unified
/// hierarchy (a v1 or hybrid system), which this daemon does not support.
pub fn unified_path(proc_cgroup: &str) -> Option<String> {
    let path = proc_cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?;
    // /proc shows `<path> (deleted)` for a process whose cgroup is gone: it is in no scope any more.
    (path.starts_with('/') && !path.ends_with(" (deleted)")).then(|| path.to_string())
}

/// Where the scope is, if the path is that of a scope (or something inside one) in a user's `app.slice`. Anything
/// else, `None`: other slices, a user whose names do not agree, a path that is not spelled the one way systemd does.
pub fn locate(path: &str) -> Option<ScopeLocation> {
    let rest = path.strip_prefix('/')?;
    // One trailing slash is a harmless spelling, but no empty part in the middle.
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() < 5
        || parts
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return None;
    }
    let uid = uid_of(parts[1], "user-", ".slice")?;
    if parts[0] != "user.slice"
        || uid_of(parts[2], "user@", ".service")? != uid
        || parts[3] != "app.slice"
    {
        return None;
    }
    let scope = parts[4];
    if !scope.ends_with(".scope") || scope.len() == ".scope".len() {
        return None;
    }
    let app_slice = parts[..4].join("/");
    Some(ScopeLocation {
        uid,
        scope: scope.to_string(),
        path: format!("{app_slice}/{scope}"),
        app_slice,
    })
}

/// The number in `user-1000.slice`, spelled the way systemd spells it (digits, no leading zero, fits a `u32`).
fn uid_of(part: &str, prefix: &str, suffix: &str) -> Option<u32> {
    let digits = part.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let uid: u32 = digits.parse().ok()?;
    (uid.to_string() == digits).then_some(uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCOPE: &str = "app-autark-firefox-1a2b3c4d.scope";

    fn full(uid: u32, scope: &str) -> String {
        format!("/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/{scope}")
    }

    #[test]
    fn the_unified_line_is_found() {
        assert_eq!(unified_path("0::/a/b\n").as_deref(), Some("/a/b"));
        assert_eq!(
            unified_path("12:cpu:/x\n0::/user.slice/s.scope\n").as_deref(),
            Some("/user.slice/s.scope"),
            "a hybrid system has a unified line too, and it is the one that counts"
        );
        assert_eq!(unified_path("1:name=systemd:/x\n"), None);
        assert_eq!(unified_path(""), None);
    }

    #[test]
    fn a_path_with_a_deleted_marker_is_not_trusted() {
        // /proc shows a process in a removed cgroup with " (deleted)" after the path.
        assert_eq!(unified_path("0::/user.slice/x.scope (deleted)\n"), None);
    }

    #[test]
    fn a_scope_is_located() {
        let found = locate(&full(1000, SCOPE)).unwrap();
        assert_eq!(found.uid, 1000);
        assert_eq!(found.scope, SCOPE);
        assert_eq!(
            found.app_slice,
            "user.slice/user-1000.slice/user@1000.service/app.slice"
        );
        assert_eq!(found.path, format!("{}/{SCOPE}", found.app_slice));
    }

    #[test]
    fn a_process_deeper_in_the_scope_is_in_the_scope() {
        let found = locate(&format!("{}/inner/leaf", full(1000, SCOPE))).unwrap();
        assert_eq!(found.scope, SCOPE);
        assert_eq!(found.path, format!("{}/{SCOPE}", found.app_slice));
    }

    #[test]
    fn what_is_not_a_scope_in_an_app_slice_is_not_located() {
        let ok = |p: &str| locate(p).is_some();
        assert!(!ok("/user.slice/user-1000.slice/session-3.scope"));
        assert!(!ok(
            "/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service"
        ));
        assert!(!ok(
            "/user.slice/user-1000.slice/user@1000.service/app.slice"
        ));
        assert!(!ok(
            "/user.slice/user-1000.slice/user@1000.service/app.slice/dbus-x.service"
        ));
        assert!(!ok("/system.slice/app.slice/a.scope"));
        assert!(!ok(""));
        assert!(!ok("/"));
    }

    #[test]
    fn the_uid_must_agree_everywhere_and_be_spelled_plainly() {
        assert!(
            locate("/user.slice/user-1000.slice/user@1001.service/app.slice/a.scope").is_none()
        );
        assert!(
            locate("/user.slice/user-01000.slice/user@01000.service/app.slice/a.scope").is_none()
        );
        assert!(
            locate("/user.slice/user-+1000.slice/user@+1000.service/app.slice/a.scope").is_none()
        );
        assert!(
            locate("/user.slice/user-99999999999.slice/user@99999999999.service/app.slice/a.scope")
                .is_none()
        );
        assert_eq!(locate(&full(0, "a.scope")).unwrap().uid, 0);
    }

    #[test]
    fn dot_dot_and_empty_parts_are_refused() {
        assert!(
            locate("/user.slice/user-1000.slice/user@1000.service/app.slice/../app.slice/a.scope")
                .is_none()
        );
        assert!(
            locate("/user.slice//user-1000.slice/user@1000.service/app.slice/a.scope").is_none()
        );
        assert!(
            locate("//user.slice/user-1000.slice/user@1000.service/app.slice/a.scope").is_none()
        );
        assert!(
            locate(&format!("{}/", full(1000, "a.scope"))).is_some(),
            "one trailing slash is a harmless spelling"
        );
        assert!(locate(&format!("{}//x", full(1000, "a.scope"))).is_none());
    }
}

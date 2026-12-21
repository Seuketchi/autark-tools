//! Whether root may run what is in a folder. A recipe is shell that root runs (a tracked build) or whose output root
//! installs (a staged one), and the Arch importer is a script: if a non-root user can change either, or any
//! folder above it, that user can run code as root. [`require_root_owned`] refuses such a tree before anything runs.

use std::collections::HashSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::error::{Result, fail};

/// What the check needs to know about a path: who owns it, its permission bits and what kind of thing it is.
/// A trait so a test can stand in a root-owned tree on a machine where the test user is not root.
pub trait Files {
    /// The path itself, not what a symlink points to.
    fn stat(&self, path: &Path) -> io::Result<Stat>;
    /// The entries of a folder.
    fn list(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
    /// The path with every symlink resolved.
    fn resolve(&self, path: &Path) -> io::Result<PathBuf>;
}

#[derive(Clone, Copy)]
pub struct Stat {
    pub uid: u32,
    pub mode: u32,
    pub dir: bool,
    pub symlink: bool,
}

/// The real file system.
pub struct Real;

impl Files for Real {
    fn stat(&self, path: &Path) -> io::Result<Stat> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok(Stat {
            uid: meta.uid(),
            mode: meta.mode(),
            dir: meta.is_dir(),
            symlink: meta.is_symlink(),
        })
    }

    fn list(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        std::fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    }

    fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }
}

/// Refuses `tree` unless root owns it, every file and folder in it and every folder above it up to `/`, and none of
/// them is writable by group or others. A symlink counts for what it points at as well.
///
/// Returns the tree's path with every symlink resolved. Use that path, not the one given, to read or run anything
/// from the tree: the folders it names were just checked, but a symlink in the given path may be repointed after.
pub fn require_root_owned(tree: &Path) -> Result<PathBuf> {
    check(&Real, tree)
}

fn check(files: &impl Files, tree: &Path) -> Result<PathBuf> {
    let mut seen = HashSet::new();
    check_path(files, tree, &mut seen)
}

fn check_path(files: &impl Files, path: &Path, seen: &mut HashSet<PathBuf>) -> Result<PathBuf> {
    let real = files
        .resolve(path)
        .map_err(|error| crate::error::Error(format!("{}: {error}", path.display())))?;
    if !seen.insert(real.clone()) {
        return Ok(real);
    }
    // The folders above: a writable one lets its writer swap the tree for another.
    for dir in real.ancestors().skip(1) {
        require(files, dir, &Fix::Alone)?;
    }
    descend(files, &real, &real, seen)?;
    Ok(real)
}

/// What to tell the person to run: the whole tree for something in it, only the one path for a folder above it.
enum Fix<'a> {
    Tree(&'a Path),
    Alone,
}

fn descend(
    files: &impl Files,
    path: &Path,
    tree: &Path,
    seen: &mut HashSet<PathBuf>,
) -> Result<()> {
    let stat = require(files, path, &Fix::Tree(tree))?;
    if stat.symlink {
        check_path(files, path, seen)?;
    } else if stat.dir {
        let entries = files
            .list(path)
            .map_err(|error| crate::error::Error(format!("{}: {error}", path.display())))?;
        for entry in entries {
            descend(files, &entry, tree, seen)?;
        }
    }
    Ok(())
}

/// Refuses `path` when a non-root user owns it or can write it. A symlink's own mode does not matter (it is
/// always 0777); who owns it does, because its owner can repoint it.
fn require(files: &impl Files, path: &Path, fix: &Fix) -> Result<Stat> {
    let stat = files
        .stat(path)
        .map_err(|error| crate::error::Error(format!("{}: {error}", path.display())))?;
    let writable = !stat.symlink && stat.mode & 0o022 != 0;
    if stat.uid != 0 || writable {
        let why = if stat.uid != 0 {
            format!("is owned by uid {}", stat.uid)
        } else {
            format!(
                "is writable by group or others (mode {:04o})",
                stat.mode & 0o7777
            )
        };
        // Recursive only for the tree itself: a folder above it may hold a person's whole home.
        let fix = match fix {
            Fix::Tree(tree) => {
                let tree = tree.display();
                format!("chown -R root:root {tree} && chmod -R go-w {tree}")
            }
            Fix::Alone => {
                let path = path.display();
                format!("chown root:root {path} && chmod go-w {path}")
            }
        };
        return fail(format!(
            "{} {why}, and root would run what is in it: refusing. Fix it with: su -c '{fix}'",
            path.display(),
        ));
    }
    Ok(stat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Component;

    /// A tree that exists only here, so a test user can have root-owned files.
    #[derive(Default)]
    struct Fake(BTreeMap<PathBuf, (Stat, Vec<PathBuf>, Option<PathBuf>)>);

    impl Fake {
        fn add(&mut self, path: &str, uid: u32, mode: u32, dir: bool) {
            let path = PathBuf::from(path);
            let stat = Stat {
                uid,
                mode,
                dir,
                symlink: false,
            };
            // Replacing an entry keeps what it holds and what lists it.
            let children = self
                .0
                .get(&path)
                .map(|entry| entry.1.clone())
                .unwrap_or_default();
            if let Some(parent) = path.parent().filter(|parent| *parent != path)
                && let Some(entry) = self.0.get_mut(parent)
                && !entry.1.contains(&path)
            {
                entry.1.push(path.clone());
            }
            self.0.insert(path, (stat, children, None));
        }

        fn link(&mut self, path: &str, uid: u32, to: &str) {
            self.add(path, uid, 0o777, false);
            let entry = self.0.get_mut(Path::new(path)).unwrap();
            entry.0.symlink = true;
            entry.2 = Some(PathBuf::from(to));
        }

        /// `/`, `/usr`, `/usr/src`, `/usr/src/autark`, the recipe folder and a recipe, all root's.
        fn root_owned() -> Self {
            let mut fake = Self::default();
            fake.add("/", 0, 0o755, true);
            fake.add("/usr", 0, 0o755, true);
            fake.add("/usr/src", 0, 0o755, true);
            fake.add("/usr/src/autark", 0, 0o755, true);
            fake.add("/usr/src/autark/scripts", 0, 0o755, true);
            fake.add("/usr/src/autark/scripts/pkg", 0, 0o755, true);
            fake.add("/usr/src/autark/scripts/pkg/lib.sh", 0, 0o644, false);
            fake.add("/usr/src/autark/scripts/pkg/hexedit.sh", 0, 0o755, false);
            fake
        }
    }

    impl Files for Fake {
        fn stat(&self, path: &Path) -> io::Result<Stat> {
            self.0
                .get(path)
                .map(|entry| entry.0)
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn list(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            self.0
                .get(path)
                .map(|entry| entry.1.clone())
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        /// Follows a link in any component, with a relative or an absolute target, as the kernel does.
        fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
            let parts = |path: &Path| -> Vec<std::ffi::OsString> {
                path.components()
                    .rev()
                    .filter(|part| !matches!(part, Component::RootDir))
                    .map(|part| part.as_os_str().to_owned())
                    .collect()
            };
            let mut done = PathBuf::from("/");
            let mut todo = parts(path);
            let mut hops = 0;
            while let Some(part) = todo.pop() {
                if part == ".." {
                    done.pop();
                    continue;
                }
                let next = done.join(&part);
                match self.0.get(&next) {
                    Some((_, _, Some(target))) => {
                        hops += 1;
                        if hops > 40 {
                            return Err(io::Error::other("too many links"));
                        }
                        if target.is_absolute() {
                            done = PathBuf::from("/");
                        }
                        todo.extend(parts(target));
                    }
                    Some(_) => done = next,
                    None => return Err(io::ErrorKind::NotFound.into()),
                }
            }
            Ok(done)
        }
    }

    const RECIPES: &str = "/usr/src/autark/scripts/pkg";

    fn refused(fake: &Fake) -> String {
        check(fake, Path::new(RECIPES))
            .expect_err("should refuse")
            .0
    }

    #[test]
    fn a_root_owned_tree_with_no_group_or_world_write_passes() {
        assert!(check(&Fake::root_owned(), Path::new(RECIPES)).is_ok());
    }

    #[test]
    fn a_group_writable_parent_refuses_and_names_it_and_the_fix() {
        let mut fake = Fake::root_owned();
        fake.add("/usr/src/autark", 0, 0o775, true);
        let message = refused(&fake);
        assert!(message.contains("/usr/src/autark is writable"), "{message}");
        assert!(message.contains("chown root:root"), "{message}");
        assert!(message.contains("chmod go-w"), "{message}");
    }

    #[test]
    fn a_world_writable_recipe_refuses() {
        let mut fake = Fake::root_owned();
        fake.add("/usr/src/autark/scripts/pkg/hexedit.sh", 0, 0o666, false);
        assert!(refused(&fake).contains("hexedit.sh is writable"));
    }

    #[test]
    fn a_recipe_owned_by_a_user_refuses() {
        let mut fake = Fake::root_owned();
        fake.add("/usr/src/autark/scripts/pkg/lib.sh", 1000, 0o644, false);
        assert!(refused(&fake).contains("lib.sh is owned by uid 1000"));
    }

    #[test]
    fn a_folder_owned_by_a_user_above_the_tree_refuses() {
        let mut fake = Fake::root_owned();
        fake.add("/usr/src", 1000, 0o755, true);
        assert!(refused(&fake).contains("/usr/src is owned by uid 1000"));
    }

    #[test]
    fn a_symlink_out_of_the_tree_is_checked_where_it_points() {
        let mut fake = Fake::root_owned();
        fake.add("/srv", 0, 0o755, true);
        fake.add("/srv/extra.sh", 0, 0o666, false);
        fake.link("/usr/src/autark/scripts/pkg/extra.sh", 0, "/srv/extra.sh");
        assert!(refused(&fake).contains("/srv/extra.sh is writable"));
    }

    #[test]
    fn a_symlink_a_user_owns_refuses() {
        let mut fake = Fake::root_owned();
        fake.add("/srv", 0, 0o755, true);
        fake.add("/srv/extra.sh", 0, 0o644, false);
        fake.link(
            "/usr/src/autark/scripts/pkg/extra.sh",
            1000,
            "/srv/extra.sh",
        );
        assert!(refused(&fake).contains("extra.sh is owned by uid 1000"));
    }

    #[test]
    fn a_symlinked_folder_in_the_path_is_followed_and_what_it_leads_to_is_checked() {
        // /srv/recipes is a relative link to ../usr/src/autark/scripts, whose parent is group-writable.
        let mut fake = Fake::root_owned();
        fake.add("/srv", 0, 0o755, true);
        fake.link("/srv/recipes", 0, "../usr/src/autark/scripts");
        fake.add("/usr/src/autark", 0, 0o775, true);
        let message = check(&fake, Path::new("/srv/recipes/pkg"))
            .expect_err("should refuse")
            .0;
        assert!(message.contains("/usr/src/autark is writable"), "{message}");
    }

    #[test]
    fn the_path_to_use_has_every_symlink_resolved() {
        let mut fake = Fake::root_owned();
        fake.add("/srv", 0, 0o755, true);
        fake.link("/srv/recipes", 0, "../usr/src/autark/scripts");
        assert_eq!(
            check(&fake, Path::new("/srv/recipes/pkg")).unwrap(),
            Path::new(RECIPES)
        );
    }

    #[test]
    fn the_fix_for_a_folder_above_the_tree_is_not_recursive_but_for_the_tree_it_is() {
        let mut fake = Fake::root_owned();
        fake.add("/usr/src/autark", 1000, 0o755, true);
        let above = refused(&fake);
        assert!(
            above.contains("su -c 'chown root:root /usr/src/autark && chmod go-w /usr/src/autark'"),
            "{above}"
        );
        assert!(!above.contains(" -R "), "{above}");

        let mut fake = Fake::root_owned();
        fake.add("/usr/src/autark/scripts/pkg/lib.sh", 1000, 0o644, false);
        let inside = refused(&fake);
        assert!(
            inside.contains(&format!(
                "chown -R root:root {RECIPES} && chmod -R go-w {RECIPES}"
            )),
            "{inside}"
        );
    }

    /// The real file system: whatever the test user makes is theirs, so a tree they own never passes. This runs
    /// under the build's own folder, not /tmp.
    #[test]
    fn a_tree_the_test_user_owns_refuses_on_the_real_file_system() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("trust-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("a.sh"), "build() { :; }").unwrap();
        let result = require_root_owned(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        // Skip the check under root itself, where the temp tree is root's.
        if !crate::build::is_root() {
            let message = result
                .expect_err("a tree owned by a non-root user must be refused")
                .0;
            assert!(message.contains("is owned by uid"), "{message}");
        }
    }
}

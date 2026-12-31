//! Arch's signed binaries in a private root: `autark-pkg install` and `autark-arch-run`, driven as a person would, on a
//! folder standing in for a system (`--root`). `bwrap` is a stand-in that sandboxes nothing and plays pacman, so these
//! need no network; `tests/arch-binary.sh` runs the real one.
#![cfg(feature = "cli")]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    scratch_in(Path::new(env!("CARGO_TARGET_TMPDIR")), name)
}

fn scratch_in(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn put(path: &Path, contents: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn path_with(first: &Path) -> String {
    format!("{}:{}", first.display(), std::env::var("PATH").unwrap())
}

/// A system folder with a private root that has one program, and a `bwrap` that only writes down what it was asked.
struct Runner {
    dir: PathBuf,
    home: PathBuf,
}

/// Writes down what it was asked. With `TOOL`, it then does as bubblewrap does: runs the tool it was asked to run (with
/// `TOOL` in its place) as a child, and waits for it.
const ASKED_BWRAP: &str = r#"#!/bin/bash
# A change that swaps the root between autark-arch-run taking it and the binds.
[ -z "${SWAP:-}" ] || { mv "$SWAP" "$SWAP.old" && mkdir -p "$SWAP/usr/bin" "$SWAP/var" "$SWAP/etc"; }
# What was asked, with each handle written as what it is a handle of.
prev=
for a; do
  if [[ $prev == --ro-bind-fd ]]; then readlink "/proc/$$/fd/$a"
  elif [[ $a == /proc/self/fd/* ]]; then readlink "/proc/$$/fd/${a##*/}"
  else printf '%s\n' "$a"; fi
  prev=$a
done >"$ASKED"
[ -n "${TOOL:-}" ] || exit 0
while [ "$1" != /usr/bin/env ]; do shift; done
shift
reset=()
[[ $1 != --default-signal=* ]] || { reset=("$1"); shift; }
shift
env "${reset[@]}" "$TOOL" "$@" &
wait $!
"#;

/// A tool that says which signal ended it, and otherwise ends by itself.
const SIGNALLED_TOOL: &str = r#"#!/bin/sh
trap 'echo TERM >"$MARK"; exit 7' TERM
trap 'echo HUP >"$MARK"; exit 8' HUP
: >"$MARK.ready"
i=0
while [ $i -lt "$LOOPS" ]; do sleep 0.1; i=$((i + 1)); done
echo finished >"$MARK"
"#;

/// Starts `autark-arch-run` with the signals as `signals` sets them and, once the tool runs, sends `signal` to it, or with
/// `group` to all it started, as a closing terminal does. Gives what the tool saw and the exit code.
fn signalled(name: &str, signals: &str, signal: &str, group: bool, loops: u32) -> (String, Option<i32>) {
    let runner = Runner::new(name);
    put(&runner.dir.join("tool"), SIGNALLED_TOOL, 0o755);
    let mark = runner.dir.join("mark");
    let mut child = Command::new("env")
        .arg(signals)
        .arg(env!("CARGO_BIN_EXE_autark-arch-run"))
        .arg("--root")
        .arg(runner.dir.join("root"))
        .arg("ffmpeg")
        .current_dir(&runner.home)
        .env("HOME", &runner.home)
        .env("PATH", path_with(&runner.dir.join("bin")))
        .env("ASKED", runner.dir.join("asked"))
        .env("TOOL", runner.dir.join("tool"))
        .env("MARK", &mark)
        .env("LOOPS", loops.to_string())
        .process_group(0)
        .spawn()
        .unwrap();
    wait_for(&runner.dir.join("mark.ready"));
    let to = format!("{}{}", if group { "-" } else { "" }, child.id());
    let sent = Command::new("kill").arg(format!("-{signal}")).arg("--").arg(to).status().unwrap();
    assert!(sent.success());
    let code = child.wait().unwrap().code();
    wait_for(&mark);
    (std::fs::read_to_string(mark).unwrap().trim().to_owned(), code)
}

fn wait_for(path: &Path) {
    for _ in 0..200 {
        if std::fs::metadata(path).is_ok() {
            std::thread::sleep(std::time::Duration::from_millis(20));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("{} never came", path.display());
}

#[test]
fn stopping_the_wrapper_s_process_stops_the_tool_and_hands_back_its_exit_code() {
    let all = "--default-signal=INT,QUIT,TERM,HUP";
    assert_eq!(signalled("run-term", all, "TERM", false, 100), ("TERM".to_owned(), Some(7)));
    assert_eq!(signalled("run-hup", all, "HUP", false, 100), ("HUP".to_owned(), Some(8)));
}

/// `nohup ffmpeg …` ignores the hang-up of a closing terminal, and so must everything in between.
#[test]
fn a_hang_up_that_was_to_be_ignored_is_ignored() {
    assert_eq!(signalled("run-nohup", "--ignore-signal=HUP", "HUP", true, 10), ("finished".to_owned(), Some(0)));
}

/// Uid 0 of a user namespace stands in for root; skipped where there is no such thing to be had.
#[test]
fn it_does_not_run_as_root() {
    let as_root = || {
        let mut command = Command::new("/usr/bin/bwrap");
        command.args(["--unshare-user", "--uid", "0", "--gid", "0", "--dev-bind", "/", "/"]);
        command
    };
    if !as_root().arg("true").status().is_ok_and(|status| status.success()) {
        eprintln!("skipped: no user namespaces here");
        return;
    }
    let runner = Runner::new("run-root");
    let asked = runner.dir.join("asked");
    let out = as_root()
        .arg(env!("CARGO_BIN_EXE_autark-arch-run"))
        .arg("--root")
        .arg(runner.dir.join("root"))
        .arg("ffmpeg")
        .current_dir(&runner.home)
        .env("HOME", &runner.home)
        .env("PATH", path_with(&runner.dir.join("bin")))
        .env("ASKED", &asked)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("as root"), "{}", text(&out));
    assert!(!asked.exists(), "nothing ran");
}

/// The folder is bound at its real path, so that is what HOME has to name inside.
#[test]
fn a_home_reached_through_a_link_is_named_by_its_real_path() {
    let runner = Runner::new("run-link");
    let link = runner.dir.join("link");
    std::os::unix::fs::symlink(&runner.home, &link).unwrap();
    let asked = runner.dir.join("asked");
    let out = Command::new(env!("CARGO_BIN_EXE_autark-arch-run"))
        .arg("--root")
        .arg(runner.dir.join("root"))
        .arg("ffmpeg")
        .current_dir(&runner.home)
        .env("HOME", &link)
        .env("PATH", path_with(&runner.dir.join("bin")))
        .env("ASKED", &asked)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let asked = std::fs::read_to_string(asked).unwrap().replace('\n', " ");
    assert!(asked.contains(&format!("--setenv HOME {} ", runner.home.display())), "{asked}");
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Runner {
    /// Not in the build folder: CI's is under /opt, which `autark-arch-run` refuses as a system folder.
    fn new(name: &str) -> Self {
        let dir = scratch_in(&std::env::temp_dir(), &format!("autark-arch-run-{name}"));
        let home = dir.join("home/me");
        std::fs::create_dir_all(home.join("music")).unwrap();
        put(&dir.join("root/var/lib/autark/arch/root/usr/bin/ffmpeg"), "", 0o755);
        for folder in ["etc", "var"] {
            std::fs::create_dir_all(dir.join("root/var/lib/autark/arch/root").join(folder)).unwrap();
        }
        put(&dir.join("bin/bwrap"), ASKED_BWRAP, 0o755);
        Self { dir, home }
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> (Output, String) {
        let asked = self.dir.join("asked");
        let _ = std::fs::remove_file(&asked);
        let out = Command::new(env!("CARGO_BIN_EXE_autark-arch-run"))
            .arg("--root")
            .arg(self.dir.join("root"))
            .args(args)
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("PATH", path_with(&self.dir.join("bin")))
            .env("ASKED", &asked)
            .output()
            .unwrap();
        let asked = std::fs::read_to_string(asked).unwrap_or_default().replace('\n', " ");
        (out, asked)
    }
}

/// `autark-pkg` on a system folder that has Autark's pacman, with a `bwrap` that plays Arch: `repo/<name>/` is a
/// package (its `version`, `depends` and `files/`), and every command pacman gets is written to `log`.
struct System {
    dir: PathBuf,
    root: PathBuf,
}

const FAKE_BWRAP: &str = r#"#!/bin/bash
set -eu
ARCHDIR=/var/lib/autark/arch
arch= cache= cached=ro net=on keyring=ro caps=() flags=
all=("$@")
for ((i = 0; i < ${#all[@]}; i++)); do
  case ${all[i]} in
    --unshare-net) net=off ;;
    --cap-add) caps+=("${all[i+1]}") ;;
    --new-session | --unshare-user | --unshare-pid | --unshare-ipc | --die-with-parent) flags+=" ${all[i]}" ;;
    --uid | --gid) flags+=" ${all[i]}=${all[i+1]}" ;;
    --proc) [ "${all[i+1]}" != $ARCHDIR/root/proc ] || flags+=" private-proc" ;;
    --ro-bind) [ "${all[i+2]}" != $ARCHDIR/cache ] || { cache=${all[i+1]}; cached=ro; } ;;
    --bind)
      [ "${all[i+2]}" != $ARCHDIR ] || arch=${all[i+1]}
      [ "${all[i+2]}" != $ARCHDIR/cache ] || { cache=${all[i+1]}; cached=rw; }
      [ "${all[i+2]}" != $ARCHDIR/gnupg ] || keyring=rw ;;
    LANG=C.UTF-8) cmd=("${all[@]:i+1}"); break ;;
  esac
done
echo "$net $keyring ${cmd[*]}" >>"$FAKE/log"
# What keeps pacman and a package's scripts in bounds.
for want in --die-with-parent --new-session --unshare-user --unshare-pid --unshare-ipc --uid=0 --gid=0; do
  [[ "$flags " == *" $want "* ]] || { echo "bwrap without $want" >&2; exit 99; }
done
[ "${caps[*]}" = "CAP_SYS_CHROOT CAP_CHOWN CAP_DAC_OVERRIDE CAP_FOWNER CAP_FSETID CAP_SETUID CAP_SETGID CAP_SETFCAP" ] ||
  { echo "bwrap with capabilities ${caps[*]}" >&2; exit 99; }
# A package's scripts run in the copy: they must not be able to change what was downloaded and checked. Downloading and
# dropping downloads are done in the root in use, and need to write there.
[[ $arch != */arch-next/arch || $cached == ro ]] || { echo "a read-write cache in the copy" >&2; exit 99; }
[[ ${cmd[*]} != "pacman -S"[yc]* || $cached == rw ]] || { echo "a read-only cache for ${cmd[*]}" >&2; exit 99; }
case ${cmd[0]} in
  pacman-key) [ ! -e "$FAKE/nokeys" ] || exit 1; [ "${cmd[1]}" != --init ] || : >"$arch/gnupg/pubring.gpg"; exit 0 ;;
  cp | find | bsdtar)
    # The cleaning must see what is under the folders the root's /dev and /proc are mounted on.
    [[ ${cmd[0]} != find || $flags != *private-proc* ]] || { echo "find behind the root's mounts" >&2; exit 99; }
    args=(); for a in "${cmd[@]:1}"; do args+=("${a/#$ARCHDIR/$arch}"); done; exec "${cmd[0]}" "${args[@]}" ;;
esac
[ "${cmd[0]}" = pacman ] || { echo "unknown command ${cmd[*]}" >&2; exit 1; }
[ ! -e "$arch/db/db.lck" ] || { echo "error: unable to lock database" >&2; exit 1; }
op=${cmd[1]} names=()
for a in "${cmd[@]:2}"; do [[ $a == -* || $a == %[fn] ]] || names+=("$a"); done
db=$arch/db/fake
mkdir -p "$db"
repo() { [ -d "$FAKE/repo/$1" ] || { echo "error: target not found: $1" >&2; exit 1; }; echo "$FAKE/repo/$1"; }
version() { local dir; dir=$(repo "$1"); cat "$dir/version"; }
file() { local v; v=$(version "$1"); echo "$1-$v-x86_64.pkg.tar.zst"; }
deps() { cat "$FAKE/repo/$1/depends" 2>/dev/null || true; }
installed() { ls "$db" | grep -v '\.files$' || true; }
download() {
  local dir; dir=$(repo "$1")
  [ ! -e "$dir/untrusted" ] || { echo "error: $1: signature is unknown trust; invalid or corrupted package" >&2; exit 1; }
  (cd "$dir/files" && bsdtar --zstd -cf "$cache/$(file "$1")" *)
  local d; for d in $(deps "$1"); do download "$d"; done
}
take() { [ ! -e "$db/$1.files" ] || while read -r f; do rm -f "$arch/root/$f"; done <"$db/$1.files"; rm -f "$db/$1" "$db/$1.files"; }
unpack() {
  local dir; dir=$(repo "$1")
  take "$1"
  bsdtar -xpf "$cache/$(file "$1")" -C "$arch/root"
  version "$1" >"$db/$1"
  (cd "$dir/files" && find . ! -type d | sed 's|^\./||' | LC_ALL=C sort) >"$db/$1.files"
  local d; for d in $(deps "$1"); do [ -e "$db/$d" ] || unpack "$d"; done
}
outdated() { local n; for n in $(installed); do [ -e "$FAKE/dropped/$n" ] || [ "$(cat "$db/$n")" = "$(version "$n")" ] || echo "$n"; done; }
case $op in
  -Sy) ;;
  -Si) v=$(version "${names[0]}"); printf 'Repository      : extra\nName            : %s\nVersion         : %s\n' "${names[0]}" "$v" ;;
  -Syuw) for n in "${names[@]}" $(outdated); do download "$n"; done ;;
  -Sddp) file "${names[0]}" ;;
  -Su)
    # Asked what it would do: a package that replaces a dropped one counts, though nothing is outdated.
    if [[ " ${cmd[*]} " == *" --print "* ]]; then
      [ ! -e "$FAKE/noprint" ] || { echo "error: failed to prepare transaction" >&2; exit 1; }
      for n in $(installed); do [ ! -e "$FAKE/dropped/$n" ] || echo "$n-next"; done
      outdated
      exit 0
    fi
    [ ! -e "$FAKE/slow" ] || { : >"$FAKE/applying"; sleep 2; }
    for n in $(installed); do [ ! -e "$FAKE/dropped/$n" ] || take "$n"; done
    for n in $(outdated) "${names[@]}"; do unpack "$n"; done
    # What a program that was already inside the root, and anyone on the system, see while pacman is at work.
    [ ! -e "$FAKE/inside" ] || find "$FAKE/inside/" -mindepth 1 -printf '%M %f\n' >>"$FAKE/seen"
    stat -c '%a' "$FAKE"/root/var/lib/autark/arch* | tr '\n' ' ' >>"$FAKE/modes"
    [ ! -e "$FAKE/occupy" ] || mkdir -p "$arch/cache/in-the-way"
    [ ! -e "$FAKE/litter" ] || : >"$arch/../litter"
    [ ! -e "$FAKE/breaks" ] || { echo "error: failed to commit transaction" >&2; exit 1; } ;;
  -Q) [ -e "$db/${names[0]}" ] || exit 1; echo "${names[0]} $(cat "$db/${names[0]}")" ;;
  -Qlq) sed "s|^|$ARCHDIR/root/|" "$db/${names[0]}.files" ;;
  -D|-Sc) ;;
  -Rns) for n in "${names[@]}"; do take "$n"; done ;;
  *) echo "unknown pacman ${cmd[*]}" >&2; exit 1 ;;
esac
"#;

impl System {
    fn new(name: &str) -> Self {
        let dir = scratch(name);
        let root = dir.join("root");
        put(&root.join("usr/lib/autark/pacman/pacman"), "", 0o755);
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::create_dir_all(dir.join("recipes")).unwrap();
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        put(&dir.join("bin/bwrap"), FAKE_BWRAP, 0o755);
        let system = Self { dir, root };
        system.package("pacman", "7.1.0-1", &[("usr/bin/pacman", 0o755), ("usr/bin/vercmp", 0o755)]);
        system
    }

    /// A package in Arch's repositories, replacing an earlier version.
    fn package(&self, name: &str, version: &str, files: &[(&str, u32)]) {
        let dir = self.dir.join("repo").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        put(&dir.join("version"), &format!("{version}\n"), 0o644);
        for (path, mode) in files {
            put(&dir.join("files").join(path), &format!("{name} {version}\n"), *mode);
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_autark-pkg"))
            .arg("--root")
            .arg(&self.root)
            .arg("--recipes")
            .arg(self.dir.join("recipes"))
            .args(args)
            .env("PATH", path_with(&self.dir.join("bin")))
            .env("FAKE", &self.dir)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        text(&out)
    }

    fn refused(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} went through: {}", text(&out));
        text(&out)
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }

    fn wrapper(&self, name: &str) -> PathBuf {
        self.root.join("usr/bin").join(name)
    }

    fn arch(&self) -> PathBuf {
        self.root.join("var/lib/autark/arch")
    }
}

#[test]
fn install_takes_arch_s_binary_and_puts_a_wrapper_for_each_of_its_commands() {
    let system = System::new("install");
    system.package("ffmpeg", "7.1-1", &[("usr/bin/ffmpeg", 0o755), ("usr/bin/ffprobe", 0o755), ("usr/lib/libav.so", 0o755)]);
    let said = system.ok(&["-y", "install", "ffmpeg"]);
    assert!(said.contains("signed binary"), "says which and why: {said}");

    for command in ["ffmpeg", "ffprobe"] {
        let wrapper = std::fs::read_to_string(system.wrapper(command)).unwrap();
        assert!(wrapper.starts_with("#!/bin/sh\n"), "{wrapper}");
        assert!(wrapper.contains("autark-arch-run"), "{wrapper}");
        assert!(wrapper.contains(&format!("{command} \"$@\"")), "{wrapper}");
        let mode = std::fs::metadata(system.wrapper(command)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
    assert!(!system.wrapper("libav.so").exists());
    assert_eq!(system.ok(&["list"]), "ffmpeg 7.1-1\n");
    assert_eq!(system.ok(&["files", "ffmpeg"]), "/usr/bin/ffmpeg\n/usr/bin/ffprobe\n");
    assert!(system.ok(&["info", "ffmpeg"]).contains("Arch"), "info says where it is from");
    assert_eq!(std::fs::metadata(system.arch()).unwrap().permissions().mode() & 0o777, 0o755);

    // Downloads have the network; nothing of a package runs with it, and only pacman-key writes the keyring.
    let log = system.log();
    let lines: Vec<&str> = log.lines().filter(|line| !line.contains(" find ")).collect();
    assert_eq!(
        lines,
        [
            "off rw pacman-key --init",
            "off rw pacman-key --populate archlinux",
            "on ro pacman -Sy --noconfirm",
            "off ro pacman -Si -- ffmpeg",
            "off ro pacman -Q -- pacman",
            "on ro pacman -Syuw --noconfirm -- pacman ffmpeg",
            "off ro pacman -Sddp --print-format %f -- ffmpeg",
            "off ro bsdtar -tvf /var/lib/autark/arch/cache/ffmpeg-7.1-1-x86_64.pkg.tar.zst",
            "off ro cp -a --reflink=auto -- /var/lib/autark/arch/root /var/lib/autark/arch/db /var/lib/autark/arch/hooks \
             /var/lib/autark/arch-next/arch/",
            "off ro pacman -Su --noconfirm -- pacman",
            "off ro pacman -Su --noconfirm -- ffmpeg",
            "off ro pacman -D --asexplicit -- ffmpeg",
            "off ro pacman -Q -- ffmpeg",
            "off ro pacman -Qlq -- ffmpeg",
            "off ro pacman -Sc --noconfirm",
        ],
        "{log}"
    );
    assert!(system.ok(&["install", "ffmpeg"]).contains("already installed"));
}

#[test]
fn without_autark_s_pacman_or_an_arch_package_the_source_path_is_taken() {
    let system = System::new("source");
    let said = system.refused(&["-y", "install", "nosuch"]);
    assert!(said.contains("no recipe named nosuch"), "{said}");

    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    std::fs::remove_file(system.root.join("usr/lib/autark/pacman/pacman")).unwrap();
    std::fs::remove_file(system.dir.join("log")).unwrap();
    let said = system.refused(&["-y", "install", "jq"]);
    assert!(said.contains("autark-pkg install pacman"), "how to get the binaries: {said}");
    assert!(said.contains("no recipe named jq"), "{said}");
    assert_eq!(system.log(), "", "no private root without pacman");
}

#[test]
fn a_binary_is_not_installed_without_a_yes() {
    let system = System::new("ask");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    let said = system.refused(&["install", "jq"]);
    assert!(said.contains("-y"), "{said}");
    assert!(!system.wrapper("jq").exists());
    assert!(!system.log().contains("-Su"), "{}", system.log());
}

/// A hand-written recipe is Autark's own, built here; `--no-arch` asks for no Arch at all.
#[test]
fn autark_s_own_recipes_and_no_arch_never_take_a_binary() {
    let system = System::new("own");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    put(&system.dir.join("recipes/jq.sh"), "name=jq\nversion=1.7\nrelease=1\nmode=staged\nbuild() { :; }\n", 0o644);
    system.run(&["-y", "-n", "install", "jq"]);
    system.run(&["-y", "--no-arch", "install", "nosuch"]);
    assert_eq!(system.log(), "");
}

impl System {
    /// Refused, with no wrapper, no record, and nothing of it unpacked.
    fn not_installed(&self, name: &str, why: &str) {
        let said = self.refused(&["-y", "install", name]);
        assert!(said.contains(why), "{name}: no {why:?} in {said}");
        if why.starts_with("set") || why == "service" || why == "driver" {
            assert!(said.contains("--no-arch"), "how to build it instead: {said}");
        }
        assert!(!self.wrapper(name).exists() || why.contains("already exists"), "{name}");
        assert!(!self.log().contains(&format!("-Su --noconfirm -- {name}")), "{}", self.log());
        assert!(!self.ok(&["list"]).contains(name));
    }
}

#[test]
fn a_package_with_services_setuid_programs_modules_or_drivers_is_refused() {
    let system = System::new("kinds");
    let cases: [(&str, &str, u32, &str); 7] = [
        ("earlyoom", "usr/lib/systemd/system/earlyoom.service", 0o644, "service"),
        ("syncer", "usr/share/dbus-1/services/org.example.Sync.service", 0o644, "service"),
        ("opendoas", "usr/bin/opendoas", 0o4755, "setuid"),
        ("grouped", "usr/lib/grouped/helper", 0o2755, "setgid"),
        ("vbox", "usr/lib/modules/6.1-arch/extra/vbox.ko.zst", 0o644, "kernel module"),
        ("vbox-dkms", "usr/src/vbox-1/dkms.conf", 0o644, "kernel module"),
        ("ddc", "usr/lib/udev/rules.d/60-ddc.rules", 0o644, "driver"),
    ];
    for (name, file, mode, why) in cases {
        let command = format!("usr/bin/{name}");
        let mut files = vec![(command.as_str(), 0o755)];
        files.retain(|(path, _)| *path != file);
        files.push((file, mode));
        system.package(name, "1-1", &files);
        system.not_installed(name, why);
    }
}

/// pacman checks every package's signature; what it rejects does not get a wrapper.
#[test]
fn a_package_pacman_does_not_trust_is_refused() {
    let system = System::new("untrusted");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    put(&system.dir.join("repo/jq/untrusted"), "", 0o644);
    system.not_installed("jq", "failed");
}

#[test]
fn a_wrapper_never_replaces_an_existing_command() {
    let system = System::new("taken");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    for taken in ["usr/bin/jq", "usr/local/bin/jq", "usr/sbin/jq"] {
        put(&system.root.join(taken), "mine", 0o755);
        system.not_installed("jq", "already exists");
        assert_eq!(std::fs::read_to_string(system.root.join(taken)).unwrap(), "mine");
        std::fs::remove_file(system.root.join(taken)).unwrap();
    }
    // A command beside the package's own that is taken is left out; the rest are installed.
    system.package("tool", "1-1", &[("usr/bin/tool", 0o755), ("usr/bin/strings", 0o755)]);
    put(&system.root.join("usr/bin/strings"), "mine", 0o755);
    let said = system.ok(&["-y", "install", "tool"]);
    assert!(said.contains("strings") && said.contains("already exists"), "{said}");
    assert!(system.wrapper("tool").exists());
    assert_eq!(std::fs::read_to_string(system.wrapper("strings")).unwrap(), "mine");
}

/// A library is no command-line tool: it is left to the source build, as before.
#[test]
fn a_package_with_no_command_is_left_to_the_source_build() {
    let system = System::new("library");
    system.package("libfoo", "1-1", &[("usr/lib/libfoo.so", 0o755)]);
    let said = system.refused(&["-y", "install", "libfoo"]);
    assert!(said.contains("no command"), "{said}");
    assert!(said.contains("no recipe named libfoo"), "{said}");
    assert!(!system.log().contains("-Su "), "{}", system.log());
}

/// A dependency may ship setuid programs (util-linux does); in the private root they would be a way for anyone to
/// become its owner and change the tools.
#[test]
fn setuid_and_writable_bits_are_taken_off_after_an_install() {
    let system = System::new("setuid");
    system.package("util-linux", "2-1", &[("usr/bin/su", 0o4755), ("usr/share/shared", 0o666)]);
    system.package("ffmpeg", "7.1-1", &[("usr/bin/ffmpeg", 0o755)]);
    put(&system.dir.join("repo/ffmpeg/depends"), "util-linux\n", 0o644);
    system.ok(&["-y", "install", "ffmpeg"]);
    for (file, mode) in [("usr/bin/su", 0o755), ("usr/share/shared", 0o644)] {
        let meta = std::fs::metadata(system.arch().join("root").join(file)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o7777, mode, "{file}");
    }
    assert_eq!(std::fs::metadata(system.arch()).unwrap().permissions().mode() & 0o777, 0o755);
}

impl System {
    /// Where a change to the private root is made.
    fn next(&self) -> PathBuf {
        self.root.join("var/lib/autark/arch-next")
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }
}

/// A program of the person's with its working folder or a folder of the root open stays inside while the root is
/// closed: it must never see a setuid file there, or it could run it and become the root's owner.
#[test]
fn a_program_already_inside_the_private_root_never_sees_a_setuid_file() {
    use std::os::fd::AsRawFd;
    let system = System::new("inside");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let held = std::fs::File::open(system.arch().join("root/usr/bin")).unwrap();
    let there = format!("/proc/{}/fd/{}", std::process::id(), held.as_raw_fd());
    std::os::unix::fs::symlink(there, system.dir.join("inside")).unwrap();

    system.package("util-linux", "2-1", &[("usr/bin/su", 0o4755)]);
    system.package("ffmpeg", "7.1-1", &[("usr/bin/ffmpeg", 0o755)]);
    put(&system.dir.join("repo/ffmpeg/depends"), "util-linux\n", 0o644);
    system.ok(&["-y", "install", "ffmpeg"]);

    let seen = std::fs::read_to_string(system.dir.join("seen")).unwrap();
    assert!(seen.contains(" jq\n"), "it looked: {seen}");
    assert!(!seen.contains(['s', 'S']), "{seen}");
    assert_eq!(System::mode(&system.arch().join("root/usr/bin/su")), 0o755);
}

/// The change is made in a copy that nobody else can get into, while the tools there keep working.
#[test]
fn the_private_root_stays_open_while_a_copy_of_it_is_changed() {
    let system = System::new("copy");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    std::fs::remove_file(system.dir.join("modes")).unwrap();
    system.package("jq", "1.8-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["upgrade"]);
    // The private root, then the folder the copy is in.
    assert_eq!(std::fs::read_to_string(system.dir.join("modes")).unwrap(), "755 710 ");
    assert!(!system.next().exists(), "the old root does not stay");
    assert_eq!(System::mode(&system.arch()), 0o755);
    assert!(system.arch().join("gnupg/pubring.gpg").exists(), "the keyring stays");
    assert!(system.arch().join("cache/jq-1.8-1-x86_64.pkg.tar.zst").exists(), "the downloads stay");
}

#[test]
fn a_change_that_fails_half_way_leaves_the_private_root_as_it_was() {
    let system = System::new("half");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    system.package("jq", "1.8-1", &[("usr/bin/jq", 0o755)]);
    put(&system.dir.join("breaks"), "", 0o644);
    system.refused(&["upgrade"]);
    assert_eq!(std::fs::read_to_string(system.arch().join("root/usr/bin/jq")).unwrap(), "jq 1.7-1\n");
    assert_eq!(system.ok(&["list"]), "jq 1.7-1\n");
    assert!(!system.next().exists());
    assert_eq!(System::mode(&system.arch()), 0o755);
}

/// A run that was killed leaves its copy behind, maybe with a setuid file and folders closed even to their owner.
#[test]
fn what_a_killed_run_left_of_its_copy_is_cleared() {
    let system = System::new("killed");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let left = system.next().join("arch/root");
    put(&left.join("usr/bin/left"), "", 0o4755);
    std::fs::create_dir(left.join("shut")).unwrap();
    std::fs::set_permissions(left.join("shut"), std::fs::Permissions::from_mode(0o000)).unwrap();
    system.ok(&["upgrade"]);
    assert!(!system.next().exists());
    assert!(!system.arch().join("root/usr/bin/left").exists());
}

impl System {
    /// What is beside the private root: a copy, or an old root kept for a tool.
    fn beside(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join("var/lib/autark"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("arch-"))
            .collect();
        names.sort();
        names
    }
}

/// A tool running from the root keeps its files through a change; autark-arch-run holds the lock on the root for it.
#[test]
fn a_change_leaves_the_old_root_to_a_tool_still_running_from_it() {
    use std::os::fd::AsRawFd;
    let system = System::new("running");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let tool = std::fs::File::open(system.arch().join("root")).unwrap();
    tool.lock_shared().unwrap();
    let its_jq = PathBuf::from(format!("/proc/{}/fd/{}/usr/bin/jq", std::process::id(), tool.as_raw_fd()));

    for version in ["1.8-1", "1.9-1"] {
        system.package("jq", version, &[("usr/bin/jq", 0o755)]);
        system.ok(&["upgrade"]);
        assert_eq!(std::fs::read_to_string(&its_jq).unwrap(), "jq 1.7-1\n", "{version}");
        assert_eq!(system.ok(&["list"]), format!("jq {version}\n"));
        assert_eq!(system.beside(), ["arch-held-1"], "{version}");
    }

    drop(tool);
    system.ok(&["upgrade"]);
    assert_eq!(system.beside(), [""; 0], "the next run clears it");
}

#[test]
fn removing_the_last_tools_copies_nothing() {
    let system = System::new("last");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.package("rg", "14-1", &[("usr/bin/rg", 0o755)]);
    system.ok(&["-y", "install", "jq", "rg"]);
    std::fs::remove_file(system.dir.join("log")).unwrap();
    system.ok(&["remove", "rg", "jq"]);
    assert!(!system.log().contains(" cp ") && !system.log().contains("-Rns"), "{}", system.log());
    assert!(!system.arch().exists() && system.beside().is_empty());
    assert!(!system.wrapper("jq").exists() && !system.wrapper("rg").exists());
    assert_eq!(system.ok(&["list"]), "");
}

/// The change is in by then, and the downloads and the keyring can be made again.
#[test]
fn downloads_that_cannot_be_moved_across_are_a_warning() {
    let system = System::new("occupied");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    system.package("jq", "1.8-1", &[("usr/bin/jq", 0o755)]);
    put(&system.dir.join("occupy"), "", 0o644);
    let said = system.ok(&["upgrade"]);
    assert!(said.contains("arch/cache"), "{said}");
    assert_eq!(system.ok(&["list"]), "jq 1.8-1\n");
}

#[test]
fn a_copy_that_cannot_be_cleared_after_a_failed_change_is_said_too() {
    let system = System::new("litter");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    system.package("jq", "1.8-1", &[("usr/bin/jq", 0o755)]);
    put(&system.dir.join("litter"), "", 0o644);
    put(&system.dir.join("breaks"), "", 0o644);
    let said = system.refused(&["upgrade"]);
    assert!(said.contains("pacman -Su --noconfirm failed"), "{said}");
    assert!(said.contains("arch-next: Directory not empty"), "{said}");
}

/// Killed between making the folders for the copy and finishing them, a run can leave them closed.
#[test]
fn what_a_run_killed_while_making_its_copy_left_is_cleared() {
    let system = System::new("killed-early");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    std::fs::create_dir_all(system.next().join("arch")).unwrap();
    std::fs::set_permissions(system.next(), std::fs::Permissions::from_mode(0o000)).unwrap();
    system.ok(&["upgrade"]);
    assert_eq!(system.beside(), [""; 0]);
}

/// What is left beside the root was its owner's to write: a `root` there that is no folder is nothing a tool holds. A
/// link must not lead to another folder's lock, and a FIFO must not be waited on.
#[test]
fn a_left_root_that_is_no_folder_is_removed_without_following_or_waiting() {
    let system = System::new("odd-root");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let beside = system.root.join("var/lib/autark");
    let elsewhere = system.dir.join("elsewhere");
    std::fs::create_dir_all(beside.join("arch-held-1/arch")).unwrap();
    std::fs::create_dir_all(beside.join("arch-held-2/arch")).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, beside.join("arch-held-1/arch/root")).unwrap();
    let fifo = beside.join("arch-held-2/arch/root");
    assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    let held = std::fs::File::open(&elsewhere).unwrap();
    held.lock_shared().unwrap();

    // Under `timeout`: opening the FIFO the plain way never returns.
    let out = Command::new("timeout")
        .args(["30", env!("CARGO_BIN_EXE_autark-pkg"), "--root"])
        .arg(&system.root)
        .arg("--recipes")
        .arg(system.dir.join("recipes"))
        .arg("upgrade")
        .env("PATH", path_with(&system.dir.join("bin")))
        .env("FAKE", &system.dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}: {}", out.status, text(&out));
    assert_eq!(system.beside(), [""; 0]);
    assert!(elsewhere.is_dir(), "what the link named stays");
}

impl Runner {
    fn private_root(&self) -> PathBuf {
        self.dir.join("root/var/lib/autark/arch/root")
    }

    /// Starts a tool that runs for a second.
    fn start(&self) -> std::process::Child {
        put(&self.dir.join("tool"), SIGNALLED_TOOL, 0o755);
        Command::new(env!("CARGO_BIN_EXE_autark-arch-run"))
            .arg("--root")
            .arg(self.dir.join("root"))
            .arg("ffmpeg")
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("PATH", path_with(&self.dir.join("bin")))
            .env("ASKED", self.dir.join("asked"))
            .env("TOOL", self.dir.join("tool"))
            .env("MARK", self.dir.join("mark"))
            .env("LOOPS", "10")
            .spawn()
            .unwrap()
    }
}

/// Whether nobody holds a folder: what autark-pkg asks before it removes an old root.
fn free(dir: &Path) -> bool {
    std::fs::File::open(dir).unwrap().try_lock().is_ok()
}

#[test]
fn the_root_is_held_for_as_long_as_the_tool_runs() {
    let runner = Runner::new("run-held");
    let mut child = runner.start();
    wait_for(&runner.dir.join("mark.ready"));
    assert!(!free(&runner.private_root()));
    assert!(child.wait().unwrap().success());
    assert!(free(&runner.private_root()));
}

/// autark-pkg may have swapped the root and be removing the old one just as a tool starts.
#[test]
fn a_tool_that_starts_as_the_root_is_swapped_holds_the_new_one() {
    let runner = Runner::new("run-swap");
    let root = runner.private_root();
    let removing = std::fs::File::open(&root).unwrap();
    removing.lock().unwrap();
    let mut child = runner.start();
    let opened = || {
        std::fs::read_dir(format!("/proc/{}/fd", child.id()))
            .is_ok_and(|fds| fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|to| to == root)))
    };
    for _ in 0..200 {
        if opened() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(opened(), "autark-arch-run never asked for the root");
    std::fs::rename(&root, root.with_file_name("old")).unwrap();
    put(&root.join("usr/bin/ffmpeg"), "", 0o755);
    for folder in ["var", "etc"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    drop(removing);
    wait_for(&runner.dir.join("mark.ready"));
    assert!(!free(&root), "the new root is held");
    assert!(child.wait().unwrap().success());
}

/// Removing the last tool takes the whole root, which a tool may be running from.
#[test]
fn removing_the_last_tool_leaves_its_root_to_a_tool_running_from_it() {
    use std::os::fd::AsRawFd;
    let system = System::new("last-running");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let tool = std::fs::File::open(system.arch().join("root")).unwrap();
    tool.lock_shared().unwrap();
    let its_jq = PathBuf::from(format!("/proc/{}/fd/{}/usr/bin/jq", std::process::id(), tool.as_raw_fd()));

    let said = system.ok(&["remove", "jq"]);
    assert_eq!(std::fs::read_to_string(its_jq).unwrap(), "jq 1.7-1\n");
    assert!(!system.arch().exists() && said.contains("kept"), "{said}");
    assert_eq!(system.beside(), ["arch-held-1"]);

    // With no Arch tool left, the runs that change something are the only ones to come back for it.
    let said = system.ok(&["clean"]);
    assert!(said.contains("kept") && said.contains("arch-held-1"), "{said}");
    drop(tool);
    system.ok(&["-n", "clean"]);
    assert_eq!(system.beside(), ["arch-held-1"], "a dry run changes nothing");
    system.ok(&["clean"]);
    assert_eq!(system.beside(), [""; 0]);
}

/// One old root that cannot be cleared is said, and the others are cleared all the same.
#[test]
fn an_old_root_that_cannot_be_cleared_does_not_keep_the_others() {
    let system = System::new("stuck");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let beside = system.root.join("var/lib/autark");
    // Files where folders are expected, which cannot be removed as folders.
    put(&beside.join("arch-held-1"), "", 0o644);
    std::fs::create_dir_all(beside.join("arch-held-2/arch/root")).unwrap();
    put(&beside.join("arch-held-3"), "", 0o644);
    let said = system.ok(&["clean"]);
    assert!(said.contains("arch-held-1") && said.contains("arch-held-3"), "{said}");
    assert_eq!(system.beside(), ["arch-held-1", "arch-held-3"]);
}

/// A copy an earlier step could not clear must not stop the last removal.
#[test]
fn the_last_tool_is_removed_though_a_copy_was_left_in_the_way() {
    let system = System::new("in-the-way");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    // `rm` that leaves one as pacman's stale lock is taken away, after the sweep at the start of the run.
    let next = system.root.join("var/lib/autark/arch-next");
    let script = format!(
        "#!/bin/bash\n/usr/bin/rm \"$@\" || exit\n[[ \" $* \" != *db.lck* ]] || mkdir -p {}\n",
        next.display()
    );
    put(&system.dir.join("bin/rm"), &script, 0o755);
    system.ok(&["remove", "jq"]);
    assert!(!system.arch().exists());
    assert_eq!(system.beside(), [""; 0]);
}

/// pacman's database must never list files that are gone: the root goes out of the way in one step, then is deleted.
#[test]
fn a_removal_stopped_half_way_leaves_no_half_a_root() {
    let system = System::new("stopped");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    // `find` that, told to delete, gets part of the way and then has autark-pkg killed.
    put(
        &system.dir.join("bin/find"),
        "#!/bin/bash\n[[ -e $FAKE/stop && \" $* \" == *\" -delete \"* ]] || exec /usr/bin/find \"$@\"\n\
         rm -rf \"$1/root\"\nkill -KILL $PPID\n",
        0o755,
    );
    put(&system.dir.join("stop"), "", 0o644);
    system.refused(&["remove", "jq"]);
    assert!(!system.arch().exists(), "the root in use is whole or gone");
    assert_eq!(system.ok(&["list"]), "");
    std::fs::remove_file(system.dir.join("stop")).unwrap();
    system.ok(&["clean"]);
    assert_eq!(system.beside(), [""; 0]);
}

/// The handles bubblewrap is given are of the tree that was taken hold of, whatever its path names by then.
#[test]
fn bubblewrap_gets_handles_of_the_root_held_though_it_is_swapped_before_the_binds() {
    let runner = Runner::new("run-bound");
    let root = runner.private_root();
    std::fs::create_dir(root.join("opt")).unwrap();
    let asked = runner.dir.join("asked");
    let out = Command::new(env!("CARGO_BIN_EXE_autark-arch-run"))
        .arg("--root")
        .arg(runner.dir.join("root"))
        .arg("ffmpeg")
        .current_dir(&runner.home)
        .env("HOME", &runner.home)
        .env("PATH", path_with(&runner.dir.join("bin")))
        .env("ASKED", &asked)
        .env("SWAP", &root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let asked = std::fs::read_to_string(asked).unwrap().replace('\n', " ");
    let old = format!("{}.old", root.display());
    for part in [
        format!("--ro-bind-fd {old}/usr /usr "),
        format!("--ro-bind-fd {old}/var /var "),
        format!("--ro-bind-fd {old}/opt /opt "),
        format!("--overlay-src {old}/etc --tmp-overlay /etc "),
    ] {
        assert!(asked.contains(&part), "no {part:?} in {asked}");
    }
}

/// Whether the real bubblewrap can be run here as it is for a tool; not as root, which autark-arch-run refuses.
fn real_bubblewrap() -> bool {
    let over = scratch("overlay-probe-run");
    let possible = Command::new("/usr/bin/bwrap")
        .args(["--unshare-user", "--ro-bind", "/", "/", "--overlay-src", "/usr", "--overlay-src"])
        .arg(&over)
        .args(["--ro-overlay", "/usr", "true"])
        .output()
        .is_ok_and(|out| out.status.success());
    let root = std::fs::metadata("/proc/self").is_ok_and(|me| std::os::unix::fs::MetadataExt::uid(&me) == 0);
    possible && !root
}

/// A private root for the real bubblewrap, with this system's /usr standing in for Arch's, and `autark-arch-run` of the
/// shell in it, doing `script`.
fn real_run(name: &str, script: &str) -> (Runner, Command) {
    let runner = Runner::new(name);
    std::fs::remove_file(runner.dir.join("bin/bwrap")).unwrap();
    let tree = runner.private_root();
    std::fs::remove_dir_all(tree.join("usr")).unwrap();
    std::os::unix::fs::symlink("/usr", tree.join("usr")).unwrap();
    put(&tree.join("etc/marker"), "Arch's etc\n", 0o644);
    let mut command = Command::new(env!("CARGO_BIN_EXE_autark-arch-run"));
    command
        .arg("--root")
        .arg(runner.dir.join("root"))
        .args(["sh", "-c", script])
        .current_dir(&runner.home)
        .env("HOME", &runner.home)
        .env("PATH", path_with(&runner.dir.join("bin")));
    (runner, command)
}

#[test]
fn the_real_bubblewrap_hands_the_tool_the_held_root_and_no_handle_on_it() {
    if !real_bubblewrap() {
        eprintln!("skipped: no bubblewrap with user namespaces and overlays here, or running as root");
        return;
    }
    let script = "cat /etc/marker; ls -l /proc/$$/fd; for fd in /proc/$$/fd/*; do [ ! -d $fd ] || echo a folder: $fd; done; \
                  echo run: $(ls -A /run)";
    let out = real_run("run-real", script).1.output().unwrap();
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("Arch's etc") && said.contains("run:\n"), "{said}");
    assert!(!said.contains("a folder:") && !said.contains("bwrap-status"), "a handle got into the sandbox: {said}");
}

/// bubblewrap looks up the path of what each handle is of, and an old root is put where only autark-pkg and its owner can
/// go. Another of this user's subordinate ids plays that owner here.
#[test]
fn a_root_put_where_bubblewrap_cannot_go_before_the_binds_is_refused_and_no_other_is_handed_over() {
    let as_others = || {
        let mut command = Command::new("unshare");
        command.args(["--user", "--map-root-user", "--map-auto"]);
        command
    };
    if !real_bubblewrap() || !as_others().arg("true").status().is_ok_and(|status| status.success()) {
        eprintln!("skipped: no bubblewrap with user namespaces and overlays, or no subordinate ids, here");
        return;
    }
    let (runner, mut command) = real_run("run-refused", "cat /etc/marker");
    let aside = runner.dir.join("aside");
    std::fs::create_dir(&aside).unwrap();
    // As a change does, between the lock and the binds: the root in use goes where the user cannot, another takes its
    // place.
    put(
        &runner.dir.join("bin/bwrap"),
        "#!/bin/bash\nmv \"$ARCHDIR\" \"$ASIDE/held\" &&\n\
         unshare --user --map-root-user --map-auto sh -c 'chmod 700 \"$ASIDE\" && chown 1:1 \"$ASIDE\"' || exit 99\n\
         mkdir -p \"$ARCHDIR\"/root/{usr/bin,var,etc,opt} && echo another root >\"$ARCHDIR/root/etc/marker\"\n\
         exec /usr/bin/bwrap \"$@\"\n",
        0o755,
    );
    let out = command
        .env("ARCHDIR", runner.private_root().parent().unwrap())
        .env("ASIDE", &aside)
        .output()
        .unwrap();
    assert!(as_others().args(["chown", "0:0"]).arg(&aside).status().unwrap().success());
    let said = text(&out);
    assert!(!out.status.success() && said.contains("Can't find source path"), "{said}");
    assert!(!said.contains("Arch's etc") && !said.contains("another root"), "a root was handed over: {said}");
    assert_eq!(said.matches("changed while it was starting; run it again").count(), 1, "{said}");
}

/// Only a sandbox that was never made is put down to the change.
#[test]
fn a_tool_that_fails_after_the_root_changed_is_not_said_to_need_running_again() {
    if !real_bubblewrap() {
        eprintln!("skipped: no bubblewrap with user namespaces and overlays here, or running as root");
        return;
    }
    let script = ": >ready; while [ ! -e go ]; do sleep 0.05; done; exit 3";
    let (runner, mut command) = real_run("run-fails-later", script);
    let child = command.stderr(std::process::Stdio::piped()).spawn().unwrap();
    wait_for(&runner.home.join("ready"));
    let root = runner.private_root();
    std::fs::rename(&root, root.with_file_name("old")).unwrap();
    std::fs::create_dir(&root).unwrap();
    put(&runner.home.join("go"), "", 0o644);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert_eq!(text(&out), "");
}

/// Arch as a script, for the real bubblewrap: its own `pacman` and `pacman-key`, in the folder that stands in for a
/// system. It ships `jq`, a setuid file and a file closed even to its owner, as Arch's `shadow` files nearly are.
const SANDBOXED_PACMAN: &str = r#"#!/bin/bash
set -eu
arch=/var/lib/autark/arch
if [ "${0##*/}" = pacman-key ]; then [ "$1" != --init ] || : >$arch/gnupg/pubring.gpg; exit 0; fi
op=$1
name=${!#}
case $op in
  -Si) echo "Version         : 1-1" ;;
  -Syuw) mkdir -p /tmp/p/usr/bin && echo jq >/tmp/p/usr/bin/jq && chmod 755 /tmp/p/usr/bin/jq
    bsdtar -cf $arch/cache/jq-1-1.pkg.tar -C /tmp/p usr ;;
  -Sddp) echo jq-1-1.pkg.tar ;;
  -Su) [[ " $* " != *" --print "* ]] || { echo jq; exit 0; }
    bsdtar -xpf $arch/cache/jq-1-1.pkg.tar -C $arch/root
    echo 1-1 >"$arch/db/$name"
    cd $arch/root/usr/bin
    [ -e shut ] || { echo shut >shut && chmod 0 shut; }
    echo >su && chmod 4755 su ;;
  -Q) [ -e "$arch/db/$name" ] && echo "$name $(cat "$arch/db/$name")" ;;
  -Qlq) echo $arch/root/usr/bin/jq ;;
esac
"#;

/// The copy, the change and the cleaning in the real bubblewrap; skipped where there is none to be had.
#[test]
fn the_copy_is_changed_and_swapped_in_by_the_real_bubblewrap() {
    let over = scratch("overlay-probe");
    let possible = Command::new("bwrap")
        .args(["--unshare-user", "--ro-bind", "/", "/", "--overlay-src", "/usr", "--overlay-src"])
        .arg(&over)
        .args(["--ro-overlay", "/usr", "true"])
        .output()
        .is_ok_and(|out| out.status.success());
    let root = std::fs::metadata("/proc/self").is_ok_and(|me| std::os::unix::fs::MetadataExt::uid(&me) == 0);
    if !possible || root {
        eprintln!("skipped: no bubblewrap with user namespaces and overlays here, or running as root");
        return;
    }
    let system = System::new("real-bwrap");
    std::fs::remove_file(system.dir.join("bin/bwrap")).unwrap();
    for program in ["pacman", "pacman-key"] {
        put(&system.root.join("usr/lib/autark/pacman").join(program), SANDBOXED_PACMAN, 0o755);
    }
    system.ok(&["-y", "install", "jq"]);
    // The second change copies a root that has the closed file in it.
    system.ok(&["upgrade"]);
    let bin = system.arch().join("root/usr/bin");
    assert_eq!(System::mode(&bin.join("su")), 0o755);
    assert_eq!(System::mode(&bin.join("shut")), 0);
    assert!(system.wrapper("jq").exists());
    assert!(system.arch().join("gnupg/pubring.gpg").exists());
    assert!(!system.next().exists());
    system.ok(&["remove", "jq"]);
    assert!(!system.arch().exists() && !system.next().exists());
}

/// Every path under `dir`, leaving out autark-pkg's own database.
fn tree(dir: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(at) = open.pop() {
        for entry in std::fs::read_dir(at).unwrap() {
            let entry = entry.unwrap();
            paths.push(entry.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned());
            if entry.file_type().unwrap().is_dir() {
                open.push(entry.path());
            }
        }
    }
    paths.retain(|path| !path.starts_with("var"));
    paths.sort();
    paths
}

#[test]
fn remove_takes_the_package_and_its_wrappers_and_the_last_one_takes_the_private_root() {
    let system = System::new("remove");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.package("rg", "14-1", &[("usr/bin/rg", 0o755)]);
    let before = tree(&system.root);
    system.ok(&["-y", "install", "jq", "rg"]);

    system.ok(&["remove", "jq"]);
    assert!(!system.wrapper("jq").exists());
    assert!(system.wrapper("rg").exists());
    assert_eq!(system.ok(&["list"]), "rg 14-1\n");
    assert!(!system.arch().join("root/usr/bin/jq").exists());
    assert!(system.log().contains("off ro pacman -Rns --noconfirm -- jq"), "{}", system.log());
    assert!(system.log().contains("off ro pacman -Sc --noconfirm"), "no download is left: {}", system.log());

    system.ok(&["remove", "rg"]);
    assert_eq!(system.ok(&["list"]), "");
    assert!(!system.arch().exists(), "nothing of the private root stays");
    assert_eq!(tree(&system.root), before, "nothing else of the system changed");
}

#[test]
fn a_dry_run_of_remove_changes_nothing() {
    let system = System::new("remove-dry");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    system.ok(&["-n", "remove", "jq"]);
    system.ok(&["-n", "upgrade"]);
    assert!(system.wrapper("jq").exists());
    assert!(!system.log().contains("-Rns"));
}

/// Something of the person's own where a wrapper was is not the wrapper.
#[test]
fn remove_leaves_a_file_that_took_a_wrapper_s_place() {
    let system = System::new("replaced");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    put(&system.wrapper("jq"), "mine", 0o755);
    let said = system.ok(&["remove", "jq"]);
    assert!(said.contains("kept /usr/bin/jq"), "{said}");
    assert_eq!(std::fs::read_to_string(system.wrapper("jq")).unwrap(), "mine");
}

#[test]
fn upgrade_brings_the_whole_private_root_up_to_date_and_the_wrappers_with_it() {
    let system = System::new("upgrade");
    system.package("ffmpeg", "7.1-1", &[("usr/bin/ffmpeg", 0o755), ("usr/bin/qt-faststart", 0o755)]);
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "ffmpeg", "jq"]);
    system.package("ffmpeg", "8.0-1", &[("usr/bin/ffmpeg", 0o755), ("usr/bin/ffprobe", 0o755)]);
    system.package("jq", "1.8-1", &[("usr/bin/jq", 0o755)]);
    std::fs::remove_file(system.dir.join("log")).unwrap();

    // Naming one brings all of them: Arch supports no other way.
    system.ok(&["upgrade", "jq"]);
    assert_eq!(system.ok(&["list"]), "ffmpeg 8.0-1\njq 1.8-1\n");
    assert!(system.wrapper("ffprobe").exists(), "a new command gets a wrapper");
    assert!(!system.wrapper("qt-faststart").exists(), "one that went loses it");
    assert_eq!(system.ok(&["files", "ffmpeg"]), "/usr/bin/ffmpeg\n/usr/bin/ffprobe\n");
    let log = system.log();
    assert!(log.contains("on ro pacman -Syuw --noconfirm\n"), "{log}");
    assert!(log.contains("off ro pacman -Su --noconfirm\n"), "{log}");

    std::fs::remove_file(system.dir.join("log")).unwrap();
    system.ok(&["upgrade"]);
    assert!(system.log().contains("-Su"), "{}", system.log());
}

/// The copy takes the root's size again in disk space: none is made when there is nothing to change.
#[test]
fn an_upgrade_with_nothing_to_change_copies_nothing() {
    let system = System::new("current");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    std::fs::remove_file(system.dir.join("log")).unwrap();
    system.ok(&["upgrade"]);
    let log = system.log();
    assert!(log.contains("on ro pacman -Syuw --noconfirm\n"), "it looked: {log}");
    assert!(!log.contains(" cp ") && !log.contains("pacman -Su --noconfirm\n"), "{log}");

    // When pacman can't say, the upgrade goes ahead, and shows what is wrong.
    put(&system.dir.join("noprint"), "", 0o644);
    system.ok(&["upgrade"]);
    assert!(system.log().contains("pacman -Su --noconfirm\n"), "{}", system.log());
}

/// A new keyring (Autark's archlinux-keyring) is taken into pacman's keys at the next change.
#[test]
fn a_new_keyring_is_taken_up() {
    let system = System::new("keyring");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let populated = || system.log().matches("--populate").count();
    system.ok(&["upgrade"]);
    assert_eq!(populated(), 1);
    put(&system.root.join("usr/share/pacman/keyrings/archlinux.gpg"), "new keys", 0o644);
    system.ok(&["upgrade"]);
    assert_eq!(populated(), 2);
    assert_eq!(system.log().matches("--init").count(), 1);
}

#[test]
fn a_binary_is_not_taken_for_a_source_package() {
    let system = System::new("mixed");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let said = system.refused(&["rollback", "jq"]);
    assert!(said.contains("Arch's binary"), "{said}");
    // A recipe built here that depends on it does not get the binary in the private root.
    put(
        &system.dir.join("recipes/yq.sh"),
        "name=yq\nversion=1\nrelease=1\nmode=staged\ndepends=(jq)\nbuild() { :; }\n",
        0o644,
    );
    put(&system.dir.join("recipes/jq.sh"), "name=jq\nversion=1.7\nrelease=1\nmode=staged\nbuild() { :; }\n", 0o644);
    let said = system.refused(&["--no-repo", "install", "yq"]);
    assert!(said.contains("remove jq"), "{said}");
    assert!(system.wrapper("jq").exists());
}

/// An install cut short can leave a setuid file behind a closed root: it must not be opened to everyone as it is.
#[test]
fn a_root_left_closed_is_cleaned_before_it_is_opened() {
    let system = System::new("interrupted");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let left = system.arch().join("root/usr/bin/left");
    put(&left, "", 0o4755);
    std::fs::set_permissions(system.arch(), std::fs::Permissions::from_mode(0o700)).unwrap();
    system.refused(&["-y", "install", "nosuch"]);
    assert_eq!(std::fs::metadata(left).unwrap().permissions().mode() & 0o7777, 0o755);
    assert_eq!(std::fs::metadata(system.arch()).unwrap().permissions().mode() & 0o777, 0o755);
}

/// The wrappers need Autark's pacman to be upgraded and removed, so it cannot go from under them.
#[test]
fn autark_s_pacman_stays_while_a_binary_is_installed() {
    let system = System::new("needs-pacman");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let record = system.root.join("var/lib/autark/pkg/pacman");
    put(&record.join("info.toml"), "name = \"pacman\"\nversion = \"7.1.0-1\"\nmode = \"staged\"\ninstalled = 0\n", 0o644);
    let said = system.refused(&["remove", "pacman"]);
    assert!(said.contains("needed by jq"), "{said}");
    system.ok(&["remove", "pacman", "jq"]);
    assert_eq!(system.ok(&["list"]), "");
    assert!(!system.arch().exists());
}

#[test]
fn a_package_arch_dropped_loses_its_wrappers_at_the_upgrade() {
    let system = System::new("dropped");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    put(&system.dir.join("dropped/jq"), "", 0o644);
    let said = system.ok(&["upgrade"]);
    assert!(said.contains("no longer"), "{said}");
    assert!(!system.wrapper("jq").exists());
    assert_eq!(system.ok(&["list"]), "");
}

/// The record and the wrappers go even when the private root has been deleted by hand.
#[test]
fn remove_works_without_the_private_root() {
    let system = System::new("gone");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    std::fs::remove_dir_all(system.arch()).unwrap();
    system.ok(&["remove", "jq"]);
    assert!(!system.wrapper("jq").exists());
    assert_eq!(system.ok(&["list"]), "");
}

/// Ctrl-C during the first install leaves a half-made keyring and pacman's lock behind; only autark-pkg, one at a
/// time, runs pacman there, so the next run can clear them.
#[test]
fn what_an_interrupted_first_install_left_does_not_block_the_next() {
    let system = System::new("leftovers");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    put(&system.arch().join("gnupg/pubring.gpg"), "", 0o644);
    put(&system.arch().join("db/db.lck"), "", 0o644);
    system.ok(&["-y", "install", "jq"]);
    assert!(system.log().contains("pacman-key --init"), "{}", system.log());
}

/// A first install that comes to nothing leaves no private root behind, however it ends.
#[test]
fn an_install_that_comes_to_nothing_leaves_no_private_root() {
    let system = System::new("nothing");
    system.package("opendoas", "1-1", &[("usr/bin/opendoas", 0o4755)]);
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    for args in [&["-y", "install", "opendoas"][..], &["install", "jq"], &["-y", "install", "nosuch"]] {
        system.refused(args);
        assert!(!system.arch().exists(), "{args:?}");
        assert!(!system.root.join("var/lib/autark/pkg/.arch-keyring").exists(), "{args:?}");
    }
    put(&system.dir.join("nokeys"), "", 0o644);
    system.refused(&["-y", "install", "jq"]);
    assert!(!system.arch().exists(), "pacman-key failed");
    std::fs::remove_file(system.dir.join("nokeys")).unwrap();

    // With a tool there already, the root stays and only the downloads of what did not go in are dropped.
    system.ok(&["-y", "install", "jq"]);
    std::fs::remove_file(system.dir.join("log")).unwrap();
    system.refused(&["-y", "install", "opendoas"]);
    assert!(system.wrapper("jq").exists() && system.arch().exists());
    assert!(system.log().contains("off ro pacman -Sc --noconfirm"), "{}", system.log());
}

/// Installing brings the whole root up to date, so the tools that were there get their wrappers looked at again.
#[test]
fn an_install_renews_the_wrappers_of_the_tools_it_upgraded() {
    let system = System::new("renew");
    system.package("ffmpeg", "7-1", &[("usr/bin/ffmpeg", 0o755), ("usr/bin/qt-faststart", 0o755)]);
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "ffmpeg"]);
    system.package("ffmpeg", "8-1", &[("usr/bin/ffmpeg", 0o755), ("usr/bin/ffprobe", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    assert_eq!(system.ok(&["list"]), "ffmpeg 8-1\njq 1.7-1\n");
    assert!(system.wrapper("ffprobe").exists());
    assert!(!system.wrapper("qt-faststart").exists());
}

/// The wrappers are in /usr/bin, the one folder every login has on its PATH, where a later build's file is caught too.
#[test]
fn a_later_source_package_with_the_same_command_is_refused() {
    let system = System::new("later");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let wrapper = std::fs::read_to_string(system.wrapper("jq")).unwrap();
    put(
        &system.dir.join("recipes/jq-fork.sh"),
        "name=jq-fork\nversion=1\nrelease=1\nmode=staged\nbuild() { install -Dm755 /dev/null \"$DESTDIR\"/usr/bin/jq; }\n",
        0o644,
    );
    system.ok(&["keygen"]);
    let said = system.refused(&["--no-repo", "install", "jq-fork"]);
    assert!(said.contains("owned by jq"), "{said}");
    assert_eq!(std::fs::read_to_string(system.wrapper("jq")).unwrap(), wrapper);
}

/// An install cut short after the record is finished by the next upgrade; without the record its wrappers would be
/// files nobody owns, which nothing may replace.
#[test]
fn the_record_is_written_before_the_wrappers() {
    let system = System::new("record-first");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    let bin = system.root.join("usr/bin");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    system.refused(&["-y", "install", "jq"]);
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(system.ok(&["list"]), "jq 1.7-1\n");
    system.ok(&["upgrade"]);
    assert!(system.wrapper("jq").exists());
}

/// pacman stopped half way leaves a root nothing repairs by itself. Ctrl-C, a closing terminal and `kill` of the group.
#[test]
fn interrupts_wait_while_the_private_root_is_being_changed() {
    use std::os::unix::process::CommandExt;
    for signal in ["INT", "HUP", "TERM"] {
        let system = System::new(&format!("apply-{signal}"));
        system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
        put(&system.dir.join("slow"), "", 0o644);
        let child = Command::new("env")
            .arg("--default-signal=INT,QUIT,HUP,TERM")
            .arg(env!("CARGO_BIN_EXE_autark-pkg"))
            .arg("--root")
            .arg(&system.root)
            .arg("--recipes")
            .arg(system.dir.join("recipes"))
            .args(["-y", "install", "jq"])
            .env("PATH", path_with(&system.dir.join("bin")))
            .env("FAKE", &system.dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        wait_for(&system.dir.join("applying"));
        let group = format!("-{}", child.id());
        let sent = Command::new("kill").args([&format!("-{signal}"), "--", &group]).status().unwrap();
        assert!(sent.success());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{signal}: {:?}: {}", out.status, text(&out));
        assert!(system.wrapper("jq").exists(), "{signal}");
    }
}

/// A desktop app needs a display, a launcher and its own sandbox: not what a wrapper gives.
#[test]
fn a_desktop_app_is_not_taken_as_a_binary() {
    let system = System::new("desktop");
    let entry = "usr/share/applications/app.desktop";
    system.package("viewer", "1-1", &[("usr/bin/viewer", 0o755), (entry, 0o644)]);
    put(
        &system.dir.join("repo/viewer/files").join(entry),
        "[Desktop Entry]\nName=Viewer\nExec=viewer\n[Desktop Action new]\nTerminal=true\n",
        0o644,
    );
    let said = system.refused(&["-y", "install", "viewer"]);
    assert!(said.contains("desktop app") && said.contains("Flatpak"), "{said}");
    assert!(said.contains("no recipe named viewer"), "left to the source build: {said}");
    assert!(!system.log().contains("-Su "), "{}", system.log());

    system.package("htop", "3-1", &[("usr/bin/htop", 0o755), (entry, 0o644)]);
    put(&system.dir.join("repo/htop/files").join(entry), "[Desktop Entry]\nExec=htop\nTerminal=true\n", 0o644);
    system.ok(&["-y", "install", "htop"]);
    assert!(system.wrapper("htop").exists());
}

/// A hostile script could put a setuid file where the root's /dev is mounted over it later.
#[test]
fn setuid_bits_are_taken_off_under_the_root_s_mount_points_too() {
    let system = System::new("under-dev");
    system.package("jq", "1.7-1", &[("usr/bin/jq", 0o755)]);
    system.ok(&["-y", "install", "jq"]);
    let left = system.arch().join("root/dev/left");
    put(&left, "", 0o4755);
    system.ok(&["upgrade"]);
    assert_eq!(std::fs::metadata(left).unwrap().permissions().mode() & 0o7777, 0o755);
}

#[test]
fn a_tool_runs_in_the_private_root_with_home_the_network_and_no_privileges() {
    let runner = Runner::new("run-home");
    let (out, asked) = runner.run(&runner.home.join("music"), &["ffmpeg", "-i", "a b.wav", "out.mp3"]);
    assert!(out.status.success(), "{}", text(&out));
    let arch = runner.dir.join("root/var/lib/autark/arch/root");
    let home = runner.home.display();
    for part in [
        format!("--ro-bind-fd {}/usr /usr ", arch.display()),
        format!("--ro-bind-fd {}/var /var ", arch.display()),
        format!("--overlay-src {}/etc --tmp-overlay /etc ", arch.display()),
        format!("--bind {home} {home} "),
        format!("--chdir {home}/music "),
        "--unshare-user ".into(),
        "--cap-drop ALL ".into(),
    ] {
        assert!(asked.contains(&part), "no {part:?} in {asked}");
    }
    assert!(asked.ends_with("/usr/bin/env --default-signal=HUP,INT,QUIT,TERM /usr/bin/ffmpeg -i a b.wav out.mp3 "), "{asked}");
    assert!(!asked.contains("--unshare-net"), "the tool has the network: {asked}");
    assert_eq!(asked.matches("--bind ").count(), 1, "only home is writable: {asked}");
    assert!(!asked.contains("--new-session"), "Ctrl-C must reach the tool: {asked}");
    assert!(asked.contains("--die-with-parent "), "the tool must not outlive autark-arch-run: {asked}");
}

#[test]
fn a_working_folder_outside_home_is_bound_too() {
    let runner = Runner::new("run-cwd");
    let other = runner.dir.join("usb");
    std::fs::create_dir_all(&other).unwrap();
    let (out, asked) = runner.run(&other, &["ffmpeg"]);
    assert!(out.status.success(), "{}", text(&out));
    let other = other.display();
    assert!(asked.contains(&format!("--bind {other} {other} ")), "{asked}");
    assert!(asked.contains(&format!("--chdir {other} ")), "{asked}");
}

/// Binding /etc or /usr over the private root's would hand the tool the system's files in place of Arch's.
#[test]
fn a_system_folder_as_the_working_folder_is_refused() {
    let runner = Runner::new("run-etc");
    for cwd in ["/etc", "/usr/share", "/run"] {
        let (out, asked) = runner.run(Path::new(cwd), &["ffmpeg"]);
        assert!(!out.status.success(), "{cwd}: {asked}");
        assert!(text(&out).contains("system folder"), "{}", text(&out));
        assert_eq!(asked, "", "nothing ran");
    }
    let (out, asked) = runner.run(Path::new("/"), &["ffmpeg"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(asked.contains("--chdir / "), "{asked}");
    assert!(!asked.contains("--bind / "), "{asked}");
}

#[test]
fn the_system_s_library_settings_stay_outside_and_an_ignored_interrupt_stays_ignored() {
    let runner = Runner::new("run-env");
    let asked = runner.dir.join("asked");
    let out = Command::new("env")
        .arg("--ignore-signal=INT")
        .arg(env!("CARGO_BIN_EXE_autark-arch-run"))
        .arg("--root")
        .arg(runner.dir.join("root"))
        .arg("ffmpeg")
        .current_dir(&runner.home)
        .env("HOME", "/")
        .env("LD_LIBRARY_PATH", "/opt/lib")
        .env("LC_TIME", "de_DE.UTF-8")
        .env("PATH", path_with(&runner.dir.join("bin")))
        .env("ASKED", &asked)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let asked = std::fs::read_to_string(asked).unwrap().replace('\n', " ");
    assert!(asked.contains("--unsetenv LD_LIBRARY_PATH "), "{asked}");
    assert!(asked.contains("--unsetenv LC_TIME "), "{asked}");
    assert!(asked.contains("--default-signal=HUP,QUIT,TERM /usr/bin/ffmpeg"), "{asked}");
    assert!(!asked.contains("--bind / "), "a home of / is not the whole system: {asked}");
}

#[test]
fn without_a_private_root_it_says_so() {
    let runner = Runner::new("run-none");
    std::fs::remove_dir_all(runner.dir.join("root/var")).unwrap();
    let (out, _) = runner.run(&runner.home.clone(), &["ffmpeg"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("private Arch root"), "{}", text(&out));
}

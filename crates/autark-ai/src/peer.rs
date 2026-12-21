//! Who is at the other end of a Unix socket, from the kernel, not from anything the caller says: a pidfd for the
//! peer (`SO_PEERPIDFD`, taken when it connected), its uid and cgroup id from `PIDFD_GET_INFO`, and its program and
//! cgroup path from `/proc`. The pidfd pins the process, so once `/proc` is read the pidfd is asked again: if the
//! process is still alive, the pid wasn't reused in between. The cgroup path must name the directory whose inode is
//! the id the kernel gave, so a path read from `/proc` can't be swapped for another. The program is the file the
//! process runs, opened through `/proc/<pid>/exe` and named by its device and inode, not by the path the link
//! shows: a file replaced or deleted since it started is not the file at that path any more.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;

/// The peer of a socket, as the kernel knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub pid: u32,
    /// The effective uid.
    pub uid: u32,
    /// Where `/proc/<pid>/exe` points, ` (deleted)` and all: for messages only.
    pub exe: String,
    /// The device and inode of the file it runs, from opening `/proc/<pid>/exe`.
    pub exe_file: (u64, u64),
    /// The device and inode of its mount namespace, `/proc/<pid>/ns/mnt`.
    pub mount_ns: (u64, u64),
    /// The cgroup v2 path, such as `/user.slice/user-1000.slice/session-2.scope`.
    pub cgroup: String,
}

impl Peer {
    /// The process at the other end of `stream`.
    pub fn of(stream: &UnixStream) -> io::Result<Self> {
        let pidfd = peer_pidfd(stream)?;
        let info = pidfd_info(&pidfd)?;
        let exe = std::fs::read_link(format!("/proc/{}/exe", info.pid))?
            .to_string_lossy()
            .into_owned();
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", info.pid))?;
        let cgroup = cgroup
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .ok_or_else(|| other("the peer has no cgroup v2 path"))?
            .to_owned();
        let directory = std::fs::metadata(format!("/sys/fs/cgroup{cgroup}"))?;
        if directory.ino() != info.cgroupid {
            return Err(other("the peer's cgroup path doesn't match its cgroup id"));
        }
        let exe_file =
            identity(&std::fs::File::open(format!("/proc/{}/exe", info.pid))?.metadata()?);
        let mount_ns = identity(&std::fs::metadata(format!("/proc/{}/ns/mnt", info.pid))?);
        // Still the same process: /proc/<pid> above was its own, not a newer one's with the pid reused.
        let again = pidfd_info(&pidfd)?;
        if again.pid != info.pid || again.cgroupid != info.cgroupid {
            return Err(other("the peer changed while it was looked at"));
        }
        Ok(Self {
            pid: info.pid,
            uid: info.euid,
            exe,
            exe_file,
            mount_ns,
            cgroup,
        })
    }

    /// The program, as `/proc/<pid>/exe` names it.
    pub fn program(&self) -> &str {
        &self.exe
    }
}

/// A file's device and inode.
pub fn identity(metadata: &std::fs::Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

/// This process's mount namespace.
pub fn own_mount_ns() -> io::Result<(u64, u64)> {
    Ok(identity(&std::fs::metadata("/proc/self/ns/mnt")?))
}

fn other(why: &str) -> io::Error {
    io::Error::other(why.to_owned())
}

/// `SO_PEERPIDFD` (Linux 6.5): the peer as it was when it connected.
const SO_PEERPIDFD: libc::c_int = 77;

fn peer_pidfd(stream: &UnixStream) -> io::Result<OwnedFd> {
    let mut fd: libc::c_int = -1;
    let mut size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `fd` and `size` are valid for writes of the sizes given, and the socket is open for the call.
    let done = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            SO_PEERPIDFD,
            (&raw mut fd).cast(),
            &raw mut size,
        )
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    if fd < 0 {
        return Err(other("the kernel gave no pidfd for the peer"));
    }
    // SAFETY: the kernel just opened `fd` for us, and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// `struct pidfd_info` from `linux/pidfd.h`, its first version (64 bytes).
#[repr(C)]
#[derive(Default)]
struct PidfdInfo {
    mask: u64,
    cgroupid: u64,
    pid: u32,
    tgid: u32,
    ppid: u32,
    ruid: u32,
    rgid: u32,
    euid: u32,
    egid: u32,
    suid: u32,
    sgid: u32,
    fsuid: u32,
    fsgid: u32,
    exit_code: i32,
}

const PIDFD_INFO_PID: u64 = 1 << 0;
const PIDFD_INFO_CREDS: u64 = 1 << 1;
const PIDFD_INFO_CGROUPID: u64 = 1 << 2;
/// `_IOWR(0xFF, 11, struct pidfd_info)` (Linux 6.13).
const PIDFD_GET_INFO: libc::c_ulong =
    (3 << 30) | ((std::mem::size_of::<PidfdInfo>() as libc::c_ulong) << 16) | (0xFF << 8) | 11;

fn pidfd_info(pidfd: &OwnedFd) -> io::Result<PidfdInfo> {
    let mut info = PidfdInfo {
        mask: PIDFD_INFO_PID | PIDFD_INFO_CREDS | PIDFD_INFO_CGROUPID,
        ..PidfdInfo::default()
    };
    // SAFETY: `info` is a `struct pidfd_info` the kernel may write, and the pidfd is open for the call.
    let done = unsafe { libc::ioctl(pidfd.as_raw_fd(), PIDFD_GET_INFO, &raw mut info) };
    if done != 0 {
        // ESRCH: the process has gone.
        return Err(io::Error::last_os_error());
    }
    let wanted = PIDFD_INFO_PID | PIDFD_INFO_CREDS | PIDFD_INFO_CGROUPID;
    if info.mask & wanted != wanted {
        return Err(other(
            "the kernel didn't say the peer's pid, uid and cgroup",
        ));
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_struct_is_the_kernels_first_version() {
        assert_eq!(std::mem::size_of::<PidfdInfo>(), 64);
        assert_eq!(PIDFD_GET_INFO, 0xC040_FF0B);
    }

    #[test]
    fn a_socket_pair_names_this_process() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let peer = Peer::of(&ours).unwrap();
        drop(theirs);
        assert_eq!(peer.pid, std::process::id());
        // SAFETY: geteuid has no preconditions.
        assert_eq!(peer.uid, unsafe { libc::geteuid() });
        assert_eq!(
            std::path::Path::new(peer.program()),
            std::env::current_exe().unwrap()
        );
        let exe = std::fs::metadata(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(peer.exe_file, identity(&exe));
        assert_eq!(peer.mount_ns, own_mount_ns().unwrap());
        let own = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        assert_eq!(format!("0::{}\n", peer.cgroup), own);
    }
}

//! Writing what an app pastes, for the tools that put something on the clipboard themselves (the launcher, screenshots).
//! A pipe holds 64 KB, so writing a picture waits for the app to read it. That is done on a thread for each paste, or one
//! app that never reads would keep all the others from pasting; these are the limits on those threads.

use std::io;
use std::os::fd::OwnedFd;
use std::time::Duration;

/// How many pastes are written at once: more than anyone makes, and few enough that an app that asks again and again
/// cannot fill the process with threads.
pub const MAX_PASTES: usize = 32;
/// How long an app may read nothing of its paste before it is given up.
pub const STALLED: Duration = Duration::from_secs(30);

/// Writes `data` to the pipe `fd`, giving up when its reader takes nothing for `stalled`.
pub fn write_within(fd: OwnedFd, mut data: &[u8], stalled: Duration) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::Errno;
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    rustix::fs::fcntl_setfl(&fd, flags | rustix::fs::OFlags::NONBLOCK)?;
    let timeout = Timespec {
        tv_sec: stalled.as_secs() as _,
        tv_nsec: stalled.subsec_nanos() as _,
    };
    while !data.is_empty() {
        match rustix::io::write(&fd, data) {
            Ok(written) => data = &data[written..],
            Err(Errno::INTR) => {}
            // The pipe is full: wait until there is room, or the reader is gone (the next write says so).
            Err(Errno::AGAIN) => {
                match poll(&mut [PollFd::new(&fd, PollFlags::OUT)], Some(&timeout)) {
                    Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                    Ok(_) | Err(Errno::INTR) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::Instant;

    #[test]
    fn a_paste_nobody_reads_is_given_up() {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let start = Instant::now();
        let stalled = Duration::from_millis(200);
        let given_up = write_within(writer.into(), &[7; 300_000], stalled);
        assert_eq!(given_up.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() >= stalled);
        // The pipe is closed, so the app that reads on after all comes to an end.
        let mut read = Vec::new();
        reader.read_to_end(&mut read).unwrap();
        assert!(!read.is_empty() && read.len() < 300_000);

        // A slow reader is no stalled one.
        let (mut reader, writer) = std::io::pipe().unwrap();
        let slow = std::thread::spawn(move || {
            let (mut read, mut chunk) = (0, [0u8; 60_000]);
            loop {
                std::thread::sleep(Duration::from_millis(60));
                match reader.read(&mut chunk).unwrap() {
                    0 => return read,
                    some => read += some,
                }
            }
        });
        write_within(writer.into(), &[7; 500_000], stalled).unwrap();
        assert_eq!(slow.join().unwrap(), 500_000);
    }
}

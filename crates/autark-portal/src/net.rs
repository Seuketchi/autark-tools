//! Sockets that go out of one link. The portal's own DNS server and the probe's server are reached through the Wi-Fi
//! link that has the portal, even when another link (a wired one, a tunnel) also has a route to the same addresses.
//!
//! rustix 1.1 has no `SO_BINDTODEVICE`, so it is set here with `libc::setsockopt` on the socket's descriptor: the only
//! `unsafe` in the crate.

use std::io;
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::os::fd::{AsFd, AsRawFd};
use std::time::Duration;

use rustix::net::{AddressFamily, SocketType, sockopt};

/// Makes `socket` send and receive only through the interface called `device`.
pub fn bind_device<S: AsFd>(socket: &S, device: &str) -> io::Result<()> {
    let name = device.as_bytes();
    // An interface name is at most 15 bytes (IFNAMSIZ - 1) and has no NUL.
    if name.is_empty() || name.len() > 15 || name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not an interface name",
        ));
    }
    // SAFETY: the descriptor is open for as long as `socket` is borrowed, and the pointer and length describe `name`.
    let status = unsafe {
        libc::setsockopt(
            socket.as_fd().as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            name.as_ptr().cast(),
            name.len() as libc::socklen_t,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A UDP socket, bound to `device` when one is named. A device that cannot be bound to is an error: sending a portal's
/// DNS question out of the wrong link is worse than not asking.
pub fn udp(device: Option<&str>) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    if let Some(device) = device {
        bind_device(&socket, device)?;
    }
    Ok(socket)
}

/// A TCP connection to `to` (IPv4), through `device` when one is named, giving up after `timeout`.
pub fn tcp(to: SocketAddr, device: Option<&str>, timeout: Duration) -> io::Result<TcpStream> {
    let SocketAddr::V4(to) = to else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "IPv4 only"));
    };
    let socket = rustix::net::socket(AddressFamily::INET, SocketType::STREAM, None)?;
    if let Some(device) = device {
        bind_device(&socket, device)?;
    }
    // A blocking connect gives up after the send timeout.
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Send, Some(timeout))?;
    rustix::net::connect(&socket, &to)?;
    Ok(TcpStream::from(socket))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_name_has_to_be_one() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        for bad in ["", "0123456789abcdef", "a\0b"] {
            assert_eq!(
                bind_device(&socket, bad).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_socket_bound_to_the_loopback_link_still_talks_to_it() {
        // `lo` is on every machine, and binding to it needs no privilege on the kernels this runs on.
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = match udp(Some("lo")) {
            Ok(client) => client,
            // Where the kernel refuses an unprivileged bind to a device, there is nothing to check here.
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => return,
            Err(err) => panic!("{err}"),
        };
        client.send_to(b"hi", server.local_addr().unwrap()).unwrap();
        let mut buffer = [0u8; 8];
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(server.recv_from(&mut buffer).unwrap().0, 2);
    }

    #[test]
    fn a_device_that_does_not_exist_is_an_error() {
        assert!(udp(Some("nonexistent0")).is_err());
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let to = server.local_addr().unwrap();
        assert!(tcp(to, Some("nonexistent0"), Duration::from_secs(1)).is_err());
    }

    #[test]
    fn tcp_connects_with_and_without_a_device() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let to = server.local_addr().unwrap();
        assert!(tcp(to, None, Duration::from_secs(1)).is_ok());
        match tcp(to, Some("lo"), Duration::from_secs(1)) {
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {}
            Err(err) => panic!("{err}"),
        }
    }
}

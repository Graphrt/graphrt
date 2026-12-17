//! A TCP port for a process the test starts, which no other test can be given.
//!
//! `TcpListener::bind("127.0.0.1:0")`, read the port, drop the listener: the
//! port goes back to the kernel's ephemeral range, and the next `bind` to port
//! 0 of any test process running next to this one can be given it before the
//! child has bound it. Then the child cannot bind, and the test's requests go
//! to the server of the other test. Queue run 49981363976 lost two tests to
//! one such port: `gateway_failover` took it for its gateways, the fake model
//! of `gateway_freeze` was given it, and the health polls of the first were
//! counted as model requests by the second.
//!
//! [`free_port`] takes ports from below every platform's default ephemeral
//! range (Linux 32768 to 60999, macOS and Windows 49152 to 65535), so a `bind`
//! to port 0 never returns one. Between the tests that call it, the port is
//! held by a UDP socket on the same number for as long as the test process
//! lives: UDP ports are apart from TCP ports, so the child binds its TCP port
//! freely, and the kernel frees the hold when the process ends, however it
//! ends.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// First port handed out.
const FIRST: u16 = 20_000;
/// How many ports there are to hand out, from [`FIRST`] upwards.
const COUNT: u16 = 10_000;

/// The UDP sockets that hold this process's ports, kept until it exits.
static HELD: Mutex<Vec<UdpSocket>> = Mutex::new(Vec::new());
/// Ports this process tried so far: the next call goes on after them.
static TRIED: AtomicU32 = AtomicU32::new(0);

/// A TCP port on 127.0.0.1 that nothing listens on, for a child process to
/// bind. It stays this test process's own until the process ends.
pub fn free_port() -> u16 {
    // Test processes that run side by side start their search apart.
    let start = std::process::id().wrapping_mul(7919);
    for _ in 0..COUNT {
        let step = TRIED.fetch_add(1, Ordering::Relaxed);
        let offset = u16::try_from(start.wrapping_add(step) % u32::from(COUNT)).expect("below COUNT");
        let port = FIRST + offset;
        // Held by another test process (or this one) when this fails.
        let Ok(hold) = UdpSocket::bind(("127.0.0.1", port)) else { continue };
        // Something that is not a test listens there when this connects. A connection
        // and not a `bind`: on macOS a socket is not made close on exec in one step, so a
        // listener of this probe can be inherited by the child another test thread starts
        // at that moment, and the port then stays taken for as long as that child lives
        // (release run 50039786441, `Address already in use` in the test below). A
        // connection that is inherited takes no port. The time limit is for Windows,
        // which tries a refused connection again for about two seconds.
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        if TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_ok() {
            continue;
        }
        HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(hold);
        return port;
    }
    panic!("no free TCP port from {FIRST} to {}", FIRST + (COUNT - 1));
}

#[test]
fn a_port_is_handed_out_once_and_a_child_can_bind_it() {
    let first = free_port();
    let second = free_port();
    assert_ne!(first, second);
    for port in [first, second] {
        assert!((FIRST..FIRST + COUNT).contains(&port), "{port}");
        // What a child process does with it.
        TcpListener::bind(("127.0.0.1", port)).unwrap();
        // Another test process asking for the same port finds it held.
        assert!(UdpSocket::bind(("127.0.0.1", port)).is_err(), "{port} is not held");
    }
}

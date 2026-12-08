//! The only way out of the network for a plugin that declares `permissions.domains`.
//!
//! The sandbox lets the process connect to one TCP port: this proxy's, on
//! 127.0.0.1. The plugin reaches the Internet through `HTTPS_PROXY`, so a
//! `CONNECT host:port` is all it can ask for, and the host name in it is what
//! is checked against the manifest. The proxy resolves the name itself and
//! refuses private and loopback addresses (a declared name that points at
//! `169.254.169.254` is not a way to the cloud metadata service), so DNS answers
//! cannot be used to get around the list either. TLS is not opened: the proxy
//! sees the destination, not the traffic.

use std::collections::HashSet;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use graphrt_plugin::domain_matches;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener};
use tokio::task::{JoinHandle, JoinSet};

/// Longest request head the proxy reads.
const MAX_HEAD_BYTES: usize = 8 * 1024;
/// How long a client may take to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// How long connecting to the destination may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Tunnels open at once; more wait for the plugin to close one.
const MAX_TUNNELS: usize = 64;
/// Refusals reported on stderr per proxy, so a loop cannot flood it.
const MAX_REPORTED: usize = 20;

/// A running proxy for one plugin process. Dropping it stops it and closes its tunnels.
#[derive(Debug)]
pub struct Proxy {
    port: u16,
    task: JoinHandle<()>,
}

/// Where the proxy listens.
enum Listening {
    Tcp(TcpListener),
    Unix(UnixListener),
}

impl Proxy {
    /// Listen on a free loopback port for the plugin called `plugin`, letting
    /// through the hosts that `domains` (the manifest's entries) name.
    ///
    /// @throws io::Error - No port could be bound.
    pub async fn start(plugin: &str, domains: Vec<String>) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let rules = Arc::new(Rules { plugin: plugin.to_owned(), domains, reported: Mutex::new(HashSet::new()) });
        let task = tokio::spawn(accept_loop(Listening::Tcp(listener), rules));
        Ok(Self { port, task })
    }

    /// Listen on a Unix socket at `path` instead: for a plugin in its own network namespace, which
    /// cannot reach this process's loopback at all. A forwarder inside the namespace connects here.
    ///
    /// @throws io::Error - The socket could not be bound.
    #[cfg(target_os = "linux")]
    pub fn start_unix(plugin: &str, domains: Vec<String>, path: &std::path::Path) -> io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        let rules = Arc::new(Rules { plugin: plugin.to_owned(), domains, reported: Mutex::new(HashSet::new()) });
        let task = tokio::spawn(accept_loop(Listening::Unix(listener), rules));
        Ok(Self { port: 0, task })
    }

    /// The port to give the plugin as its proxy.
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Rules {
    plugin: String,
    domains: Vec<String>,
    reported: Mutex<HashSet<String>>,
}

impl Rules {
    /// Report a refusal once per destination.
    fn refused(&self, host: &str, port: u16, why: &str) {
        let Ok(mut reported) = self.reported.lock() else { return };
        if reported.len() < MAX_REPORTED && reported.insert(format!("{host}:{port}")) {
            // The host name comes from the plugin: print it escaped.
            eprintln!(
                "graphrt: plugin `{}` was refused a connection to {}:{port}: {why}",
                self.plugin,
                host.escape_debug()
            );
        }
    }
}

async fn accept_loop(listener: Listening, rules: Arc<Rules>) {
    // Dropping the set (when the loop is aborted) aborts every tunnel.
    let mut tunnels = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = accept(&listener) => accepted,
            Some(_) = tunnels.join_next(), if !tunnels.is_empty() => continue,
        };
        let Some(client) = accepted else {
            // Out of descriptors or a reset: wait instead of spinning.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        while tunnels.len() >= MAX_TUNNELS {
            tunnels.join_next().await;
        }
        match client {
            Client::Tcp(stream) => tunnels.spawn(serve(stream, rules.clone())),
            Client::Unix(stream) => tunnels.spawn(serve(stream, rules.clone())),
        };
    }
}

/// A connection to the proxy.
enum Client {
    Tcp(TcpStream),
    Unix(tokio::net::UnixStream),
}

async fn accept(listener: &Listening) -> Option<Client> {
    match listener {
        Listening::Tcp(listener) => listener.accept().await.ok().map(|(stream, _)| Client::Tcp(stream)),
        Listening::Unix(listener) => listener.accept().await.ok().map(|(stream, _)| Client::Unix(stream)),
    }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut client: S, rules: Arc<Rules>) {
    let outcome = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut client)).await;
    let head = match outcome {
        Ok(Ok(head)) => head,
        Ok(Err(_)) | Err(_) => return reply(&mut client, 400, "the request head is missing or too long").await,
    };
    let (host, port) = match parse_connect(&head) {
        Ok(target) => target,
        Err(why) => {
            rules.refused("(request)", 0, &why);
            return reply(&mut client, 405, &format!("graphrt sandbox: {why}")).await;
        }
    };
    let Some(entry) = allowed_entry(&rules.domains, &host, port) else {
        let why = "not in the plugin's permissions.domains";
        rules.refused(&host, port, why);
        return reply(&mut client, 403, &format!("graphrt sandbox: {host}:{port} is {why}")).await;
    };
    let may_be_private = names_a_local_address(&entry);
    let mut upstream = match connect(&host, port, may_be_private).await {
        Ok(stream) => stream,
        Err(why) => {
            rules.refused(&host, port, &why);
            return reply(&mut client, 502, &format!("graphrt sandbox: cannot reach {host}:{port}: {why}")).await;
        }
    };
    if client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.is_err() {
        return;
    }
    // Ends when either side closes; the error (a reset) says nothing more.
    let _tunnel_ended = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

/// The first request head: everything up to the blank line.
async fn read_head<S: AsyncRead + Unpin>(client: &mut S) -> io::Result<String> {
    let mut head = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        let read = client.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        head.extend(chunk.iter().take(read));
        if head.windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(String::from_utf8_lossy(&head).into_owned());
        }
        if head.len() > MAX_HEAD_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

/// The host and port of a `CONNECT host:port HTTP/1.x` request.
///
/// @throws String - It is another kind of request, or malformed.
pub(crate) fn parse_connect(head: &str) -> Result<(String, u16), String> {
    let line = head.lines().next().unwrap_or_default();
    let mut words = line.split_whitespace();
    let (Some(method), Some(target), Some(_version)) = (words.next(), words.next(), words.next()) else {
        return Err("not an HTTP request".to_owned());
    };
    if !method.eq_ignore_ascii_case("CONNECT") {
        return Err(format!("only HTTPS (CONNECT) goes through the sandbox, not {method}: use https:// URLs"));
    }
    let (host, port) = target.rsplit_once(':').ok_or("the target has no port")?;
    let port: u16 = port.parse().map_err(|_| "the target port is not a number".to_owned())?;
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host.is_empty() || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the target host is not valid".to_owned());
    }
    Ok((host, port))
}

/// The `permissions.domains` entry that lets `host:port` through.
pub(crate) fn allowed_entry(domains: &[String], host: &str, port: u16) -> Option<String> {
    domains.iter().find(|entry| domain_matches(entry, host, port)).cloned()
}

/// Whether the entry names this machine on purpose (`localhost`, an IP address): only
/// then may the destination be a private or loopback address.
pub(crate) fn names_a_local_address(entry: &str) -> bool {
    let name = entry.rsplit_once(':').map_or(entry, |(name, _)| name);
    name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok()
}

/// Connect to `host:port` at a public address (any, when `may_be_private`).
async fn connect(host: &str, port: u16, may_be_private: bool) -> Result<TcpStream, String> {
    let addresses = tokio::net::lookup_host((host, port)).await.map_err(|e| format!("cannot resolve it: {e}"))?;
    let mut refused_private = false;
    let mut last_error = "it has no address".to_owned();
    for address in addresses {
        if !may_be_private && !graphrt_http::is_public(address.ip()) {
            refused_private = true;
            continue;
        }
        match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => last_error = e.to_string(),
            Err(_) => last_error = "the connection timed out".to_owned(),
        }
    }
    if refused_private {
        return Err("it resolves to a private or loopback address".to_owned());
    }
    Err(last_error)
}

/// A short plain-text answer, then close.
async fn reply<S: AsyncWrite + Unpin>(client: &mut S, status: u16, message: &str) {
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        _ => "Bad Gateway",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
        message.len()
    );
    // The client may be gone already.
    let _written = client.write_all(response.as_bytes()).await;
    let _closed = client.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_requests_carry_a_host_and_a_port() {
        let head = "CONNECT API.Example.com:443 HTTP/1.1\r\nHost: api.example.com:443\r\n\r\n";
        assert_eq!(parse_connect(head), Ok(("api.example.com".to_owned(), 443)));
        assert_eq!(parse_connect("CONNECT [::1]:8080 HTTP/1.1\r\n\r\n"), Ok(("::1".to_owned(), 8080)));
        assert!(parse_connect("GET http://a.com/ HTTP/1.1\r\n\r\n").unwrap_err().contains("CONNECT"));
        assert!(parse_connect("CONNECT a.com HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_connect("CONNECT a.com:x HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_connect("CONNECT :443 HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_connect("nonsense\r\n\r\n").is_err());
    }

    #[test]
    fn only_declared_hosts_and_ports_are_allowed() {
        let domains =
            vec!["api.example.com".to_owned(), "*.cdn.example.com".to_owned(), "db.example.com:5432".to_owned()];
        assert_eq!(allowed_entry(&domains, "api.example.com", 443).as_deref(), Some("api.example.com"));
        assert_eq!(allowed_entry(&domains, "x.cdn.example.com", 443).as_deref(), Some("*.cdn.example.com"));
        assert!(allowed_entry(&domains, "db.example.com", 5432).is_some());
        assert!(allowed_entry(&domains, "db.example.com", 443).is_none());
        assert!(allowed_entry(&domains, "evil.com", 443).is_none());
        assert!(allowed_entry(&domains, "api.example.com.evil.com", 443).is_none());
        assert!(allowed_entry(&domains, "cdn.example.com", 443).is_none());
    }

    #[test]
    fn only_entries_naming_this_machine_reach_private_addresses() {
        assert!(names_a_local_address("localhost:8080"));
        assert!(names_a_local_address("127.0.0.1"));
        assert!(names_a_local_address("10.0.0.5:9000"));
        assert!(!names_a_local_address("*.example.com"));
        assert!(!names_a_local_address("example.com"));
    }

    async fn ask(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
        String::from_utf8_lossy(&answer).into_owned()
    }

    #[tokio::test]
    async fn refuses_other_hosts_and_other_methods_and_tunnels_the_declared_one() {
        // A local server stands in for the declared host.
        let server = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let server_port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = server.accept().await {
                tokio::spawn(async move {
                    let _ = stream.write_all(b"hello from upstream").await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        let proxy = Proxy::start("test", vec![format!("localhost:{server_port}")]).await.unwrap();

        let denied = ask(proxy.port(), "CONNECT example.org:443 HTTP/1.1\r\n\r\n").await;
        assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");
        let plain = ask(proxy.port(), "GET http://localhost/ HTTP/1.1\r\n\r\n").await;
        assert!(plain.starts_with("HTTP/1.1 405"), "{plain}");
        // Same host, other port.
        let other_port = ask(proxy.port(), "CONNECT localhost:1 HTTP/1.1\r\n\r\n").await;
        assert!(other_port.starts_with("HTTP/1.1 403"), "{other_port}");

        let ok = ask(proxy.port(), &format!("CONNECT localhost:{server_port} HTTP/1.1\r\n\r\n")).await;
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.ends_with("hello from upstream"), "{ok}");
    }

    #[tokio::test]
    async fn a_wildcard_entry_never_reaches_a_private_address() {
        // Whether `a.localhost` resolves depends on the machine: either way it is refused, never tunnelled.
        let proxy = Proxy::start("test", vec!["*.localhost".to_owned()]).await.unwrap();
        let answer = ask(proxy.port(), "CONNECT a.localhost:443 HTTP/1.1\r\n\r\n").await;
        assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    }

    #[tokio::test]
    async fn a_unix_socket_proxy_tunnels_the_declared_host_and_refuses_the_rest() {
        let server = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let server_port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = server.accept().await {
                let _ = stream.write_all(b"hello from upstream").await;
                let _ = stream.shutdown().await;
            }
        });
        let dir = std::env::temp_dir().join(format!("graphrt-proxy-unix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("p.sock");
        let _proxy = Proxy::start_unix("test", vec![format!("localhost:{server_port}")], &socket).unwrap();
        let ask = |request: String| {
            let socket = socket.clone();
            async move {
                let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut answer = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
                String::from_utf8_lossy(&answer).into_owned()
            }
        };
        assert!(ask("CONNECT example.org:443 HTTP/1.1\r\n\r\n".to_owned()).await.starts_with("HTTP/1.1 403"));
        let ok = ask(format!("CONNECT localhost:{server_port} HTTP/1.1\r\n\r\n")).await;
        assert!(ok.starts_with("HTTP/1.1 200") && ok.ends_with("hello from upstream"), "{ok}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

//! Classification of transport failures into stable error categories with a clear message.
//!
//! `reqwest` reports most network problems as one opaque "error sending request". This module
//! looks at the flags and the `io::Error` inside the source chain to tell apart the cases a
//! workflow author reacts to differently. The category is the `kind` of the `NodeError`, the
//! original technical chain stays at the end of the message after `Detail teknis:`.

use std::error::Error;
use std::io;
use std::time::Duration;

/// Stable `NodeError::kind` values of the transport failures of the node.
pub mod kind {
    /// The name of the site did not resolve.
    pub const DNS: &str = "dns";
    /// The site refused the connection (nothing listens on the address and port).
    pub const CONNECTION_REFUSED: &str = "connection_refused";
    /// The connection was not established within the connect timeout.
    pub const CONNECT_TIMEOUT: &str = "connect_timeout";
    /// The connection was established, but no response arrived in time.
    pub const TIMEOUT_NO_RESPONSE: &str = "timeout_no_response";
    /// The response started, and the body stopped arriving (or the request ran out of time).
    pub const TIMEOUT: &str = "timeout";
    /// Any other failure to connect.
    pub const CONNECTION: &str = "connection";
    /// Any other transport failure.
    pub const HTTP: &str = "http";
}

/// Where in the exchange the failure happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Connecting and waiting for the response head.
    Send,
    /// Reading the response body.
    Body,
}

/// The waits that were in force, used to name the number of seconds in a message.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Waits {
    pub connect: Duration,
    pub read: Duration,
    /// What was left of the whole request budget when the attempt started.
    pub total_left: Duration,
}

impl Waits {
    /// The wait that ends first once the connection stands: the read timeout or the budget.
    fn response(&self) -> Duration {
        self.read.min(self.total_left)
    }
}

/// What a transport failure is, before it becomes a `NodeError`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Category {
    Dns,
    ConnectionRefused,
    ConnectTimeout,
    TimeoutNoResponse,
    ReadTimeout,
    Connection,
    Other,
}

impl Category {
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Dns => kind::DNS,
            Self::ConnectionRefused => kind::CONNECTION_REFUSED,
            Self::ConnectTimeout => kind::CONNECT_TIMEOUT,
            Self::TimeoutNoResponse => kind::TIMEOUT_NO_RESPONSE,
            Self::ReadTimeout => kind::TIMEOUT,
            Self::Connection => kind::CONNECTION,
            Self::Other => kind::HTTP,
        }
    }

    /// The clear message, followed by the technical chain as it came from the client.
    pub(crate) fn message(self, waits: &Waits, detail: &str) -> String {
        let summary = match self {
            Self::Dns => "nama situs tidak ditemukan (DNS gagal), periksa penulisan alamat".to_owned(),
            Self::ConnectionRefused => {
                "koneksi ditolak: tidak ada layanan yang menerima di alamat dan port itu".to_owned()
            }
            Self::ConnectTimeout => format!(
                "koneksi tidak terbentuk dalam {} detik (timeout connect), alamat atau port tidak terjangkau dari server ini",
                seconds(waits.connect)
            ),
            Self::TimeoutNoResponse => format!(
                "koneksi terbentuk tetapi situs tidak menjawab dalam {} detik, kemungkinan situs memblokir alamat server ini",
                seconds(waits.response())
            ),
            Self::ReadTimeout => format!(
                "situs mulai menjawab tetapi data respons berhenti datang selama {} detik (timeout baca)",
                seconds(waits.response())
            ),
            Self::Connection => "koneksi ke situs gagal".to_owned(),
            Self::Other => return detail.to_owned(),
        };
        format!("{summary}. Detail teknis: {detail}")
    }
}

/// Seconds as a short number: `10`, `2.5`, `0.3`.
fn seconds(d: Duration) -> String {
    let tenths = (d.as_secs_f64() * 10.0).round() / 10.0;
    if (tenths - tenths.trunc()).abs() < f64::EPSILON { format!("{tenths:.0}") } else { format!("{tenths:.1}") }
}

/// Decide the category of a failure.
///
/// `is_timeout` and `is_connect` are the flags of the `reqwest` error; `error` is the error
/// whose source chain is searched for the `io::Error` and for the resolver message.
pub(crate) fn classify(phase: Phase, is_timeout: bool, is_connect: bool, error: &(dyn Error + 'static)) -> Category {
    let io_kind = io_error_kind(error);
    let timed_out = is_timeout || matches!(io_kind, Some(IoCause::TimedOut));
    match phase {
        Phase::Body if timed_out => Category::ReadTimeout,
        Phase::Body => Category::Other,
        Phase::Send if is_connect && timed_out => Category::ConnectTimeout,
        Phase::Send if is_connect && matches!(io_kind, Some(IoCause::Refused)) => Category::ConnectionRefused,
        Phase::Send if is_connect && mentions_dns(error) => Category::Dns,
        Phase::Send if is_connect => Category::Connection,
        // Connected, the request went out, and nothing came back.
        Phase::Send if timed_out => Category::TimeoutNoResponse,
        Phase::Send => Category::Other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IoCause {
    TimedOut,
    Refused,
}

/// The first `io::Error` of the chain that says timed out or refused.
fn io_error_kind(error: &(dyn Error + 'static)) -> Option<IoCause> {
    let mut current = Some(error);
    while let Some(e) = current {
        if let Some(io_err) = e.downcast_ref::<io::Error>() {
            match io_err.kind() {
                io::ErrorKind::TimedOut => return Some(IoCause::TimedOut),
                io::ErrorKind::ConnectionRefused => return Some(IoCause::Refused),
                _ => {}
            }
            // ETIMEDOUT as the kernel reports it on an established connection (Linux 110,
            // Windows WSAETIMEDOUT 10060) may not map to `TimedOut` on every platform.
            if matches!(io_err.raw_os_error(), Some(110 | 10060)) {
                return Some(IoCause::TimedOut);
            }
        }
        current = e.source();
    }
    None
}

/// `hyper-util` names a failed lookup "dns error" in its connect error.
fn mentions_dns(error: &(dyn Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(e) = current {
        if e.to_string().to_ascii_lowercase().contains("dns error") {
            return true;
        }
        current = e.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An error with a source, like the layers of a client error.
    #[derive(Debug)]
    struct Layer(&'static str, Option<Box<dyn Error + 'static>>);

    impl std::fmt::Display for Layer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl Error for Layer {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            self.1.as_deref()
        }
    }

    fn chain(text: &'static str, inner: io::Error) -> Layer {
        Layer("error sending request", Some(Box::new(Layer(text, Some(Box::new(inner))))))
    }

    fn waits() -> Waits {
        Waits { connect: Duration::from_secs(10), read: Duration::from_secs(60), total_left: Duration::from_secs(300) }
    }

    #[test]
    fn established_connection_with_os_timeout_is_no_response() {
        // The report: "client error (SendRequest): connection error: Connection timed out (os error 110)".
        let e = chain("client error (SendRequest)", io::Error::from_raw_os_error(110));
        assert_eq!(classify(Phase::Send, false, false, &e), Category::TimeoutNoResponse);
        let e = chain("client error (SendRequest)", io::Error::new(io::ErrorKind::TimedOut, "slow"));
        assert_eq!(classify(Phase::Send, false, false, &e), Category::TimeoutNoResponse);
    }

    #[test]
    fn client_timeout_before_the_response_is_no_response() {
        let e = Layer("operation timed out", None);
        assert_eq!(classify(Phase::Send, true, false, &e), Category::TimeoutNoResponse);
    }

    #[test]
    fn connect_failures_are_told_apart() {
        let e = Layer("operation timed out", None);
        assert_eq!(classify(Phase::Send, true, true, &e), Category::ConnectTimeout);
        let e = chain("client error (Connect)", io::Error::from_raw_os_error(110));
        assert_eq!(classify(Phase::Send, false, true, &e), Category::ConnectTimeout);
        let e = chain("client error (Connect)", io::Error::from(io::ErrorKind::ConnectionRefused));
        assert_eq!(classify(Phase::Send, false, true, &e), Category::ConnectionRefused);
        let e = Layer("client error (Connect)", Some(Box::new(Layer("dns error", None))));
        assert_eq!(classify(Phase::Send, false, true, &e), Category::Dns);
        let e = chain("client error (Connect)", io::Error::from(io::ErrorKind::ConnectionReset));
        assert_eq!(classify(Phase::Send, false, true, &e), Category::Connection);
    }

    #[test]
    fn body_timeout_is_a_read_timeout_and_other_body_errors_are_not() {
        let e = Layer("operation timed out", None);
        assert_eq!(classify(Phase::Body, true, false, &e), Category::ReadTimeout);
        let e = Layer("connection closed before message completed", None);
        assert_eq!(classify(Phase::Body, false, false, &e), Category::Other);
    }

    #[test]
    fn other_send_failures_stay_http() {
        let e = chain("client error (SendRequest)", io::Error::from(io::ErrorKind::ConnectionReset));
        assert_eq!(classify(Phase::Send, false, false, &e), Category::Other);
    }

    #[test]
    fn kinds_are_stable() {
        assert_eq!(Category::TimeoutNoResponse.kind(), "timeout_no_response");
        assert_eq!(Category::ConnectTimeout.kind(), "connect_timeout");
        assert_eq!(Category::ConnectionRefused.kind(), "connection_refused");
        assert_eq!(Category::Dns.kind(), "dns");
        assert_eq!(Category::ReadTimeout.kind(), "timeout");
    }

    #[test]
    fn messages_name_the_seconds_and_keep_the_detail() {
        let w = Waits { read: Duration::from_millis(300), total_left: Duration::from_secs(5), ..waits() };
        let m = Category::TimeoutNoResponse.message(&w, "error sending request: boom");
        assert!(m.contains("tidak menjawab dalam 0.3 detik"), "{m}");
        assert!(m.contains("memblokir alamat server ini"), "{m}");
        assert!(m.ends_with("Detail teknis: error sending request: boom"), "{m}");
        let m = Category::ConnectTimeout.message(&waits(), "d");
        assert!(m.contains("dalam 10 detik"), "{m}");
        // The budget, when smaller than the read timeout, is the wait that ran out.
        let w = Waits { total_left: Duration::from_secs(2), ..waits() };
        assert!(Category::ReadTimeout.message(&w, "d").contains("selama 2 detik"));
        assert_eq!(Category::Other.message(&waits(), "plain"), "plain");
    }
}

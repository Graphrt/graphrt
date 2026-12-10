//! The one place a `reqwest::Client` is built.
//!
//! graphrt builds reqwest with `rustls-no-provider`, so a crypto provider has
//! to be installed before the first client: [`ClientOptions::build`] does it
//! (once per process, a provider installed by the binary stays). A client that
//! cannot be built is an error the caller reports, never a default client:
//! `reqwest::Client::default()` has no timeouts at all.

use std::time::Duration;

/// Installs the ring crypto provider of rustls. An error only means a provider
/// is installed already, which is fine.
pub fn install_tls_provider() {
    // ring stays the provider (a smaller binary than aws-lc-rs), though rustls
    // deprecates it for having no post-quantum key exchange.
    #[allow(deprecated)]
    let _already_installed = rustls::crypto::ring::default_provider().install_default();
}

/// A client that could not be built (an invalid option or a TLS backend that
/// failed to initialise).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError(String);

impl ClientError {
    /// The reason, without the URL reqwest may have attached.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot build the HTTP client: {}", self.0)
    }
}

impl std::error::Error for ClientError {}

impl From<reqwest::Error> for ClientError {
    fn from(error: reqwest::Error) -> Self {
        Self(error.without_url().to_string())
    }
}

/// What to do with a redirect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redirects {
    /// reqwest's own policy (follow up to 10). The default of [`ClientOptions`], so
    /// moving a caller onto the factory changes nothing.
    Default,
    /// Never follow one. What a client does that sends a key header or a token:
    /// reqwest strips only `Authorization` and `Cookie` on a cross-host hop.
    Never,
    /// Follow at most this many.
    Limited(usize),
}

/// The options of a client. Everything not set keeps reqwest's own default.
#[derive(Debug, Clone)]
pub struct ClientOptions {
    connect_timeout: Option<Duration>,
    timeout: Option<Duration>,
    pool_idle_timeout: Option<Duration>,
    user_agent: Option<&'static str>,
    redirects: Redirects,
    no_proxy: bool,
    http1_only: bool,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientOptions {
    /// reqwest's defaults: no timeouts, up to 10 redirects, the system proxy settings.
    #[must_use]
    pub fn new() -> Self {
        Self {
            connect_timeout: None,
            timeout: None,
            pool_idle_timeout: None,
            user_agent: None,
            redirects: Redirects::Default,
            no_proxy: false,
            http1_only: false,
        }
    }

    /// Timeout of the connection phase.
    #[must_use]
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Timeout of a whole request.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// How long an idle pooled connection is kept.
    #[must_use]
    pub fn pool_idle_timeout(mut self, timeout: Duration) -> Self {
        self.pool_idle_timeout = Some(timeout);
        self
    }

    /// The `User-Agent` header.
    #[must_use]
    pub fn user_agent(mut self, user_agent: &'static str) -> Self {
        self.user_agent = Some(user_agent);
        self
    }

    /// Never follow a redirect.
    #[must_use]
    pub fn no_redirects(mut self) -> Self {
        self.redirects = Redirects::Never;
        self
    }

    /// Follow at most `max` redirects.
    #[must_use]
    pub fn limited_redirects(mut self, max: usize) -> Self {
        self.redirects = Redirects::Limited(max);
        self
    }

    /// Ignore the proxy environment variables.
    #[must_use]
    pub fn no_proxy(mut self) -> Self {
        self.no_proxy = true;
        self
    }

    /// Speak HTTP/1 only.
    #[must_use]
    pub fn http1_only(mut self) -> Self {
        self.http1_only = true;
        self
    }

    /// The options as a `reqwest::ClientBuilder`, for a caller that needs one
    /// more setting (a resolver, a certificate, a Unix socket) before
    /// [`Self::finish`]. Installs the TLS provider.
    pub fn builder(&self) -> reqwest::ClientBuilder {
        install_tls_provider();
        let mut builder = reqwest::Client::builder();
        match self.redirects {
            Redirects::Default => {}
            Redirects::Never => builder = builder.redirect(reqwest::redirect::Policy::none()),
            Redirects::Limited(max) => builder = builder.redirect(reqwest::redirect::Policy::limited(max)),
        }
        if let Some(timeout) = self.connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        if let Some(timeout) = self.timeout {
            builder = builder.timeout(timeout);
        }
        if let Some(timeout) = self.pool_idle_timeout {
            builder = builder.pool_idle_timeout(timeout);
        }
        if let Some(user_agent) = self.user_agent {
            builder = builder.user_agent(user_agent);
        }
        if self.no_proxy {
            builder = builder.no_proxy();
        }
        if self.http1_only {
            builder = builder.http1_only();
        }
        builder
    }

    /// Builds the client.
    ///
    /// # Errors
    /// [`ClientError`] when reqwest cannot build it.
    pub fn build(&self) -> Result<reqwest::Client, ClientError> {
        finish(self.builder())
    }

    /// Builds `builder` (from [`Self::builder`] plus extra settings).
    ///
    /// # Errors
    /// [`ClientError`] when reqwest cannot build it.
    pub fn finish(&self, builder: reqwest::ClientBuilder) -> Result<reqwest::Client, ClientError> {
        finish(builder)
    }
}

fn finish(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, ClientError> {
    builder.build().map_err(ClientError::from)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// Serves one canned response per connection, whatever the request.
    async fn serve(response: &'static str) -> Result<String, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0_u8; 1024];
                let _read = socket.read(&mut buffer).await;
                let _written = socket.write_all(response.as_bytes()).await;
            }
        });
        Ok(format!("http://{address}/"))
    }

    #[test]
    fn builds_with_every_option() {
        let built = ClientOptions::new()
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(2))
            .pool_idle_timeout(Duration::from_secs(3))
            .user_agent("graphrt-util-test")
            .limited_redirects(2)
            .no_proxy()
            .http1_only()
            .build();
        assert!(built.is_ok(), "{built:?}");
    }

    #[test]
    fn a_reqwest_error_becomes_a_client_error_without_its_url() {
        let source = ClientOptions::new().build().ok().and_then(|client| client.get("http://[bad").build().err());
        let error = source.map(ClientError::from);
        assert!(error.is_some_and(|e| !e.message().contains("[bad") && e.to_string().starts_with("cannot build")));
    }

    #[tokio::test]
    async fn redirects_are_not_followed_when_asked() -> Result<(), Box<dyn std::error::Error>> {
        let url = serve(
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:1/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        )
        .await?;
        let response =
            ClientOptions::new().no_redirects().timeout(Duration::from_secs(5)).build()?.get(url).send().await?;
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn the_timeout_applies() -> Result<(), Box<dyn std::error::Error>> {
        // Accepts and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let client = ClientOptions::new().timeout(Duration::from_millis(200)).build()?;
        let error = client.get(format!("http://{address}/")).send().await.err();
        assert!(error.is_some_and(|e| e.is_timeout()));
        Ok(())
    }

    #[test]
    fn the_error_names_what_failed_without_a_url() {
        let error = ClientError("boom".into());
        assert_eq!(error.to_string(), "cannot build the HTTP client: boom");
        assert_eq!(error.message(), "boom");
    }
}

//! Disabling a plugin while the host runs.
//!
//! A host that lives for days (`graphrt serve`) can learn that a plugin it runs was yanked as malware. A [`Revoker`] (from
//! [`crate::PluginHost::revoker`]) stops the plugin: its process is killed, a request in flight fails with the reason,
//! and every later request (and start) fails with it too. Nothing starts the plugin again. It does not reach a plugin that
//! runs inside the host (a WebAssembly module), which is disabled when the host starts again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use futures::future::BoxFuture;
use graphrt_core::node::Clock;
use tokio::sync::watch;

use crate::conn::NotifySink;
use crate::error::CallError;
use crate::transport::Transport;

type Reason = Option<String>;

/// A transport that stops taking requests once it is revoked (see [`Revoker`]).
pub(crate) struct RevocableTransport {
    inner: Arc<dyn Transport>,
    revoked: watch::Receiver<Reason>,
}

impl std::fmt::Debug for RevocableTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(formatter)
    }
}

impl RevocableTransport {
    fn reason(&self) -> Option<String> {
        self.revoked.borrow().clone()
    }

    fn check(&self) -> Result<(), CallError> {
        match self.reason() {
            Some(reason) => Err(CallError::Revoked(reason)),
            None => Ok(()),
        }
    }

    /// `result` as it is when the plugin was revoked while it ran: the error says why, not that a process died.
    fn explained<T>(&self, result: Result<T, CallError>) -> Result<T, CallError> {
        match (result, self.reason()) {
            (Err(_), Some(reason)) => Err(CallError::Revoked(reason)),
            (result, _) => result,
        }
    }

    async fn until_revoked(&self) -> String {
        let mut revoked = self.revoked.clone();
        let outcome = revoked.wait_for(Option::is_some).await.map(|reason| reason.clone().unwrap_or_default());
        match outcome {
            Ok(reason) => reason,
            // The revoker is gone: nothing will revoke the plugin any more.
            Err(_) => std::future::pending().await,
        }
    }
}

impl Transport for RevocableTransport {
    fn next_id(&self) -> String {
        self.inner.next_id()
    }

    fn call<'a>(
        &'a self,
        id: String,
        method: &'a str,
        params: serde_json::Value,
        sink: Option<NotifySink>,
        cancel_on_drop: bool,
        clock: &'a Arc<dyn Clock>,
    ) -> BoxFuture<'a, Result<serde_json::Value, CallError>> {
        Box::pin(async move {
            self.check()?;
            let call = self.inner.call(id, method, params, sink, cancel_on_drop, clock);
            tokio::select! {
                result = call => self.explained(result),
                reason = self.until_revoked() => Err(CallError::Revoked(reason)),
            }
        })
    }

    fn initialize<'a>(&'a self, clock: &'a Arc<dyn Clock>) -> BoxFuture<'a, Result<serde_json::Value, CallError>> {
        Box::pin(async move {
            self.check()?;
            // A start that is under way (a handshake that takes its time) does not hold a revocation up.
            tokio::select! {
                result = self.inner.initialize(clock) => self.explained(result),
                reason = self.until_revoked() => Err(CallError::Revoked(reason)),
            }
        })
    }

    fn ready_for<'a>(&'a self, id: &'a str, clock: &'a Arc<dyn Clock>) -> BoxFuture<'a, Result<(), CallError>> {
        Box::pin(async move {
            self.check()?;
            tokio::select! {
                result = self.inner.ready_for(id, clock) => self.explained(result),
                reason = self.until_revoked() => Err(CallError::Revoked(reason)),
            }
        })
    }

    fn note_timeout(&self) {
        self.inner.note_timeout();
    }

    fn note_answer(&self) {
        self.inner.note_answer();
    }

    fn note_timeout_of(&self, id: &str) {
        self.inner.note_timeout_of(id);
    }

    fn note_answer_of(&self, id: &str) {
        self.inner.note_answer_of(id);
    }

    fn timeout_diagnosis(&self, id: &str) -> Option<String> {
        self.inner.timeout_diagnosis(id)
    }

    fn stop<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()> {
        self.inner.stop(reason)
    }

    fn is_warm(&self) -> bool {
        self.reason().is_none() && self.inner.is_warm()
    }
}

struct Revocable {
    sender: watch::Sender<Reason>,
    transport: Arc<dyn Transport>,
}

/// Disables plugins of a [`crate::PluginHost`] while it runs. Cheap to clone; keeps nothing of a plugin alive.
#[derive(Clone, Default)]
pub struct Revoker {
    plugins: Arc<Mutex<HashMap<String, Revocable>>>,
}

impl std::fmt::Debug for Revoker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Revoker").finish_non_exhaustive()
    }
}

impl Revoker {
    /// `transport`, which `revoke(name, ..)` will stop.
    pub(crate) fn wrap(&self, name: &str, transport: Arc<dyn Transport>) -> Arc<dyn Transport> {
        let (sender, revoked) = watch::channel(None);
        let revocable = Arc::new(RevocableTransport { inner: transport, revoked });
        let wrapped: Arc<dyn Transport> = revocable;
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), Revocable { sender, transport: wrapped.clone() });
        wrapped
    }

    /// Whether the host runs a plugin named `name` that this can stop.
    pub fn knows(&self, name: &str) -> bool {
        self.plugins.lock().unwrap_or_else(PoisonError::into_inner).contains_key(name)
    }

    /// Disables the plugin `name`: its requests in flight fail with `reason` (at once), its process is stopped, and
    /// nothing starts it again. `true` when it is revoked now, `false` when there is no such plugin or it was revoked
    /// before. It does not wait for the process: one that is in the middle of its handshake is stopped when that
    /// ends (15 seconds at most), by a task of its own, so revoking several plugins never queues behind one.
    pub async fn revoke(&self, name: &str, reason: &str) -> bool {
        let transport = {
            let plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(plugin) = plugins.get(name) else { return false };
            if plugin.sender.borrow().is_some() {
                return false;
            }
            plugin.sender.send_replace(Some(reason.to_owned()));
            plugin.transport.clone()
        };
        let reason = reason.to_owned();
        graphrt_core::task::spawn(async move { transport.stop(&reason).await });
        true
    }
}

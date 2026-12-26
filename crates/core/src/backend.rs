use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures::Stream;

use crate::domain::{
    ActionOutcome, BackendCapabilities, BackendProbe, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, SelectionIdentity, Session, SessionAction, SessionId, SessionStats,
};
use crate::error::Result;

/// Asynchronous graceful-shutdown future for a [`LogStream`].
pub type LogShutdownFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

type LogShutdownFn = Box<dyn FnOnce() -> LogShutdownFuture + Send + 'static>;

/// Platform-neutral live log stream. Clean termination ends the stream.
/// A transport or backend failure emits a final error before termination.
///
/// Call [`LogStream::shutdown`] to terminate the underlying transport
/// gracefully and await its exit (with any backend-specific forced-kill
/// fallback). Dropping a stream without calling `shutdown` still initiates
/// cleanup of the underlying process/task.
pub struct LogStream {
    inner: Pin<Box<dyn Stream<Item = Result<LogEntry>> + Send + 'static>>,
    shutdown: Option<LogShutdownFn>,
}

impl LogStream {
    /// Wraps any log stream without an extra async shutdown step.
    #[must_use]
    pub fn new<S>(stream: S) -> Self
    where
        S: Stream<Item = Result<LogEntry>> + Send + 'static,
    {
        Self {
            inner: Box::pin(stream),
            shutdown: None,
        }
    }

    /// Wraps a log stream together with an async graceful-shutdown hook.
    #[must_use]
    pub fn with_shutdown<S, F, Fut>(stream: S, shutdown: F) -> Self
    where
        S: Stream<Item = Result<LogEntry>> + Send + 'static,
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            inner: Box::pin(stream),
            shutdown: Some(Box::new(move || Box::pin(shutdown()))),
        }
    }

    /// Requests graceful shutdown of the underlying transport and awaits its exit.
    pub async fn shutdown(self) {
        let Self { inner, shutdown } = self;
        drop(inner);
        if let Some(shutdown) = shutdown {
            shutdown().await;
        }
    }
}

impl Stream for LogStream {
    type Item = Result<LogEntry>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

/// Abstraction over VPN backend operations (Linux CLI adapter now; cross-platform backends later).
#[async_trait]
pub trait VpnBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn capabilities(&self) -> BackendCapabilities;

    /// Opaque comparison identity for this backend adapter and its resource context.
    fn selection_identity(&self) -> SelectionIdentity {
        SelectionIdentity::new(format!("v1:{}", self.backend_name()))
    }

    /// Probes the backend's installation and runtime readiness.
    async fn probe(&self) -> BackendProbe {
        let backend = self.backend_name();
        let selection_identity = self.selection_identity();
        let capabilities = self.capabilities();
        match self.version().await {
            Ok(version) => BackendProbe {
                backend,
                selection_identity,
                installed: true,
                client_identity: Some(version),
                service_context: None,
                runtime_ready: true,
                readiness_error: None,
                capabilities,
            },
            Err(err @ crate::error::Error::BackendUnavailable { .. }) => BackendProbe {
                backend,
                selection_identity,
                installed: false,
                client_identity: None,
                service_context: None,
                runtime_ready: false,
                readiness_error: Some(err.to_string()),
                capabilities,
            },
            Err(err) => BackendProbe {
                backend,
                selection_identity,
                installed: true,
                client_identity: None,
                service_context: None,
                runtime_ready: false,
                readiness_error: Some(err.to_string()),
                capabilities,
            },
        }
    }

    /// Parses and normalizes an explicit configuration ID that can be used without listing.
    fn parse_config_id(&self, _target: &str) -> Option<ConfigId> {
        None
    }

    /// Parses and normalizes an explicit session ID that can be used without listing.
    fn parse_session_id(&self, _target: &str) -> Option<SessionId> {
        None
    }

    async fn version(&self) -> Result<String>;
    async fn list_configs(&self) -> Result<Vec<ConfigProfile>>;
    async fn list_sessions(&self) -> Result<Vec<Session>>;
    async fn session_stats(&self, session_id: &SessionId) -> Result<SessionStats>;
    async fn start_session(&self, config_id: &ConfigId) -> Result<ActionOutcome>;
    async fn manage_session(
        &self,
        session_id: &SessionId,
        action: SessionAction,
    ) -> Result<ActionOutcome>;
    async fn stream_logs(&self, session_id: &SessionId, log_level: u8) -> Result<LogStream>;
    /// Retrieves bounded historical log entries when supported by the backend.
    async fn log_history(&self, _session_id: &SessionId, _lines: usize) -> Result<Vec<LogEntry>> {
        Err(crate::error::Error::UnsupportedOperation {
            operation: "log-history".to_string(),
        })
    }
    async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig>;
    async fn remove_config(&self, config_id: &ConfigId) -> Result<ActionOutcome>;
    async fn rename_config(&self, config_id: &ConfigId, new_name: &str) -> Result<ActionOutcome>;
}

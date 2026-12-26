use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;

use crate::domain::{
    ActionOutcome, BackendCapabilities, BackendProbe, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, SelectionIdentity, Session, SessionAction, SessionId, SessionStats,
};
use crate::error::Result;

/// Platform-neutral live log stream. Clean termination ends the stream.
/// A transport or backend failure emits a final error before termination.
///
/// Concrete adapters own their transport (Tokio channel + reader task in the
/// Linux adapter) behind this boxed stream; dropping the stream must cancel
/// the underlying process/task (the Linux adapter retains `kill_on_drop`).
pub type LogStream = Pin<Box<dyn Stream<Item = Result<LogEntry>> + Send + 'static>>;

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

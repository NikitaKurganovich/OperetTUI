use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;

use crate::domain::{
    ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, Session, SessionAction, SessionId, SessionStats,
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
    async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig>;
    async fn remove_config(&self, config_id: &ConfigId) -> Result<ActionOutcome>;
    async fn rename_config(&self, config_id: &ConfigId, new_name: &str) -> Result<ActionOutcome>;
}

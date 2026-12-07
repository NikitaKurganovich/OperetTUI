use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::Result;
use crate::openvpn3::models::{
    BackendCapabilities, ConfigProfile, ImportConfigRequest, ImportedConfig, LogEntry, Session,
    SessionAction, SessionStats,
};

pub mod cli_backend;
pub mod models;
pub mod parser;

/// Expands a leading `~` or `~/...` component using `$HOME`.
#[must_use]
pub fn expand_tilde_path(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
    {
        if rest.as_os_str().is_empty() {
            return PathBuf::from(home);
        }
        return PathBuf::from(home).join(rest);
    }
    path.to_path_buf()
}

/// Asynchronous stream of log entries for an attached `OpenVPN` 3 session.
///
/// Dropping the stream aborts the underlying reader task and terminates any child
/// process via `kill_on_drop(true)`.
#[derive(Debug)]
pub struct LogStream {
    rx: mpsc::Receiver<LogEntry>,
    task: JoinHandle<()>,
}

impl LogStream {
    /// Creates a [`LogStream`] backed by a channel receiver and background reader task.
    #[must_use]
    pub fn new(rx: mpsc::Receiver<LogEntry>, task: JoinHandle<()>) -> Self {
        Self { rx, task }
    }

    /// Receives the next [`LogEntry`], returning `None` when the stream ends.
    pub async fn recv(&mut self) -> Option<LogEntry> {
        self.rx.recv().await
    }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Abstraction over `OpenVPN` 3 operations (CLI wrapper now, D-Bus / cross-platform backends next).
#[async_trait]
pub trait OpenVpn3Backend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn capabilities(&self) -> BackendCapabilities;
    async fn version(&self) -> Result<String>;
    async fn list_configs(&self) -> Result<Vec<ConfigProfile>>;
    async fn list_sessions(&self) -> Result<Vec<Session>>;
    async fn session_stats(&self, session_path: &str) -> Result<SessionStats>;
    async fn start_session(&self, config_path: &str) -> Result<String>;
    async fn manage_session(&self, session_path: &str, action: SessionAction) -> Result<String>;
    async fn stream_logs(&self, session_path: &str, log_level: u8) -> Result<LogStream>;
    async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig>;
    async fn remove_config(&self, config_path: &str) -> Result<String>;
    async fn rename_config(&self, config_path: &str, new_name: &str) -> Result<String>;
}

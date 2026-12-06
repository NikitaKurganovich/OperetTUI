use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::Result;
use crate::openvpn3::models::{
    BackendCapabilities, ConfigProfile, LogEntry, Session, SessionAction, SessionStats,
};

pub mod cli_backend;
pub mod models;
pub mod parser;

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
}

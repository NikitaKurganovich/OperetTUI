use crate::error::Result;
use crate::openvpn3::models::{
    ConfigProfile, ImportConfigRequest, ImportedConfig, LogEntry, Session, SessionAction,
    SessionStats,
};

/// Commands emitted by [`crate::app::App`] for asynchronous execution by the runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendCommand {
    FetchVersion,
    RefreshAll {
        selected_session_path: Option<String>,
    },
    StartSession {
        config_path: String,
        config_name: String,
    },
    ManageSession {
        session_path: String,
        config_name: String,
        action: SessionAction,
    },
    ImportConfig {
        request: ImportConfigRequest,
    },
    RemoveConfig {
        config_path: String,
        config_name: String,
    },
    AttachLogs {
        session_path: Option<String>,
    },
}

/// Asynchronous results and stream messages delivered back to [`crate::app::App`].
#[derive(Debug)]
pub enum BackendEvent {
    VersionLoaded(Result<String>),
    SnapshotLoaded {
        configs: Result<Vec<ConfigProfile>>,
        sessions: Result<Vec<Session>>,
        stats: Option<(String, Result<SessionStats>)>,
    },
    ActionFinished {
        description: String,
        result: Result<String>,
    },
    ConfigImported {
        result: Result<ImportedConfig>,
    },
    LogReceived {
        session_path: String,
        entry: LogEntry,
    },
    LogStreamEnded {
        session_path: String,
        reason: Option<String>,
    },
}

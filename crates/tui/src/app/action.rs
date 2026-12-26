use operettui_core::domain::{
    ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, Session, SessionAction, SessionId, SessionStats,
};
use operettui_core::error::Result;

/// Commands emitted by [`crate::app::App`] for asynchronous execution by the runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendCommand {
    FetchVersion,
    ProbeCapabilities,
    RefreshAll {
        selected_session_id: Option<SessionId>,
    },
    StartSession {
        config_id: ConfigId,
        config_name: String,
    },
    ManageSession {
        session_id: SessionId,
        config_name: String,
        action: SessionAction,
    },
    ImportConfig {
        request: ImportConfigRequest,
    },
    RemoveConfig {
        config_id: ConfigId,
        config_name: String,
    },
    AttachLogs {
        session_id: Option<SessionId>,
    },
}

/// Asynchronous results and stream messages delivered back to [`crate::app::App`].
#[derive(Debug)]
pub enum BackendEvent {
    VersionLoaded(Result<String>),
    CapabilitiesLoaded(BackendCapabilities),
    SnapshotLoaded {
        configs: Result<Vec<ConfigProfile>>,
        sessions: Result<Vec<Session>>,
        stats: Option<(SessionId, Result<SessionStats>)>,
    },
    ActionFinished {
        description: String,
        result: Result<ActionOutcome>,
    },
    ConfigImported {
        result: Result<ImportedConfig>,
    },
    LogReceived {
        session_id: SessionId,
        entry: LogEntry,
    },
    LogStreamEnded {
        session_id: SessionId,
        reason: Option<String>,
    },
}

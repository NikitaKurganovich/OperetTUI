use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Error;

/// Access control list metadata for an imported configuration profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigAcl {
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_down: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_access: Option<bool>,
}

/// Configuration profile (shared directly across backend, TUI, and CLI JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProfile {
    pub path: String,
    pub name: String,
    pub imported: Option<String>,
    pub imported_tstamp: Option<u64>,
    pub last_used: Option<String>,
    pub last_used_tstamp: Option<u64>,
    pub use_count: u64,
    pub dco: bool,
    pub valid: bool,
    pub transfer_owner_session: bool,
    pub tags: Vec<String>,
    pub acl: Option<ConfigAcl>,
}

/// Normalized session status kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStatusKind {
    Connected,
    Paused,
    Connecting,
    AuthRequired,
    Disconnected,
    Error,
    Unknown,
}

impl SessionStatusKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connected => "CONNECTED",
            Self::Paused => "PAUSED",
            Self::Connecting => "CONNECTING",
            Self::AuthRequired => "AUTH",
            Self::Disconnected => "DISCONNECTED",
            Self::Error => "ERROR",
            Self::Unknown => "UNKNOWN",
        }
    }
}

/// Live VPN session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub path: String,
    pub config_name: String,
    #[serde(skip)]
    pub lookup_names: Vec<String>,
    pub created: Option<String>,
    pub pid: Option<u32>,
    pub owner: Option<String>,
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dco: Option<bool>,
    pub connected_to: Option<String>,
    pub status: String,
    pub status_kind: SessionStatusKind,
}

impl Session {
    #[must_use]
    pub fn matches_alias_exact(&self, target: &str) -> bool {
        self.config_name == target
            || self.lookup_names.iter().any(|n| n == target)
            || self.device.as_deref() == Some(target)
    }

    #[must_use]
    pub fn matches_alias_ci(&self, target: &str) -> bool {
        self.config_name.eq_ignore_ascii_case(target)
            || self
                .lookup_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(target))
            || self
                .device
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(target))
    }
}

/// Per-session traffic and health counters (deserializes directly from `OpenVPN` 3 JSON
/// and serializes directly to public CLI JSON without intermediate DTOs).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStats {
    #[serde(rename = "BYTES_IN", default)]
    pub bytes_in: u64,
    #[serde(rename = "BYTES_OUT", default)]
    pub bytes_out: u64,
    #[serde(rename = "PACKETS_IN", default)]
    pub packets_in: u64,
    #[serde(rename = "PACKETS_OUT", default)]
    pub packets_out: u64,
    #[serde(rename = "TUN_BYTES_IN", default)]
    pub tun_bytes_in: u64,
    #[serde(rename = "TUN_BYTES_OUT", default)]
    pub tun_bytes_out: u64,
    #[serde(rename = "TUN_PACKETS_IN", default)]
    pub tun_packets_in: u64,
    #[serde(rename = "TUN_PACKETS_OUT", default)]
    pub tun_packets_out: u64,
    #[serde(rename = "KEEPALIVE_TIMEOUT", default)]
    pub keepalive_timeout: u64,
    #[serde(rename = "N_RECONNECT", default)]
    pub n_reconnect: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Session lifecycle operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction {
    Pause,
    Resume,
    Restart,
    Disconnect,
}

impl SessionAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Restart => "restart",
            Self::Disconnect => "disconnect",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Restart => "Restart",
            Self::Disconnect => "Disconnect",
        }
    }

    #[must_use]
    pub const fn cli_flag(self) -> &'static str {
        match self {
            Self::Pause => "--pause",
            Self::Resume => "--resume",
            Self::Restart => "--restart",
            Self::Disconnect => "--disconnect",
        }
    }
}

/// Severity level classified from a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    Status,
    Info,
    Debug,
    Plain,
}

/// Single parsed log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub raw: String,
    pub level: LogLevel,
}

/// Fragment position for oversized NDJSON log records split for atomic pipe writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFragment {
    First,
    Middle,
    Last,
}

/// Single NDJSON record emitted by `operettui logs --follow --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRecord<'a> {
    #[serde(rename = "type")]
    pub record_type: &'static str,
    pub backend: &'a str,
    pub selection_identity: &'a str,
    pub session: &'a str,
    pub level: LogLevel,
    pub message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fragment: Option<LogFragment>,
}

/// Parameters for importing a configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConfigRequest {
    pub file_path: PathBuf,
    pub name: Option<String>,
    pub persistent: bool,
    pub tags: Vec<String>,
}

/// Result of importing a configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedConfig {
    pub path: String,
    pub name: String,
}

/// Supported backend operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct BackendCapabilities {
    pub pause_resume: bool,
    pub restart: bool,
    pub session_stats: bool,
    pub multi_session: bool,
    pub live_logs: bool,
    #[serde(default)]
    pub log_history: bool,
    pub import_config: bool,
    #[serde(default)]
    pub import_tags: bool,
    #[serde(default)]
    pub import_ephemeral: bool,
    pub remove_config: bool,
    pub manage_config: bool,
}

impl BackendCapabilities {
    #[must_use]
    pub const fn supports_session_action(self, action: SessionAction) -> bool {
        match action {
            SessionAction::Pause | SessionAction::Resume => self.pause_resume,
            SessionAction::Restart => self.restart,
            SessionAction::Disconnect => true,
        }
    }

    #[must_use]
    pub const fn openvpn3_default() -> Self {
        Self {
            pause_resume: true,
            restart: true,
            session_stats: true,
            multi_session: true,
            live_logs: true,
            log_history: false,
            import_config: true,
            import_tags: true,
            import_ephemeral: true,
            remove_config: true,
            manage_config: true,
        }
    }

    #[must_use]
    pub const fn none() -> Self {
        Self {
            pause_resume: false,
            restart: false,
            session_stats: false,
            multi_session: false,
            live_logs: false,
            log_history: false,
            import_config: false,
            import_tags: false,
            import_ephemeral: false,
            remove_config: false,
            manage_config: false,
        }
    }

    #[must_use]
    pub fn format_enabled(self) -> String {
        let flags = [
            (self.pause_resume, "pause_resume"),
            (self.restart, "restart"),
            (self.session_stats, "session_stats"),
            (self.multi_session, "multi_session"),
            (self.live_logs, "live_logs"),
            (self.log_history, "log_history"),
            (self.import_config, "import_config"),
            (self.import_tags, "import_tags"),
            (self.import_ephemeral, "import_ephemeral"),
            (self.remove_config, "remove_config"),
            (self.manage_config, "manage_config"),
        ];
        let enabled: Vec<&str> = flags
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, k)| k)
            .collect();
        if enabled.is_empty() {
            "none".to_string()
        } else {
            enabled.join(", ")
        }
    }
}

/// Aggregated status snapshot emitted by `operettui status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusSnapshot {
    pub version: Option<String>,
    pub backend: String,
    #[serde(default)]
    pub selection_identity: String,
    pub capabilities: BackendCapabilities,
    pub configs: Vec<ConfigProfile>,
    pub sessions: Vec<Session>,
    pub stats: BTreeMap<String, SessionStats>,
    pub connected_count: usize,
    pub paused_count: usize,
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<StatusObservations>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusObservations {
    pub configs_available: bool,
    pub sessions_available: bool,
    pub stats_errors: BTreeMap<String, String>,
}

/// Result emitted by headless mutation subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub action: String,
    pub target: String,
    pub message: String,
}

/// Error envelope emitted on stderr when `--json` is requested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub ok: bool,
    pub code: String,
    pub error: String,
}

impl ErrorEnvelope {
    #[must_use]
    pub fn from_error(err: &Error) -> Self {
        Self {
            ok: false,
            code: err.code().to_string(),
            error: err.to_string(),
        }
    }
}

/// Backend readiness probe payload emitted by `backend show --probe --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendProbe {
    pub backend: String,
    pub selection_identity: String,
    pub installed: bool,
    pub client_identity: Option<String>,
    pub service_context: Option<String>,
    pub runtime_ready: bool,
    pub readiness_error: Option<String>,
    pub capabilities: BackendCapabilities,
}

/// Active backend configuration emitted by `operettui backend show --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendShow {
    pub config_path: String,
    pub config_exists: bool,
    pub schema_version: u32,
    pub kind: String,
    pub executable: String,
    pub resolved_executable: String,
    pub selection_identity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<BackendProbe>,
}

/// Outcome emitted by `operettui backend use --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendUseOutcome {
    pub ok: bool,
    pub action: String,
    pub target: String,
    pub message: String,
    pub config_path: String,
    pub kind: String,
    pub executable: String,
    pub resolved_executable: String,
    pub selection_identity: String,
}

/// Finite configuration listing emitted by `operettui configs --json` / `config list --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigsList {
    pub backend: String,
    pub selection_identity: String,
    pub configs: Vec<ConfigProfile>,
}

/// Finite session listing emitted by `operettui sessions --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsList {
    pub backend: String,
    pub selection_identity: String,
    pub connected_count: usize,
    pub paused_count: usize,
    pub sessions: Vec<Session>,
}

/// Finite session statistics report emitted by `operettui stats --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsReport {
    pub backend: String,
    pub selection_identity: String,
    pub stats: BTreeMap<String, SessionStats>,
    pub errors: BTreeMap<String, String>,
}

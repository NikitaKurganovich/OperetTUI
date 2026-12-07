use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Access control list metadata associated with an imported configuration profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigAcl {
    pub owner: String,
    #[serde(default)]
    pub locked_down: bool,
    #[serde(default)]
    pub public_access: bool,
}

/// An `OpenVPN` 3 configuration profile returned by `openvpn3 configs-list --json`.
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

/// Normalized state derived from `openvpn3 sessions-list` status text.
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
    /// Classifies an `OpenVPN` 3 session status line into a normalized status kind.
    #[must_use]
    pub fn from_status_text(status: &str) -> Self {
        let lower = status.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Self::Unknown;
        }
        // Check "disconnected" before "connected" since it contains the substring.
        if lower.contains("disconnect") {
            Self::Disconnected
        } else if lower.contains("pause") || lower.contains("suspend") {
            Self::Paused
        } else if lower.contains("auth")
            || lower.contains("credential")
            || lower.contains("webauth")
        {
            Self::AuthRequired
        } else if lower.contains("error") || lower.contains("fail") || lower.contains("abort") {
            Self::Error
        } else if lower.contains("connecting")
            || lower.contains("reconnect")
            || lower.contains("initializ")
            || lower.contains("wait")
            || lower.contains("starting")
        {
            Self::Connecting
        } else if lower.contains("connected") {
            Self::Connected
        } else {
            Self::Unknown
        }
    }

    /// Short human-readable badge text.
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

    /// Compact status indicator glyph.
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Connected => "●",
            Self::Paused => "◐",
            Self::Connecting => "◌",
            Self::AuthRequired => "▲",
            Self::Disconnected => "○",
            Self::Error => "✖",
            Self::Unknown => "?",
        }
    }
}

/// A live `OpenVPN` 3 VPN session parsed from `openvpn3 sessions-list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub path: String,
    pub config_name: String,
    pub created: Option<String>,
    pub pid: Option<u32>,
    pub owner: Option<String>,
    pub device: Option<String>,
    pub connected_to: Option<String>,
    pub status: String,
    pub status_kind: SessionStatusKind,
}

/// Per-session traffic and health statistics from `openvpn3 session-stats --json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Session lifecycle operations supported by `openvpn3 session-manage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction {
    Pause,
    Resume,
    Restart,
    Disconnect,
}

impl SessionAction {
    /// Returns the CLI flag passed to `openvpn3 session-manage`.
    #[must_use]
    pub const fn as_flag(self) -> &'static str {
        match self {
            Self::Pause => "--pause",
            Self::Resume => "--resume",
            Self::Restart => "--restart",
            Self::Disconnect => "--disconnect",
        }
    }

    /// Returns a human-readable verb describing the action.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Restart => "restart",
            Self::Disconnect => "disconnect",
        }
    }

    /// Returns whether this action should prompt for user confirmation before running.
    #[must_use]
    pub const fn requires_confirmation(self) -> bool {
        matches!(self, Self::Restart | Self::Disconnect)
    }
}

/// Severity level classified from an `openvpn3 log` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogLevel {
    Error,
    Warn,
    Status,
    Info,
    Debug,
    Plain,
}

/// Parameters for importing an `.ovpn` configuration profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportConfigRequest {
    pub file_path: PathBuf,
    pub name: Option<String>,
    pub persistent: bool,
    pub tags: Vec<String>,
}

/// Result returned after importing a configuration profile into `OpenVPN` 3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedConfig {
    pub path: String,
    pub name: String,
}

/// Capabilities supported by a concrete [`super::OpenVpn3Backend`] implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct BackendCapabilities {
    pub pause_resume: bool,
    pub restart: bool,
    pub session_stats: bool,
    pub multi_session: bool,
    pub live_logs: bool,
    pub import_config: bool,
    pub remove_config: bool,
    pub manage_config: bool,
}

/// Aggregated status snapshot emitted by `operettui status --json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusSnapshot {
    pub version: Option<String>,
    pub backend: String,
    pub capabilities: BackendCapabilities,
    pub configs: Vec<ConfigProfile>,
    pub sessions: Vec<Session>,
    pub stats: BTreeMap<String, SessionStats>,
    pub connected_count: usize,
    pub paused_count: usize,
    pub errors: Vec<String>,
}

/// Structured result emitted by headless session control subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub action: String,
    pub target: String,
    pub message: String,
}

/// A single log line received from `openvpn3 log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub raw: String,
    pub level: LogLevel,
}

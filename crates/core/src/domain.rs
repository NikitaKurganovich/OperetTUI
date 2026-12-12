use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::path::PathBuf;

/// Macro generating an opaque, backend-issued identifier newtype.
macro_rules! backend_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Creates an identifier from a backend-issued opaque string.
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Returns the opaque identifier as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Display for $name {
            fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

backend_id!(
    ConfigId,
    "Opaque configuration-profile identifier issued by a backend."
);
backend_id!(SessionId, "Opaque session identifier issued by a backend.");

// ---------------------------------------------------------------------------
// Domain models (platform-neutral; no Serde/wire representation in core)
// ---------------------------------------------------------------------------

/// Access control list metadata associated with an imported configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigAcl {
    pub owner: String,
    pub locked_down: bool,
    pub public_access: bool,
}

/// A configuration profile known to the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProfile {
    pub id: ConfigId,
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

/// Normalized state derived from a backend session status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// Classifies a backend session status line into a normalized status kind.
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

/// A live VPN session known to the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: SessionId,
    pub config_name: String,
    pub created: Option<String>,
    pub pid: Option<u32>,
    pub owner: Option<String>,
    pub device: Option<String>,
    pub connected_to: Option<String>,
    pub status: String,
    pub status_kind: SessionStatusKind,
}

/// Per-session traffic and health statistics (supported metrics only).
///
/// Unknown backend-specific fields are intentionally not retained in core;
/// if a future consumer needs them, enrich the CLI DTO in an adapter rather
/// than reintroducing untyped JSON here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionStats {
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub packets_in: u64,
    pub packets_out: u64,
    pub tun_bytes_in: u64,
    pub tun_bytes_out: u64,
    pub tun_packets_in: u64,
    pub tun_packets_out: u64,
    pub keepalive_timeout: u64,
    pub n_reconnect: u64,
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

/// Severity level classified from a backend log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Status,
    Info,
    Debug,
    Plain,
}

/// Parameters for importing a configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConfigRequest {
    pub file_path: PathBuf,
    pub name: Option<String>,
    pub persistent: bool,
    pub tags: Vec<String>,
}

/// Result returned after importing a configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedConfig {
    pub id: ConfigId,
    pub name: String,
}

/// Typed outcome of a backend lifecycle action (start / manage / remove / rename).
///
/// The backend returns structured data; user-facing message selection belongs
/// to the application/CLI presentation layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    /// Backend-reported detail (e.g. trimmed process output); may be empty.
    pub message: String,
}

/// Capabilities supported by a concrete [`crate::backend::VpnBackend`] implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

impl BackendCapabilities {
    /// All capabilities supported (default for `App::new()` before a backend is attached).
    #[must_use]
    pub const fn permissive() -> Self {
        Self {
            pause_resume: true,
            restart: true,
            session_stats: true,
            multi_session: true,
            live_logs: true,
            import_config: true,
            remove_config: true,
            manage_config: true,
        }
    }
}

/// Aggregated status snapshot collected from a backend (domain form).
///
/// Serialization into the public `operettui status --json` shape is done by
/// the CLI adapter's output DTOs.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSnapshot {
    pub version: Option<String>,
    pub backend: String,
    pub capabilities: BackendCapabilities,
    pub configs: Vec<ConfigProfile>,
    pub sessions: Vec<Session>,
    pub stats: BTreeMap<SessionId, SessionStats>,
    pub connected_count: usize,
    pub paused_count: usize,
    pub errors: Vec<String>,
}

/// A single log line received from a backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub raw: String,
    pub level: LogLevel,
}

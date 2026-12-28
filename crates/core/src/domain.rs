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
backend_id!(
    SelectionIdentity,
    "Opaque comparison identity scoped to the active backend adapter and its resource context. Contains no credentials."
);

// ---------------------------------------------------------------------------
// Domain models (platform-neutral; no Serde/wire representation in core)
// ---------------------------------------------------------------------------

/// Access control list metadata associated with an imported configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigAcl {
    pub owner: String,
    pub locked_down: Option<bool>,
    pub public_access: Option<bool>,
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
}

/// A live VPN session known to the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: SessionId,
    pub config_name: String,
    pub lookup_names: Vec<String>,
    pub created: Option<String>,
    pub pid: Option<u32>,
    pub owner: Option<String>,
    pub device: Option<String>,
    pub dco: Option<bool>,
    pub connected_to: Option<String>,
    pub status: String,
    pub status_kind: SessionStatusKind,
}

impl Session {
    /// Returns `true` when `target` matches this session's display name,
    /// undecorated lookup alias, or tunnel device exactly.
    #[must_use]
    pub fn matches_alias_exact(&self, target: &str) -> bool {
        self.config_name == target
            || self.lookup_names.iter().any(|name| name == target)
            || self.device.as_deref() == Some(target)
    }

    /// Returns `true` when `target` matches this session's display name,
    /// undecorated lookup alias, or tunnel device ignoring ASCII case.
    #[must_use]
    pub fn matches_alias_ignore_ascii_case(&self, target: &str) -> bool {
        self.config_name.eq_ignore_ascii_case(target)
            || self
                .lookup_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(target))
            || self
                .device
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(target))
    }
}

/// Per-session traffic and health statistics.
///
/// Additional backend-specific metrics are retained as raw JSON values so an
/// output adapter can pass them through without coercion or a core JSON
/// dependency.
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
    pub extra: BTreeMap<String, String>,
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

impl LogLevel {
    /// Lowercase machine-readable severity label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Status => "status",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Plain => "plain",
        }
    }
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
    /// Retrievable bounded log history, distinct from [`Self::live_logs`].
    pub log_history: bool,
    pub import_config: bool,
    /// Optional tag support during profile import.
    pub import_tags: bool,
    /// Optional non-persistent (ephemeral) profile import support.
    pub import_ephemeral: bool,
    pub remove_config: bool,
    pub manage_config: bool,
}

impl BackendCapabilities {
    /// Availability of a session operation for this backend.
    #[must_use]
    pub const fn supports_session_action(self, action: SessionAction) -> bool {
        match action {
            SessionAction::Pause | SessionAction::Resume => self.pause_resume,
            SessionAction::Restart => self.restart,
            SessionAction::Disconnect => true,
        }
    }

    /// All capabilities supported (default for `App::new()` before a backend is attached).
    #[must_use]
    pub const fn permissive() -> Self {
        Self {
            pause_resume: true,
            restart: true,
            session_stats: true,
            multi_session: true,
            live_logs: true,
            log_history: true,
            import_config: true,
            import_tags: true,
            import_ephemeral: true,
            remove_config: true,
            manage_config: true,
        }
    }

    /// No optional capabilities supported.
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
}

/// A single log line received from a backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub raw: String,
    pub level: LogLevel,
}

/// Observation returned when probing a backend adapter's availability and readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendProbe {
    pub backend: &'static str,
    pub selection_identity: SelectionIdentity,
    pub installed: bool,
    pub client_identity: Option<String>,
    pub service_context: Option<String>,
    pub runtime_ready: bool,
    pub readiness_error: Option<String>,
    pub capabilities: BackendCapabilities,
}

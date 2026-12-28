//! Public CLI output DTOs shared by headless and update code.
//!
//! These types own the external JSON contract (`operettui status --json`,
//! command outcomes). Core domain models carry no Serde/wire representation;
//! adapters map domain -> DTO here, preserving legacy field names such as
//! `path` and the uppercase `BYTES_IN`-style stats keys that consumers
//! (e.g. the Omarchy extension) depend on.
//!
//! Unknown backend-specific session stats are flattened back into the JSON
//! object from their raw representation, without coercing values.

use std::collections::BTreeMap;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use operettui_core::service::StatusSnapshot as VpnStatus;

use operettui_core::domain::{
    BackendCapabilities, BackendProbe, ConfigAcl, ConfigProfile, LogEntry, LogLevel, Session,
    SessionStats, SessionStatusKind,
};

/// ACL metadata as exposed in `status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigAclDto {
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_down: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_access: Option<bool>,
}

impl From<&ConfigAcl> for ConfigAclDto {
    fn from(acl: &ConfigAcl) -> Self {
        Self {
            owner: acl.owner.clone(),
            locked_down: acl.locked_down,
            public_access: acl.public_access,
        }
    }
}

/// Configuration profile as exposed in `status --json` (legacy `path` name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProfileDto {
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
    pub acl: Option<ConfigAclDto>,
}

impl From<&ConfigProfile> for ConfigProfileDto {
    fn from(cfg: &ConfigProfile) -> Self {
        Self {
            path: cfg.id.as_str().to_string(),
            name: cfg.name.clone(),
            imported: cfg.imported.clone(),
            imported_tstamp: cfg.imported_tstamp,
            last_used: cfg.last_used.clone(),
            last_used_tstamp: cfg.last_used_tstamp,
            use_count: cfg.use_count,
            dco: cfg.dco,
            valid: cfg.valid,
            transfer_owner_session: cfg.transfer_owner_session,
            tags: cfg.tags.clone(),
            acl: cfg.acl.as_ref().map(ConfigAclDto::from),
        }
    }
}

/// Session as exposed in `status --json` (legacy `path` name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDto {
    pub path: String,
    pub config_name: String,
    pub created: Option<String>,
    pub pid: Option<u32>,
    pub owner: Option<String>,
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dco: Option<bool>,
    pub connected_to: Option<String>,
    pub status: String,
    pub status_kind: SessionStatusKindDto,
}

/// Status kind tag as exposed in `status --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStatusKindDto {
    Connected,
    Paused,
    Connecting,
    AuthRequired,
    Disconnected,
    Error,
    Unknown,
}

impl From<SessionStatusKind> for SessionStatusKindDto {
    fn from(kind: SessionStatusKind) -> Self {
        match kind {
            SessionStatusKind::Connected => Self::Connected,
            SessionStatusKind::Paused => Self::Paused,
            SessionStatusKind::Connecting => Self::Connecting,
            SessionStatusKind::AuthRequired => Self::AuthRequired,
            SessionStatusKind::Disconnected => Self::Disconnected,
            SessionStatusKind::Error => Self::Error,
            SessionStatusKind::Unknown => Self::Unknown,
        }
    }
}

impl From<&Session> for SessionDto {
    fn from(s: &Session) -> Self {
        Self {
            path: s.id.as_str().to_string(),
            config_name: s.config_name.clone(),
            created: s.created.clone(),
            pid: s.pid,
            owner: s.owner.clone(),
            device: s.device.clone(),
            dco: s.dco,
            connected_to: s.connected_to.clone(),
            status: s.status.clone(),
            status_kind: s.status_kind.into(),
        }
    }
}

/// Per-session stats as exposed in `status --json` (uppercase legacy keys).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatsDto {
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
    #[serde(
        flatten,
        serialize_with = "serialize_extra_stats",
        deserialize_with = "deserialize_extra_stats"
    )]
    pub extra: BTreeMap<String, String>,
}

impl From<&SessionStats> for SessionStatsDto {
    fn from(s: &SessionStats) -> Self {
        Self {
            bytes_in: s.bytes_in,
            bytes_out: s.bytes_out,
            packets_in: s.packets_in,
            packets_out: s.packets_out,
            tun_bytes_in: s.tun_bytes_in,
            tun_bytes_out: s.tun_bytes_out,
            tun_packets_in: s.tun_packets_in,
            tun_packets_out: s.tun_packets_out,
            keepalive_timeout: s.keepalive_timeout,
            n_reconnect: s.n_reconnect,
            extra: s.extra.clone(),
        }
    }
}

fn serialize_extra_stats<S>(
    extra: &BTreeMap<String, String>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let mut map = serializer.serialize_map(Some(extra.len()))?;
    for (key, value) in extra {
        let raw = RawValue::from_string(value.clone()).map_err(serde::ser::Error::custom)?;
        map.serialize_entry(key, &raw)?;
    }
    map.end()
}

fn deserialize_extra_stats<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    let extra = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    Ok(extra
        .into_iter()
        .map(|(key, value)| (key, value.to_string()))
        .collect())
}

/// Backend capabilities as exposed in `status --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct BackendCapabilitiesDto {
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

impl From<BackendCapabilities> for BackendCapabilitiesDto {
    fn from(c: BackendCapabilities) -> Self {
        Self {
            pause_resume: c.pause_resume,
            restart: c.restart,
            session_stats: c.session_stats,
            multi_session: c.multi_session,
            live_logs: c.live_logs,
            log_history: c.log_history,
            import_config: c.import_config,
            import_tags: c.import_tags,
            import_ephemeral: c.import_ephemeral,
            remove_config: c.remove_config,
            manage_config: c.manage_config,
        }
    }
}

/// Aggregated status snapshot emitted by `operettui status --json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusSnapshot {
    pub version: Option<String>,
    pub backend: String,
    #[serde(default)]
    pub selection_identity: String,
    pub capabilities: BackendCapabilitiesDto,
    pub configs: Vec<ConfigProfileDto>,
    pub sessions: Vec<SessionDto>,
    pub stats: BTreeMap<String, SessionStatsDto>,
    pub connected_count: usize,
    pub paused_count: usize,
    pub errors: Vec<String>,
    /// Added without changing the legacy inventory arrays or error strings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<StatusObservations>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusObservations {
    pub configs_available: bool,
    pub sessions_available: bool,
    pub stats_errors: BTreeMap<String, String>,
}

impl From<&VpnStatus> for StatusSnapshot {
    fn from(snap: &VpnStatus) -> Self {
        let configs = snap.inventory.configs.as_deref().unwrap_or_default();
        let sessions = snap.inventory.sessions.as_deref().unwrap_or_default();
        let mut stats = BTreeMap::new();
        let mut stats_errors = BTreeMap::new();
        for (id, outcome) in snap.stats.iter().flatten() {
            match outcome {
                Ok(value) => {
                    stats.insert(id.to_string(), SessionStatsDto::from(value));
                }
                Err(error) => {
                    stats_errors.insert(id.to_string(), error.to_string());
                }
            }
        }

        Self {
            version: snap.version.as_ref().ok().cloned(),
            backend: snap.backend.to_string(),
            selection_identity: snap.selection_identity.as_str().to_string(),
            capabilities: snap.capabilities.into(),
            configs: configs.iter().map(ConfigProfileDto::from).collect(),
            sessions: sessions.iter().map(SessionDto::from).collect(),
            stats,
            connected_count: count_sessions(sessions, SessionStatusKind::Connected),
            paused_count: count_sessions(sessions, SessionStatusKind::Paused),
            errors: [
                snap.version.as_ref().err(),
                snap.inventory.configs.as_ref().err(),
                snap.inventory.sessions.as_ref().err(),
            ]
            .into_iter()
            .flatten()
            .map(ToString::to_string)
            .collect(),
            observations: Some(StatusObservations {
                configs_available: snap.inventory.configs.is_ok(),
                sessions_available: snap.inventory.sessions.is_ok(),
                stats_errors,
            }),
        }
    }
}

fn count_sessions(sessions: &[Session], kind: SessionStatusKind) -> usize {
    sessions.iter().filter(|s| s.status_kind == kind).count()
}

/// Structured result emitted by headless session control subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub action: String,
    pub target: String,
    pub message: String,
}

/// Structured error envelope emitted on stderr when `--json` is requested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub ok: bool,
    pub code: String,
    pub error: String,
}

impl ErrorEnvelope {
    /// Builds an error envelope from a CLI error.
    #[must_use]
    pub fn from_error(err: &crate::error::Error) -> Self {
        Self {
            ok: false,
            code: err.code().to_string(),
            error: err.to_string(),
        }
    }
}

/// Backend readiness probe payload emitted by `backend show --probe --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendProbeDto {
    pub backend: String,
    pub selection_identity: String,
    pub installed: bool,
    pub client_identity: Option<String>,
    pub service_context: Option<String>,
    pub runtime_ready: bool,
    pub readiness_error: Option<String>,
    pub capabilities: BackendCapabilitiesDto,
}

impl From<&BackendProbe> for BackendProbeDto {
    fn from(probe: &BackendProbe) -> Self {
        Self {
            backend: probe.backend.to_string(),
            selection_identity: probe.selection_identity.as_str().to_string(),
            installed: probe.installed,
            client_identity: probe.client_identity.clone(),
            service_context: probe.service_context.clone(),
            runtime_ready: probe.runtime_ready,
            readiness_error: probe.readiness_error.clone(),
            capabilities: probe.capabilities.into(),
        }
    }
}

/// Active backend configuration emitted by `operettui backend show --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendShowDto {
    pub config_path: String,
    pub config_exists: bool,
    pub schema_version: u32,
    pub kind: String,
    pub executable: String,
    pub resolved_executable: String,
    pub selection_identity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<BackendProbeDto>,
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

/// Finite configuration profile listing emitted by `operettui configs --json` and `config list --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigsListDto {
    pub backend: String,
    pub selection_identity: String,
    pub configs: Vec<ConfigProfileDto>,
}

/// Finite session listing emitted by `operettui sessions --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsListDto {
    pub backend: String,
    pub selection_identity: String,
    pub connected_count: usize,
    pub paused_count: usize,
    pub sessions: Vec<SessionDto>,
}

/// Finite session statistics report emitted by `operettui stats --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsReportDto {
    pub backend: String,
    pub selection_identity: String,
    pub stats: BTreeMap<String, SessionStatsDto>,
    pub errors: BTreeMap<String, String>,
}

/// Machine-readable log severity emitted in `logs` JSON and NDJSON records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevelDto {
    Error,
    Warn,
    Status,
    Info,
    Debug,
    Plain,
}

impl From<LogLevel> for LogLevelDto {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => Self::Error,
            LogLevel::Warn => Self::Warn,
            LogLevel::Status => Self::Status,
            LogLevel::Info => Self::Info,
            LogLevel::Debug => Self::Debug,
            LogLevel::Plain => Self::Plain,
        }
    }
}

/// Single log record emitted as NDJSON by `operettui logs --follow --json` or in [`LogHistoryDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRecordDto {
    #[serde(rename = "type")]
    pub record_type: String,
    pub backend: String,
    pub selection_identity: String,
    pub session: String,
    pub level: LogLevelDto,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fragment: Option<String>,
}

impl LogRecordDto {
    /// Builds a `"type": "log"` record from a core [`LogEntry`].
    #[must_use]
    pub fn log(
        backend: impl Into<String>,
        selection_identity: impl Into<String>,
        session: impl Into<String>,
        entry: &LogEntry,
    ) -> Self {
        Self {
            record_type: "log".to_string(),
            backend: backend.into(),
            selection_identity: selection_identity.into(),
            session: session.into(),
            level: entry.level.into(),
            message: entry.raw.clone(),
            fragment: None,
        }
    }
}

/// Finite log history response emitted by `operettui logs --json` when supported by a backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogHistoryDto {
    pub backend: String,
    pub selection_identity: String,
    pub session: String,
    pub entries: Vec<LogRecordDto>,
}

#[cfg(test)]
mod tests {
    use super::ConfigAclDto;

    #[test]
    fn config_acl_dto_omits_unknown_flags_and_preserves_known_booleans() {
        let unknown = ConfigAclDto {
            owner: "alice".to_string(),
            locked_down: None,
            public_access: None,
        };
        let unknown_json = serde_json::to_value(&unknown).expect("serialize unknown acl");
        assert_eq!(
            unknown_json.get("owner").and_then(|v| v.as_str()),
            Some("alice")
        );
        assert!(unknown_json.get("locked_down").is_none());
        assert!(unknown_json.get("public_access").is_none());

        let known = ConfigAclDto {
            owner: "alice".to_string(),
            locked_down: Some(false),
            public_access: Some(false),
        };
        let known_json = serde_json::to_value(&known).expect("serialize known acl");
        assert_eq!(
            known_json
                .get("locked_down")
                .and_then(serde_json::Value::as_bool),
            Some(false)
        );
        assert_eq!(
            known_json
                .get("public_access")
                .and_then(serde_json::Value::as_bool),
            Some(false)
        );
    }
}

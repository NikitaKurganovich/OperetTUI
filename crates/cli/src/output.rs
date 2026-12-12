//! Public CLI output DTOs shared by headless and update code.
//!
//! These types own the external JSON contract (`operettui status --json`,
//! command outcomes). Core domain models carry no Serde/wire representation;
//! adapters map domain -> DTO here, preserving legacy field names such as
//! `path` and the uppercase `BYTES_IN`-style stats keys that consumers
//! (e.g. the Omarchy extension) depend on.
//!
//! Compatibility decision: session stats serialize only the supported
//! metrics listed in [`SessionStatsDto`]. Unknown backend-specific fields
//! previously round-tripped via an untyped `extra` map in core; they are no
//! longer retained (verified: no in-repo consumer reads unknown fields).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use operettui_core::domain::{
    BackendCapabilities, ConfigAcl, ConfigProfile, Session, SessionStats, SessionStatusKind,
};

/// ACL metadata as exposed in `status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigAclDto {
    pub owner: String,
    #[serde(default)]
    pub locked_down: bool,
    #[serde(default)]
    pub public_access: bool,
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
        }
    }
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
    pub import_config: bool,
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
            import_config: c.import_config,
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
    pub capabilities: BackendCapabilitiesDto,
    pub configs: Vec<ConfigProfileDto>,
    pub sessions: Vec<SessionDto>,
    pub stats: BTreeMap<String, SessionStatsDto>,
    pub connected_count: usize,
    pub paused_count: usize,
    pub errors: Vec<String>,
}

impl From<&operettui_core::domain::StatusSnapshot> for StatusSnapshot {
    fn from(snap: &operettui_core::domain::StatusSnapshot) -> Self {
        Self {
            version: snap.version.clone(),
            backend: snap.backend.clone(),
            capabilities: snap.capabilities.into(),
            configs: snap.configs.iter().map(ConfigProfileDto::from).collect(),
            sessions: snap.sessions.iter().map(SessionDto::from).collect(),
            stats: snap
                .stats
                .iter()
                .map(|(id, stats)| (id.as_str().to_string(), SessionStatsDto::from(stats)))
                .collect(),
            connected_count: snap.connected_count,
            paused_count: snap.paused_count,
            errors: snap.errors.clone(),
        }
    }
}

impl From<operettui_core::domain::StatusSnapshot> for StatusSnapshot {
    fn from(snap: operettui_core::domain::StatusSnapshot) -> Self {
        Self::from(&snap)
    }
}

/// Structured result emitted by headless session control subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub action: String,
    pub target: String,
    pub message: String,
}

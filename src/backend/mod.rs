//! Concrete `OpenVPN` 3 Linux backend combining a fast D-Bus path (`zbus` on Linux
//! for the default backend) with a lean CLI fallback (custom `--executable` or non-Linux).

pub mod cli;
#[cfg(target_os = "linux")]
pub mod dbus;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Semaphore;

use crate::backend::cli::{CliAdapter, LogStream};
use crate::config::{DEFAULT_BACKEND_KIND, LoadedConfig, selection_identity_for};
use crate::error::{Error, Result};
use crate::model::{
    BackendCapabilities, BackendProbe, ConfigProfile, ImportConfigRequest, ImportedConfig, Session,
    SessionAction, SessionStats, SessionStatusKind, StatusObservations, StatusSnapshot,
};

pub const MAX_STATS_CONCURRENCY: usize = 4;

/// Target reference: either a verified opaque ID (skips listing) or CLI alias/ID.
pub enum Target<'a> {
    Id(&'a str),
    AliasOrId(&'a str),
}

/// Independent inventory read results so partial failures remain observable.
pub struct Inventory {
    pub configs: Result<Vec<ConfigProfile>>,
    pub sessions: Result<Vec<Session>>,
}

struct StatusParts {
    version: Result<String>,
    configs: Result<Vec<ConfigProfile>>,
    sessions: Result<Vec<Session>>,
    stats: BTreeMap<String, SessionStats>,
    stats_errors: BTreeMap<String, String>,
}

/// Concrete VPN backend (replaces `dyn VpnBackend` + `VpnService` + `BackendRegistry`).
#[derive(Clone)]
pub struct Backend {
    cli: CliAdapter,
    use_dbus: bool,
    #[cfg(target_os = "linux")]
    dbus_conn: Arc<tokio::sync::OnceCell<Option<zbus::Connection>>>,
}

impl Backend {
    #[must_use]
    pub fn from_config(cfg: &LoadedConfig) -> Self {
        Self {
            cli: CliAdapter::new(
                cfg.resolved_executable.clone(),
                cfg.selection_identity.clone(),
            ),
            use_dbus: cfg!(target_os = "linux") && cfg.is_default_executable,
            #[cfg(target_os = "linux")]
            dbus_conn: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    /// Creates a CLI-only backend pointing at a specific executable (used by tests).
    #[must_use]
    pub fn for_executable(binary: impl Into<PathBuf>) -> Self {
        let bin = binary.into();
        let bus = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok();
        let sel = selection_identity_for(&bin, bus.as_deref());
        Self {
            cli: CliAdapter::new(bin, sel),
            use_dbus: false,
            #[cfg(target_os = "linux")]
            dbus_conn: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    #[must_use]
    pub fn with_graceful_stop_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.cli.graceful_stop_timeout = timeout;
        self
    }

    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        DEFAULT_BACKEND_KIND
    }

    #[must_use]
    pub fn selection_identity(&self) -> &str {
        &self.cli.selection_identity
    }

    #[must_use]
    pub fn is_dbus_mode(&self) -> bool {
        self.use_dbus
    }

    pub fn verify_selection(&self, expected: &str) -> Result<()> {
        if self.cli.selection_identity == expected {
            Ok(())
        } else {
            Err(Error::StaleSelection {
                expected: expected.to_string(),
                actual: self.cli.selection_identity.clone(),
            })
        }
    }

    #[must_use]
    pub fn capabilities(&self) -> BackendCapabilities {
        if self.use_dbus {
            BackendCapabilities::openvpn3_default()
        } else {
            self.cli.capabilities()
        }
    }

    #[cfg(target_os = "linux")]
    async fn dbus(&self) -> Option<&zbus::Connection> {
        if !self.use_dbus {
            return None;
        }
        self.dbus_conn
            .get_or_init(dbus::connect_system)
            .await
            .as_ref()
    }

    pub async fn probe(&self) -> BackendProbe {
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let (ver, ses) = tokio::join!(dbus::version(conn), dbus::list_session_paths(conn));
            return match ver {
                Ok(client) => BackendProbe {
                    backend: DEFAULT_BACKEND_KIND.into(),
                    selection_identity: self.cli.selection_identity.clone(),
                    installed: true,
                    client_identity: Some(client),
                    service_context: Some(
                        "OpenVPN 3 D-Bus service (net.openvpn.v3.*); direct D-Bus".into(),
                    ),
                    runtime_ready: ses.is_ok(),
                    readiness_error: ses.err().map(|e| e.to_string()),
                    capabilities: BackendCapabilities::openvpn3_default(),
                },
                Err(_) => self.cli.probe().await,
            };
        }
        self.cli.probe().await
    }

    pub async fn version(&self) -> Result<String> {
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await
            && let Ok(v) = dbus::version(conn).await
        {
            return Ok(v);
        }
        self.cli.version().await
    }

    pub async fn list_configs(&self) -> Result<Vec<ConfigProfile>> {
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            return dbus::list_configs(conn).await;
        }
        self.cli.list_configs().await
    }

    pub async fn list_sessions(&self) -> Result<Vec<Session>> {
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            return dbus::list_sessions(conn).await;
        }
        self.cli.list_sessions().await
    }

    pub async fn inventory(&self) -> Inventory {
        let (configs, sessions) = tokio::join!(self.list_configs(), self.list_sessions());
        Inventory { configs, sessions }
    }

    pub async fn session_stats(&self, session_id: &str) -> Result<SessionStats> {
        require_cap(self.capabilities().session_stats, "session-stats")?;
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            return dbus::session_stats(conn, session_id).await;
        }
        self.cli.session_stats(session_id).await
    }

    pub async fn session_stats_for(&self, target: Target<'_>) -> Result<(String, SessionStats)> {
        require_cap(self.capabilities().session_stats, "session-stats")?;
        let id = self.resolve_session_target(target).await?;
        let stats = self.session_stats(&id).await?;
        Ok((id, stats))
    }

    pub async fn all_session_stats(&self) -> Result<BTreeMap<String, Result<SessionStats>>> {
        require_cap(self.capabilities().session_stats, "session-stats")?;
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let paths = dbus::list_session_paths(conn).await?;
            let mut set = tokio::task::JoinSet::new();
            for p in paths {
                let conn = conn.clone();
                set.spawn(async move {
                    let id = p.as_str().to_string();
                    let res = dbus::session_stats(&conn, &id).await;
                    (id, res)
                });
            }
            let mut out = BTreeMap::new();
            while let Some(Ok((id, res))) = set.join_next().await {
                out.insert(id, res);
            }
            return Ok(out);
        }
        let sessions = self.list_sessions().await?;
        Ok(self.fetch_stats_bounded(&sessions).await)
    }

    /// Fetches configs, sessions, and selected session's stats in minimal round-trips for the TUI.
    pub async fn refresh_tui(
        &self,
        selected_session_id: Option<&str>,
    ) -> (
        Result<Vec<ConfigProfile>>,
        Result<Vec<Session>>,
        Option<(String, Result<SessionStats>)>,
    ) {
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let (configs, ses_stats) = tokio::join!(
                dbus::list_configs(conn),
                dbus::list_sessions_and_stats(conn, true)
            );
            return match ses_stats {
                Ok((sessions, mut stats_map)) => {
                    let target = selected_session_id
                        .filter(|id| sessions.iter().any(|s| s.path == *id))
                        .or_else(|| sessions.first().map(|s| s.path.as_str()));
                    let stats = target
                        .and_then(|id| stats_map.remove(id).map(|st| (id.to_string(), Ok(st))));
                    (configs, Ok(sessions), stats)
                }
                Err(e) => (configs, Err(e), None),
            };
        }

        let stats_fut = async {
            if let Some(id) = selected_session_id
                && self.capabilities().session_stats
            {
                Some((id.to_string(), self.session_stats(id).await))
            } else {
                None
            }
        };
        let (configs, sessions, stats) =
            tokio::join!(self.list_configs(), self.list_sessions(), stats_fut);
        let stats = match (&sessions, stats) {
            (Ok(list), Some((id, res))) if list.iter().any(|s| s.path == id) => Some((id, res)),
            _ => None,
        };
        (configs, sessions, stats)
    }

    pub async fn start_session(&self, target: Target<'_>) -> Result<(String, String)> {
        let id = self.resolve_config_target(target).await?;
        let msg = self.cli.start_session(&id).await?;
        Ok((id, msg))
    }

    pub async fn manage_session(
        &self,
        target: Target<'_>,
        action: SessionAction,
    ) -> Result<(String, String)> {
        require_cap(
            self.capabilities().supports_session_action(action),
            action.label(),
        )?;
        let id = self.resolve_session_target(target).await?;
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let msg = dbus::manage_session(conn, &id, action).await?;
            return Ok((id, msg));
        }
        let msg = self.cli.manage_session(&id, action).await?;
        Ok((id, msg))
    }

    pub async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig> {
        let caps = self.capabilities();
        require_cap(caps.import_config, "config-import")?;
        if !req.persistent {
            require_cap(caps.import_ephemeral, "config-import --ephemeral")?;
        }
        if req.tags.iter().any(|t| !t.trim().is_empty()) {
            require_cap(caps.import_tags, "config-import --tag")?;
        }
        self.cli.import_config(req).await
    }

    pub async fn remove_config(&self, target: Target<'_>) -> Result<(String, String)> {
        require_cap(self.capabilities().remove_config, "config-remove")?;
        let id = self.resolve_config_target(target).await?;
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let msg = dbus::remove_config(conn, &id).await?;
            return Ok((id, msg));
        }
        let msg = self.cli.remove_config(&id).await?;
        Ok((id, msg))
    }

    pub async fn rename_config(
        &self,
        target: Target<'_>,
        new_name: &str,
    ) -> Result<(String, String)> {
        require_cap(self.capabilities().manage_config, "config-rename")?;
        let id = self.resolve_config_target(target).await?;
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let trimmed = new_name.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('-')
                || trimmed.chars().any(char::is_control)
            {
                return Err(Error::InvalidInput(format!(
                    "invalid new profile name `{trimmed}`"
                )));
            }
            let msg = dbus::rename_config(conn, &id, trimmed).await?;
            return Ok((id, msg));
        }
        let msg = self.cli.rename_config(&id, new_name).await?;
        Ok((id, msg))
    }

    pub fn stream_logs(&self, session_id: &str, level: u8) -> Result<LogStream> {
        require_cap(self.capabilities().live_logs, "logs")?;
        self.cli.stream_logs(session_id, level)
    }

    pub async fn stream_logs_for(
        &self,
        target: Target<'_>,
        level: u8,
    ) -> Result<(String, LogStream)> {
        require_cap(self.capabilities().live_logs, "logs")?;
        let id = self.resolve_session_target(target).await?;
        let stream = self.cli.stream_logs(&id, level)?;
        Ok((id, stream))
    }

    pub async fn status(&self, include_stats: bool) -> Result<StatusSnapshot> {
        let capabilities = self.capabilities();
        let want_stats = include_stats && capabilities.session_stats;
        let StatusParts {
            version,
            configs: configs_res,
            sessions: sessions_res,
            stats: stats_map,
            stats_errors,
        } = self.fetch_status_parts(want_stats).await;

        if let (Err(err @ Error::BackendUnavailable(_)), Err(Error::BackendUnavailable(_))) =
            (&configs_res, &sessions_res)
        {
            return Err(Error::BackendUnavailable(err.to_string()));
        }

        let configs_available = configs_res.is_ok();
        let sessions_available = sessions_res.is_ok();
        let errors: Vec<String> = [
            version.as_ref().err(),
            configs_res.as_ref().err(),
            sessions_res.as_ref().err(),
        ]
        .into_iter()
        .flatten()
        .map(ToString::to_string)
        .collect();
        let configs = configs_res.unwrap_or_default();
        let sessions = sessions_res.unwrap_or_default();
        let connected_count = sessions
            .iter()
            .filter(|s| s.status_kind == SessionStatusKind::Connected)
            .count();
        let paused_count = sessions
            .iter()
            .filter(|s| s.status_kind == SessionStatusKind::Paused)
            .count();

        Ok(StatusSnapshot {
            version: version.ok(),
            backend: DEFAULT_BACKEND_KIND.into(),
            selection_identity: self.cli.selection_identity.clone(),
            capabilities,
            configs,
            sessions,
            stats: stats_map,
            connected_count,
            paused_count,
            errors,
            observations: Some(StatusObservations {
                configs_available,
                sessions_available,
                stats_errors,
            }),
        })
    }

    async fn fetch_status_parts(&self, want_stats: bool) -> StatusParts {
        #[cfg(target_os = "linux")]
        if let Some(conn) = self.dbus().await {
            let (version, configs, ses_stats) = tokio::join!(
                dbus::version(conn),
                dbus::list_configs(conn),
                dbus::list_sessions_and_stats(conn, want_stats),
            );
            let (sessions, mut stats) = match ses_stats {
                Ok((s, st)) => (Ok(s), st),
                Err(e) => (Err(e), BTreeMap::new()),
            };
            let mut stats_errors = BTreeMap::new();
            if want_stats
                && let Ok(list) = &sessions
                && stats.len() < list.len()
            {
                let missing: Vec<Session> = list
                    .iter()
                    .filter(|s| !stats.contains_key(&s.path))
                    .cloned()
                    .collect();
                for (id, res) in self.fetch_stats_bounded(&missing).await {
                    match res {
                        Ok(v) => {
                            stats.insert(id, v);
                        }
                        Err(e) => {
                            stats_errors.insert(id, e.to_string());
                        }
                    }
                }
            }
            return StatusParts {
                version,
                configs,
                sessions,
                stats,
                stats_errors,
            };
        }

        let (version, inv) = tokio::join!(self.version(), self.inventory());
        let mut stats = BTreeMap::new();
        let mut stats_errors = BTreeMap::new();
        if want_stats && let Ok(sessions) = &inv.sessions {
            for (id, res) in self.fetch_stats_bounded(sessions).await {
                match res {
                    Ok(v) => {
                        stats.insert(id, v);
                    }
                    Err(e) => {
                        stats_errors.insert(id, e.to_string());
                    }
                }
            }
        }
        StatusParts {
            version,
            configs: inv.configs,
            sessions: inv.sessions,
            stats,
            stats_errors,
        }
    }

    async fn fetch_stats_bounded(
        &self,
        sessions: &[Session],
    ) -> BTreeMap<String, Result<SessionStats>> {
        if sessions.is_empty() {
            return BTreeMap::new();
        }
        let sem = Arc::new(Semaphore::new(MAX_STATS_CONCURRENCY));
        let mut set = tokio::task::JoinSet::new();
        for s in sessions {
            let sem = Arc::clone(&sem);
            let backend = self.clone();
            let id = s.path.clone();
            set.spawn(async move {
                let _permit = sem.acquire_owned().await;
                let res = backend.session_stats(&id).await;
                (id, res)
            });
        }
        let mut out = BTreeMap::new();
        while let Some(Ok((id, res))) = set.join_next().await {
            out.insert(id, res);
        }
        out
    }

    async fn resolve_config_target(&self, target: Target<'_>) -> Result<String> {
        match target {
            Target::Id(id) => Ok(id.to_string()),
            Target::AliasOrId(raw) => {
                let trimmed = raw.trim();
                if trimmed.starts_with("/net/openvpn/v3/configuration/") {
                    return Ok(trimmed.to_string());
                }
                if trimmed.is_empty() {
                    return Err(Error::TargetNotFound {
                        kind: "config",
                        target: raw.into(),
                    });
                }
                let configs = self.list_configs().await?;
                resolve_unique(
                    &configs,
                    "config",
                    raw,
                    trimmed,
                    |c| c.path.as_str(),
                    |c, t| c.name == t,
                    |c, t| c.name.eq_ignore_ascii_case(t),
                )
            }
        }
    }

    async fn resolve_session_target(&self, target: Target<'_>) -> Result<String> {
        match target {
            Target::Id(id) => Ok(id.to_string()),
            Target::AliasOrId(raw) => {
                let trimmed = raw.trim();
                if trimmed.starts_with("/net/openvpn/v3/sessions/") {
                    return Ok(trimmed.to_string());
                }
                if trimmed.is_empty() {
                    return Err(Error::TargetNotFound {
                        kind: "session",
                        target: raw.into(),
                    });
                }
                let sessions = self.list_sessions().await?;
                resolve_unique(
                    &sessions,
                    "session",
                    raw,
                    trimmed,
                    |s| s.path.as_str(),
                    Session::matches_alias_exact,
                    Session::matches_alias_ci,
                )
            }
        }
    }
}

fn require_cap(supported: bool, op: &str) -> Result<()> {
    if supported {
        Ok(())
    } else {
        Err(Error::UnsupportedOperation(op.into()))
    }
}

fn resolve_unique<T>(
    items: &[T],
    kind: &'static str,
    raw_target: &str,
    alias: &str,
    id_of: impl Fn(&T) -> &str,
    exact_match: impl Fn(&T, &str) -> bool,
    ci_match: impl Fn(&T, &str) -> bool,
) -> Result<String> {
    if let Some(item) = items.iter().find(|i| id_of(i) == raw_target) {
        return Ok(id_of(item).to_string());
    }
    let exact: Vec<&str> = items
        .iter()
        .filter(|i| exact_match(i, alias))
        .map(&id_of)
        .collect();
    match exact.len() {
        1 => return Ok(exact[0].to_string()),
        n if n > 1 => {
            return Err(Error::AmbiguousTarget {
                kind,
                target: raw_target.into(),
                matches: n,
            });
        }
        _ => {}
    }
    let ci: Vec<&str> = items
        .iter()
        .filter(|i| ci_match(i, alias))
        .map(&id_of)
        .collect();
    match ci.len() {
        1 => Ok(ci[0].to_string()),
        n if n > 1 => Err(Error::AmbiguousTarget {
            kind,
            target: raw_target.into(),
            matches: n,
        }),
        _ => Err(Error::TargetNotFound {
            kind,
            target: raw_target.into(),
        }),
    }
}

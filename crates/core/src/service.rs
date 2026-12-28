use std::collections::BTreeMap;
use std::sync::Arc;

use futures::StreamExt as _;

use crate::backend::{LogStream, VpnBackend};
use crate::domain::{
    ActionOutcome, BackendCapabilities, BackendProbe, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, SelectionIdentity, Session, SessionAction, SessionId, SessionStats,
};
use crate::error::{Error, Result};

/// Maximum number of concurrent per-session stats requests issued by [`VpnService`].
pub const MAX_STATS_CONCURRENCY: usize = 4;

/// Selects an item in the backend bound to this service.
pub enum Target<'a, Id> {
    /// An ID already supplied by this backend. Passed through without discovery or alias matching.
    Id(&'a Id),
    /// CLI input. Recognized IDs, listed IDs and then unambiguous aliases are tried in that order.
    AliasOrId(&'a str),
}

/// Independent reads so a client can keep or report partial results.
#[derive(Debug)]
pub struct Inventory {
    pub configs: Result<Vec<ConfigProfile>>,
    pub sessions: Result<Vec<Session>>,
}

/// Status observations. A failed query remains distinct from an empty result.
#[derive(Debug)]
pub struct StatusSnapshot {
    pub backend: &'static str,
    pub selection_identity: SelectionIdentity,
    pub capabilities: BackendCapabilities,
    pub version: Result<String>,
    pub inventory: Inventory,
    /// None when stats were skipped, unsupported, or sessions could not be listed.
    pub stats: Option<BTreeMap<SessionId, Result<SessionStats>>>,
}

/// Shared VPN operations for CLI and TUI clients, bound to one selected backend.
#[derive(Clone)]
pub struct VpnService {
    backend: Arc<dyn VpnBackend>,
}

impl VpnService {
    #[must_use]
    pub fn new(backend: Arc<dyn VpnBackend>) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn backend_name(&self) -> &'static str {
        self.backend.backend_name()
    }

    #[must_use]
    pub fn selection_identity(&self) -> SelectionIdentity {
        self.backend.selection_identity()
    }

    pub fn verify_selection(&self, expected: &SelectionIdentity) -> Result<()> {
        let actual = self.selection_identity();
        if actual == *expected {
            Ok(())
        } else {
            Err(Error::StaleSelection {
                expected: expected.to_string(),
                actual: actual.to_string(),
            })
        }
    }

    pub async fn probe(&self) -> BackendProbe {
        self.backend.probe().await
    }

    #[must_use]
    pub fn capabilities(&self) -> BackendCapabilities {
        self.backend.capabilities()
    }

    pub async fn version(&self) -> Result<String> {
        self.backend.version().await
    }

    pub async fn inventory(&self) -> Inventory {
        let (configs, sessions) =
            futures::join!(self.backend.list_configs(), self.backend.list_sessions());
        Inventory { configs, sessions }
    }

    pub async fn list_configs(&self) -> Result<Vec<ConfigProfile>> {
        self.backend.list_configs().await
    }

    pub async fn list_sessions(&self) -> Result<Vec<Session>> {
        self.backend.list_sessions().await
    }

    pub async fn start_session(
        &self,
        target: Target<'_, ConfigId>,
    ) -> Result<(ConfigId, ActionOutcome)> {
        let id = self.config_id(target).await?;
        let outcome = self.backend.start_session(&id).await?;
        Ok((id, outcome))
    }

    pub async fn manage_session(
        &self,
        target: Target<'_, SessionId>,
        action: SessionAction,
    ) -> Result<(SessionId, ActionOutcome)> {
        require_capability(
            self.capabilities().supports_session_action(action),
            action.label(),
        )?;
        let id = self.session_id(target).await?;
        let outcome = self.backend.manage_session(&id, action).await?;
        Ok((id, outcome))
    }

    pub async fn import_config(&self, request: &ImportConfigRequest) -> Result<ImportedConfig> {
        let caps = self.capabilities();
        require_capability(caps.import_config, "config-import")?;
        if !request.persistent {
            require_capability(caps.import_ephemeral, "config-import --ephemeral")?;
        }
        if request.tags.iter().any(|tag| !tag.trim().is_empty()) {
            require_capability(caps.import_tags, "config-import --tag")?;
        }
        self.backend.import_config(request).await
    }

    pub async fn remove_config(
        &self,
        target: Target<'_, ConfigId>,
    ) -> Result<(ConfigId, ActionOutcome)> {
        require_capability(self.capabilities().remove_config, "config-remove")?;
        let id = self.config_id(target).await?;
        let outcome = self.backend.remove_config(&id).await?;
        Ok((id, outcome))
    }

    pub async fn rename_config(
        &self,
        target: Target<'_, ConfigId>,
        new_name: &str,
    ) -> Result<(ConfigId, ActionOutcome)> {
        require_capability(self.capabilities().manage_config, "config-rename")?;
        let id = self.config_id(target).await?;
        let outcome = self.backend.rename_config(&id, new_name).await?;
        Ok((id, outcome))
    }

    pub async fn session_stats(&self, id: &SessionId) -> Result<SessionStats> {
        require_capability(self.capabilities().session_stats, "session-stats")?;
        self.backend.session_stats(id).await
    }

    pub async fn session_stats_for(
        &self,
        target: Target<'_, SessionId>,
    ) -> Result<(SessionId, SessionStats)> {
        require_capability(self.capabilities().session_stats, "session-stats")?;
        let id = self.session_id(target).await?;
        let stats = self.backend.session_stats(&id).await?;
        Ok((id, stats))
    }

    pub async fn all_session_stats(&self) -> Result<BTreeMap<SessionId, Result<SessionStats>>> {
        require_capability(self.capabilities().session_stats, "session-stats")?;
        let sessions = self.backend.list_sessions().await?;
        Ok(self.fetch_stats_bounded(&sessions).await)
    }

    pub async fn stream_logs(&self, id: &SessionId, level: u8) -> Result<LogStream> {
        require_capability(self.capabilities().live_logs, "logs")?;
        self.backend.stream_logs(id, level).await
    }

    pub async fn stream_logs_for(
        &self,
        target: Target<'_, SessionId>,
        level: u8,
    ) -> Result<(SessionId, LogStream)> {
        require_capability(self.capabilities().live_logs, "logs")?;
        let id = self.session_id(target).await?;
        let stream = self.backend.stream_logs(&id, level).await?;
        Ok((id, stream))
    }

    pub async fn log_history_for(
        &self,
        target: Target<'_, SessionId>,
        lines: usize,
    ) -> Result<(SessionId, Vec<LogEntry>)> {
        if lines == 0 {
            return Err(Error::InvalidInput(
                "log line count must be at least 1".to_string(),
            ));
        }
        require_capability(self.capabilities().log_history, "log-history")?;
        let id = self.session_id(target).await?;
        let entries = self.backend.log_history(&id, lines).await?;
        Ok((id, entries))
    }

    async fn fetch_stats_bounded(
        &self,
        sessions: &[Session],
    ) -> BTreeMap<SessionId, Result<SessionStats>> {
        let fetched: Vec<(SessionId, Result<SessionStats>)> = futures::stream::iter(sessions)
            .map(|session| async {
                let result = self.backend.session_stats(&session.id).await;
                (session.id.clone(), result)
            })
            .buffer_unordered(MAX_STATS_CONCURRENCY)
            .collect()
            .await;
        fetched.into_iter().collect()
    }

    async fn config_id(&self, target: Target<'_, ConfigId>) -> Result<ConfigId> {
        match target {
            Target::Id(id) => Ok(id.clone()),
            Target::AliasOrId(alias) => self.resolve_config_id(alias).await,
        }
    }

    async fn session_id(&self, target: Target<'_, SessionId>) -> Result<SessionId> {
        match target {
            Target::Id(id) => Ok(id.clone()),
            Target::AliasOrId(alias) => self.resolve_session_id(alias).await,
        }
    }

    /// Collects status using the same inventory and stats operations as interactive clients.
    pub async fn status(&self, include_stats: bool) -> Result<StatusSnapshot> {
        let (version, inventory) = futures::join!(self.version(), self.inventory());
        let inventory = match inventory {
            Inventory {
                configs: Err(error @ Error::BackendUnavailable { .. }),
                sessions: Err(Error::BackendUnavailable { .. }),
            } => return Err(error),
            inventory => inventory,
        };

        let capabilities = self.capabilities();
        let stats = match (
            &inventory.sessions,
            include_stats && capabilities.session_stats,
        ) {
            (Ok(sessions), true) => Some(self.fetch_stats_bounded(sessions).await),
            _ => None,
        };

        Ok(StatusSnapshot {
            backend: self.backend.backend_name(),
            selection_identity: self.selection_identity(),
            capabilities,
            version,
            inventory,
            stats,
        })
    }

    /// Resolves a configuration id or profile name to a unique config id.
    async fn resolve_config_id(&self, target: &str) -> Result<ConfigId> {
        if let Some(id) = self.backend.parse_config_id(target) {
            return Ok(id);
        }
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(Error::TargetNotFound {
                kind: "config",
                target: target.to_string(),
            });
        }
        let configs = self.backend.list_configs().await?;
        resolve_unique(
            &configs,
            "config",
            target,
            trimmed,
            |c| c.id.as_str(),
            |c, t| c.name == t,
            |c, t| c.name.eq_ignore_ascii_case(t),
        )
        .map(ConfigId::new)
    }

    /// Resolves a session id, config name, or tunnel device to a unique session id.
    async fn resolve_session_id(&self, target: &str) -> Result<SessionId> {
        if let Some(id) = self.backend.parse_session_id(target) {
            return Ok(id);
        }
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(Error::TargetNotFound {
                kind: "session",
                target: target.to_string(),
            });
        }
        let sessions = self.backend.list_sessions().await?;
        resolve_unique(
            &sessions,
            "session",
            target,
            trimmed,
            |s| s.id.as_str(),
            Session::matches_alias_exact,
            Session::matches_alias_ignore_ascii_case,
        )
        .map(SessionId::new)
    }
}

fn require_capability(supported: bool, operation: &str) -> Result<()> {
    if supported {
        Ok(())
    } else {
        Err(Error::UnsupportedOperation {
            operation: operation.to_string(),
        })
    }
}

fn resolve_unique<T, P, E, C>(
    items: &[T],
    kind: &'static str,
    id_target: &str,
    alias_target: &str,
    id_of: P,
    exact_match: E,
    ci_match: C,
) -> Result<String>
where
    P: Fn(&T) -> &str,
    E: Fn(&T, &str) -> bool,
    C: Fn(&T, &str) -> bool,
{
    if let Some(item) = items.iter().find(|item| id_of(item) == id_target) {
        return Ok(id_of(item).to_string());
    }

    let exact: Vec<&str> = items
        .iter()
        .filter(|item| exact_match(item, alias_target))
        .map(&id_of)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0].to_string());
    }
    if exact.len() > 1 {
        return Err(Error::AmbiguousTarget {
            kind,
            target: id_target.to_string(),
            matches: exact.len(),
        });
    }

    let ci: Vec<&str> = items
        .iter()
        .filter(|item| ci_match(item, alias_target))
        .map(&id_of)
        .collect();
    if ci.len() == 1 {
        return Ok(ci[0].to_string());
    }
    if ci.len() > 1 {
        return Err(Error::AmbiguousTarget {
            kind,
            target: id_target.to_string(),
            matches: ci.len(),
        });
    }

    Err(Error::TargetNotFound {
        kind,
        target: id_target.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::*;
    use crate::domain::SessionStatusKind;

    struct ConcurrencyFake {
        caps: BackendCapabilities,
        sessions: Vec<Session>,
        calls: Mutex<Vec<String>>,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
    }

    impl ConcurrencyFake {
        fn with_sessions(count: usize, caps: BackendCapabilities) -> Self {
            let sessions = (0..count)
                .map(|idx| Session {
                    id: SessionId::new(format!("ses:{idx}")),
                    config_name: format!("Profile{idx}"),
                    lookup_names: Vec::new(),
                    created: None,
                    pid: None,
                    owner: None,
                    device: Some(format!("tun{idx}")),
                    dco: None,
                    connected_to: None,
                    status: "Connected".to_string(),
                    status_kind: SessionStatusKind::Connected,
                })
                .collect();
            Self {
                caps,
                sessions,
                calls: Mutex::new(Vec::new()),
                in_flight: AtomicUsize::new(0),
                max_in_flight: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl VpnBackend for ConcurrencyFake {
        fn backend_name(&self) -> &'static str {
            "fake"
        }

        fn capabilities(&self) -> BackendCapabilities {
            self.caps
        }

        async fn version(&self) -> Result<String> {
            Ok("fake 1.0".to_string())
        }

        async fn list_configs(&self) -> Result<Vec<ConfigProfile>> {
            self.calls
                .lock()
                .expect("lock")
                .push("list_configs".to_string());
            Ok(Vec::new())
        }

        async fn list_sessions(&self) -> Result<Vec<Session>> {
            self.calls
                .lock()
                .expect("lock")
                .push("list_sessions".to_string());
            Ok(self.sessions.clone())
        }

        async fn session_stats(&self, session_id: &SessionId) -> Result<SessionStats> {
            struct YieldOnce(bool);
            impl std::future::Future for YieldOnce {
                type Output = ();
                fn poll(
                    mut self: std::pin::Pin<&mut Self>,
                    cx: &mut std::task::Context<'_>,
                ) -> std::task::Poll<()> {
                    if self.0 {
                        std::task::Poll::Ready(())
                    } else {
                        self.0 = true;
                        cx.waker().wake_by_ref();
                        std::task::Poll::Pending
                    }
                }
            }

            let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(current, Ordering::SeqCst);
            YieldOnce(false).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.calls
                .lock()
                .expect("lock")
                .push(format!("stats:{}", session_id.as_str()));
            Ok(SessionStats {
                bytes_in: 42,
                ..SessionStats::default()
            })
        }

        async fn start_session(&self, _config_id: &ConfigId) -> Result<ActionOutcome> {
            unreachable!()
        }

        async fn manage_session(
            &self,
            _session_id: &SessionId,
            _action: SessionAction,
        ) -> Result<ActionOutcome> {
            unreachable!()
        }

        async fn stream_logs(&self, _session_id: &SessionId, _log_level: u8) -> Result<LogStream> {
            self.calls
                .lock()
                .expect("lock")
                .push("stream_logs".to_string());
            Ok(LogStream::new(futures::stream::empty()))
        }

        async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig> {
            self.calls
                .lock()
                .expect("lock")
                .push("import_config".to_string());
            Ok(ImportedConfig {
                id: ConfigId::new("cfg:1"),
                name: req.name.clone().unwrap_or_else(|| "cfg".to_string()),
            })
        }

        async fn remove_config(&self, _config_id: &ConfigId) -> Result<ActionOutcome> {
            unreachable!()
        }

        async fn rename_config(
            &self,
            _config_id: &ConfigId,
            _new_name: &str,
        ) -> Result<ActionOutcome> {
            unreachable!()
        }
    }

    #[test]
    fn stats_concurrency_is_bounded() {
        let fake = Arc::new(ConcurrencyFake::with_sessions(
            10,
            BackendCapabilities::permissive(),
        ));
        let service = VpnService::new(fake.clone());
        let results = futures::executor::block_on(service.all_session_stats())
            .expect("all_session_stats succeeds");
        assert_eq!(results.len(), 10);
        let max_seen = fake.max_in_flight.load(Ordering::SeqCst);
        assert!(
            max_seen > 1 && max_seen <= MAX_STATS_CONCURRENCY,
            "expected 1 < max_in_flight <= {MAX_STATS_CONCURRENCY}, got {max_seen}"
        );
    }

    #[test]
    fn capabilities_are_checked_before_listing_or_dispatch() {
        let caps = BackendCapabilities {
            import_config: true,
            ..BackendCapabilities::none()
        };
        let fake = Arc::new(ConcurrencyFake::with_sessions(1, caps));
        let service = VpnService::new(fake.clone());

        let tagged_req = ImportConfigRequest {
            file_path: PathBuf::from("a.ovpn"),
            name: None,
            persistent: true,
            tags: vec!["corp".to_string()],
        };
        assert!(matches!(
            futures::executor::block_on(service.import_config(&tagged_req)),
            Err(Error::UnsupportedOperation { ref operation }) if operation == "config-import --tag"
        ));

        let ephemeral_req = ImportConfigRequest {
            file_path: PathBuf::from("a.ovpn"),
            name: None,
            persistent: false,
            tags: Vec::new(),
        };
        assert!(matches!(
            futures::executor::block_on(service.import_config(&ephemeral_req)),
            Err(Error::UnsupportedOperation { ref operation }) if operation == "config-import --ephemeral"
        ));

        assert!(matches!(
            futures::executor::block_on(service.session_stats_for(Target::AliasOrId("Profile0"))),
            Err(Error::UnsupportedOperation { ref operation }) if operation == "session-stats"
        ));
        assert!(matches!(
            futures::executor::block_on(service.all_session_stats()),
            Err(Error::UnsupportedOperation { ref operation }) if operation == "session-stats"
        ));
        assert!(matches!(
            futures::executor::block_on(service.stream_logs_for(Target::AliasOrId("Profile0"), 4)),
            Err(Error::UnsupportedOperation { ref operation }) if operation == "logs"
        ));
        assert!(matches!(
            futures::executor::block_on(service.log_history_for(Target::AliasOrId("Profile0"), 10)),
            Err(Error::UnsupportedOperation { ref operation }) if operation == "log-history"
        ));
        assert!(matches!(
            futures::executor::block_on(service.log_history_for(Target::AliasOrId("Profile0"), 0)),
            Err(Error::InvalidInput(_))
        ));

        assert_eq!(
            *fake.calls.lock().expect("lock"),
            Vec::<String>::new(),
            "backend must not be called when capability check fails"
        );
    }

    #[test]
    fn resolves_sessions_by_undecorated_lookup_names_while_preserving_display_name() {
        let mut fake = ConcurrencyFake::with_sessions(0, BackendCapabilities::permissive());
        fake.sessions = vec![
            Session {
                id: SessionId::new("/net/openvpn/v3/sessions/renamed"),
                config_name: "OldName  (Current name: NewName)".to_string(),
                lookup_names: vec!["NewName".to_string(), "OldName".to_string()],
                created: None,
                pid: None,
                owner: None,
                device: None,
                dco: None,
                connected_to: None,
                status: "Connection, Client paused".to_string(),
                status_kind: SessionStatusKind::Paused,
            },
            Session {
                id: SessionId::new("/net/openvpn/v3/sessions/deleted"),
                config_name: "DeletedProfile  (Config not available)".to_string(),
                lookup_names: vec!["DeletedProfile".to_string()],
                created: None,
                pid: None,
                owner: None,
                device: None,
                dco: None,
                connected_to: None,
                status: "Web authentication required".to_string(),
                status_kind: SessionStatusKind::AuthRequired,
            },
        ];
        let service = VpnService::new(Arc::new(fake));

        let by_new =
            futures::executor::block_on(service.session_stats_for(Target::AliasOrId("NewName")))
                .expect("resolve by new name");
        assert_eq!(by_new.0.as_str(), "/net/openvpn/v3/sessions/renamed");

        let by_new_ci =
            futures::executor::block_on(service.session_stats_for(Target::AliasOrId("newname")))
                .expect("resolve by new name case-insensitive");
        assert_eq!(by_new_ci.0.as_str(), "/net/openvpn/v3/sessions/renamed");

        let by_old =
            futures::executor::block_on(service.session_stats_for(Target::AliasOrId("OldName")))
                .expect("resolve by old name");
        assert_eq!(by_old.0.as_str(), "/net/openvpn/v3/sessions/renamed");

        let by_deleted = futures::executor::block_on(
            service.stream_logs_for(Target::AliasOrId("DeletedProfile"), 4),
        )
        .expect("resolve logs by deleted profile name");
        assert_eq!(by_deleted.0.as_str(), "/net/openvpn/v3/sessions/deleted");
    }
}

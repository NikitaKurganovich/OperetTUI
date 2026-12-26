use std::collections::BTreeMap;
use std::sync::Arc;

use futures::future::join_all;

use crate::backend::{LogStream, VpnBackend};
use crate::domain::{
    ActionOutcome, BackendCapabilities, BackendProbe, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, SelectionIdentity, Session, SessionAction, SessionId, SessionStats,
};
use crate::error::{Error, Result};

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
        require_capability(self.capabilities().import_config, "config-import")?;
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

    pub async fn stream_logs(&self, id: &SessionId, level: u8) -> Result<LogStream> {
        require_capability(self.capabilities().live_logs, "logs")?;
        self.backend.stream_logs(id, level).await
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
            (Ok(sessions), true) => {
                let fetched = join_all(sessions.iter().map(|session| async {
                    let result = self.session_stats(&session.id).await;
                    (session.id.clone(), result)
                }))
                .await;
                Some(fetched.into_iter().collect())
            }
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
            |s, t| s.config_name == t || s.device.as_deref() == Some(t),
            |s, t| {
                s.config_name.eq_ignore_ascii_case(t)
                    || s.device
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(t))
            },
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

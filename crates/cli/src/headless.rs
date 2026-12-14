use std::collections::BTreeMap;

use futures::future::join_all;

use crate::cli::{Commands, ConfigCommands};
use crate::update::UpdateOptions;
use operettui_core::backend::VpnBackend;
use operettui_core::domain::{
    ConfigId, ImportConfigRequest, SessionAction, SessionId, SessionStatusKind, StatusSnapshot,
};

use crate::error::{Error, Result};
use crate::output::{CommandOutcome, StatusSnapshot as StatusSnapshotDto};
use operettui_core::error::Error as CoreError;

/// Collects a full status snapshot from the configured backend for headless consumers.
pub async fn collect_status(
    backend: &dyn VpnBackend,
    include_stats: bool,
) -> Result<StatusSnapshot> {
    let (version_res, configs_res, sessions_res) = tokio::join!(
        backend.version(),
        backend.list_configs(),
        backend.list_sessions()
    );

    if matches!(
        (&configs_res, &sessions_res),
        (
            Err(CoreError::BackendUnavailable { .. }),
            Err(CoreError::BackendUnavailable { .. })
        )
    ) {
        return Err(configs_res.expect_err("checked as unavailable").into());
    }

    let mut errors = Vec::new();
    let version = match version_res {
        Ok(v) => Some(v),
        Err(err) => {
            errors.push(err.to_string());
            None
        }
    };
    let configs = match configs_res {
        Ok(list) => list,
        Err(err) => {
            errors.push(err.to_string());
            Vec::new()
        }
    };
    let sessions = match sessions_res {
        Ok(list) => list,
        Err(err) => {
            errors.push(err.to_string());
            Vec::new()
        }
    };

    let capabilities = backend.capabilities();
    let mut stats = BTreeMap::new();
    if include_stats && capabilities.session_stats && !sessions.is_empty() {
        let fetched = join_all(sessions.iter().map(|session| async {
            let res = backend.session_stats(&session.id).await;
            (session.id.clone(), res)
        }))
        .await;
        for (id, res) in fetched {
            if let Ok(entry) = res {
                stats.insert(id, entry);
            }
        }
    }

    let connected_count = sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Connected)
        .count();
    let paused_count = sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Paused)
        .count();

    Ok(StatusSnapshot {
        version,
        backend: backend.backend_name().to_string(),
        capabilities,
        configs,
        sessions,
        stats,
        connected_count,
        paused_count,
        errors,
    })
}

/// Resolves a configuration id or profile name to a unique config id.
pub async fn resolve_config_id(backend: &dyn VpnBackend, target: &str) -> Result<ConfigId> {
    if backend.recognizes_config_id(target) {
        return Ok(ConfigId::new(target));
    }
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(Error::TargetNotFound {
            kind: "config".to_string(),
            target: target.to_string(),
        });
    }
    let configs = backend.list_configs().await?;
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
pub async fn resolve_session_id(backend: &dyn VpnBackend, target: &str) -> Result<SessionId> {
    if backend.recognizes_session_id(target) {
        return Ok(SessionId::new(target));
    }
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(Error::TargetNotFound {
            kind: "session".to_string(),
            target: target.to_string(),
        });
    }
    let sessions = backend.list_sessions().await?;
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

/// Executes a headless CLI subcommand and formats the output string.
pub async fn execute_subcommand(backend: &dyn VpnBackend, command: Commands) -> Result<String> {
    match command {
        Commands::Status { json, no_stats } => {
            let snapshot = collect_status(backend, !no_stats).await?;
            if json {
                serialize_json(&StatusSnapshotDto::from(&snapshot))
            } else {
                Ok(format_status_text(&snapshot))
            }
        }
        Commands::Connect { target, json } => {
            let config_id = resolve_config_id(backend, &target).await?;
            let message = backend.start_session(&config_id).await?.message;
            format_outcome("connect", config_id.as_str().to_string(), message, json)
        }
        Commands::Disconnect { target, json } => {
            run_manage_subcommand(backend, &target, SessionAction::Disconnect, json).await
        }
        Commands::Pause { target, json } => {
            run_manage_subcommand(backend, &target, SessionAction::Pause, json).await
        }
        Commands::Resume { target, json } => {
            run_manage_subcommand(backend, &target, SessionAction::Resume, json).await
        }
        Commands::Restart { target, json } => {
            run_manage_subcommand(backend, &target, SessionAction::Restart, json).await
        }
        Commands::Config { command } => execute_config_subcommand(backend, command).await,
        Commands::Update {
            check,
            repo,
            git_ref,
            force,
            with_omarchy,
            git_bin,
            json,
        } => {
            crate::update::execute_update(UpdateOptions {
                check_only: check,
                repo,
                git_ref,
                force,
                with_omarchy,
                git_bin,
                json,
            })
            .await
        }
    }
}

async fn execute_config_subcommand(
    backend: &dyn VpnBackend,
    command: ConfigCommands,
) -> Result<String> {
    match command {
        ConfigCommands::Import {
            file,
            name,
            ephemeral,
            tags,
            json,
        } => {
            require_capability(backend.capabilities().import_config, "config-import")?;
            let req = ImportConfigRequest {
                file_path: file,
                name,
                persistent: !ephemeral,
                tags,
            };
            let imported = backend.import_config(&req).await?;
            format_outcome(
                "config-import",
                imported.id.as_str().to_string(),
                format!("Imported configuration `{}`", imported.name),
                json,
            )
        }
        ConfigCommands::Remove { target, json } => {
            require_capability(backend.capabilities().remove_config, "config-remove")?;
            let config_id = resolve_config_id(backend, &target).await?;
            let message = backend.remove_config(&config_id).await?.message;
            format_outcome(
                "config-remove",
                config_id.as_str().to_string(),
                message,
                json,
            )
        }
        ConfigCommands::Rename {
            target,
            new_name,
            json,
        } => {
            require_capability(backend.capabilities().manage_config, "config-rename")?;
            let config_id = resolve_config_id(backend, &target).await?;
            let message = backend.rename_config(&config_id, &new_name).await?.message;
            format_outcome(
                "config-rename",
                config_id.as_str().to_string(),
                message,
                json,
            )
        }
    }
}

async fn run_manage_subcommand(
    backend: &dyn VpnBackend,
    target: &str,
    action: SessionAction,
    json: bool,
) -> Result<String> {
    let capabilities = backend.capabilities();
    let supported = match action {
        SessionAction::Pause | SessionAction::Resume => capabilities.pause_resume,
        SessionAction::Restart => capabilities.restart,
        SessionAction::Disconnect => true,
    };
    require_capability(supported, action.label())?;
    let session_id = resolve_session_id(backend, target).await?;
    let message = backend.manage_session(&session_id, action).await?.message;
    format_outcome(
        action.label(),
        session_id.as_str().to_string(),
        message,
        json,
    )
}

fn require_capability(supported: bool, operation: &str) -> Result<()> {
    if supported {
        Ok(())
    } else {
        Err(CoreError::UnsupportedOperation {
            operation: operation.to_string(),
        }
        .into())
    }
}

fn format_outcome(action: &str, target: String, message: String, json: bool) -> Result<String> {
    if json {
        let outcome = CommandOutcome {
            ok: true,
            action: action.to_string(),
            target,
            message,
        };
        serialize_json(&outcome)
    } else if message.is_empty() {
        Ok(format!("{action} succeeded: {target}"))
    } else {
        Ok(message)
    }
}

fn format_status_text(snapshot: &StatusSnapshot) -> String {
    let mut lines = Vec::new();
    let version = snapshot.version.as_deref().unwrap_or("unknown");
    lines.push(format!("Backend: {} ({version})", snapshot.backend));
    lines.push(format!("Configs: {}", snapshot.configs.len()));
    lines.push(format!(
        "Sessions: {} ({} connected, {} paused)",
        snapshot.sessions.len(),
        snapshot.connected_count,
        snapshot.paused_count
    ));
    for session in &snapshot.sessions {
        let dev = session.device.as_deref().unwrap_or("-");
        let endpoint = session.connected_to.as_deref().unwrap_or("-");
        lines.push(format!(
            "  - {} [{}] ({dev}) {endpoint} :: {}",
            session.config_name,
            session.status_kind.label(),
            session.status
        ));
    }
    for err in &snapshot.errors {
        lines.push(format!("Error: {err}"));
    }
    lines.join("\n")
}

fn serialize_json<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|err| Error::OutputSerialization {
        context: "JSON output".to_string(),
        message: err.to_string(),
    })
}

fn resolve_unique<T, P, E, C>(
    items: &[T],
    kind: &str,
    id_target: &str,
    alias_target: &str,
    path_of: P,
    exact_match: E,
    ci_match: C,
) -> Result<String>
where
    P: Fn(&T) -> &str,
    E: Fn(&T, &str) -> bool,
    C: Fn(&T, &str) -> bool,
{
    if let Some(item) = items.iter().find(|item| path_of(item) == id_target) {
        return Ok(path_of(item).to_string());
    }

    let exact: Vec<&str> = items
        .iter()
        .filter(|item| exact_match(item, alias_target))
        .map(&path_of)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0].to_string());
    }
    if exact.len() > 1 {
        return Err(Error::AmbiguousTarget {
            kind: kind.to_string(),
            target: id_target.to_string(),
            matches: exact.len(),
        });
    }

    let ci: Vec<&str> = items
        .iter()
        .filter(|item| ci_match(item, alias_target))
        .map(&path_of)
        .collect();
    if ci.len() == 1 {
        return Ok(ci[0].to_string());
    }
    if ci.len() > 1 {
        return Err(Error::AmbiguousTarget {
            kind: kind.to_string(),
            target: id_target.to_string(),
            matches: ci.len(),
        });
    }

    Err(Error::TargetNotFound {
        kind: kind.to_string(),
        target: id_target.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use operettui_core::backend::LogStream;
    use operettui_core::domain::{
        ActionOutcome, BackendCapabilities, ConfigProfile, ImportedConfig, Session, SessionStats,
    };
    use operettui_core::error::Result as CoreResult;

    struct NonLinuxBackend {
        missing: bool,
        configs: Vec<ConfigProfile>,
        sessions: Vec<Session>,
        capabilities: BackendCapabilities,
        calls: Mutex<Vec<String>>,
    }

    impl NonLinuxBackend {
        fn sample() -> Self {
            Self {
                missing: false,
                configs: vec![
                    ConfigProfile {
                        id: ConfigId::new("config:rack"),
                        name: "RackNerd".to_string(),
                        imported: None,
                        imported_tstamp: None,
                        last_used: None,
                        last_used_tstamp: None,
                        use_count: 1,
                        dco: false,
                        valid: true,
                        transfer_owner_session: false,
                        tags: Vec::new(),
                        acl: None,
                    },
                    ConfigProfile {
                        id: ConfigId::new("config:office"),
                        name: "Office".to_string(),
                        imported: None,
                        imported_tstamp: None,
                        last_used: None,
                        last_used_tstamp: None,
                        use_count: 0,
                        dco: true,
                        valid: true,
                        transfer_owner_session: false,
                        tags: Vec::new(),
                        acl: None,
                    },
                ],
                sessions: vec![Session {
                    id: SessionId::new("session:rack"),
                    config_name: "RackNerd".to_string(),
                    created: None,
                    pid: Some(1234),
                    owner: Some("user".to_string()),
                    device: Some("tun0".to_string()),
                    connected_to: Some("udp:1.2.3.4:1194".to_string()),
                    status: "Connection, Client connected".to_string(),
                    status_kind: SessionStatusKind::Connected,
                }],
                capabilities: BackendCapabilities::permissive(),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl VpnBackend for NonLinuxBackend {
        fn backend_name(&self) -> &'static str {
            "non-linux-fake"
        }

        fn capabilities(&self) -> BackendCapabilities {
            self.capabilities
        }

        fn recognizes_config_id(&self, target: &str) -> bool {
            target.starts_with("config:")
        }

        fn recognizes_session_id(&self, target: &str) -> bool {
            target.starts_with("session:")
        }

        async fn version(&self) -> CoreResult<String> {
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "openvpn3 binary not found: `openvpn3`".to_string(),
                });
            }
            Ok("FakeVPN/1.0".to_string())
        }

        async fn list_configs(&self) -> CoreResult<Vec<ConfigProfile>> {
            self.calls
                .lock()
                .expect("lock")
                .push("list-configs".to_string());
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "fake backend unavailable".to_string(),
                });
            }
            Ok(self.configs.clone())
        }

        async fn list_sessions(&self) -> CoreResult<Vec<Session>> {
            self.calls
                .lock()
                .expect("lock")
                .push("list-sessions".to_string());
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "fake backend unavailable".to_string(),
                });
            }
            Ok(self.sessions.clone())
        }

        async fn session_stats(&self, session_id: &SessionId) -> CoreResult<SessionStats> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("stats:{}", session_id.as_str()));
            Ok(SessionStats {
                tun_bytes_in: 4096,
                tun_bytes_out: 2048,
                ..SessionStats::default()
            })
        }

        async fn start_session(&self, config_id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("start:{}", config_id.as_str()));
            Ok(ActionOutcome {
                message: "Started".to_string(),
            })
        }

        async fn manage_session(
            &self,
            session_id: &SessionId,
            action: SessionAction,
        ) -> CoreResult<ActionOutcome> {
            self.calls.lock().expect("lock").push(format!(
                "manage:{}:{}",
                session_id.as_str(),
                action.label()
            ));
            Ok(ActionOutcome {
                message: "Managed".to_string(),
            })
        }

        async fn stream_logs(
            &self,
            _session_id: &SessionId,
            _log_level: u8,
        ) -> CoreResult<LogStream> {
            unreachable!("not used in headless tests")
        }

        async fn import_config(&self, req: &ImportConfigRequest) -> CoreResult<ImportedConfig> {
            self.calls.lock().expect("lock").push(format!(
                "import:{}:{}:{}",
                req.file_path.display(),
                req.persistent,
                req.tags.join(",")
            ));
            let name = req.name.clone().unwrap_or_else(|| {
                req.file_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("imported")
                    .to_string()
            });
            Ok(ImportedConfig {
                id: ConfigId::new("config:new"),
                name,
            })
        }

        async fn remove_config(&self, config_id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("remove:{}", config_id.as_str()));
            Ok(ActionOutcome {
                message: "Removed".to_string(),
            })
        }

        async fn rename_config(
            &self,
            config_id: &ConfigId,
            new_name: &str,
        ) -> CoreResult<ActionOutcome> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("rename:{}:{new_name}", config_id.as_str()));
            Ok(ActionOutcome {
                message: "Renamed".to_string(),
            })
        }
    }

    #[tokio::test]
    async fn collects_status_with_and_without_stats() {
        let backend = NonLinuxBackend::sample();
        let snap = collect_status(&backend, true).await.expect("status");
        assert_eq!(snap.connected_count, 1);
        assert_eq!(snap.paused_count, 0);
        assert_eq!(snap.configs.len(), 2);
        assert_eq!(
            snap.stats
                .get(&SessionId::new("session:rack"))
                .map(|s| s.tun_bytes_in),
            Some(4096)
        );

        let snap_no_stats = collect_status(&backend, false).await.expect("no stats");
        assert_eq!(snap_no_stats.stats, BTreeMap::new());
    }

    #[tokio::test]
    async fn resolves_targets_and_reports_missing_or_ambiguous() {
        let mut backend = NonLinuxBackend::sample();
        assert_eq!(
            resolve_config_id(&backend, "racknerd")
                .await
                .expect("ci match")
                .as_str(),
            "config:rack"
        );
        assert_eq!(
            resolve_session_id(&backend, "tun0")
                .await
                .expect("device match")
                .as_str(),
            "session:rack"
        );
        assert!(matches!(
            resolve_config_id(&backend, "missing").await,
            Err(Error::TargetNotFound { .. })
        ));

        backend.configs.push(ConfigProfile {
            id: ConfigId::new("config:office-copy"),
            name: "Office".to_string(),
            imported: None,
            imported_tstamp: None,
            last_used: None,
            last_used_tstamp: None,
            use_count: 0,
            dco: false,
            valid: true,
            transfer_owner_session: false,
            tags: Vec::new(),
            acl: None,
        });
        assert!(matches!(
            resolve_config_id(&backend, "Office").await,
            Err(Error::AmbiguousTarget { matches: 2, .. })
        ));
    }

    #[tokio::test]
    async fn explicit_opaque_ids_bypass_failed_listing() {
        let mut backend = NonLinuxBackend::sample();
        backend.missing = true;

        let output = execute_subcommand(
            &backend,
            Commands::Disconnect {
                target: "session:rack".to_string(),
                json: true,
            },
        )
        .await
        .expect("explicit session ID does not require listing");
        let outcome: CommandOutcome = serde_json::from_str(&output).expect("valid JSON");
        assert_eq!(outcome.target, "session:rack");

        let output = execute_subcommand(
            &backend,
            Commands::Connect {
                target: "config:office".to_string(),
                json: true,
            },
        )
        .await
        .expect("explicit config ID does not require listing");
        let outcome: CommandOutcome = serde_json::from_str(&output).expect("valid JSON");
        assert_eq!(outcome.target, "config:office");

        let calls = backend.calls.lock().expect("calls lock");
        assert!(!calls.iter().any(|call| call.starts_with("list-")));
    }

    #[tokio::test]
    async fn opaque_ids_are_compared_before_trimming_aliases() {
        let mut backend = NonLinuxBackend::sample();
        backend.configs[1].id = ConfigId::new("office ");
        assert_eq!(
            resolve_config_id(&backend, "office ")
                .await
                .expect("verbatim ID wins")
                .as_str(),
            "office "
        );
    }

    #[tokio::test]
    async fn unsupported_operations_fail_before_listing_or_dispatch() {
        let mut backend = NonLinuxBackend::sample();
        backend.capabilities = BackendCapabilities {
            pause_resume: false,
            restart: false,
            session_stats: false,
            multi_session: false,
            live_logs: false,
            import_config: false,
            remove_config: false,
            manage_config: false,
        };
        let commands = vec![
            Commands::Pause {
                target: "session:rack".to_string(),
                json: false,
            },
            Commands::Restart {
                target: "session:rack".to_string(),
                json: false,
            },
            Commands::Config {
                command: ConfigCommands::Import {
                    file: PathBuf::from("profile.ovpn"),
                    name: None,
                    ephemeral: false,
                    tags: Vec::new(),
                    json: false,
                },
            },
            Commands::Config {
                command: ConfigCommands::Remove {
                    target: "config:rack".to_string(),
                    json: false,
                },
            },
            Commands::Config {
                command: ConfigCommands::Rename {
                    target: "config:rack".to_string(),
                    new_name: "New name".to_string(),
                    json: false,
                },
            },
        ];

        for command in commands {
            let err = execute_subcommand(&backend, command)
                .await
                .expect_err("unsupported operation must fail");
            assert!(matches!(
                err,
                Error::Core(CoreError::UnsupportedOperation { .. })
            ));
        }
        assert!(backend.calls.lock().expect("calls lock").is_empty());
    }

    #[tokio::test]
    async fn executes_headless_subcommands_and_handles_missing_binary() {
        let backend = NonLinuxBackend::sample();
        let out = execute_subcommand(
            &backend,
            Commands::Connect {
                target: "Office".to_string(),
                json: true,
            },
        )
        .await
        .expect("connect json");
        let parsed: CommandOutcome = serde_json::from_str(&out).expect("valid json");
        assert!(parsed.ok);
        assert_eq!(parsed.action, "connect");
        assert_eq!(parsed.target, "config:office");

        let pause_out = execute_subcommand(
            &backend,
            Commands::Pause {
                target: "tun0".to_string(),
                json: true,
            },
        )
        .await
        .expect("pause json");
        let pause_parsed: CommandOutcome = serde_json::from_str(&pause_out).expect("valid json");
        assert_eq!(pause_parsed.action, "pause");
        assert_eq!(pause_parsed.target, "session:rack");

        let mut missing_backend = NonLinuxBackend::sample();
        missing_backend.missing = true;
        let err = collect_status(&missing_backend, true)
            .await
            .expect_err("binary missing propagates");
        assert!(matches!(
            err,
            Error::Core(CoreError::BackendUnavailable { .. })
        ));
    }

    #[tokio::test]
    async fn executes_config_import_remove_and_rename_subcommands() {
        let backend = NonLinuxBackend::sample();

        let import_out = execute_subcommand(
            &backend,
            Commands::Config {
                command: ConfigCommands::Import {
                    file: std::path::PathBuf::from("/tmp/corp.ovpn"),
                    name: Some("CorpVPN".to_string()),
                    ephemeral: false,
                    tags: vec!["work".to_string()],
                    json: true,
                },
            },
        )
        .await
        .expect("import json");
        let parsed_import: CommandOutcome =
            serde_json::from_str(&import_out).expect("import outcome");
        assert!(parsed_import.ok);
        assert_eq!(parsed_import.action, "config-import");
        assert_eq!(parsed_import.target, "config:new");
        assert!(parsed_import.message.contains("CorpVPN"));

        let eph_out = execute_subcommand(
            &backend,
            Commands::Config {
                command: ConfigCommands::Import {
                    file: std::path::PathBuf::from("/tmp/guest.ovpn"),
                    name: None,
                    ephemeral: true,
                    tags: Vec::new(),
                    json: false,
                },
            },
        )
        .await
        .expect("ephemeral import text");
        assert!(eph_out.contains("guest"));

        let remove_out = execute_subcommand(
            &backend,
            Commands::Config {
                command: ConfigCommands::Remove {
                    target: "RackNerd".to_string(),
                    json: true,
                },
            },
        )
        .await
        .expect("remove json");
        let parsed_remove: CommandOutcome =
            serde_json::from_str(&remove_out).expect("remove outcome");
        assert_eq!(parsed_remove.action, "config-remove");
        assert_eq!(parsed_remove.target, "config:rack");

        let rename_out = execute_subcommand(
            &backend,
            Commands::Config {
                command: ConfigCommands::Rename {
                    target: "config:office".to_string(),
                    new_name: "HQ".to_string(),
                    json: true,
                },
            },
        )
        .await
        .expect("rename json");
        let parsed_rename: CommandOutcome =
            serde_json::from_str(&rename_out).expect("rename outcome");
        assert_eq!(parsed_rename.action, "config-rename");
        assert_eq!(parsed_rename.target, "config:office");

        let calls = backend.calls.lock().expect("calls lock");
        assert!(calls.iter().any(|c| c == "import:/tmp/corp.ovpn:true:work"));
        assert!(calls.iter().any(|c| c == "import:/tmp/guest.ovpn:false:"));
        assert!(calls.iter().any(|c| c == "remove:config:rack"));
        assert!(calls.iter().any(|c| c == "rename:config:office:HQ"));
    }
}

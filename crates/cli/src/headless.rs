use crate::cli::{Commands, ConfigCommands};
use crate::error::{Error, Result};
use crate::output::{CommandOutcome, StatusSnapshot as StatusSnapshotDto};
use crate::update::UpdateOptions;
use operettui_core::domain::{ImportConfigRequest, SessionAction};
use operettui_core::service::{StatusSnapshot, Target, VpnService};

/// Executes a headless CLI subcommand and formats the output string.
pub async fn execute_subcommand(vpn: &VpnService, command: Commands) -> Result<String> {
    match command {
        Commands::Status { json, no_stats } => {
            let snapshot = vpn.status(!no_stats).await?;
            if json {
                serialize_json(&StatusSnapshotDto::from(&snapshot))
            } else {
                Ok(format_status_text(&snapshot))
            }
        }
        Commands::Connect { target, json } => {
            let (config_id, outcome) = vpn.start_session(Target::AliasOrId(&target)).await?;
            let message = outcome.message;
            format_outcome("connect", config_id.as_str().to_string(), message, json)
        }
        Commands::Disconnect { target, json } => {
            run_manage_subcommand(vpn, &target, SessionAction::Disconnect, json).await
        }
        Commands::Pause { target, json } => {
            run_manage_subcommand(vpn, &target, SessionAction::Pause, json).await
        }
        Commands::Resume { target, json } => {
            run_manage_subcommand(vpn, &target, SessionAction::Resume, json).await
        }
        Commands::Restart { target, json } => {
            run_manage_subcommand(vpn, &target, SessionAction::Restart, json).await
        }
        Commands::Config { command } => execute_config_subcommand(vpn, command).await,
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

async fn execute_config_subcommand(vpn: &VpnService, command: ConfigCommands) -> Result<String> {
    match command {
        ConfigCommands::Import {
            file,
            name,
            ephemeral,
            tags,
            json,
        } => {
            let req = ImportConfigRequest {
                file_path: file,
                name,
                persistent: !ephemeral,
                tags,
            };
            let imported = vpn.import_config(&req).await?;
            format_outcome(
                "config-import",
                imported.id.as_str().to_string(),
                format!("Imported configuration `{}`", imported.name),
                json,
            )
        }
        ConfigCommands::Remove { target, json } => {
            let (config_id, outcome) = vpn.remove_config(Target::AliasOrId(&target)).await?;
            let message = outcome.message;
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
            let (config_id, outcome) = vpn
                .rename_config(Target::AliasOrId(&target), &new_name)
                .await?;
            let message = outcome.message;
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
    vpn: &VpnService,
    target: &str,
    action: SessionAction,
    json: bool,
) -> Result<String> {
    let (session_id, outcome) = vpn
        .manage_session(Target::AliasOrId(target), action)
        .await?;
    format_outcome(
        action.label(),
        session_id.to_string(),
        outcome.message,
        json,
    )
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
    let dto = StatusSnapshotDto::from(snapshot);
    let version = dto.version.as_deref().unwrap_or("unknown");
    lines.push(format!("Backend: {} ({version})", snapshot.backend));
    lines.push(if snapshot.inventory.configs.is_ok() {
        format!("Configs: {}", dto.configs.len())
    } else {
        "Configs: unavailable".to_string()
    });
    lines.push(if snapshot.inventory.sessions.is_ok() {
        format!(
            "Sessions: {} ({} connected, {} paused)",
            dto.sessions.len(),
            dto.connected_count,
            dto.paused_count
        )
    } else {
        "Sessions: unavailable".to_string()
    });
    for session in snapshot.inventory.sessions.iter().flatten() {
        let dev = session.device.as_deref().unwrap_or("-");
        let endpoint = session.connected_to.as_deref().unwrap_or("-");
        lines.push(format!(
            "  - {} [{}] ({dev}) {endpoint} :: {}",
            session.config_name,
            session.status_kind.label(),
            session.status
        ));
    }
    for err in &dto.errors {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use super::*;
    use operettui_core::backend::{LogStream, VpnBackend};
    use operettui_core::domain::{
        ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportedConfig, Session,
        SessionId, SessionStats, SessionStatusKind,
    };
    use operettui_core::error::{Error as CoreError, Result as CoreResult};

    struct NonLinuxBackend {
        missing: bool,
        fail_configs: bool,
        fail_stats: bool,
        configs: Vec<ConfigProfile>,
        sessions: Vec<Session>,
        capabilities: BackendCapabilities,
        calls: Mutex<Vec<String>>,
    }

    impl NonLinuxBackend {
        fn sample() -> Self {
            Self {
                missing: false,
                fail_configs: false,
                fail_stats: false,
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

        fn parse_config_id(&self, target: &str) -> Option<ConfigId> {
            target.starts_with("config:").then(|| ConfigId::new(target))
        }

        fn parse_session_id(&self, target: &str) -> Option<SessionId> {
            target
                .starts_with("session:")
                .then(|| SessionId::new(target))
        }

        async fn version(&self) -> CoreResult<String> {
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "fake backend unavailable".to_string(),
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
            if self.fail_configs {
                return Err(CoreError::BackendFailure {
                    message: "config lookup failed".to_string(),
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
            if self.fail_stats {
                return Err(CoreError::BackendFailure {
                    message: "stats lookup failed".to_string(),
                });
            }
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
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());
        let snap = StatusSnapshotDto::from(&vpn.status(true).await.expect("status"));
        assert_eq!(snap.connected_count, 1);
        assert_eq!(snap.paused_count, 0);
        assert_eq!(snap.configs.len(), 2);
        assert_eq!(
            snap.stats.get("session:rack").map(|s| s.tun_bytes_in),
            Some(4096)
        );

        let snap_no_stats = StatusSnapshotDto::from(&vpn.status(false).await.expect("no stats"));
        assert_eq!(snap_no_stats.stats, BTreeMap::new());
    }

    #[tokio::test]
    async fn status_reports_inventory_and_stats_failures_independently() {
        let mut backend = NonLinuxBackend::sample();
        backend.fail_configs = true;
        backend.fail_stats = true;
        let vpn = VpnService::new(Arc::new(backend));
        let output = execute_subcommand(
            &vpn,
            Commands::Status {
                json: true,
                no_stats: false,
            },
        )
        .await
        .expect("partial status succeeds");
        let json: serde_json::Value = serde_json::from_str(&output).expect("status JSON");
        assert_eq!(json["configs"], serde_json::json!([]));
        assert_eq!(json["sessions"][0]["path"], "session:rack");
        assert_eq!(json["stats"], serde_json::json!({}));
        assert_eq!(json["observations"]["configs_available"], false);
        assert_eq!(json["observations"]["sessions_available"], true);
        assert_eq!(
            json["observations"]["stats_errors"]["session:rack"],
            "stats lookup failed"
        );
        assert_eq!(json["errors"], serde_json::json!(["config lookup failed"]));

        let text = format_status_text(&vpn.status(false).await.expect("partial status"));
        assert!(text.contains("Configs: unavailable"));
        assert!(text.contains("Sessions: 1 (1 connected, 0 paused)"));
    }

    #[tokio::test]
    async fn resolves_targets_and_reports_missing_or_ambiguous() {
        let mut backend = NonLinuxBackend::sample();
        let vpn = VpnService::new(Arc::new(NonLinuxBackend::sample()));
        assert_eq!(
            vpn.start_session(Target::AliasOrId("racknerd"))
                .await
                .expect("ci match")
                .0
                .as_str(),
            "config:rack"
        );
        assert_eq!(
            vpn.manage_session(Target::AliasOrId("tun0"), SessionAction::Disconnect)
                .await
                .expect("device match")
                .0
                .as_str(),
            "session:rack"
        );
        assert!(matches!(
            vpn.start_session(Target::AliasOrId("missing")).await,
            Err(CoreError::TargetNotFound { .. })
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
            VpnService::new(Arc::new(backend))
                .start_session(Target::AliasOrId("Office"))
                .await,
            Err(CoreError::AmbiguousTarget { matches: 2, .. })
        ));
    }

    #[tokio::test]
    async fn explicit_opaque_ids_bypass_failed_listing() {
        let mut backend = NonLinuxBackend::sample();
        backend.missing = true;
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());

        let output = execute_subcommand(
            &vpn,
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
            &vpn,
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
        backend.sessions[0].id = SessionId::new(" session:rack ");
        let vpn = VpnService::new(Arc::new(backend));
        assert_eq!(
            vpn.start_session(Target::AliasOrId("office "))
                .await
                .expect("verbatim ID wins")
                .0
                .as_str(),
            "office "
        );
        assert_eq!(
            vpn.manage_session(
                Target::AliasOrId(" session:rack "),
                SessionAction::Disconnect
            )
            .await
            .expect("verbatim padded session ID wins")
            .0
            .as_str(),
            " session:rack "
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
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());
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
            let err = execute_subcommand(&vpn, command)
                .await
                .expect_err("unsupported operation must fail");
            assert!(matches!(
                err,
                Error::Core(CoreError::UnsupportedOperation { .. })
            ));
        }
        assert!(backend.calls.lock().expect("calls lock").is_empty());

        let session_id = SessionId::new("session:already-selected");
        let config_id = ConfigId::new("config:already-selected");
        let request = ImportConfigRequest {
            file_path: PathBuf::from("profile.ovpn"),
            name: None,
            persistent: true,
            tags: Vec::new(),
        };
        for result in [
            vpn.manage_session(Target::Id(&session_id), SessionAction::Resume)
                .await
                .map(|_| ()),
            vpn.session_stats(&session_id).await.map(|_| ()),
            vpn.stream_logs(&session_id, 4).await.map(|_| ()),
            vpn.import_config(&request).await.map(|_| ()),
            vpn.remove_config(Target::Id(&config_id)).await.map(|_| ()),
            vpn.rename_config(Target::Id(&config_id), "Renamed")
                .await
                .map(|_| ()),
        ] {
            assert!(matches!(
                result,
                Err(CoreError::UnsupportedOperation { .. })
            ));
        }
        assert!(backend.calls.lock().expect("calls lock").is_empty());
    }

    #[tokio::test]
    async fn typed_ids_skip_discovery_and_stats_respect_capabilities() {
        let mut backend = NonLinuxBackend::sample();
        backend.capabilities.session_stats = false;
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());
        let id = ConfigId::new("opaque ID with spaces ");
        let (actual, _) = vpn.start_session(Target::Id(&id)).await.expect("start");
        assert_eq!(actual, id);
        assert_eq!(
            *backend.calls.lock().expect("calls lock"),
            vec!["start:opaque ID with spaces "]
        );
        let snapshot = vpn.status(true).await.expect("status");
        assert!(snapshot.stats.is_none());
        assert!(
            !backend
                .calls
                .lock()
                .expect("calls lock")
                .iter()
                .any(|call| call.starts_with("stats:"))
        );
    }

    #[tokio::test]
    async fn executes_headless_subcommands_and_handles_missing_binary() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());
        let out = execute_subcommand(
            &vpn,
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
            &vpn,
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
        let err = VpnService::new(Arc::new(missing_backend))
            .status(true)
            .await
            .expect_err("binary missing propagates");
        assert!(matches!(err, CoreError::BackendUnavailable { .. }));
    }

    #[tokio::test]
    async fn executes_config_import_remove_and_rename_subcommands() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());

        let import_out = execute_subcommand(
            &vpn,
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
            &vpn,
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
            &vpn,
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
            &vpn,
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

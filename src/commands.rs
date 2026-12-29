//! Headless CLI subcommand dispatch and JSON/text formatting.

use std::collections::BTreeMap;
use std::path::Path;

use crate::backend::{Backend, Target};
use crate::cli::{BackendCommands, Commands, ConfigCommands, OptionalTarget, RequiredTarget};
use crate::config::{load_config, save_backend_selection};
use crate::error::{Error, Result};
use crate::model::{
    BackendShow, BackendUseOutcome, CommandOutcome, ConfigsList, ImportConfigRequest,
    SessionAction, SessionStatusKind, SessionsList, StatsReport, StatusSnapshot,
};
use crate::update::{UpdateOptions, execute_update};

pub enum ResolvedTarget {
    Id(String),
    AliasOrId(String),
}

impl ResolvedTarget {
    #[must_use]
    pub fn as_target(&self) -> Target<'_> {
        match self {
            Self::Id(id) => Target::Id(id),
            Self::AliasOrId(raw) => Target::AliasOrId(raw),
        }
    }
}

pub fn verify_selection(backend: &Backend, raw_selection: &str) -> Result<()> {
    if raw_selection.trim().is_empty() {
        return Err(Error::InvalidInput(
            "selection identity must not be empty".into(),
        ));
    }
    backend.verify_selection(raw_selection)
}

pub fn resolve_target(
    backend: &Backend,
    target: Option<&str>,
    id: Option<&str>,
    selection: Option<&str>,
) -> Result<ResolvedTarget> {
    match (target, id, selection) {
        (_, Some(raw_id), Some(raw_sel)) => {
            if raw_id.trim().is_empty() {
                return Err(Error::InvalidInput("target ID must not be empty".into()));
            }
            verify_selection(backend, raw_sel)?;
            Ok(ResolvedTarget::Id(raw_id.to_string()))
        }
        (_, Some(_), None) => Err(Error::InvalidInput("--id requires --selection".into())),
        (_, None, Some(_)) => Err(Error::InvalidInput("--selection requires --id".into())),
        (Some(raw), None, None) => Ok(ResolvedTarget::AliasOrId(raw.to_string())),
        (None, None, None) => Err(Error::InvalidInput(
            "target or --selection/--id is required".into(),
        )),
    }
}

pub async fn execute_backend_command(
    config_path: &Path,
    command: BackendCommands,
) -> Result<String> {
    match command {
        BackendCommands::Show { probe, json } => {
            let loaded = load_config(config_path)?;
            let backend = Backend::from_config(&loaded);
            let probe_data = if probe {
                Some(backend.probe().await)
            } else {
                None
            };
            let show = BackendShow {
                config_path: loaded.path.display().to_string(),
                config_exists: loaded.exists,
                schema_version: loaded.schema_version,
                kind: loaded.kind,
                executable: loaded.configured_executable.display().to_string(),
                resolved_executable: loaded.resolved_executable.display().to_string(),
                selection_identity: loaded.selection_identity,
                probe: probe_data,
            };
            if json {
                to_json(&show)
            } else {
                Ok(format_backend_show_text(&show))
            }
        }
        BackendCommands::Use {
            kind,
            executable,
            json,
        } => {
            let cwd = std::env::current_dir()?;
            let loaded = save_backend_selection(config_path, &kind, executable, &cwd)?;
            let outcome = BackendUseOutcome {
                ok: true,
                action: "backend-use".into(),
                target: loaded.kind.clone(),
                message: format!(
                    "Active backend set to `{}` ({})",
                    loaded.kind,
                    loaded.configured_executable.display()
                ),
                config_path: loaded.path.display().to_string(),
                kind: loaded.kind,
                executable: loaded.configured_executable.display().to_string(),
                resolved_executable: loaded.resolved_executable.display().to_string(),
                selection_identity: loaded.selection_identity,
            };
            if json {
                to_json(&outcome)
            } else {
                Ok(outcome.message)
            }
        }
    }
}

pub async fn execute_subcommand(backend: &Backend, command: Commands) -> Result<String> {
    match command {
        Commands::Status { json, no_stats } => {
            let snap = backend.status(!no_stats).await?;
            if json {
                to_json(&snap)
            } else {
                Ok(format_status_text(&snap))
            }
        }
        Commands::Configs { json }
        | Commands::Config {
            command: ConfigCommands::List { json },
        } => execute_list_configs(backend, json).await,
        Commands::Sessions { json } => execute_list_sessions(backend, json).await,
        Commands::Stats { selector, json } => execute_stats(backend, &selector, json).await,
        Commands::Logs {
            selector,
            follow: false,
            ..
        } => {
            let _ = resolve_target(
                backend,
                selector.target.as_deref(),
                selector.id.as_deref(),
                selector.selection.as_deref(),
            )?;
            Err(Error::UnsupportedOperation("log-history".into()))
        }
        Commands::Logs { follow: true, .. } => Err(Error::InvalidInput(
            "live log streaming must be executed through execute_logs_follow".into(),
        )),
        Commands::Connect { selector, json } => {
            let resolved = resolve_req(backend, &selector)?;
            let (id, msg) = backend.start_session(resolved.as_target()).await?;
            format_outcome("connect", id, msg, json)
        }
        Commands::Disconnect { selector, json } => {
            run_manage(backend, &selector, SessionAction::Disconnect, json).await
        }
        Commands::Pause { selector, json } => {
            run_manage(backend, &selector, SessionAction::Pause, json).await
        }
        Commands::Resume { selector, json } => {
            run_manage(backend, &selector, SessionAction::Resume, json).await
        }
        Commands::Restart { selector, json } => {
            run_manage(backend, &selector, SessionAction::Restart, json).await
        }
        Commands::Config { command } => execute_config(backend, command).await,
        Commands::Backend { .. } => Err(Error::InvalidInput(
            "backend commands must be executed through execute_backend_command".into(),
        )),
        Commands::Update {
            check,
            repo,
            git_ref,
            force,
            with_omarchy,
            git_bin,
            json,
        } => {
            execute_update(UpdateOptions {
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

async fn execute_list_configs(backend: &Backend, json: bool) -> Result<String> {
    let configs = backend.list_configs().await?;
    if json {
        to_json(&ConfigsList {
            backend: backend.backend_name().into(),
            selection_identity: backend.selection_identity().into(),
            configs,
        })
    } else if configs.is_empty() {
        Ok("No configuration profiles found.".into())
    } else {
        Ok(configs
            .iter()
            .map(|c| {
                format!(
                    "{}  [last used: {}]  ({})",
                    c.name,
                    c.last_used.as_deref().unwrap_or("(never)"),
                    c.path
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

async fn execute_list_sessions(backend: &Backend, json: bool) -> Result<String> {
    let sessions = backend.list_sessions().await?;
    let connected_count = sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Connected)
        .count();
    let paused_count = sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Paused)
        .count();
    if json {
        to_json(&SessionsList {
            backend: backend.backend_name().into(),
            selection_identity: backend.selection_identity().into(),
            connected_count,
            paused_count,
            sessions,
        })
    } else if sessions.is_empty() {
        Ok("No active sessions.".into())
    } else {
        Ok(sessions
            .iter()
            .map(|s| {
                format!(
                    "{} [{}] ({}) {} :: {}",
                    s.config_name,
                    s.status_kind.label(),
                    s.device.as_deref().unwrap_or("-"),
                    s.connected_to.as_deref().unwrap_or("-"),
                    s.status
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

async fn execute_stats(backend: &Backend, selector: &OptionalTarget, json: bool) -> Result<String> {
    let (stats, errors) = if selector.target.is_some() || selector.id.is_some() {
        let resolved = resolve_target(
            backend,
            selector.target.as_deref(),
            selector.id.as_deref(),
            selector.selection.as_deref(),
        )?;
        let (id, val) = backend.session_stats_for(resolved.as_target()).await?;
        (BTreeMap::from([(id, val)]), BTreeMap::new())
    } else {
        if let Some(sel) = selector.selection.as_deref() {
            verify_selection(backend, sel)?;
        }
        let report = backend.all_session_stats().await?;
        let (mut stats, mut errors) = (BTreeMap::new(), BTreeMap::new());
        for (id, res) in report {
            match res {
                Ok(v) => {
                    stats.insert(id, v);
                }
                Err(e) => {
                    errors.insert(id, e.to_string());
                }
            }
        }
        (stats, errors)
    };

    if json {
        to_json(&StatsReport {
            backend: backend.backend_name().into(),
            selection_identity: backend.selection_identity().into(),
            stats,
            errors,
        })
    } else if stats.is_empty() && errors.is_empty() {
        Ok("No active sessions.".into())
    } else {
        let mut lines: Vec<String> = stats
            .iter()
            .map(|(id, s)| {
                format!(
                    "{id}: in={}B out={}B tun_in={}B tun_out={}B reconnects={}",
                    s.bytes_in, s.bytes_out, s.tun_bytes_in, s.tun_bytes_out, s.n_reconnect
                )
            })
            .collect();
        for (id, err) in &errors {
            lines.push(format!("{id}: error: {err}"));
        }
        Ok(lines.join("\n"))
    }
}

async fn execute_config(backend: &Backend, cmd: ConfigCommands) -> Result<String> {
    match cmd {
        ConfigCommands::List { json } => execute_list_configs(backend, json).await,
        ConfigCommands::Import {
            file,
            name,
            ephemeral,
            tags,
            selection,
            json,
        } => {
            if let Some(sel) = selection.as_deref() {
                verify_selection(backend, sel)?;
            }
            let imported = backend
                .import_config(&ImportConfigRequest {
                    file_path: file,
                    name,
                    persistent: !ephemeral,
                    tags,
                })
                .await?;
            format_outcome(
                "config-import",
                imported.path,
                format!("Imported configuration `{}`", imported.name),
                json,
            )
        }
        ConfigCommands::Remove { selector, json } => {
            let resolved = resolve_req(backend, &selector)?;
            let (id, msg) = backend.remove_config(resolved.as_target()).await?;
            format_outcome("config-remove", id, msg, json)
        }
        ConfigCommands::Rename {
            target,
            new_name,
            id,
            selection,
            new_name_flag,
            json,
        } => {
            let resolved = resolve_target(
                backend,
                target.as_deref(),
                id.as_deref(),
                selection.as_deref(),
            )?;
            let effective = new_name
                .or(new_name_flag)
                .ok_or_else(|| Error::InvalidInput("new profile name is required".into()))?;
            let (cfg_id, msg) = backend
                .rename_config(resolved.as_target(), &effective)
                .await?;
            format_outcome("config-rename", cfg_id, msg, json)
        }
    }
}

fn resolve_req(backend: &Backend, selector: &RequiredTarget) -> Result<ResolvedTarget> {
    resolve_target(
        backend,
        selector.target.as_deref(),
        selector.id.as_deref(),
        selector.selection.as_deref(),
    )
}

async fn run_manage(
    backend: &Backend,
    selector: &RequiredTarget,
    action: SessionAction,
    json: bool,
) -> Result<String> {
    let resolved = resolve_req(backend, selector)?;
    let (id, msg) = backend.manage_session(resolved.as_target(), action).await?;
    format_outcome(action.label(), id, msg, json)
}

fn format_outcome(action: &str, target: String, message: String, json: bool) -> Result<String> {
    if json {
        to_json(&CommandOutcome {
            ok: true,
            action: action.into(),
            target,
            message,
        })
    } else if message.is_empty() {
        Ok(format!("{action} succeeded: {target}"))
    } else {
        Ok(message)
    }
}

#[must_use]
pub fn format_status_text(snap: &StatusSnapshot) -> String {
    let obs = snap.observations.as_ref();
    let mut lines = vec![
        format!(
            "Backend: {} ({})",
            snap.backend,
            snap.version.as_deref().unwrap_or("unknown")
        ),
        format!("Selection: {}", snap.selection_identity),
        if obs.is_none_or(|o| o.configs_available) {
            format!("Configs: {}", snap.configs.len())
        } else {
            "Configs: unavailable".into()
        },
        if obs.is_none_or(|o| o.sessions_available) {
            format!(
                "Sessions: {} ({} connected, {} paused)",
                snap.sessions.len(),
                snap.connected_count,
                snap.paused_count
            )
        } else {
            "Sessions: unavailable".into()
        },
    ];
    for s in &snap.sessions {
        lines.push(format!(
            "  - {} [{}] ({}) {} :: {}",
            s.config_name,
            s.status_kind.label(),
            s.device.as_deref().unwrap_or("-"),
            s.connected_to.as_deref().unwrap_or("-"),
            s.status
        ));
    }
    for err in &snap.errors {
        lines.push(format!("Error: {err}"));
    }
    lines.join("\n")
}

#[must_use]
pub fn format_backend_show_text(dto: &BackendShow) -> String {
    let src = if dto.config_exists {
        "exists"
    } else {
        "default"
    };
    let mut lines = vec![
        format!("Backend: {}", dto.kind),
        format!("Config: {} ({src})", dto.config_path),
        format!("Executable: {}", dto.executable),
        format!("Resolved: {}", dto.resolved_executable),
        format!("Selection: {}", dto.selection_identity),
    ];
    if let Some(p) = &dto.probe {
        lines.push(format!("Installed: {}", p.installed));
        lines.push(format!("Runtime ready: {}", p.runtime_ready));
        if let Some(id) = &p.client_identity {
            lines.push(format!("Client: {id}"));
        }
        if let Some(ctx) = &p.service_context {
            lines.push(format!("Service: {ctx}"));
        }
        if let Some(err) = &p.readiness_error {
            lines.push(format!("Readiness error: {err}"));
        }
        lines.push(format!("Capabilities: {}", p.capabilities.format_enabled()));
    }
    lines.join("\n")
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| Error::OutputSerialization {
        context: "JSON output".into(),
        message: e.to_string(),
    })
}

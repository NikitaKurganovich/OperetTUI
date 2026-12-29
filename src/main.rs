use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use operettui::config::{CONFIG_FILE_NAME, default_config_path, load_config};
use operettui::options::{RuntimeOptions, check_legacy_overrides};
use operettui::registry::BackendRegistry;
use operettui_cli::cli::{BackendCommands, Cli as SharedCli, Commands};
use operettui_cli::error::{Error as CliError, Result as CliResult};
use operettui_cli::headless::{
    CancelSignal, FollowExit, LogsFollowRequest, StdoutLogSink, execute_logs_follow,
};
use operettui_cli::output::{
    BackendCapabilitiesDto, BackendProbeDto, BackendShowDto, BackendUseOutcome, ErrorEnvelope,
};
use operettui_cli::update::{UpdateOptions, execute_update};
#[cfg(feature = "tui")]
use operettui_core::service::VpnService;
#[cfg(feature = "tui")]
use operettui_tui::runner::{RunnerOptions, run_with_watcher};

/// Composes the CLI and optional TUI with the configured VPN backend.
#[derive(Parser)]
#[command(
    name = "operettui",
    version = operettui_cli::update::CLAP_VERSION,
    about = "A TUI and CLI for VPN configuration profiles and sessions"
)]
struct Cli {
    #[command(flatten)]
    shared: SharedCli,
    #[command(flatten)]
    runtime: RuntimeOptions,
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let config_path_result = default_config_path();
    let config_path_hint = config_path_result
        .as_deref()
        .map_or_else(|_| PathBuf::from(CONFIG_FILE_NAME), PathBuf::from);

    if let Some(command) = cli.shared.command.take() {
        let json = command.wants_json();
        let result = match command {
            Commands::Update {
                check,
                repo,
                git_ref,
                force,
                with_omarchy,
                git_bin,
                json: update_json,
            } => {
                if let Err(err) = check_legacy_overrides(
                    cli.runtime.legacy_openvpn3_bin.as_deref(),
                    None,
                    &config_path_hint,
                ) {
                    return report_error(&err, json);
                }
                execute_update(UpdateOptions {
                    check_only: check,
                    repo,
                    git_ref,
                    force,
                    with_omarchy,
                    git_bin,
                    json: update_json,
                })
                .await
            }
            Commands::Backend { command } => {
                if let Err(err) = check_legacy_overrides(
                    cli.runtime.legacy_openvpn3_bin.as_deref(),
                    None,
                    &config_path_hint,
                ) {
                    return report_error(&err, json);
                }
                execute_backend_command(config_path_result, command).await
            }
            vpn_command => {
                let env_override = std::env::var_os("OPENVPN3_BIN").filter(|v| !v.is_empty());
                if let Err(err) = check_legacy_overrides(
                    cli.runtime.legacy_openvpn3_bin.as_deref(),
                    env_override.as_deref(),
                    &config_path_hint,
                ) {
                    return report_error(&err, json);
                }
                let config_path = match config_path_result {
                    Ok(path) => path,
                    Err(err) => return report_error(&err, json),
                };
                let loaded = match load_config(&config_path) {
                    Ok(cfg) => cfg,
                    Err(err) => return report_error(&err, json),
                };
                let (_, vpn) = match BackendRegistry::production().build_active(&loaded) {
                    Ok(pair) => pair,
                    Err(err) => return report_error(&err, json),
                };
                if let Commands::Logs {
                    target,
                    id,
                    selection,
                    follow: true,
                    json: logs_json,
                } = vpn_command
                {
                    let cancel = match register_cancel_signal() {
                        Ok(fut) => fut,
                        Err(err) => return report_error(&err, logs_json),
                    };
                    let mut stdout = StdoutLogSink::from_stdout();
                    let req = LogsFollowRequest {
                        target,
                        id,
                        selection,
                        log_level: cli.runtime.log_level,
                        json: logs_json,
                    };
                    return match execute_logs_follow(&vpn, req, &mut stdout, cancel).await {
                        Ok(FollowExit::CleanEof | FollowExit::BrokenPipe) => ExitCode::SUCCESS,
                        Ok(FollowExit::Cancelled(CancelSignal::SigInt)) => ExitCode::from(130),
                        Ok(FollowExit::Cancelled(CancelSignal::SigTerm)) => ExitCode::from(143),
                        Err(err) => report_error(&err, logs_json),
                    };
                }
                operettui_cli::headless::execute_subcommand(&vpn, vpn_command).await
            }
        };

        return match result {
            Ok(output) => {
                println!("{output}");
                ExitCode::SUCCESS
            }
            Err(err) => report_error(&err, json),
        };
    }

    #[cfg(feature = "tui")]
    {
        let env_override = std::env::var_os("OPENVPN3_BIN").filter(|v| !v.is_empty());
        if let Err(err) = check_legacy_overrides(
            cli.runtime.legacy_openvpn3_bin.as_deref(),
            env_override.as_deref(),
            &config_path_hint,
        ) {
            return report_error(&err, false);
        }
        let config_path = match config_path_result {
            Ok(path) => path,
            Err(err) => return report_error(&err, false),
        };
        let loaded = match load_config(&config_path) {
            Ok(cfg) => cfg,
            Err(err) => return report_error(&err, false),
        };
        let registry = std::sync::Arc::new(BackendRegistry::production());
        let (_, vpn) = match registry.build_active(&loaded) {
            Ok(pair) => pair,
            Err(err) => return report_error(&err, false),
        };
        run_interactive(cli, vpn, config_path, registry).await
    }
    #[cfg(not(feature = "tui"))]
    {
        use clap::CommandFactory as _;

        let _ = Cli::command().print_help();
        eprintln!("\noperettui error: this build has no TUI. Specify a subcommand.");
        ExitCode::FAILURE
    }
}

async fn execute_backend_command(
    config_path_result: CliResult<PathBuf>,
    command: BackendCommands,
) -> CliResult<String> {
    let config_path = config_path_result?;
    let registry = BackendRegistry::production();
    match command {
        BackendCommands::Show { probe, json } => {
            let loaded = load_config(&config_path)?;
            let (spec, vpn) = registry.build_active(&loaded)?;
            let selection_identity = vpn.selection_identity().as_str().to_string();
            let probe_dto = if probe {
                Some(BackendProbeDto::from(&vpn.probe().await))
            } else {
                None
            };
            let dto = BackendShowDto {
                config_path: loaded.path.display().to_string(),
                config_exists: loaded.exists,
                schema_version: loaded.schema_version,
                kind: spec.kind,
                executable: spec.configured_executable.display().to_string(),
                resolved_executable: spec.resolved_executable.display().to_string(),
                selection_identity,
                probe: probe_dto,
            };
            if json {
                serde_json::to_string(&dto).map_err(|err| CliError::OutputSerialization {
                    context: "backend show JSON".to_string(),
                    message: err.to_string(),
                })
            } else {
                Ok(format_backend_show_text(&dto))
            }
        }
        BackendCommands::Use {
            kind,
            executable,
            json,
        } => {
            let cwd = std::env::current_dir()?;
            let (loaded, spec, vpn) =
                registry.validate_and_save_selection(&config_path, &kind, executable, &cwd)?;
            let outcome = BackendUseOutcome {
                ok: true,
                action: "backend-use".to_string(),
                target: spec.kind.clone(),
                message: format!(
                    "Active backend set to `{}` ({})",
                    spec.kind,
                    spec.configured_executable.display()
                ),
                config_path: loaded.path.display().to_string(),
                kind: spec.kind,
                executable: spec.configured_executable.display().to_string(),
                resolved_executable: spec.resolved_executable.display().to_string(),
                selection_identity: vpn.selection_identity().as_str().to_string(),
            };
            if json {
                serde_json::to_string(&outcome).map_err(|err| CliError::OutputSerialization {
                    context: "backend use JSON".to_string(),
                    message: err.to_string(),
                })
            } else {
                Ok(outcome.message)
            }
        }
    }
}

fn format_capabilities_text(caps: BackendCapabilitiesDto) -> String {
    let mut enabled = Vec::new();
    if caps.pause_resume {
        enabled.push("pause_resume");
    }
    if caps.restart {
        enabled.push("restart");
    }
    if caps.session_stats {
        enabled.push("session_stats");
    }
    if caps.multi_session {
        enabled.push("multi_session");
    }
    if caps.live_logs {
        enabled.push("live_logs");
    }
    if caps.log_history {
        enabled.push("log_history");
    }
    if caps.import_config {
        enabled.push("import_config");
    }
    if caps.import_tags {
        enabled.push("import_tags");
    }
    if caps.import_ephemeral {
        enabled.push("import_ephemeral");
    }
    if caps.remove_config {
        enabled.push("remove_config");
    }
    if caps.manage_config {
        enabled.push("manage_config");
    }
    if enabled.is_empty() {
        "none".to_string()
    } else {
        enabled.join(", ")
    }
}

fn format_backend_show_text(dto: &BackendShowDto) -> String {
    let source = if dto.config_exists {
        "exists"
    } else {
        "default"
    };
    let mut lines = vec![
        format!("Backend: {}", dto.kind),
        format!("Config: {} ({source})", dto.config_path),
        format!("Executable: {}", dto.executable),
        format!("Resolved: {}", dto.resolved_executable),
        format!("Selection: {}", dto.selection_identity),
    ];
    if let Some(probe) = &dto.probe {
        lines.push(format!("Installed: {}", probe.installed));
        lines.push(format!("Runtime ready: {}", probe.runtime_ready));
        if let Some(identity) = &probe.client_identity {
            lines.push(format!("Client: {identity}"));
        }
        if let Some(ctx) = &probe.service_context {
            lines.push(format!("Service: {ctx}"));
        }
        if let Some(err) = &probe.readiness_error {
            lines.push(format!("Readiness error: {err}"));
        }
        lines.push(format!(
            "Capabilities: {}",
            format_capabilities_text(probe.capabilities)
        ));
    }
    lines.join("\n")
}

#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn register_cancel_signal() -> CliResult<impl std::future::Future<Output = CancelSignal>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = signal(SignalKind::interrupt())?;
        let mut sigterm = signal(SignalKind::terminate())?;
        Ok(async move {
            tokio::select! {
                _ = sigint.recv() => CancelSignal::SigInt,
                _ = sigterm.recv() => CancelSignal::SigTerm,
            }
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async {
            let _ = tokio::signal::ctrl_c().await;
            CancelSignal::SigInt
        })
    }
}

fn report_error(err: &CliError, json: bool) -> ExitCode {
    if json {
        if let Ok(encoded) = serde_json::to_string(&ErrorEnvelope::from_error(err)) {
            eprintln!("{encoded}");
        } else {
            eprintln!(
                "{{\"ok\":false,\"code\":\"{}\",\"error\":\"serialization failed\"}}",
                err.code()
            );
        }
    } else {
        eprintln!("operettui error: {err}");
    }
    ExitCode::FAILURE
}

#[cfg(feature = "tui")]
struct ConfigSelectionWatcher {
    config_path: PathBuf,
    registry: std::sync::Arc<BackendRegistry>,
}

#[cfg(feature = "tui")]
impl operettui_tui::ports::SelectionWatcherPort for ConfigSelectionWatcher {
    fn check_selection(
        &self,
        startup_identity: &operettui_core::domain::SelectionIdentity,
    ) -> operettui_tui::ports::SelectionStatus {
        let loaded = match load_config(&self.config_path) {
            Ok(cfg) => cfg,
            Err(err) => {
                return operettui_tui::ports::SelectionStatus::Invalid {
                    message: err.to_string(),
                };
            }
        };
        let (spec, actual) = match self.registry.selection_identity_for(&loaded) {
            Ok(pair) => pair,
            Err(err) => {
                return operettui_tui::ports::SelectionStatus::Invalid {
                    message: err.to_string(),
                };
            }
        };
        if actual == *startup_identity {
            operettui_tui::ports::SelectionStatus::Unchanged
        } else {
            operettui_tui::ports::SelectionStatus::Changed {
                expected: startup_identity.clone(),
                actual,
                backend_kind: spec.kind,
            }
        }
    }
}

#[cfg(feature = "tui")]
async fn run_interactive(
    cli: Cli,
    vpn: VpnService,
    config_path: PathBuf,
    registry: std::sync::Arc<BackendRegistry>,
) -> ExitCode {
    let options = RunnerOptions {
        refresh_interval: cli.shared.refresh_interval(),
        log_level: cli.runtime.log_level,
    };
    let watcher = std::sync::Arc::new(ConfigSelectionWatcher {
        config_path,
        registry,
    });
    match run_with_watcher(options, vpn, watcher).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("operettui error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operettui_core::domain::BackendCapabilities;

    fn sample_dto(capabilities: BackendCapabilities) -> BackendShowDto {
        BackendShowDto {
            config_path: "/etc/operettui/config.toml".to_string(),
            config_exists: true,
            schema_version: 1,
            kind: "openvpn3-linux".to_string(),
            executable: "openvpn3".to_string(),
            resolved_executable: "/usr/bin/openvpn3".to_string(),
            selection_identity: "v1:test".to_string(),
            probe: Some(BackendProbeDto {
                backend: "openvpn3-linux".to_string(),
                selection_identity: "v1:test".to_string(),
                installed: true,
                client_identity: Some("OpenVPN3/Linux v27.2".to_string()),
                service_context: None,
                runtime_ready: true,
                readiness_error: None,
                capabilities: BackendCapabilitiesDto::from(capabilities),
            }),
        }
    }

    #[test]
    fn format_backend_show_text_includes_populated_capabilities() {
        let dto = sample_dto(BackendCapabilities {
            pause_resume: true,
            live_logs: true,
            manage_config: true,
            ..BackendCapabilities::none()
        });
        let text = format_backend_show_text(&dto);
        assert!(text.contains("Capabilities: pause_resume, live_logs, manage_config"));
    }

    #[test]
    fn format_backend_show_text_includes_none_when_no_capabilities() {
        let dto = sample_dto(BackendCapabilities::none());
        let text = format_backend_show_text(&dto);
        assert!(text.contains("Capabilities: none"));
    }
}

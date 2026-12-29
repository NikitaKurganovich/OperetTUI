use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use operettui::backend::Backend;
use operettui::cli::{Cli, Commands};
use operettui::commands::{execute_backend_command, execute_subcommand};
use operettui::config::{
    CONFIG_FILE_NAME, check_legacy_overrides, default_config_path, load_config,
};
use operettui::error::{Error, Result};
use operettui::logs::{CancelSignal, FollowExit, execute_logs_follow};
use operettui::model::ErrorEnvelope;
use operettui::update::{UpdateOptions, execute_update};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let cfg_path_res = default_config_path();
    let cfg_hint = cfg_path_res
        .as_deref()
        .map_or_else(|_| PathBuf::from(CONFIG_FILE_NAME), PathBuf::from);
    let env_override = std::env::var_os("OPENVPN3_BIN").filter(|v| !v.is_empty());

    if let Some(cmd) = cli.command.take() {
        let json = cmd.wants_json();
        let needs_vpn = !matches!(cmd, Commands::Update { .. } | Commands::Backend { .. });
        if let Err(err) = check_legacy_overrides(
            cli.legacy_openvpn3_bin.as_deref(),
            if needs_vpn {
                env_override.as_deref()
            } else {
                None
            },
            &cfg_hint,
        ) {
            return report_error(&err, json);
        }

        let res = match cmd {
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
            Commands::Backend { command } => match cfg_path_res {
                Ok(path) => execute_backend_command(&path, command).await,
                Err(err) => Err(err),
            },
            vpn_cmd => {
                let loaded = match cfg_path_res.and_then(|p| load_config(&p)) {
                    Ok(cfg) => cfg,
                    Err(err) => return report_error(&err, json),
                };
                let backend = Backend::from_config(&loaded);
                if let Commands::Logs {
                    selector,
                    follow: true,
                    json: logs_json,
                } = vpn_cmd
                {
                    let cancel = match register_cancel_signal() {
                        Ok(fut) => fut,
                        Err(err) => return report_error(&err, logs_json),
                    };
                    return match execute_logs_follow(
                        &backend,
                        &selector,
                        cli.log_level,
                        logs_json,
                        cancel,
                    )
                    .await
                    {
                        Ok(FollowExit::CleanEof | FollowExit::BrokenPipe) => ExitCode::SUCCESS,
                        Ok(FollowExit::Cancelled(CancelSignal::SigInt)) => ExitCode::from(130),
                        Ok(FollowExit::Cancelled(CancelSignal::SigTerm)) => ExitCode::from(143),
                        Err(err) => report_error(&err, logs_json),
                    };
                }
                execute_subcommand(&backend, vpn_cmd).await
            }
        };

        return match res {
            Ok(output) => {
                println!("{output}");
                ExitCode::SUCCESS
            }
            Err(err) => report_error(&err, json),
        };
    }

    #[cfg(feature = "tui")]
    {
        if let Err(err) = check_legacy_overrides(
            cli.legacy_openvpn3_bin.as_deref(),
            env_override.as_deref(),
            &cfg_hint,
        ) {
            return report_error(&err, false);
        }
        let config_path = match cfg_path_res {
            Ok(p) => p,
            Err(err) => return report_error(&err, false),
        };
        let loaded = match load_config(&config_path) {
            Ok(cfg) => cfg,
            Err(err) => return report_error(&err, false),
        };
        let backend = Backend::from_config(&loaded);
        let opts = operettui::tui::runner::RunnerOptions {
            refresh_interval: cli.refresh_interval(),
            log_level: cli.log_level,
        };
        match operettui::tui::runner::run(opts, backend, config_path).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => report_error(&err, false),
        }
    }
    #[cfg(not(feature = "tui"))]
    {
        use clap::CommandFactory as _;
        let _ = Cli::command().print_help();
        eprintln!("\noperettui error: this build has no TUI. Specify a subcommand.");
        ExitCode::FAILURE
    }
}

#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn register_cancel_signal() -> Result<impl std::future::Future<Output = CancelSignal>> {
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

fn report_error(err: &Error, json: bool) -> ExitCode {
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

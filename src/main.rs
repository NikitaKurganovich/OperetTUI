use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use operettui_cli::cli::Cli;
use operettui_platform_linux::cli_backend::CliBackend;
use operettui_terminal::runner::{RunnerOptions, run};

#[tokio::main]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let backend = Arc::new(CliBackend::new(cli.openvpn3_bin.clone()));

    if let Some(command) = cli.command.take() {
        let json = command.wants_json();
        return match operettui_cli::headless::execute_subcommand(backend.as_ref(), command).await {
            Ok(output) => {
                println!("{output}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                if json {
                    let payload = serde_json::json!({
                        "ok": false,
                        "error": err.to_string(),
                    });
                    eprintln!("{payload}");
                } else {
                    eprintln!("operettui error: {err}");
                }
                ExitCode::FAILURE
            }
        };
    }

    let options = RunnerOptions {
        refresh_interval: cli.refresh_interval(),
        log_level: cli.log_level,
    };
    match run(options, backend).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("operettui error: {err}");
            ExitCode::FAILURE
        }
    }
}

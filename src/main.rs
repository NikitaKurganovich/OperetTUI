use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use operettui_cli::cli::Cli as SharedCli;
use operettui_platform_linux::cli_backend::CliBackend;
use operettui_platform_linux::cli_options::LinuxCliOptions;
use operettui_terminal::runner::{RunnerOptions, run};

/// Composition root for the Linux/OpenVPN 3 backend and the shared CLI.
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
    linux: LinuxCliOptions,
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let backend = Arc::new(CliBackend::new(cli.linux.openvpn3_bin.clone()));

    if let Some(command) = cli.shared.command.take() {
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
        refresh_interval: cli.shared.refresh_interval(),
        log_level: cli.linux.log_level,
    };
    match run(options, backend).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("operettui error: {err}");
            ExitCode::FAILURE
        }
    }
}

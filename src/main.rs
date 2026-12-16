use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use operettui_backend_openvpn3::cli_backend::CliBackend;
use operettui_cli::cli::Cli as SharedCli;
use operettui_core::service::VpnService;
#[cfg(feature = "tui")]
use operettui_tui::runner::{RunnerOptions, run};

mod openvpn3_options;
use openvpn3_options::OpenVpn3Options;

/// Composes the CLI and optional TUI with the `OpenVPN` 3 backend.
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
    openvpn3: OpenVpn3Options,
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let vpn = VpnService::new(Arc::new(CliBackend::new(&cli.openvpn3.openvpn3_bin)));

    if let Some(command) = cli.shared.command.take() {
        let json = command.wants_json();
        return match operettui_cli::headless::execute_subcommand(&vpn, command).await {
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

    #[cfg(feature = "tui")]
    return run_interactive(cli, vpn).await;
    #[cfg(not(feature = "tui"))]
    {
        use clap::CommandFactory as _;

        let _ = Cli::command().print_help();
        eprintln!("\noperettui error: this build has no TUI. Specify a subcommand.");
        ExitCode::FAILURE
    }
}

#[cfg(feature = "tui")]
async fn run_interactive(cli: Cli, vpn: VpnService) -> ExitCode {
    let options = RunnerOptions {
        refresh_interval: cli.shared.refresh_interval(),
        log_level: cli.openvpn3.log_level,
    };
    match run(options, vpn).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("operettui error: {err}");
            ExitCode::FAILURE
        }
    }
}

use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use operettui::cli::Cli;
use operettui::openvpn3::cli_backend::CliBackend;

#[tokio::main]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let backend = Arc::new(CliBackend::new(cli.openvpn3_bin.clone()));

    if let Some(command) = cli.command.take() {
        let json = command.wants_json();
        return match operettui::headless::execute_subcommand(backend.as_ref(), command).await {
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

    match operettui::app::runner::run(cli, backend).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("operettui error: {err}");
            ExitCode::FAILURE
        }
    }
}

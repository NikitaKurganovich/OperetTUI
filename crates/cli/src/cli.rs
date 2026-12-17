use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Subcommand};

const MIN_REFRESH_MS: u64 = 250;

/// Backend-neutral command-line options for `OperetTUI`.
#[derive(Debug, Clone, Args)]
#[group(id = "shared")]
pub struct Cli {
    /// Polling interval in milliseconds for configs, sessions, and stats (minimum 250ms).
    #[arg(
        long = "refresh-ms",
        value_name = "MS",
        default_value_t = 2000,
        value_parser = parse_refresh_ms,
        global = true
    )]
    pub refresh_ms: u64,

    /// Optional headless subcommand (launches interactive TUI when omitted).
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Non-interactive subcommands for scripts and bar extensions.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Commands {
    /// Print backend status, configuration profiles, sessions, and optional stats.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Skip querying per-session statistics.
        #[arg(long = "no-stats")]
        no_stats: bool,
    },
    /// Start a VPN session from a configuration name or ID.
    Connect {
        /// Configuration profile name or ID.
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disconnect an active VPN session by ID, config name, or tunnel device.
    Disconnect {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pause an active VPN session by ID, config name, or tunnel device.
    Pause {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resume a paused VPN session by ID, config name, or tunnel device.
    Resume {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Restart an active VPN session by ID, config name, or tunnel device.
    Restart {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Import, remove, or rename configuration profiles.
    Config {
        #[command(subcommand)]
        command: ConfigCommands,
    },
    /// Check for updates or upgrade `OperetTUI` from GitHub.
    Update {
        /// Only check if a newer commit is available without modifying files.
        #[arg(long)]
        check: bool,
        /// GitHub repository (`OWNER/NAME`) or git URL to check/upgrade from.
        #[arg(
            long,
            default_value = crate::update::DEFAULT_REPO,
            env = "OPERETTUI_REPO"
        )]
        repo: String,
        /// Branch, tag, or commit to check/upgrade against.
        #[arg(
            long = "ref",
            default_value = crate::update::DEFAULT_REF,
            env = "OPERETTUI_REF"
        )]
        git_ref: String,
        /// Reinstall even when already on the target commit.
        #[arg(long)]
        force: bool,
        /// Also upgrade the Omarchy Shell bar widget plugin.
        #[arg(long = "with-omarchy")]
        with_omarchy: bool,
        /// Override git executable (primarily for testing).
        #[arg(long = "git-bin", default_value = "git", hide = true)]
        git_bin: PathBuf,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Subcommands under `operettui config`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigCommands {
    /// Import an `.ovpn` configuration profile.
    Import {
        /// Path to the `.ovpn` or `.conf` configuration file.
        file: PathBuf,
        /// Override profile name (defaults to file stem).
        #[arg(long)]
        name: Option<String>,
        /// Import without `--persistent` (ephemeral until service restart).
        #[arg(long)]
        ephemeral: bool,
        /// Tag to attach to the imported profile (repeatable).
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove an imported configuration profile.
    Remove {
        /// Configuration ID or profile name.
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rename an imported configuration profile.
    Rename {
        /// Configuration ID or profile name.
        target: String,
        /// New profile name.
        new_name: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

impl ConfigCommands {
    /// Returns whether the config subcommand was invoked with `--json`.
    #[must_use]
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Import { json, .. } | Self::Remove { json, .. } | Self::Rename { json, .. } => {
                *json
            }
        }
    }
}

impl Commands {
    /// Returns whether the subcommand was invoked with `--json`.
    #[must_use]
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Status { json, .. }
            | Self::Connect { json, .. }
            | Self::Disconnect { json, .. }
            | Self::Pause { json, .. }
            | Self::Resume { json, .. }
            | Self::Restart { json, .. }
            | Self::Update { json, .. } => *json,
            Self::Config { command } => command.wants_json(),
        }
    }
}

impl Cli {
    /// Returns the configured background polling interval as a [`Duration`].
    #[must_use]
    pub fn refresh_interval(&self) -> Duration {
        Duration::from_millis(self.refresh_ms)
    }
}

fn parse_refresh_ms(raw: &str) -> std::result::Result<u64, String> {
    let value: u64 = raw
        .parse()
        .map_err(|err| format!("invalid integer `{raw}`: {err}"))?;
    if value < MIN_REFRESH_MS {
        return Err(format!(
            "refresh interval must be at least {MIN_REFRESH_MS} ms (got {value})"
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct TestParser {
        #[command(flatten)]
        cli: Cli,
    }

    impl Cli {
        fn try_parse_from<I, T>(args: I) -> Result<Self, clap::Error>
        where
            I: IntoIterator<Item = T>,
            T: Into<std::ffi::OsString> + Clone,
        {
            TestParser::try_parse_from(args).map(|parsed| parsed.cli)
        }
    }

    #[test]
    fn defaults_match_expected_values() {
        let cli = Cli::try_parse_from(["operettui"]).expect("default CLI parses");
        assert_eq!(cli.refresh_ms, 2000);
        assert!(cli.command.is_none());
        assert_eq!(cli.refresh_interval(), Duration::from_millis(2000));
    }

    #[test]
    fn rejects_too_small_refresh_interval() {
        let err = Cli::try_parse_from(["operettui", "--refresh-ms", "100"])
            .expect_err("refresh < 250ms should fail");
        assert!(err.to_string().contains("250"));
    }

    #[test]
    fn accepts_valid_custom_flags() {
        let cli =
            Cli::try_parse_from(["operettui", "--refresh-ms", "500"]).expect("custom flags parse");
        assert_eq!(cli.refresh_ms, 500);
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_subcommands_with_global_flags_before_or_after() {
        let cli = Cli::try_parse_from([
            "operettui",
            "status",
            "--json",
            "--no-stats",
            "--refresh-ms",
            "500",
        ])
        .expect("status subcommand parses");
        assert_eq!(cli.refresh_ms, 500);
        assert_eq!(
            cli.command,
            Some(Commands::Status {
                json: true,
                no_stats: true
            })
        );

        let cli2 = Cli::try_parse_from([
            "operettui",
            "--refresh-ms",
            "750",
            "connect",
            "RackNerd",
            "--json",
        ])
        .expect("connect subcommand parses");
        assert_eq!(cli2.refresh_ms, 750);
        assert_eq!(
            cli2.command,
            Some(Commands::Connect {
                target: "RackNerd".to_string(),
                json: true
            })
        );
    }

    #[test]
    fn parses_config_and_update_subcommands() {
        let import_cli = Cli::try_parse_from([
            "operettui",
            "config",
            "import",
            "/tmp/office.ovpn",
            "--name",
            "Office",
            "--ephemeral",
            "--tag",
            "corp",
            "--tag",
            "eu",
            "--json",
        ])
        .expect("config import parses");
        assert_eq!(
            import_cli.command,
            Some(Commands::Config {
                command: ConfigCommands::Import {
                    file: PathBuf::from("/tmp/office.ovpn"),
                    name: Some("Office".to_string()),
                    ephemeral: true,
                    tags: vec!["corp".to_string(), "eu".to_string()],
                    json: true,
                }
            })
        );
        assert!(
            import_cli
                .command
                .as_ref()
                .is_some_and(Commands::wants_json)
        );

        let remove_cli = Cli::try_parse_from(["operettui", "config", "remove", "Office", "--json"])
            .expect("config remove parses");
        assert_eq!(
            remove_cli.command,
            Some(Commands::Config {
                command: ConfigCommands::Remove {
                    target: "Office".to_string(),
                    json: true,
                }
            })
        );

        let rename_cli = Cli::try_parse_from([
            "operettui",
            "config",
            "rename",
            "Office",
            "WorkVPN",
            "--json",
        ])
        .expect("config rename parses");
        assert_eq!(
            rename_cli.command,
            Some(Commands::Config {
                command: ConfigCommands::Rename {
                    target: "Office".to_string(),
                    new_name: "WorkVPN".to_string(),
                    json: true,
                }
            })
        );

        let update_cli = Cli::try_parse_from(["operettui", "update", "--check", "--json"])
            .expect("update --check --json parses");
        assert!(matches!(
            update_cli.command,
            Some(Commands::Update {
                check: true,
                json: true,
                ..
            })
        ));
    }
}

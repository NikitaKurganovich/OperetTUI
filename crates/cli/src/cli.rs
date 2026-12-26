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
    /// List available configuration profiles.
    Configs {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List active VPN sessions.
    Sessions {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show statistics for one session or all active sessions.
    Stats {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        #[arg(conflicts_with = "id")]
        target: Option<String>,
        /// Opaque session ID for exact machine-driven lookup.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(
            long = "selection",
            value_name = "SELECTION_IDENTITY",
            conflicts_with = "target"
        )]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stream live logs (`--follow`) or fetch finite history (`--lines`) for a session.
    Logs {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque session ID for exact machine-driven lookup.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Follow live log output until interrupted or the stream ends.
        #[arg(short = 'f', long)]
        follow: bool,
        /// Number of historical log lines to retrieve (requires backend history support).
        #[arg(short = 'n', long, value_name = "N", value_parser = parse_positive_lines)]
        lines: Option<usize>,
        /// Output machine-readable JSON (NDJSON when used with `--follow`).
        #[arg(long)]
        json: bool,
    },
    /// Start a VPN session from a configuration name or ID.
    Connect {
        /// Configuration profile name or ID.
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque configuration ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disconnect an active VPN session by ID, config name, or tunnel device.
    Disconnect {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque session ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pause an active VPN session by ID, config name, or tunnel device.
    Pause {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque session ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resume a paused VPN session by ID, config name, or tunnel device.
    Resume {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque session ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Restart an active VPN session by ID, config name, or tunnel device.
    Restart {
        /// Session ID, configuration name, or interface (e.g. `tun0`).
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque session ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show or update the active persistent backend configuration.
    Backend {
        #[command(subcommand)]
        command: BackendCommands,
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

/// Show or update the active persistent backend configuration.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum BackendCommands {
    /// Show the active backend selection and optionally probe readiness.
    Show {
        /// Probe backend installation, client/service context, and runtime readiness.
        #[arg(long)]
        probe: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Select and persist the active backend configuration.
    Use {
        /// Backend kind identifier (e.g. `openvpn3-linux`).
        kind: String,
        /// Executable path or command name for the selected backend.
        #[arg(long, value_name = "PATH")]
        executable: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

impl BackendCommands {
    /// Returns whether the backend subcommand was invoked with `--json`.
    #[must_use]
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Show { json, .. } | Self::Use { json, .. } => *json,
        }
    }
}

/// Subcommands under `operettui config`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigCommands {
    /// List available configuration profiles.
    #[command(visible_alias = "ls")]
    List {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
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
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove an imported configuration profile.
    Remove {
        /// Configuration ID or profile name.
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// Opaque configuration ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires = "selection",
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rename an imported configuration profile.
    Rename {
        /// Configuration ID or profile name.
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        /// New profile name.
        #[arg(requires = "target", conflicts_with = "new_name_flag")]
        new_name: Option<String>,
        /// Opaque configuration ID for exact machine-driven dispatch.
        #[arg(
            long = "id",
            value_name = "ID",
            requires_all = ["selection", "new_name_flag"],
            conflicts_with = "target"
        )]
        id: Option<String>,
        /// Expected active backend selection identity.
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        /// New profile name for machine-driven rename.
        #[arg(
            long = "new-name",
            value_name = "NEW_NAME",
            conflicts_with = "new_name"
        )]
        new_name_flag: Option<String>,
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
            Self::List { json }
            | Self::Import { json, .. }
            | Self::Remove { json, .. }
            | Self::Rename { json, .. } => *json,
        }
    }
}

impl Commands {
    /// Returns whether the subcommand was invoked with `--json`.
    #[must_use]
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Status { json, .. }
            | Self::Configs { json }
            | Self::Sessions { json }
            | Self::Stats { json, .. }
            | Self::Logs { json, .. }
            | Self::Connect { json, .. }
            | Self::Disconnect { json, .. }
            | Self::Pause { json, .. }
            | Self::Resume { json, .. }
            | Self::Restart { json, .. }
            | Self::Update { json, .. } => *json,
            Self::Backend { command } => command.wants_json(),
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

fn parse_positive_lines(raw: &str) -> std::result::Result<usize, String> {
    let value: usize = raw
        .parse()
        .map_err(|err| format!("invalid positive integer `{raw}`: {err}"))?;
    if value == 0 {
        return Err("line count must be at least 1".to_string());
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
                target: Some("RackNerd".to_string()),
                id: None,
                selection: None,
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
                    selection: None,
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
                    target: Some("Office".to_string()),
                    id: None,
                    selection: None,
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
                    target: Some("Office".to_string()),
                    new_name: Some("WorkVPN".to_string()),
                    id: None,
                    selection: None,
                    new_name_flag: None,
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

    #[test]
    fn parses_machine_action_forms_and_rejects_invalid_combinations() {
        let connect = Cli::try_parse_from([
            "operettui",
            "connect",
            "--selection",
            "sel:1",
            "--id",
            "cfg:1",
            "--json",
        ])
        .expect("machine connect parses");
        assert_eq!(
            connect.command,
            Some(Commands::Connect {
                target: None,
                id: Some("cfg:1".to_string()),
                selection: Some("sel:1".to_string()),
                json: true,
            })
        );

        let disconnect = Cli::try_parse_from([
            "operettui",
            "disconnect",
            "--selection",
            "sel:1",
            "--id",
            "ses:1",
            "--json",
        ])
        .expect("machine disconnect parses");
        assert_eq!(
            disconnect.command,
            Some(Commands::Disconnect {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("sel:1".to_string()),
                json: true,
            })
        );

        let remove = Cli::try_parse_from([
            "operettui",
            "config",
            "remove",
            "--selection",
            "sel:1",
            "--id",
            "cfg:1",
            "--json",
        ])
        .expect("machine config remove parses");
        assert_eq!(
            remove.command,
            Some(Commands::Config {
                command: ConfigCommands::Remove {
                    target: None,
                    id: Some("cfg:1".to_string()),
                    selection: Some("sel:1".to_string()),
                    json: true,
                }
            })
        );

        let rename = Cli::try_parse_from([
            "operettui",
            "config",
            "rename",
            "--selection",
            "sel:1",
            "--id",
            "cfg:1",
            "--new-name",
            "New",
            "--json",
        ])
        .expect("machine config rename parses");
        assert_eq!(
            rename.command,
            Some(Commands::Config {
                command: ConfigCommands::Rename {
                    target: None,
                    new_name: None,
                    id: Some("cfg:1".to_string()),
                    selection: Some("sel:1".to_string()),
                    new_name_flag: Some("New".to_string()),
                    json: true,
                }
            })
        );

        let import = Cli::try_parse_from([
            "operettui",
            "config",
            "import",
            "file.ovpn",
            "--selection",
            "sel:1",
            "--json",
        ])
        .expect("machine config import parses");
        assert_eq!(
            import.command,
            Some(Commands::Config {
                command: ConfigCommands::Import {
                    file: PathBuf::from("file.ovpn"),
                    name: None,
                    ephemeral: false,
                    tags: Vec::new(),
                    selection: Some("sel:1".to_string()),
                    json: true,
                }
            })
        );

        assert!(Cli::try_parse_from(["operettui", "connect", "--id", "cfg:1"]).is_err());
        assert!(Cli::try_parse_from(["operettui", "connect", "--selection", "sel:1"]).is_err());
        assert!(
            Cli::try_parse_from([
                "operettui",
                "connect",
                "Office",
                "--selection",
                "sel:1",
                "--id",
                "cfg:1"
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_backend_subcommands_and_wants_json() {
        let show = Cli::try_parse_from(["operettui", "backend", "show", "--probe", "--json"])
            .expect("backend show parses");
        assert_eq!(
            show.command,
            Some(Commands::Backend {
                command: BackendCommands::Show {
                    probe: true,
                    json: true,
                }
            })
        );
        assert!(show.command.as_ref().is_some_and(Commands::wants_json));

        let show_text =
            Cli::try_parse_from(["operettui", "backend", "show"]).expect("backend show text");
        assert!(!show_text.command.as_ref().is_some_and(Commands::wants_json));

        let use_cmd = Cli::try_parse_from([
            "operettui",
            "backend",
            "use",
            "openvpn3-linux",
            "--executable",
            "/usr/bin/openvpn3",
            "--json",
        ])
        .expect("backend use parses");
        assert_eq!(
            use_cmd.command,
            Some(Commands::Backend {
                command: BackendCommands::Use {
                    kind: "openvpn3-linux".to_string(),
                    executable: Some(PathBuf::from("/usr/bin/openvpn3")),
                    json: true,
                }
            })
        );
        assert!(use_cmd.command.as_ref().is_some_and(Commands::wants_json));
    }

    #[test]
    fn parses_read_and_logs_subcommands_and_rejects_invalid_args() {
        assert_eq!(
            Cli::try_parse_from(["operettui", "configs", "--json"])
                .expect("configs")
                .command,
            Some(Commands::Configs { json: true })
        );
        assert_eq!(
            Cli::try_parse_from(["operettui", "config", "list", "--json"])
                .expect("config list")
                .command,
            Some(Commands::Config {
                command: ConfigCommands::List { json: true }
            })
        );
        assert_eq!(
            Cli::try_parse_from(["operettui", "config", "ls"])
                .expect("config ls alias")
                .command,
            Some(Commands::Config {
                command: ConfigCommands::List { json: false }
            })
        );
        assert_eq!(
            Cli::try_parse_from(["operettui", "sessions", "--json"])
                .expect("sessions")
                .command,
            Some(Commands::Sessions { json: true })
        );
        assert_eq!(
            Cli::try_parse_from(["operettui", "stats", "--json"])
                .expect("stats all")
                .command,
            Some(Commands::Stats {
                target: None,
                id: None,
                selection: None,
                json: true
            })
        );
        assert_eq!(
            Cli::try_parse_from(["operettui", "stats", "tun0"])
                .expect("stats target")
                .command,
            Some(Commands::Stats {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                json: false
            })
        );
        assert_eq!(
            Cli::try_parse_from(["operettui", "stats", "--selection", "sel:1", "--json"])
                .expect("stats selection")
                .command,
            Some(Commands::Stats {
                target: None,
                id: None,
                selection: Some("sel:1".to_string()),
                json: true
            })
        );
        assert_eq!(
            Cli::try_parse_from([
                "operettui",
                "stats",
                "--selection",
                "sel:1",
                "--id",
                "ses:1",
                "--json"
            ])
            .expect("stats machine")
            .command,
            Some(Commands::Stats {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("sel:1".to_string()),
                json: true
            })
        );
        assert!(Cli::try_parse_from(["operettui", "stats", "--id", "ses:1"]).is_err());
        assert!(
            Cli::try_parse_from(["operettui", "stats", "tun0", "--selection", "sel:1"]).is_err()
        );

        assert_eq!(
            Cli::try_parse_from(["operettui", "logs", "tun0", "-f", "-n", "25", "--json"])
                .expect("logs follow")
                .command,
            Some(Commands::Logs {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                follow: true,
                lines: Some(25),
                json: true
            })
        );
        assert_eq!(
            Cli::try_parse_from([
                "operettui",
                "logs",
                "--selection",
                "sel:1",
                "--id",
                "ses:1",
                "--follow",
                "--json"
            ])
            .expect("logs machine")
            .command,
            Some(Commands::Logs {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("sel:1".to_string()),
                follow: true,
                lines: None,
                json: true
            })
        );
        assert!(Cli::try_parse_from(["operettui", "logs", "tun0", "--lines", "0"]).is_err());
        assert!(Cli::try_parse_from(["operettui", "logs", "--id", "ses:1"]).is_err());
        assert!(Cli::try_parse_from(["operettui", "logs", "--selection", "sel:1"]).is_err());
    }
}

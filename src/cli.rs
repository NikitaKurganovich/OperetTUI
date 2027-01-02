use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};

const MIN_REFRESH_MS: u64 = 250;
const MAX_LOG_LEVEL: u8 = 6;

/// Shared positional target OR `--selection <SEL> --id <ID>` selector.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct RequiredTarget {
    /// Target name, tunnel device, or opaque ID.
    #[arg(required_unless_present = "id", conflicts_with = "id")]
    pub target: Option<String>,
    /// Opaque ID for exact machine-driven dispatch.
    #[arg(
        long = "id",
        value_name = "ID",
        requires = "selection",
        conflicts_with = "target"
    )]
    pub id: Option<String>,
    /// Expected active backend selection identity.
    #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
    pub selection: Option<String>,
}

/// Optional target selector (used by `stats`, which defaults to all active sessions).
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct OptionalTarget {
    /// Session ID, configuration name, or interface (e.g. `tun0`).
    #[arg(conflicts_with = "id")]
    pub target: Option<String>,
    /// Opaque session ID for exact machine-driven lookup.
    #[arg(
        long = "id",
        value_name = "ID",
        requires = "selection",
        conflicts_with = "target"
    )]
    pub id: Option<String>,
    /// Expected active backend selection identity.
    #[arg(
        long = "selection",
        value_name = "SELECTION_IDENTITY",
        conflicts_with = "target"
    )]
    pub selection: Option<String>,
}

/// Top-level CLI options and subcommands for `OperetTUI`.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "operettui",
    version = crate::update::CLAP_VERSION,
    about = "A TUI and CLI for VPN configuration profiles and sessions"
)]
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

    /// Verbosity level passed to live log streaming (0..=6).
    #[arg(
        long = "log-level",
        value_name = "LEVEL",
        default_value_t = 4,
        value_parser = parse_log_level,
        global = true
    )]
    pub log_level: u8,

    /// Removed legacy flag; accepted only to emit migration instructions.
    #[arg(long = "openvpn3-bin", value_name = "PATH", hide = true, global = true)]
    pub legacy_openvpn3_bin: Option<OsString>,

    /// Optional headless subcommand (launches interactive TUI when omitted).
    #[command(subcommand)]
    pub command: Option<Commands>,
}

impl Cli {
    #[must_use]
    pub fn refresh_interval(&self) -> Duration {
        Duration::from_millis(self.refresh_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Commands {
    /// Print backend status, configuration profiles, sessions, and optional stats.
    Status {
        #[arg(long)]
        json: bool,
        #[arg(long = "no-stats")]
        no_stats: bool,
    },
    /// List available configuration profiles.
    Configs {
        #[arg(long)]
        json: bool,
    },
    /// List active VPN sessions.
    Sessions {
        #[arg(long)]
        json: bool,
    },
    /// Show statistics for one session or all active sessions.
    Stats {
        #[command(flatten)]
        selector: OptionalTarget,
        #[arg(long)]
        json: bool,
    },
    /// Stream live logs (--follow) for a session.
    Logs {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(short = 'f', long)]
        follow: bool,
        #[arg(long)]
        json: bool,
    },
    /// Start a VPN session from a configuration name or ID.
    Connect {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(long)]
        json: bool,
    },
    /// Disconnect an active VPN session.
    Disconnect {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(long)]
        json: bool,
    },
    /// Pause an active VPN session.
    Pause {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(long)]
        json: bool,
    },
    /// Resume a paused VPN session.
    Resume {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(long)]
        json: bool,
    },
    /// Restart an active VPN session.
    Restart {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(long)]
        json: bool,
    },
    /// Show or update the active persistent backend configuration.
    Backend {
        #[command(subcommand)]
        command: BackendCommands,
    },
    /// List, import, remove, or rename configuration profiles.
    Config {
        #[command(subcommand)]
        command: ConfigCommands,
    },
    /// Check for updates or upgrade `OperetTUI` from GitHub.
    Update {
        #[arg(long)]
        check: bool,
        #[arg(long, default_value = crate::update::DEFAULT_REPO, env = "OPERETTUI_REPO")]
        repo: String,
        #[arg(long = "ref", default_value = crate::update::DEFAULT_REF, env = "OPERETTUI_REF")]
        git_ref: String,
        #[arg(long)]
        force: bool,
        #[arg(long = "with-omarchy")]
        with_omarchy: bool,
        #[arg(long = "git-bin", default_value = "git", hide = true)]
        git_bin: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum BackendCommands {
    /// Show the active backend selection and optionally probe readiness.
    Show {
        #[arg(long)]
        probe: bool,
        #[arg(long)]
        json: bool,
    },
    /// Select and persist the active backend configuration.
    Use {
        kind: String,
        #[arg(long, value_name = "PATH")]
        executable: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigCommands {
    /// List available configuration profiles.
    #[command(visible_alias = "ls")]
    List {
        #[arg(long)]
        json: bool,
    },
    /// Import an `.ovpn` configuration profile.
    Import {
        file: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        ephemeral: bool,
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY")]
        selection: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Remove an imported configuration profile.
    Remove {
        #[command(flatten)]
        selector: RequiredTarget,
        #[arg(long)]
        json: bool,
    },
    /// Rename an imported configuration profile.
    Rename {
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        target: Option<String>,
        #[arg(requires = "target", conflicts_with = "new_name_flag")]
        new_name: Option<String>,
        #[arg(
            long = "id",
            value_name = "ID",
            requires_all = ["selection", "new_name_flag"],
            conflicts_with = "target"
        )]
        id: Option<String>,
        #[arg(long = "selection", value_name = "SELECTION_IDENTITY", requires = "id")]
        selection: Option<String>,
        #[arg(
            long = "new-name",
            value_name = "NEW_NAME",
            conflicts_with = "new_name"
        )]
        new_name_flag: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

impl Commands {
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
            | Self::Update { json, .. }
            | Self::Backend {
                command: BackendCommands::Show { json, .. } | BackendCommands::Use { json, .. },
            }
            | Self::Config {
                command:
                    ConfigCommands::List { json }
                    | ConfigCommands::Import { json, .. }
                    | ConfigCommands::Remove { json, .. }
                    | ConfigCommands::Rename { json, .. },
            } => *json,
        }
    }
}

fn parse_refresh_ms(raw: &str) -> std::result::Result<u64, String> {
    let v: u64 = raw
        .parse()
        .map_err(|e| format!("invalid integer `{raw}`: {e}"))?;
    if v < MIN_REFRESH_MS {
        Err(format!(
            "refresh interval must be at least {MIN_REFRESH_MS} ms (got {v})"
        ))
    } else {
        Ok(v)
    }
}

fn parse_log_level(raw: &str) -> std::result::Result<u8, String> {
    let v: u8 = raw
        .parse()
        .map_err(|e| format!("invalid integer `{raw}`: {e}"))?;
    if v > MAX_LOG_LEVEL {
        Err(format!(
            "log level must be between 0 and {MAX_LOG_LEVEL} (got {v})"
        ))
    } else {
        Ok(v)
    }
}

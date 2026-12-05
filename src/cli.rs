use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, Subcommand};

const MIN_REFRESH_MS: u64 = 250;
const MAX_LOG_LEVEL: u8 = 6;

/// Command-line options for `OperetTUI`.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "operettui",
    version,
    about = "A TUI and CLI for the OpenVPN 3 Linux command-line tool"
)]
pub struct Cli {
    /// Path or executable name of the `openvpn3` CLI binary.
    #[arg(
        long = "openvpn3-bin",
        value_name = "PATH",
        default_value = "openvpn3",
        env = "OPENVPN3_BIN",
        global = true
    )]
    pub openvpn3_bin: PathBuf,

    /// Polling interval in milliseconds for configs, sessions, and stats (minimum 250ms).
    #[arg(
        long = "refresh-ms",
        value_name = "MS",
        default_value_t = 2000,
        value_parser = parse_refresh_ms,
        global = true
    )]
    pub refresh_ms: u64,

    /// Verbosity level passed to `openvpn3 log --log-level` (0..=6).
    #[arg(
        long = "log-level",
        value_name = "LEVEL",
        default_value_t = 4,
        value_parser = parse_log_level,
        global = true
    )]
    pub log_level: u8,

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
    /// Start a VPN session from a configuration name or D-Bus path.
    Connect {
        /// Configuration profile name or D-Bus configuration path.
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disconnect an active VPN session by path, config name, or tunnel device.
    Disconnect {
        /// Session D-Bus path, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pause an active VPN session by path, config name, or tunnel device.
    Pause {
        /// Session D-Bus path, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resume a paused VPN session by path, config name, or tunnel device.
    Resume {
        /// Session D-Bus path, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Restart an active VPN session by path, config name, or tunnel device.
    Restart {
        /// Session D-Bus path, configuration name, or interface (e.g. `tun0`).
        target: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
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
            | Self::Restart { json, .. } => *json,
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

fn parse_log_level(raw: &str) -> std::result::Result<u8, String> {
    let value: u8 = raw
        .parse()
        .map_err(|err| format!("invalid integer `{raw}`: {err}"))?;
    if value > MAX_LOG_LEVEL {
        return Err(format!(
            "log level must be between 0 and {MAX_LOG_LEVEL} (got {value})"
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_expected_values() {
        let cli = Cli::try_parse_from(["operettui"]).expect("default CLI parses");
        assert_eq!(cli.openvpn3_bin, PathBuf::from("openvpn3"));
        assert_eq!(cli.refresh_ms, 2000);
        assert_eq!(cli.log_level, 4);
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
    fn rejects_out_of_range_log_level() {
        let err = Cli::try_parse_from(["operettui", "--log-level", "7"])
            .expect_err("log-level > 6 should fail");
        assert!(err.to_string().contains('6'));
    }

    #[test]
    fn accepts_valid_custom_flags() {
        let cli = Cli::try_parse_from([
            "operettui",
            "--openvpn3-bin",
            "/usr/local/bin/openvpn3",
            "--refresh-ms",
            "500",
            "--log-level",
            "6",
        ])
        .expect("custom flags parse");
        assert_eq!(cli.openvpn3_bin, PathBuf::from("/usr/local/bin/openvpn3"));
        assert_eq!(cli.refresh_ms, 500);
        assert_eq!(cli.log_level, 6);
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_subcommands_with_global_flags_before_or_after() {
        let cli = Cli::try_parse_from([
            "operettui",
            "status",
            "--json",
            "--no-stats",
            "--openvpn3-bin",
            "/tmp/fake-openvpn3",
        ])
        .expect("status subcommand parses");
        assert_eq!(cli.openvpn3_bin, PathBuf::from("/tmp/fake-openvpn3"));
        assert_eq!(
            cli.command,
            Some(Commands::Status {
                json: true,
                no_stats: true
            })
        );

        let cli2 = Cli::try_parse_from([
            "operettui",
            "--openvpn3-bin",
            "/tmp/fake-openvpn3",
            "connect",
            "RackNerd",
            "--json",
        ])
        .expect("connect subcommand parses");
        assert_eq!(cli2.openvpn3_bin, PathBuf::from("/tmp/fake-openvpn3"));
        assert_eq!(
            cli2.command,
            Some(Commands::Connect {
                target: "RackNerd".to_string(),
                json: true
            })
        );
    }
}

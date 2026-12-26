use std::ffi::{OsStr, OsString};
use std::path::Path;

use clap::Args;
use operettui_cli::error::{Error as CliError, Result as CliResult};

const MAX_LOG_LEVEL: u8 = 6;

/// Runtime and legacy compatibility options parsed at the composition root.
#[derive(Debug, Clone, Args)]
#[group(id = "runtime")]
pub struct RuntimeOptions {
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
}

/// Rejects removed per-invocation `--openvpn3-bin` / `OPENVPN3_BIN` overrides with migration help.
pub fn check_legacy_overrides(
    legacy_flag: Option<&OsStr>,
    env_value: Option<&OsStr>,
    config_path_hint: &Path,
) -> CliResult<()> {
    let mut sources = Vec::new();
    if legacy_flag.is_some() {
        sources.push("`--openvpn3-bin`");
    }
    if env_value.is_some() {
        sources.push("`OPENVPN3_BIN`");
    }
    if sources.is_empty() {
        return Ok(());
    }
    Err(CliError::LegacyOverride(format!(
        "{} {} no longer supported and has no effect on the active backend. \
         Persist the executable instead with `operettui backend use openvpn3-linux --executable <PATH>` \
         or edit `{}`.",
        sources.join(" and "),
        if sources.len() == 1 { "is" } else { "are" },
        config_path_hint.display()
    )))
}

fn parse_log_level(raw: &str) -> Result<u8, String> {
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
    use clap::Parser;

    use super::*;

    #[derive(Debug, Parser)]
    struct TestParser {
        #[command(flatten)]
        options: RuntimeOptions,
    }

    #[test]
    fn defaults_and_custom_values_parse() {
        let defaults = TestParser::try_parse_from(["operettui"]).expect("defaults");
        assert!(defaults.options.legacy_openvpn3_bin.is_none());
        assert_eq!(defaults.options.log_level, 4);

        let custom = TestParser::try_parse_from([
            "operettui",
            "--openvpn3-bin",
            "/usr/local/bin/openvpn3",
            "--log-level",
            "6",
        ])
        .expect("custom options");
        assert_eq!(
            custom.options.legacy_openvpn3_bin,
            Some(OsString::from("/usr/local/bin/openvpn3"))
        );
        assert_eq!(custom.options.log_level, 6);
    }

    #[test]
    fn rejects_out_of_range_log_level() {
        let err = TestParser::try_parse_from(["operettui", "--log-level", "7"])
            .expect_err("log-level > 6 should fail");
        assert!(err.to_string().contains('6'));
    }

    #[test]
    fn check_legacy_overrides_reports_migration_guidance() {
        let hint = Path::new("/home/alice/.config/operettui/config.toml");
        assert!(check_legacy_overrides(None, None, hint).is_ok());

        let flag_err = check_legacy_overrides(Some(OsStr::new("/bin/vpn")), None, hint)
            .expect_err("flag rejected");
        assert!(matches!(flag_err, CliError::LegacyOverride(_)));
        assert!(flag_err.to_string().contains("--openvpn3-bin"));
        assert!(flag_err.to_string().contains("backend use openvpn3-linux"));

        let env_err = check_legacy_overrides(None, Some(OsStr::new("/bin/vpn")), hint)
            .expect_err("env rejected");
        assert!(matches!(env_err, CliError::LegacyOverride(_)));
        assert!(env_err.to_string().contains("OPENVPN3_BIN"));
        assert!(env_err.to_string().contains(&hint.display().to_string()));
    }
}

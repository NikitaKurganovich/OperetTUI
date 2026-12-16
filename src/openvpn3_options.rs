use std::path::PathBuf;

use clap::Args;

const MAX_LOG_LEVEL: u8 = 6;

/// `OpenVPN` 3 Linux options exposed for compatibility with existing callers.
#[derive(Debug, Clone, Args)]
#[group(id = "openvpn3")]
pub struct OpenVpn3Options {
    /// Path or executable name of the `openvpn3` CLI binary.
    #[arg(
        long = "openvpn3-bin",
        value_name = "PATH",
        default_value = "openvpn3",
        env = "OPENVPN3_BIN",
        global = true
    )]
    pub openvpn3_bin: PathBuf,

    /// Verbosity level passed to `openvpn3 log --log-level` (0..=6).
    #[arg(
        long = "log-level",
        value_name = "LEVEL",
        default_value_t = 4,
        value_parser = parse_log_level,
        global = true
    )]
    pub log_level: u8,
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
        options: OpenVpn3Options,
    }

    #[test]
    fn defaults_and_custom_values_parse() {
        let defaults = TestParser::try_parse_from(["operettui"]).expect("defaults");
        assert_eq!(defaults.options.openvpn3_bin, PathBuf::from("openvpn3"));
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
            custom.options.openvpn3_bin,
            PathBuf::from("/usr/local/bin/openvpn3")
        );
        assert_eq!(custom.options.log_level, 6);
    }

    #[test]
    fn rejects_out_of_range_log_level() {
        let err = TestParser::try_parse_from(["operettui", "--log-level", "7"])
            .expect_err("log-level > 6 should fail");
        assert!(err.to_string().contains('6'));
    }
}

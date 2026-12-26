use std::collections::BTreeMap;

use operettui_core::domain::{
    ConfigId, ConfigProfile, LogEntry, LogLevel, Session, SessionId, SessionStats,
    SessionStatusKind,
};

use crate::dto::{RawConfigEntry, RawSessionStats};
use operettui_core::error::{Error, Result};

/// Classifies `OpenVPN` 3 status text into a normalized domain status.
#[must_use]
pub fn classify_status_text(status: &str) -> SessionStatusKind {
    let lower = status.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return SessionStatusKind::Unknown;
    }
    // Check "disconnected" before "connected" since it contains the substring.
    if lower.contains("disconnect") {
        SessionStatusKind::Disconnected
    } else if lower.contains("pause") || lower.contains("suspend") {
        SessionStatusKind::Paused
    } else if lower.contains("auth") || lower.contains("credential") || lower.contains("webauth") {
        SessionStatusKind::AuthRequired
    } else if lower.contains("error") || lower.contains("fail") || lower.contains("abort") {
        SessionStatusKind::Error
    } else if lower.contains("connecting")
        || lower.contains("reconnect")
        || lower.contains("initializ")
        || lower.contains("wait")
        || lower.contains("starting")
    {
        SessionStatusKind::Connecting
    } else if lower.contains("connected") {
        SessionStatusKind::Connected
    } else {
        SessionStatusKind::Unknown
    }
}

fn normalize_optional_timestamp_str(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("(never)") {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Parses `openvpn3 configs-list --json` output into sorted [`ConfigProfile`] entries.
pub fn parse_configs_json(input: &str) -> Result<Vec<ConfigProfile>> {
    let trimmed = input.trim();
    if trimmed.is_empty()
        || trimmed == "{}"
        || trimmed
            .to_ascii_lowercase()
            .contains("no configurations available")
    {
        return Ok(Vec::new());
    }

    let raw_map: BTreeMap<String, RawConfigEntry> =
        serde_json::from_str(trimmed).map_err(|err| Error::Parse {
            context: "configs-list JSON".to_string(),
            message: err.to_string(),
        })?;

    let mut profiles: Vec<ConfigProfile> = raw_map
        .into_iter()
        .map(|(path, raw)| {
            let fallback_name = path
                .rsplit('/')
                .next()
                .filter(|seg| !seg.is_empty())
                .unwrap_or(&path)
                .to_string();
            let name = raw
                .name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or(fallback_name);
            let last_used = normalize_optional_timestamp_str(raw.lastused);
            let last_used_tstamp = if last_used.is_some() {
                raw.lastused_tstamp.filter(|&ts| ts > 0)
            } else {
                None
            };
            let imported = normalize_optional_timestamp_str(raw.imported);
            let imported_tstamp = raw.imported_tstamp.filter(|&ts| ts > 0);

            ConfigProfile {
                id: ConfigId::new(path),
                name,
                imported,
                imported_tstamp,
                last_used,
                last_used_tstamp,
                use_count: raw.use_count,
                dco: raw.dco,
                valid: raw.valid,
                transfer_owner_session: raw.transfer_owner_session,
                tags: raw.tags,
                acl: raw.acl.map(Into::into),
            }
        })
        .collect();

    profiles.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(profiles)
}

#[derive(Default)]
struct RawSessionBlock {
    path: Option<String>,
    created: Option<String>,
    pid: Option<u32>,
    owner: Option<String>,
    device: Option<String>,
    config_name: Option<String>,
    connected_to: Option<String>,
    status: Option<String>,
}

impl RawSessionBlock {
    fn into_session(self) -> Option<Session> {
        let path = self.path?;
        let status = self.status.unwrap_or_else(|| "Unknown".to_string());
        let status_kind = classify_status_text(&status);
        let config_name = self.config_name.unwrap_or_else(|| {
            path.rsplit('/')
                .next()
                .filter(|seg| !seg.is_empty())
                .unwrap_or(&path)
                .to_string()
        });

        Some(Session {
            id: SessionId::new(path.clone()),
            config_name,
            created: self.created,
            pid: self.pid,
            owner: self.owner,
            device: self.device,
            connected_to: self.connected_to,
            status,
            status_kind,
        })
    }
}

fn is_separator_line(trimmed: &str) -> bool {
    trimmed.len() >= 10 && trimmed.bytes().all(|b| b == b'-')
}

fn split_secondary_field<'a>(rest: &'a str, key: &str) -> (&'a str, Option<&'a str>) {
    let bytes = rest.as_bytes();
    let key_bytes = key.as_bytes();
    if rest.len() <= key.len() {
        return (rest.trim(), None);
    }

    for (idx, _) in rest.match_indices(key) {
        if idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
            let left = rest[..idx].trim();
            let right = rest[idx + key_bytes.len()..].trim();
            return (left, (!right.is_empty()).then_some(right));
        }
    }

    (rest.trim(), None)
}

/// Parses `openvpn3 sessions-list` text output into sorted [`Session`] entries.
#[must_use]
pub fn parse_sessions_list(input: &str) -> Vec<Session> {
    let mut sessions = Vec::new();
    let mut current = RawSessionBlock::default();

    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_separator_line(trimmed) {
            if let Some(session) = std::mem::take(&mut current).into_session() {
                sessions.push(session);
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("Path:") {
            if current.path.is_some()
                && let Some(session) = std::mem::take(&mut current).into_session()
            {
                sessions.push(session);
            }
            let val = rest.trim();
            if !val.is_empty() {
                current.path = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Created:") {
            let (created, pid_str) = split_secondary_field(rest, "PID:");
            if !created.is_empty() {
                current.created = Some(created.to_string());
            }
            current.pid = pid_str.and_then(|s| s.parse::<u32>().ok());
        } else if let Some(rest) = trimmed.strip_prefix("Owner:") {
            let (owner, device) = split_secondary_field(rest, "Device:");
            if !owner.is_empty() {
                current.owner = Some(owner.to_string());
            }
            if let Some(dev) = device {
                current.device = Some(dev.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Config name:") {
            let val = rest.trim();
            if !val.is_empty() {
                current.config_name = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Connected to:") {
            let val = rest.trim();
            if !val.is_empty() {
                current.connected_to = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Status:") {
            let val = rest.trim();
            if !val.is_empty() {
                current.status = Some(val.to_string());
            }
        }
    }

    if let Some(session) = current.into_session() {
        sessions.push(session);
    }

    sessions.sort_by(|a, b| {
        a.config_name
            .to_lowercase()
            .cmp(&b.config_name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    sessions
}

/// Parses `openvpn3 session-stats --json` output into [`SessionStats`].
pub fn parse_session_stats_json(input: &str) -> Result<SessionStats> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Error::Parse {
            context: "session-stats JSON".to_string(),
            message: "empty output".to_string(),
        });
    }

    let raw: RawSessionStats = serde_json::from_str(trimmed).map_err(|err| Error::Parse {
        context: "session-stats JSON".to_string(),
        message: err.to_string(),
    })?;
    Ok(SessionStats::from(raw))
}

/// Wraps a raw log line from `openvpn3 log` with a classified [`LogLevel`].
#[must_use]
pub fn parse_log_line(line: &str) -> LogEntry {
    let upper = line.to_ascii_uppercase();
    let level = if upper.contains("[CRIT]")
        || upper.contains("[FATAL]")
        || upper.contains("[ERROR]")
        || upper.contains("ERROR:")
    {
        LogLevel::Error
    } else if upper.contains("[WARN]") || upper.contains("[WARNING]") || upper.contains("WARNING:")
    {
        LogLevel::Warn
    } else if upper.contains("[STATUS]") {
        LogLevel::Status
    } else if upper.contains("[INFO]") {
        LogLevel::Info
    } else if upper.contains("[VERB") || upper.contains("[DEBUG]") {
        LogLevel::Debug
    } else {
        LogLevel::Plain
    };

    LogEntry {
        raw: line.to_string(),
        level,
    }
}

/// Extracts the primary version string from `openvpn3 version` output.
#[must_use]
pub fn parse_version_output(input: &str) -> String {
    input
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("openvpn3")
        .to_string()
}

/// Extracts the CLI version line and optional `OpenVPN core` line from `openvpn3 version` output.
#[must_use]
pub fn parse_version_details(stdout: &str) -> (String, Option<String>) {
    let mut lines = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let client_version = lines.next().unwrap_or_default().to_string();
    let core_line = if client_version.contains("OpenVPN core") {
        Some(client_version.clone())
    } else {
        lines
            .find(|line| line.contains("OpenVPN core"))
            .map(str::to_string)
    };
    (client_version, core_line)
}

/// Parses the D-Bus configuration path printed by `openvpn3 config-import`.
pub fn parse_config_import_output(input: &str) -> Result<String> {
    const DBUS_PREFIX: &str = "/net/openvpn/v3/configuration/";

    for line in input.lines() {
        if let Some(idx) = line.find(DBUS_PREFIX) {
            let candidate = line[idx..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ';', ':']);
            if let Some(suffix) = candidate.strip_prefix(DBUS_PREFIX)
                && !suffix.is_empty()
            {
                return Ok(candidate.to_string());
            }
        }
    }

    for line in input.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("configuration path:") {
            let rest = line[idx + "configuration path:".len()..]
                .trim()
                .trim_end_matches(['.', ',', ';', ':']);
            if !rest.is_empty() && !rest.chars().any(char::is_whitespace) {
                return Ok(rest.to_string());
            }
        }
    }

    Err(Error::Parse {
        context: "config-import output".to_string(),
        message: if input.trim().is_empty() {
            "empty output".to_string()
        } else {
            format!(
                "missing configuration D-Bus path in output `{}`",
                input.trim()
            )
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CONFIGS_JSON: &str = r#"{
	"/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d" : 
	{
		"acl" : 
		{
			"locked_down" : false,
			"owner" : "babananick",
			"public_access" : false
		},
		"dco" : false,
		"imported" : "2026-12-04 14:49:49",
		"imported_tstamp" : 1796384989,
		"lastused" : "2026-12-04 14:49:59",
		"lastused_tstamp" : 1796384999,
		"name" : "RackNerd",
		"transfer_owner_session" : false,
		"use_count" : 1,
		"valid" : true
	}
}"#;

    const SAMPLE_SESSIONS_TEXT: &str = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/97bb5d82s8f33s4d1as878as6ca97920cc73
     Created: 2026-12-04 14:49:59                       PID: 241999
       Owner: babananick                             Device: tun0
 Config name: RackNerd
Connected to: udp:142.11.255.34:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------";

    const SAMPLE_STATS_JSON: &str = r#"{
	"BYTES_IN" : 1779684398,
	"BYTES_OUT" : 1435793632,
	"KEEPALIVE_TIMEOUT" : 2,
	"N_RECONNECT" : 2,
	"PACKETS_IN" : 2338121,
	"PACKETS_OUT" : 2470929,
	"TUN_BYTES_IN" : 1366602049,
	"TUN_BYTES_OUT" : 1714162243,
	"TUN_PACKETS_IN" : 2470786,
	"TUN_PACKETS_OUT" : 2337983
}"#;

    #[test]
    fn parses_real_configs_json_fixture() {
        let configs = parse_configs_json(SAMPLE_CONFIGS_JSON).expect("sample configs parse");
        assert_eq!(configs.len(), 1);
        let cfg = &configs[0];
        assert_eq!(
            cfg.id.as_str(),
            "/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d"
        );
        assert_eq!(cfg.name, "RackNerd");
        assert_eq!(cfg.imported.as_deref(), Some("2026-12-04 14:49:49"));
        assert_eq!(cfg.last_used.as_deref(), Some("2026-12-04 14:49:59"));
        assert_eq!(cfg.use_count, 1);
        assert!(!cfg.dco);
        assert!(cfg.valid);
        let acl = cfg.acl.as_ref().expect("acl present");
        assert_eq!(acl.owner, "babananick");
        assert!(!acl.locked_down);
    }

    #[test]
    fn parses_empty_configs_variants() {
        assert_eq!(
            parse_configs_json("").expect("empty"),
            Vec::<ConfigProfile>::new()
        );
        assert_eq!(
            parse_configs_json("{}").expect("empty object"),
            Vec::<ConfigProfile>::new()
        );
        assert_eq!(
            parse_configs_json("No configurations available").expect("text fallback"),
            Vec::<ConfigProfile>::new()
        );
    }

    #[test]
    fn parses_configs_sorted_and_normalizes_never_lastused() {
        let raw = r#"{
            "/net/openvpn/v3/configuration/b": { "name": "zeta", "lastused": "(never)", "lastused_tstamp": 0, "tags": ["corp"] },
            "/net/openvpn/v3/configuration/a": { "name": "Alpha", "lastused": "", "dco": true }
        }"#;
        let configs = parse_configs_json(raw).expect("parses multiple configs");
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].name, "Alpha");
        assert!(configs[0].dco);
        assert_eq!(configs[0].last_used, None);
        assert_eq!(configs[1].name, "zeta");
        assert_eq!(configs[1].last_used, None);
        assert_eq!(configs[1].last_used_tstamp, None);
        assert_eq!(configs[1].tags, vec!["corp".to_string()]);
    }

    #[test]
    fn parses_real_sessions_list_fixture() {
        let sessions = parse_sessions_list(SAMPLE_SESSIONS_TEXT);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(
            s.id.as_str(),
            "/net/openvpn/v3/sessions/97bb5d82s8f33s4d1as878as6ca97920cc73"
        );
        assert_eq!(s.created.as_deref(), Some("2026-12-04 14:49:59"));
        assert_eq!(s.pid, Some(241_999));
        assert_eq!(s.owner.as_deref(), Some("babananick"));
        assert_eq!(s.device.as_deref(), Some("tun0"));
        assert_eq!(s.config_name, "RackNerd");
        assert_eq!(s.connected_to.as_deref(), Some("udp:142.11.255.34:1194"));
        assert_eq!(s.status, "Connection, Client connected");
        assert_eq!(s.status_kind, SessionStatusKind::Connected);
    }

    #[test]
    fn parses_multiple_and_partial_sessions() {
        let text = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s2
     Created: 2026-12-05 10:00:00
       Owner: alice
 Config name: WorkVPN (Configuration deleted)
      Status: Connection, Client paused
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s1
     Created: 2026-12-05 11:00:00                       PID: 42
       Owner: alice                                  Device: tun1
 Config name: AlphaVPN
Connected to: tcp:10.0.0.1:443
      Status: Web authentication required
-----------------------------------------------------------------------------";
        let sessions = parse_sessions_list(text);
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].config_name, "AlphaVPN");
        assert_eq!(sessions[0].pid, Some(42));
        assert_eq!(sessions[0].device.as_deref(), Some("tun1"));
        assert_eq!(sessions[0].status_kind, SessionStatusKind::AuthRequired);

        assert_eq!(sessions[1].config_name, "WorkVPN (Configuration deleted)");
        assert_eq!(sessions[1].pid, None);
        assert_eq!(sessions[1].device, None);
        assert_eq!(sessions[1].connected_to, None);
        assert_eq!(sessions[1].status_kind, SessionStatusKind::Paused);
    }

    #[test]
    fn parses_no_sessions_available() {
        assert_eq!(
            parse_sessions_list("No sessions available\n"),
            Vec::<Session>::new()
        );
        assert_eq!(parse_sessions_list(""), Vec::<Session>::new());
    }

    #[test]
    fn parses_real_session_stats_fixture() {
        let stats = parse_session_stats_json(SAMPLE_STATS_JSON).expect("stats parse");
        assert_eq!(stats.bytes_in, 1_779_684_398);
        assert_eq!(stats.bytes_out, 1_435_793_632);
        assert_eq!(stats.tun_bytes_in, 1_366_602_049);
        assert_eq!(stats.tun_bytes_out, 1_714_162_243);
        assert_eq!(stats.packets_in, 2_338_121);
        assert_eq!(stats.packets_out, 2_470_929);
        assert_eq!(stats.tun_packets_in, 2_470_786);
        assert_eq!(stats.tun_packets_out, 2_337_983);
        assert_eq!(stats.keepalive_timeout, 2);
        assert_eq!(stats.n_reconnect, 2);
    }

    #[test]
    fn preserves_additional_session_stats_values() {
        let stats = parse_session_stats_json(
            r#"{
                "BYTES_IN": 4096,
                "EXTRA_DECIMAL": 1.2345678901234567890123456789,
                "EXTRA_LARGE_INT": 9007199254740993,
                "EXTRA_NESTED": {"attempts": [1, null, false]},
                "EXTRA_NULL": null
            }"#,
        )
        .expect("additional stats parse");

        assert_eq!(stats.bytes_in, 4096);
        assert_eq!(
            stats.extra.get("EXTRA_DECIMAL").map(String::as_str),
            Some("1.2345678901234567890123456789")
        );
        assert_eq!(
            stats.extra.get("EXTRA_LARGE_INT").map(String::as_str),
            Some("9007199254740993")
        );
        assert_eq!(
            stats.extra.get("EXTRA_NESTED").map(String::as_str),
            Some(r#"{"attempts":[1,null,false]}"#)
        );
        assert_eq!(
            stats.extra.get("EXTRA_NULL").map(String::as_str),
            Some("null")
        );
    }

    #[test]
    fn classifies_log_lines_and_version_output() {
        assert_eq!(
            parse_log_line("2026-12-05 [STATUS] Connected").level,
            LogLevel::Status
        );
        assert_eq!(
            parse_log_line("2026-12-05 [ERROR] Auth failed").level,
            LogLevel::Error
        );
        assert_eq!(
            parse_log_line("2026-12-05 [WARN] Retrying").level,
            LogLevel::Warn
        );
        assert_eq!(
            parse_log_line("2026-12-05 [INFO] DNS set").level,
            LogLevel::Info
        );
        assert_eq!(
            parse_log_line("2026-12-05 [VERB 2] Packet").level,
            LogLevel::Debug
        );
        assert_eq!(
            parse_log_line("Attaching to session /net/openvpn/v3/sessions/abc").level,
            LogLevel::Plain
        );
        assert_eq!(
            parse_version_output("OpenVPN3/Linux v27.1 (openvpn3)\nOpenVPN core 3.11.7\n"),
            "OpenVPN3/Linux v27.1 (openvpn3)"
        );
    }

    #[test]
    fn parses_version_details_variants() {
        assert_eq!(
            parse_version_details(
                "OpenVPN3/Linux v27.1 (openvpn3)\nOpenVPN core 3.11.7 linux x86_64 64-bit\n"
            ),
            (
                "OpenVPN3/Linux v27.1 (openvpn3)".to_string(),
                Some("OpenVPN core 3.11.7 linux x86_64 64-bit".to_string())
            )
        );
        assert_eq!(
            parse_version_details("OpenVPN core 3.11.7 linux x86_64 64-bit\n"),
            (
                "OpenVPN core 3.11.7 linux x86_64 64-bit".to_string(),
                Some("OpenVPN core 3.11.7 linux x86_64 64-bit".to_string())
            )
        );
        assert_eq!(
            parse_version_details("OpenVPN3/Linux v27.1 (openvpn3)\n"),
            ("OpenVPN3/Linux v27.1 (openvpn3)".to_string(), None)
        );
        assert_eq!(parse_version_details("   \n\n"), (String::new(), None));
    }

    #[test]
    fn parses_config_import_output_variants() {
        assert_eq!(
            parse_config_import_output(
                "Configuration imported.  Configuration path: /net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d\n"
            )
            .expect("standard import line"),
            "/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d"
        );

        assert_eq!(
            parse_config_import_output(
                "Importing profile...\n    Configuration path: /net/openvpn/v3/configuration/abc123.\n"
            )
            .expect("indented import line"),
            "/net/openvpn/v3/configuration/abc123"
        );

        assert_eq!(
            parse_config_import_output("/net/openvpn/v3/configuration/bare_id")
                .expect("bare dbus path"),
            "/net/openvpn/v3/configuration/bare_id"
        );

        assert!(matches!(
            parse_config_import_output(""),
            Err(Error::Parse { .. })
        ));
        assert!(matches!(
            parse_config_import_output("Configuration failed"),
            Err(Error::Parse { .. })
        ));
    }
}

use operettui_backend_openvpn3::cli_backend::is_unsupported_flag_error;
use operettui_backend_openvpn3::error::Error as ProcessError;
use operettui_backend_openvpn3::parser::{
    parse_config_import_output, parse_configs_json, parse_configs_text, parse_help_flags,
    parse_log_line, parse_session_stats_json, parse_session_stats_text, parse_sessions_list,
    parse_version_details,
};
use operettui_core::domain::{LogLevel, SessionStatusKind};
use operettui_core::error::Error;

const V27_2_VERSION: &str = include_str!("fixtures/v27_2/version.txt");
const V27_2_CONFIGS_JSON: &str = include_str!("fixtures/v27_2/configs_list.json");
const V27_2_CONFIGS_VERBOSE: &str = include_str!("fixtures/v27_2/configs_list_verbose.txt");
const V27_2_SESSIONS: &str = include_str!("fixtures/v27_2/sessions_list.txt");
const V27_2_STATS_JSON: &str = include_str!("fixtures/v27_2/session_stats.json");
const V27_2_STATS_TEXT: &str = include_str!("fixtures/v27_2/session_stats.txt");
const V27_2_IMPORT: &str = include_str!("fixtures/v27_2/config_import.txt");
const V27_2_HELP_CONFIGS: &str = include_str!("fixtures/v27_2/help_configs_list.txt");
const V27_2_HELP_STATS: &str = include_str!("fixtures/v27_2/help_session_stats.txt");
const V27_2_HELP_IMPORT: &str = include_str!("fixtures/v27_2/help_config_import.txt");
const V27_2_HELP_MANAGE: &str = include_str!("fixtures/v27_2/help_config_manage.txt");
const V27_2_HELP_REMOVE: &str = include_str!("fixtures/v27_2/help_config_remove.txt");
const V27_2_HELP_SESSION_MANAGE: &str = include_str!("fixtures/v27_2/help_session_manage.txt");
const V27_2_LOG_STREAM: &str = include_str!("fixtures/v27_2/log_stream.txt");
const V27_2_HELP_LOG: &str = include_str!("fixtures/v27_2/help_log.txt");

const V21_VERSION: &str = include_str!("fixtures/v21/version.txt");
const V21_CONFIGS_JSON: &str = include_str!("fixtures/v21/configs_list.json");
const V21_SESSIONS: &str = include_str!("fixtures/v21/sessions_list.txt");
const V21_HELP_CONFIGS: &str = include_str!("fixtures/v21/help_configs_list.txt");
const V21_HELP_IMPORT: &str = include_str!("fixtures/v21/help_config_import.txt");

const V20_VERSION: &str = include_str!("fixtures/v20/version.txt");
const V20_CONFIGS_TEXT: &str = include_str!("fixtures/v20/configs_list_text.txt");
const V20_CONFIGS_JSON_ERR: &str = include_str!("fixtures/v20/configs_list_json_err.txt");
const V20_SESSIONS: &str = include_str!("fixtures/v20/sessions_list.txt");
const V20_STATS_TEXT: &str = include_str!("fixtures/v20/session_stats.txt");
const V20_STATS_JSON_ERR: &str = include_str!("fixtures/v20/session_stats_json_err.txt");
const V20_HELP_CONFIGS: &str = include_str!("fixtures/v20/help_configs_list.txt");
const V20_HELP_STATS: &str = include_str!("fixtures/v20/help_session_stats.txt");
const V20_HELP_IMPORT: &str = include_str!("fixtures/v20/help_config_import.txt");
const V20_HELP_MANAGE_NO_RENAME: &str =
    include_str!("fixtures/v20/help_config_manage_no_rename.txt");

#[test]
fn parses_v27_2_fixtures_accurately() {
    let (cli, core) = parse_version_details(V27_2_VERSION);
    assert_eq!(cli, "OpenVPN3/Linux v27.2 (openvpn3)");
    assert_eq!(
        core.as_deref(),
        Some("OpenVPN core 3.11.8 linux x86_64 64-bit")
    );

    let configs = parse_configs_json(V27_2_CONFIGS_JSON).expect("v27.2 configs json");
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].name, "ExampleVPN");
    assert_eq!(configs[0].tags, vec!["work", "eu"]);
    assert!(configs[0].valid);
    assert_eq!(configs[0].use_count, 12);
    assert_eq!(
        configs[0].acl.as_ref().and_then(|a| a.locked_down),
        Some(false)
    );
    assert_eq!(
        configs[0].acl.as_ref().and_then(|a| a.public_access),
        Some(false)
    );

    let verbose = parse_configs_text(V27_2_CONFIGS_VERBOSE).expect("v27.2 verbose text");
    assert_eq!(verbose.len(), 2);
    assert_eq!(verbose[0].name, "ExampleVPN");
    assert!(verbose[0].valid);
    assert_eq!(verbose[0].tags, Vec::<String>::new());
    assert_eq!(verbose[0].last_used.as_deref(), Some("2026-12-18 22:19:15"));
    assert_eq!(
        verbose[0].acl.as_ref().map(|a| a.owner.as_str()),
        Some("alice")
    );
    assert_eq!(verbose[0].acl.as_ref().and_then(|a| a.locked_down), None);
    assert_eq!(verbose[0].acl.as_ref().and_then(|a| a.public_access), None);
    assert_eq!(verbose[1].name, "Office EU Gateway");
    assert!(!verbose[1].valid);
    assert_eq!(verbose[1].last_used, None);
    assert_eq!(verbose[1].use_count, 0);
    assert_eq!(
        verbose[1].tags,
        vec![
            "corporate-primary",
            "europe-west",
            "split-tunnel-enabled",
            "always-on-client"
        ]
    );

    let sessions = parse_sessions_list(V27_2_SESSIONS);
    assert_eq!(sessions.len(), 3);
    assert_eq!(
        sessions[0].config_name,
        "DeletedProfile  (Config not available)"
    );
    assert_eq!(sessions[0].lookup_names, vec!["DeletedProfile"]);
    assert_eq!(sessions[0].pid, None);
    assert_eq!(sessions[0].device, None);
    assert_eq!(sessions[0].connected_to, None);
    assert_eq!(sessions[0].status_kind, SessionStatusKind::AuthRequired);

    assert_eq!(sessions[1].config_name, "ExampleVPN");
    assert_eq!(sessions[1].lookup_names, Vec::<String>::new());
    assert_eq!(sessions[1].pid, Some(26789));
    assert_eq!(sessions[1].owner.as_deref(), Some("alice"));
    assert_eq!(sessions[1].device.as_deref(), Some("tun0"));
    assert_eq!(
        sessions[1].connected_to.as_deref(),
        Some("udp:198.51.100.10:1194")
    );

    assert_eq!(sessions[2].config_name, "OldName  (Current name: NewName)");
    assert_eq!(sessions[2].lookup_names, vec!["NewName", "OldName"]);
    assert_eq!(sessions[2].owner, None);
    assert_eq!(sessions[2].device, None);
    assert_eq!(sessions[2].pid, None);
    assert_eq!(
        sessions[2].connected_to.as_deref(),
        Some("udp:[2001:db8::1]")
    );
    assert_eq!(sessions[2].status_kind, SessionStatusKind::Paused);

    let stats_json = parse_session_stats_json(V27_2_STATS_JSON).expect("v27.2 stats json");
    let stats_text = parse_session_stats_text(V27_2_STATS_TEXT).expect("v27.2 stats text");
    assert_eq!(stats_json, stats_text);
    assert_eq!(stats_json.bytes_in, 20_507_454_516);
    assert_eq!(
        stats_json.extra.get("BUFFER_ERROR").map(String::as_str),
        Some("256")
    );
    assert_eq!(
        stats_json.extra.get("N_PAUSE").map(String::as_str),
        Some("1")
    );

    assert_eq!(
        parse_config_import_output(V27_2_IMPORT).expect("v27.2 config-import"),
        "/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d"
    );

    let log_levels: Vec<LogLevel> = V27_2_LOG_STREAM
        .lines()
        .map(|line| parse_log_line(line).level)
        .collect();
    assert_eq!(
        log_levels,
        vec![
            LogLevel::Plain,
            LogLevel::Status,
            LogLevel::Info,
            LogLevel::Info,
            LogLevel::Debug,
            LogLevel::Debug,
            LogLevel::Debug,
            LogLevel::Warn,
            LogLevel::Error,
            LogLevel::Error,
            LogLevel::Error,
            LogLevel::Error,
        ]
    );
}

#[test]
fn parses_v21_and_v20_fixtures_accurately() {
    let (v21_cli, v21_core) = parse_version_details(V21_VERSION);
    assert_eq!(v21_cli, "OpenVPN3/Linux v21 (openvpn3)");
    assert_eq!(
        v21_core.as_deref(),
        Some("OpenVPN core 3.8.2 linux x86_64 64-bit")
    );
    let v21_configs = parse_configs_json(V21_CONFIGS_JSON).expect("v21 configs json");
    assert_eq!(v21_configs.len(), 1);
    assert!(v21_configs[0].valid);
    assert_eq!(v21_configs[0].last_used, None);
    let v21_sessions = parse_sessions_list(V21_SESSIONS);
    assert_eq!(v21_sessions.len(), 1);
    assert_eq!(
        v21_sessions[0].connected_to.as_deref(),
        Some("198.51.100.20:1194 (udp)")
    );

    let (v20_cli, _) = parse_version_details(V20_VERSION);
    assert_eq!(v20_cli, "OpenVPN3/Linux v20 (openvpn3)");
    let v20_configs = parse_configs_text(V20_CONFIGS_TEXT).expect("v20 configs text");
    assert_eq!(v20_configs.len(), 2);
    assert_eq!(v20_configs[0].name, "Legacy Office VPN");
    assert_eq!(
        v20_configs[0].imported.as_deref(),
        Some("Wed Dec  4 14:49:49 2024")
    );
    assert_eq!(
        v20_configs[0].last_used.as_deref(),
        Some("Thu Dec  5 08:15:00 2024")
    );
    assert_eq!(v20_configs[0].use_count, 5);
    assert_eq!(
        v20_configs[0].acl.as_ref().map(|a| a.owner.as_str()),
        Some("alice")
    );
    assert_eq!(
        v20_configs[0].acl.as_ref().and_then(|a| a.locked_down),
        None
    );
    assert_eq!(
        v20_configs[0].acl.as_ref().and_then(|a| a.public_access),
        None
    );
    assert_eq!(v20_configs[1].name, "Unused Profile");
    assert_eq!(
        v20_configs[1].imported.as_deref(),
        Some("Mon Jan  6 09:00:00 2025")
    );
    assert_eq!(v20_configs[1].last_used, None);
    assert_eq!(v20_configs[1].use_count, 0);

    let v20_sessions = parse_sessions_list(V20_SESSIONS);
    assert_eq!(v20_sessions.len(), 1);
    assert_eq!(
        v20_sessions[0].connected_to.as_deref(),
        Some("198.51.100.30:1194 (udp)")
    );

    let v20_stats = parse_session_stats_text(V20_STATS_TEXT).expect("v20 stats text");
    assert_eq!(v20_stats.bytes_in, 102_400);
    assert_eq!(v20_stats.n_reconnect, 3);
    assert_eq!(
        v20_stats.extra.get("CUSTOM_COUNTER").map(String::as_str),
        Some("7")
    );

    assert!(matches!(
        parse_configs_text("not a configs table"),
        Err(Error::Parse { .. })
    ));
    assert!(matches!(
        parse_session_stats_text("D-Bus permission denied"),
        Err(Error::Parse { .. })
    ));
}

#[test]
fn parses_help_flags_and_classifies_unsupported_errors() {
    let v27_configs = parse_help_flags(V27_2_HELP_CONFIGS).expect("v27.2 configs help");
    assert!(v27_configs.contains("json"));
    assert!(v27_configs.contains("filter-config"));

    let v27_stats = parse_help_flags(V27_2_HELP_STATS).expect("v27.2 stats help");
    assert!(v27_stats.contains("json"));
    assert!(v27_stats.contains("session-path"));

    let v27_import = parse_help_flags(V27_2_HELP_IMPORT).expect("v27.2 import help");
    assert!(v27_import.contains("tag"));
    assert!(v27_import.contains("config"));

    let v27_manage = parse_help_flags(V27_2_HELP_MANAGE).expect("v27.2 manage help");
    assert!(v27_manage.contains("rename"));

    let v27_remove = parse_help_flags(V27_2_HELP_REMOVE).expect("v27.2 remove help");
    assert!(v27_remove.contains("path"));

    let v27_sess_manage =
        parse_help_flags(V27_2_HELP_SESSION_MANAGE).expect("v27.2 session-manage help");
    assert!(v27_sess_manage.contains("pause"));
    assert!(v27_sess_manage.contains("resume"));
    assert!(v27_sess_manage.contains("restart"));
    assert!(v27_sess_manage.contains("log-level"));

    let v27_log = parse_help_flags(V27_2_HELP_LOG).expect("v27.2 log help");
    assert!(v27_log.contains("session-path"));

    let v21_configs = parse_help_flags(V21_HELP_CONFIGS).expect("v21 configs help");
    assert!(v21_configs.contains("json"));
    let v21_import = parse_help_flags(V21_HELP_IMPORT).expect("v21 import help");
    assert!(v21_import.contains("tag"));

    let v20_configs = parse_help_flags(V20_HELP_CONFIGS).expect("v20 configs help");
    assert!(!v20_configs.contains("json"));
    let v20_stats = parse_help_flags(V20_HELP_STATS).expect("v20 stats help");
    assert!(v20_stats.contains("path"));
    assert!(!v20_stats.contains("json"));
    let v20_import = parse_help_flags(V20_HELP_IMPORT).expect("v20 import help");
    assert!(!v20_import.contains("tag"));
    let v20_manage = parse_help_flags(V20_HELP_MANAGE_NO_RENAME).expect("v20 manage help");
    assert!(!v20_manage.contains("rename"));

    assert_eq!(parse_help_flags("minimal fake script output"), None);

    let json_err = ProcessError::CommandFailed {
        command: "openvpn3 configs-list --json".to_string(),
        code: Some(8),
        message: V20_CONFIGS_JSON_ERR.trim().to_string(),
    };
    assert!(is_unsupported_flag_error(&json_err, "json"));
    assert!(!is_unsupported_flag_error(&json_err, "tag"));

    let stats_err = ProcessError::CommandFailed {
        command: "openvpn3 session-stats --json".to_string(),
        code: Some(8),
        message: V20_STATS_JSON_ERR.trim().to_string(),
    };
    assert!(is_unsupported_flag_error(&stats_err, "json"));

    let perm_err = ProcessError::CommandFailed {
        command: "openvpn3 configs-list --json".to_string(),
        code: Some(1),
        message: "Access denied for --json caller on D-Bus".to_string(),
    };
    assert!(!is_unsupported_flag_error(&perm_err, "json"));
    assert!(!is_unsupported_flag_error(
        &ProcessError::BinaryNotFound {
            binary: "openvpn3".to_string()
        },
        "json"
    ));

    for msg in [
        "unknown option '--json.output'",
        "unknown option --json.output",
        "unknown option '--json,output'",
        "unknown option --json,output",
        "unknown option '--json-output'",
        "unknown option '--json_format'",
        "unknown option '--foo' (try '--json')",
        "usage: openvpn3 configs-list [--json]\nunknown option '--foo'",
    ] {
        let err = ProcessError::CommandFailed {
            command: "openvpn3 configs-list --json".to_string(),
            code: Some(8),
            message: msg.to_string(),
        };
        assert!(
            !is_unsupported_flag_error(&err, "json"),
            "expected false for: {msg}"
        );
    }

    for (msg, flag) in [
        ("unrecognized option '--json'", "json"),
        ("unknown option: --json", "json"),
        ("invalid option \"--tag\"", "tag"),
        ("unrecognized option ‘--rename’", "rename"),
    ] {
        let err = ProcessError::CommandFailed {
            command: "openvpn3".to_string(),
            code: Some(8),
            message: msg.to_string(),
        };
        assert!(
            is_unsupported_flag_error(&err, flag),
            "expected true for: {msg}"
        );
    }
}

#[cfg(unix)]
mod adapter_tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command as StdCommand;
    use std::sync::atomic::{AtomicU64, Ordering};

    use operettui_backend_openvpn3::cli_backend::CliBackend;
    use operettui_core::backend::VpnBackend;
    use operettui_core::domain::{ConfigId, ImportConfigRequest, SessionId};
    use operettui_core::error::Error;

    use super::*;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "operettui_vcompat_{prefix}_{}_{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let src = dir.join(format!("{name}.src"));
        let dst = dir.join(name);
        fs::write(&src, body).expect("write script");
        let status = StdCommand::new("install")
            .args([
                "-m",
                "0755",
                src.to_str().expect("utf8"),
                dst.to_str().expect("utf8"),
            ])
            .status()
            .expect("install script");
        assert!(status.success());
        let _ = fs::remove_file(&src);
        dst
    }

    #[tokio::test]
    async fn v20_probe_read_fallback_caching_and_no_mutation_replay() {
        let dir = TempDir::new("v20");
        let log = dir.path().join("inv.log");
        let ovpn = dir.path().join("client.ovpn");
        fs::write(&ovpn, "client\n").expect("write ovpn");
        let script = write_script(
            dir.path(),
            "fake_v20",
            &format!(
                r#"#!/bin/sh
set -eu
echo "$*" >> "{inv}"
cmd="${{1:-}}"
arg2="${{2:-}}"
if [ "$arg2" = "--help" ]; then
  case "$cmd" in
    configs-list) cat <<'EOF'
{h_configs}
EOF
      exit 0 ;;
    config-import) cat <<'EOF'
{h_import}
EOF
      exit 0 ;;
    config-manage) cat <<'EOF'
{h_manage}
EOF
      exit 0 ;;
    session-stats) cat <<'EOF'
{h_stats}
EOF
      exit 0 ;;
    config-remove) cat <<'EOF'
{h_remove}
EOF
      exit 0 ;;
    session-manage) cat <<'EOF'
{h_sess_manage}
EOF
      exit 0 ;;
    log) cat <<'EOF'
{h_log}
EOF
      exit 0 ;;
  esac
fi
case "$cmd" in
  version)
    cat <<'EOF'
{version}
EOF
    ;;
  configs-list)
    if [ "$arg2" = "--json" ]; then
      echo "openvpn3/configs-list: unrecognized option '--json'" >&2
      exit 8
    fi
    cat <<'EOF'
{configs_text}
EOF
    ;;
  sessions-list)
    cat <<'EOF'
{sessions_text}
EOF
    ;;
  session-stats)
    if [ "$arg2" = "--json" ]; then
      echo "openvpn3/session-stats: unrecognized option '--json'" >&2
      exit 8
    fi
    cat <<'EOF'
{stats_text}
EOF
    ;;
  config-import)
    case "$*" in
      *--tag*)
        echo "openvpn3/config-import: unrecognized option '--tag'" >&2
        exit 8
        ;;
    esac
    echo "Configuration imported.  Configuration path: /net/openvpn/v3/configuration/new"
    ;;
  config-manage)
    case "$*" in
      *--rename*)
        echo "openvpn3/config-manage: unrecognized option '--rename'" >&2
        exit 8
        ;;
    esac
    echo "ok"
    ;;
  *)
    exit 2
    ;;
esac
"#,
                inv = log.display(),
                h_configs = V20_HELP_CONFIGS,
                h_import = V20_HELP_IMPORT,
                h_manage = V20_HELP_MANAGE_NO_RENAME,
                h_stats = V20_HELP_STATS,
                h_remove = V27_2_HELP_REMOVE,
                h_sess_manage = V27_2_HELP_SESSION_MANAGE,
                h_log = V27_2_HELP_LOG,
                version = V20_VERSION,
                configs_text = V20_CONFIGS_TEXT,
                sessions_text = V20_SESSIONS,
                stats_text = V20_STATS_TEXT,
            ),
        );

        // Fresh backend (before probe) discovers fallback at runtime and caches it.
        let unprobed = CliBackend::new(&script);
        let configs1 = unprobed.list_configs().await.expect("fallback configs 1");
        assert_eq!(configs1.len(), 2);
        let configs2 = unprobed.list_configs().await.expect("cached configs 2");
        assert_eq!(configs2.len(), 2);
        let stats1 = unprobed
            .session_stats(&SessionId::new("ses1"))
            .await
            .expect("fallback stats 1");
        assert_eq!(stats1.bytes_in, 102_400);
        let stats2 = unprobed
            .session_stats(&SessionId::new("ses1"))
            .await
            .expect("cached stats 2");
        assert_eq!(stats2.bytes_in, 102_400);

        let recorded = fs::read_to_string(&log).expect("read log");
        assert_eq!(
            recorded
                .lines()
                .filter(|l| *l == "configs-list --json")
                .count(),
            1
        );
        assert_eq!(
            recorded
                .lines()
                .filter(|l| l.starts_with("session-stats --json"))
                .count(),
            1
        );

        // Unsupported mutations run ONCE and never replay without --tag/--rename.
        fs::write(&log, "").expect("clear log");
        let import_err = unprobed
            .import_config(&ImportConfigRequest {
                file_path: ovpn.clone(),
                name: Some("Corp".to_string()),
                persistent: true,
                tags: vec!["corp".to_string()],
            })
            .await
            .expect_err("tagged import unsupported");
        assert!(matches!(
            import_err,
            Error::UnsupportedOperation { ref operation } if operation == "config-import --tag"
        ));
        let rename_err = unprobed
            .rename_config(&ConfigId::new("/net/openvpn/v3/configuration/a"), "Renamed")
            .await
            .expect_err("rename unsupported");
        assert!(matches!(
            rename_err,
            Error::UnsupportedOperation { ref operation } if operation == "config-rename"
        ));
        let mutation_log = fs::read_to_string(&log).expect("read mutation log");
        assert_eq!(
            mutation_log
                .lines()
                .filter(|l| l.starts_with("config-import"))
                .count(),
            1
        );
        assert_eq!(
            mutation_log
                .lines()
                .filter(|l| l.starts_with("config-manage"))
                .count(),
            1
        );

        // probe() detects distinct capabilities even when D-Bus sessions-list fails.
        let probed = CliBackend::new(&script);
        let probe = probed.probe().await;
        assert!(probe.installed);
        assert!(!probe.capabilities.import_tags);
        assert!(!probe.capabilities.manage_config);
        assert!(!probe.capabilities.log_history);
        assert!(probe.capabilities.import_config);
        assert!(probe.capabilities.session_stats);
        assert!(probe.capabilities.live_logs);

        fs::write(&log, "").expect("clear log");
        let probed_stats = probed
            .session_stats(&SessionId::new("ses1"))
            .await
            .expect("probed v20 stats");
        assert_eq!(probed_stats.bytes_in, 102_400);
        let probed_log = fs::read_to_string(&log).expect("read probed log");
        assert_eq!(
            probed_log
                .lines()
                .filter(|l| l.starts_with("session-stats --json"))
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn permission_and_parse_errors_never_fall_back() {
        let dir = TempDir::new("no_fallback");
        let log = dir.path().join("inv.log");
        let script = write_script(
            dir.path(),
            "fake_err",
            &format!(
                r#"#!/bin/sh
set -eu
echo "$*" >> "{inv}"
case "${{1:-}}" in
  configs-list)
    echo "Permission denied on D-Bus" >&2
    exit 1
    ;;
  session-stats)
    echo "{{not valid json"
    ;;
esac
"#,
                inv = log.display()
            ),
        );

        let backend = CliBackend::new(&script);
        let cfg_err = backend.list_configs().await.expect_err("perm err");
        assert!(matches!(cfg_err, Error::BackendFailure { .. }));
        let stats_err = backend
            .session_stats(&SessionId::new("ses1"))
            .await
            .expect_err("parse err");
        assert!(matches!(stats_err, Error::Parse { .. }));

        let recorded = fs::read_to_string(&log).expect("read log");
        assert_eq!(recorded.lines().count(), 2);
    }

    #[tokio::test]
    async fn probe_reports_distinct_capabilities_when_dbus_unavailable() {
        let dir = TempDir::new("dbus_down");
        let script = write_script(
            dir.path(),
            "fake_v27_no_dbus",
            &format!(
                r#"#!/bin/sh
set -eu
cmd="${{1:-}}"
arg2="${{2:-}}"
if [ "$arg2" = "--help" ]; then
  case "$cmd" in
    configs-list) cat <<'EOF'
{V27_2_HELP_CONFIGS}
EOF
      exit 0 ;;
    config-import) cat <<'EOF'
{V27_2_HELP_IMPORT}
EOF
      exit 0 ;;
    config-manage) cat <<'EOF'
{V27_2_HELP_MANAGE}
EOF
      exit 0 ;;
    session-stats) cat <<'EOF'
{V27_2_HELP_STATS}
EOF
      exit 0 ;;
    config-remove) cat <<'EOF'
{V27_2_HELP_REMOVE}
EOF
      exit 0 ;;
    session-manage) cat <<'EOF'
{V27_2_HELP_SESSION_MANAGE}
EOF
      exit 0 ;;
    log) cat <<'EOF'
{V27_2_HELP_LOG}
EOF
      exit 0 ;;
  esac
fi
case "$cmd" in
  version) cat <<'EOF'
{V27_2_VERSION}
EOF
    ;;
  sessions-list)
    echo "D-Bus service unavailable" >&2
    exit 1
    ;;
esac
"#,
            ),
        );

        let probe = CliBackend::new(&script).probe().await;
        assert!(probe.installed);
        assert!(!probe.runtime_ready);
        assert!(probe.readiness_error.is_some());
        assert!(probe.capabilities.import_tags);
        assert!(probe.capabilities.manage_config);
        assert!(probe.capabilities.live_logs);
        assert!(!probe.capabilities.log_history);
    }

    #[tokio::test]
    async fn does_not_fallback_or_cache_when_rejected_option_only_shares_prefix() {
        let dir = TempDir::new("prefix_option_err");
        let log = dir.path().join("calls.log");
        let script = write_script(
            dir.path(),
            "fake_prefix_err",
            &format!(
                r#"#!/bin/sh
set -eu
echo "$*" >> "{log}"
echo "unknown option '--json.output'" >&2
exit 8
"#,
                log = log.display()
            ),
        );

        let backend = CliBackend::new(&script);
        let first = backend.list_configs().await.expect_err("first fails");
        assert!(matches!(first, Error::BackendFailure { .. }));
        let second = backend.list_configs().await.expect_err("second fails");
        assert!(matches!(second, Error::BackendFailure { .. }));

        let recorded = fs::read_to_string(&log).expect("read log");
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines, vec!["configs-list --json", "configs-list --json"]);
    }

    #[tokio::test]
    async fn probe_requires_path_flag_for_session_stats_and_remove_config() {
        let dir = TempDir::new("probe_path_flag");
        let script = write_script(
            dir.path(),
            "fake_alias_only",
            r#"#!/bin/sh
set -eu
case "${1:-}" in
  version)
    echo "OpenVPN3/Linux v20 (openvpn3)"
    ;;
  session-stats)
    if [ "${2:-}" = "--help" ]; then
      echo "  -h | --help          Print this help information"
      echo "  --session-path PATH  Session path"
      exit 0
    fi
    exit 2
    ;;
  config-remove)
    if [ "${2:-}" = "--help" ]; then
      echo "  -h | --help          Print this help information"
      echo "  --config-path PATH  Config path"
      exit 0
    fi
    exit 2
    ;;
  sessions-list)
    echo "No sessions available"
    ;;
  *)
    exit 0
    ;;
esac
"#,
        );

        let backend = CliBackend::new(&script);
        let probe = backend.probe().await;
        assert!(probe.installed);
        assert!(!probe.capabilities.session_stats);
        assert!(!probe.capabilities.remove_config);
    }
}

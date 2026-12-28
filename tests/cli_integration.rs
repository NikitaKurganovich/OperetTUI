#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command as StdCommand;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use futures::StreamExt as _;
use operettui::config::{BackendSelectionConfig, LoadedConfig, write_backend_selection};
use operettui::registry::{BackendFactory, BackendRegistry, ResolvedBackendSpec};
use operettui_backend_openvpn3::cli_backend::CliBackend;
use operettui_cli::cli::{Commands, ConfigCommands};
use operettui_cli::error::Error as CliError;
use operettui_cli::headless::execute_subcommand;
use operettui_cli::output::{
    BackendShowDto, BackendUseOutcome, CommandOutcome, ErrorEnvelope, StatusSnapshot,
};
use operettui_cli::update::UpdateCheck;
use operettui_core::backend::{LogStream, VpnBackend};
use operettui_core::domain::{
    ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogLevel, SelectionIdentity, Session, SessionAction, SessionId, SessionStats,
    SessionStatusKind,
};
use operettui_core::error::{Error as CoreError, Result as CoreResult};
use operettui_core::service::VpnService;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("operettui_{prefix}_{pid}_{id}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let src = dir.join(format!("{name}.src"));
    let final_path = dir.join(name);
    fs::write(&src, body).expect("write temp script");
    // Copy to a fresh inode in a child process so concurrent test `fork()`s in
    // this process can never inherit an open writable fd to `final_path` (ETXTBSY).
    let status = StdCommand::new("install")
        .args([
            "-m",
            "0755",
            src.to_str().expect("utf8 path"),
            final_path.to_str().expect("utf8 path"),
        ])
        .status()
        .expect("run install for test script");
    assert!(status.success(), "install failed for test script");
    let _ = fs::remove_file(&src);
    final_path
}

fn operettui_cmd(home_dir: &Path, xdg_config_home: &Path) -> StdCommand {
    let mut cmd = StdCommand::new(env!("CARGO_BIN_EXE_operettui"));
    cmd.env("HOME", home_dir)
        .env("XDG_CONFIG_HOME", xdg_config_home)
        .env_remove("OPENVPN3_BIN");
    cmd
}

fn configure_fake_openvpn3(
    home_dir: &Path,
    xdg_config_home: &Path,
    script: &Path,
) -> BackendUseOutcome {
    let out = operettui_cmd(home_dir, xdg_config_home)
        .args([
            "backend",
            "use",
            "openvpn3-linux",
            "--executable",
            script.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("run backend use");
    assert!(
        out.status.success(),
        "backend use failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse BackendUseOutcome json")
}

fn config_path_from_show(home_dir: &Path, xdg_config_home: &Path) -> PathBuf {
    let out = operettui_cmd(home_dir, xdg_config_home)
        .args(["backend", "show", "--json"])
        .output()
        .expect("run backend show --json");
    assert!(
        out.status.success(),
        "backend show failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dto: BackendShowDto = serde_json::from_slice(&out.stdout).expect("parse BackendShowDto");
    PathBuf::from(dto.config_path)
}

fn init_local_bare_repo(dir: &Path) -> (String, String) {
    let src = dir.join("src");
    let bare = dir.join("bare.git");
    fs::create_dir_all(&src).expect("create src");

    let run_git = |cwd: &Path, args: &[&str]| {
        let out = StdCommand::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    run_git(&src, &["init", "-b", "main"]);
    run_git(&src, &["config", "user.name", "Tester"]);
    run_git(&src, &["config", "user.email", "tester@example.com"]);
    fs::write(src.join("README.md"), "# test\n").expect("write readme");
    run_git(&src, &["add", "README.md"]);
    run_git(&src, &["commit", "-m", "initial"]);
    let expected_sha = run_git(&src, &["rev-parse", "HEAD"]);

    let clone_out = StdCommand::new("git")
        .args([
            "clone",
            "--bare",
            src.to_str().expect("utf8"),
            bare.to_str().expect("utf8"),
        ])
        .output()
        .expect("clone bare");
    assert!(clone_out.status.success());

    (format!("file://{}", bare.display()), expected_sha)
}

#[tokio::test]
async fn cli_backend_queries_actions_and_log_stream_against_fake_script() {
    let dir = TempDir::new("fake_cli");
    let inv_log = dir.path().join("invocations.log");
    let script = write_executable_script(
        dir.path(),
        "fake_openvpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{inv_log}"
cmd="${{1:-}}"
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v27.1 (openvpn3)\nOpenVPN core 3.11.7 linux x86_64 64-bit\n'
    ;;
  configs-list)
    cat <<'EOF'
{{
  "/net/openvpn/v3/configuration/cfg1": {{
    "acl": {{"locked_down": false, "owner": "tester", "public_access": false}},
    "dco": true,
    "imported": "2026-12-04 14:49:49",
    "imported_tstamp": 1796384989,
    "lastused": "2026-12-04 14:49:59",
    "lastused_tstamp": 1796384999,
    "name": "OfficeVPN",
    "transfer_owner_session": false,
    "use_count": 3,
    "valid": true
  }}
}}
EOF
    ;;
  sessions-list)
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/ses1
     Created: 2026-12-04 14:49:59                       PID: 12345
       Owner: tester                                 Device: tun0
 Config name: OfficeVPN
Connected to: udp:198.51.100.10:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------
EOF
    ;;
  session-stats)
    cat <<'EOF'
{{
  "BYTES_IN": 4096,
  "BYTES_OUT": 2048,
  "KEEPALIVE_TIMEOUT": 0,
  "N_RECONNECT": 1,
  "PACKETS_IN": 40,
  "PACKETS_OUT": 20,
  "TUN_BYTES_IN": 3500,
  "TUN_BYTES_OUT": 1800,
  "TUN_PACKETS_IN": 38,
  "TUN_PACKETS_OUT": 19
}}
EOF
    ;;
  session-start)
    printf 'Session started: /net/openvpn/v3/sessions/ses1\n'
    ;;
  session-manage)
    printf 'Session action ok\n'
    ;;
  config-import)
    printf 'Configuration imported.  Configuration path: /net/openvpn/v3/configuration/cfg_new\n'
    ;;
  config-remove)
    printf 'Configuration removed\n'
    ;;
  config-manage)
    printf 'Configuration updated\n'
    ;;
  log)
    printf '2026-12-05 [STATUS] Connected to peer\n'
    printf '2026-12-05 [WARN] Keepalive jitter\n'
    exec sleep 30
    ;;
  *)
    echo "Unknown command: $cmd" >&2
    exit 2
    ;;
esac
"#,
            inv_log = inv_log.display()
        ),
    );

    let backend = CliBackend::new(&script);

    let version = backend.version().await.expect("version succeeds");
    assert_eq!(version, "OpenVPN3/Linux v27.1 (openvpn3)");

    let configs = backend.list_configs().await.expect("configs succeed");
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].name, "OfficeVPN");
    assert!(configs[0].dco);

    let sessions = backend.list_sessions().await.expect("sessions succeed");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].device.as_deref(), Some("tun0"));
    assert_eq!(sessions[0].status_kind, SessionStatusKind::Connected);

    let stats = backend
        .session_stats(&SessionId::new("/net/openvpn/v3/sessions/ses1"))
        .await
        .expect("stats succeed");
    assert_eq!(stats.tun_bytes_in, 3500);
    assert_eq!(stats.n_reconnect, 1);

    let start_msg = backend
        .start_session(&ConfigId::new("/net/openvpn/v3/configuration/cfg1"))
        .await
        .expect("start succeeds");
    assert!(start_msg.message.contains("/net/openvpn/v3/sessions/ses1"));

    for action in [
        SessionAction::Pause,
        SessionAction::Resume,
        SessionAction::Restart,
        SessionAction::Disconnect,
    ] {
        let msg = backend
            .manage_session(&SessionId::new("/net/openvpn/v3/sessions/ses1"), action)
            .await
            .expect("manage succeeds");
        assert_eq!(msg.message, "Session action ok");
    }

    let mut stream = backend
        .stream_logs(&SessionId::new("/net/openvpn/v3/sessions/ses1"), 4)
        .await
        .expect("log stream starts");
    let first = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("log line 1 in time")
        .expect("line 1 present")
        .expect("line read successfully");
    assert_eq!(first.level, LogLevel::Status);
    assert!(first.raw.contains("Connected to peer"));

    let second = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("log line 2 in time")
        .expect("line 2 present")
        .expect("line read successfully");
    assert_eq!(second.level, LogLevel::Warn);
    stream.shutdown().await;

    // Config import, remove, and rename via CliBackend
    let ovpn_file = dir.path().join("client.ovpn");
    fs::write(&ovpn_file, "client\nremote 127.0.0.1 1194\n").expect("write ovpn");

    let imported = backend
        .import_config(&ImportConfigRequest {
            file_path: ovpn_file.clone(),
            name: Some("ClientProfile".to_string()),
            persistent: true,
            tags: vec!["corp".to_string(), "eu".to_string()],
        })
        .await
        .expect("persistent import succeeds");
    assert_eq!(
        imported.id.as_str(),
        "/net/openvpn/v3/configuration/cfg_new"
    );
    assert_eq!(imported.name, "ClientProfile");

    let imported_eph = backend
        .import_config(&ImportConfigRequest {
            file_path: ovpn_file.clone(),
            name: None,
            persistent: false,
            tags: Vec::new(),
        })
        .await
        .expect("ephemeral import succeeds");
    assert_eq!(imported_eph.name, "client");

    let missing_file_err = backend
        .import_config(&ImportConfigRequest {
            file_path: dir.path().join("missing.ovpn"),
            name: None,
            persistent: true,
            tags: Vec::new(),
        })
        .await
        .expect_err("missing file must fail pre-validation");
    assert!(matches!(missing_file_err, CoreError::InvalidInput(_)));

    let dir_err = backend
        .import_config(&ImportConfigRequest {
            file_path: dir.path().to_path_buf(),
            name: None,
            persistent: true,
            tags: Vec::new(),
        })
        .await
        .expect_err("directory must fail pre-validation");
    assert!(matches!(dir_err, CoreError::InvalidInput(_)));

    let rename_msg = backend
        .rename_config(
            &ConfigId::new("/net/openvpn/v3/configuration/cfg_new"),
            "ClientRenamed",
        )
        .await
        .expect("rename succeeds");
    assert_eq!(rename_msg.message, "Configuration updated");

    let remove_msg = backend
        .remove_config(&ConfigId::new("/net/openvpn/v3/configuration/cfg_new"))
        .await
        .expect("remove succeeds");
    assert_eq!(remove_msg.message, "Configuration removed");

    let recorded = fs::read_to_string(&inv_log).expect("read invocation log");
    assert!(recorded.contains("configs-list --json"));
    assert!(recorded.contains("session-stats --json --path /net/openvpn/v3/sessions/ses1"));
    assert!(
        recorded.contains(
            "session-start --config-path /net/openvpn/v3/configuration/cfg1 --background"
        )
    );
    assert!(recorded.contains("session-manage --path /net/openvpn/v3/sessions/ses1 --pause"));
    assert!(recorded.contains("session-manage --path /net/openvpn/v3/sessions/ses1 --resume"));
    assert!(recorded.contains("session-manage --path /net/openvpn/v3/sessions/ses1 --restart"));
    assert!(recorded.contains("session-manage --path /net/openvpn/v3/sessions/ses1 --disconnect"));
    assert!(recorded.contains("log --session-path /net/openvpn/v3/sessions/ses1 --log-level 4"));
    assert!(recorded.contains(&format!(
        "config-import --config {} --name ClientProfile --persistent --tag corp --tag eu",
        ovpn_file.display()
    )));
    assert!(recorded.contains(&format!("config-import --config {}", ovpn_file.display())));
    assert!(recorded.contains(
        "config-manage --path /net/openvpn/v3/configuration/cfg_new --rename ClientRenamed"
    ));
    assert!(
        recorded.contains("config-remove --path /net/openvpn/v3/configuration/cfg_new --force")
    );
}

#[tokio::test]
async fn log_stream_distinguishes_clean_end_from_process_failure() {
    let dir = TempDir::new("log_exit");
    let script = write_executable_script(
        dir.path(),
        "fake_log",
        "#!/bin/sh\nprintf '[INFO] line\\n'\ncase \"$3\" in clean) exit 0 ;; *) exit 7 ;; esac\n",
    );
    let backend = CliBackend::new(script);

    for (id, should_fail) in [("clean", false), ("failed", true)] {
        let mut stream = backend
            .stream_logs(&SessionId::new(id), 4)
            .await
            .expect("start log");
        tokio::time::timeout(Duration::from_secs(5), async {
            assert!(matches!(stream.next().await, Some(Ok(_))));
            if should_fail {
                let error = stream
                    .next()
                    .await
                    .expect("terminal error")
                    .expect_err("exit 7");
                assert!(error.to_string().contains("exit 7"));
            }
            assert!(stream.next().await.is_none());
        })
        .await
        .expect("stream ends on child exit");
    }
}

#[tokio::test]
async fn dropping_log_stream_stops_the_child() {
    let dir = TempDir::new("log_cancel");
    let script = write_executable_script(
        dir.path(),
        "fake_log",
        "#!/bin/sh\nprintf '%s\\n' \"$$\"\nexec sleep 60\n",
    );
    let backend = CliBackend::new(script);
    let mut stream = backend
        .stream_logs(&SessionId::new("session"), 4)
        .await
        .expect("start log");
    let line = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("read PID in time")
        .expect("PID present")
        .expect("PID is a log line");
    let pid = line
        .raw
        .parse::<u32>()
        .expect("valid child PID")
        .to_string();
    let child_is_live = || {
        StdCommand::new("kill")
            .args(["-0", &pid])
            .output()
            .expect("check child PID")
            .status
            .success()
    };
    assert!(child_is_live());
    drop(stream);
    tokio::time::timeout(Duration::from_secs(5), async {
        while child_is_live() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("log child is terminated and reaped");
}

#[tokio::test]
async fn cli_backend_maps_missing_binary_and_nonzero_exit() {
    let missing = CliBackend::new("/nonexistent/path/to/operettui_openvpn3_missing");
    let err = missing
        .version()
        .await
        .expect_err("missing binary must error");
    assert!(matches!(err, CoreError::BackendUnavailable { .. }));
    assert!(err.to_string().contains("openvpn3 binary not found"));

    let dir = TempDir::new("failing_cli");
    let script = write_executable_script(
        dir.path(),
        "fail_openvpn3",
        r#"#!/usr/bin/env sh
echo "Session manager permission denied" >&2
exit 42
"#,
    );

    let failing = CliBackend::new(&script);
    let err = failing
        .list_sessions()
        .await
        .expect_err("non-zero exit must error");
    match err {
        CoreError::BackendFailure { message } => {
            assert!(message.contains("exit 42"));
            assert!(message.contains("permission denied"));
        }
        other => panic!("expected BackendFailure, got {other:?}"),
    }
}

#[tokio::test]
async fn explicit_linux_ids_do_not_require_successful_listing() {
    let dir = TempDir::new("explicit_ids");
    let inv_log = dir.path().join("invocations.log");
    let script = write_executable_script(
        dir.path(),
        "fake_openvpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{inv_log}"
case "${{1:-}}" in
  configs-list|sessions-list)
    echo "listing unavailable" >&2
    exit 17
    ;;
  session-start)
    printf 'Started\n'
    ;;
  session-manage)
    printf 'Disconnected\n'
    ;;
esac
"#,
            inv_log = inv_log.display()
        ),
    );
    let vpn = VpnService::new(Arc::new(CliBackend::new(script)));

    let disconnected = execute_subcommand(
        &vpn,
        Commands::Disconnect {
            target: Some("  /net/openvpn/v3/sessions/explicit \t".to_string()),
            id: None,
            selection: None,
            json: true,
        },
    )
    .await
    .expect("padded explicit disconnect succeeds");
    let outcome: CommandOutcome = serde_json::from_str(&disconnected).expect("valid JSON");
    assert_eq!(outcome.target, "/net/openvpn/v3/sessions/explicit");

    let connected = execute_subcommand(
        &vpn,
        Commands::Connect {
            target: Some("\t/net/openvpn/v3/configuration/explicit  ".to_string()),
            id: None,
            selection: None,
            json: true,
        },
    )
    .await
    .expect("padded explicit connect succeeds");
    let outcome: CommandOutcome = serde_json::from_str(&connected).expect("valid JSON");
    assert_eq!(outcome.target, "/net/openvpn/v3/configuration/explicit");

    let invocations = fs::read_to_string(inv_log).expect("read invocation log");
    assert!(!invocations.contains("sessions-list"));
    assert!(!invocations.contains("configs-list"));
    assert!(invocations.lines().any(|line| {
        line == "session-manage --path /net/openvpn/v3/sessions/explicit --disconnect"
    }));
    assert!(invocations.lines().any(|line| {
        line == "session-start --config-path /net/openvpn/v3/configuration/explicit --background"
    }));
}

#[tokio::test]
async fn headless_subcommands_and_binary_work_against_fake_script() {
    let dir = TempDir::new("headless_cli");
    let inv_log = dir.path().join("headless_invocations.log");
    let script = write_executable_script(
        dir.path(),
        "fake_openvpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{inv_log}"
cmd="${{1:-}}"
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v27.1 (openvpn3)\n'
    ;;
  configs-list)
    cat <<'EOF'
{{
  "/net/openvpn/v3/configuration/cfg1": {{
    "dco": true,
    "imported": "2026-12-04 14:49:49",
    "imported_tstamp": 1796384989,
    "lastused": "2026-12-04 14:49:59",
    "lastused_tstamp": 1796384999,
    "name": "OfficeVPN",
    "use_count": 3,
    "valid": true
  }},
  "/net/openvpn/v3/configuration/cfg2": {{
    "dco": false,
    "name": "DupVPN",
    "valid": true
  }},
  "/net/openvpn/v3/configuration/cfg3": {{
    "dco": false,
    "name": "DupVPN",
    "valid": true
  }}
}}
EOF
    ;;
  sessions-list)
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/ses1
     Created: 2026-12-04 14:49:59                       PID: 12345
       Owner: tester                                 Device: tun0
 Config name: OfficeVPN
Connected to: udp:198.51.100.10:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------
EOF
    ;;
  session-stats)
    cat <<'EOF'
{{
  "BYTES_IN": 4096,
  "BYTES_OUT": 2048,
  "TUN_BYTES_IN": 3500,
  "TUN_BYTES_OUT": 1800,
  "EXTRA_DECIMAL": 1.2345678901234567890123456789,
  "EXTRA_LARGE_INT": 9007199254740993,
  "EXTRA_NESTED": {{"attempts": [1, null, false], "detail": {{"phase": "handshake"}}}},
  "EXTRA_NULL": null
}}
EOF
    ;;
  session-start)
    printf 'Session started: /net/openvpn/v3/sessions/ses1\n'
    ;;
  session-manage)
    printf 'Session action ok\n'
    ;;
  config-import)
    printf 'Configuration imported.  Configuration path: /net/openvpn/v3/configuration/cfg_imported\n'
    ;;
  config-remove)
    printf 'Configuration removed\n'
    ;;
  config-manage)
    printf 'Configuration renamed\n'
    ;;
  *)
    exit 2
    ;;
esac
"#,
            inv_log = inv_log.display()
        ),
    );

    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");
    configure_fake_openvpn3(&home_dir, &xdg_dir, &script);

    let vpn = VpnService::new(Arc::new(CliBackend::new(&script)));

    let no_stats_out = execute_subcommand(
        &vpn,
        Commands::Status {
            json: true,
            no_stats: true,
        },
    )
    .await
    .expect("status --no-stats");
    let no_stats_snap: StatusSnapshot = serde_json::from_str(&no_stats_out).expect("status json");
    assert_eq!(no_stats_snap.stats, std::collections::BTreeMap::new());
    assert_eq!(no_stats_snap.connected_count, 1);

    let full_bin = operettui_cmd(&home_dir, &xdg_dir)
        .args(["status", "--json"])
        .output()
        .expect("run operettui status --json");
    assert!(full_bin.status.success());
    let snap: StatusSnapshot =
        serde_json::from_slice(&full_bin.stdout).expect("parse binary status json");
    assert_eq!(snap.backend, "openvpn3-linux");
    assert!(snap.capabilities.pause_resume);
    assert_eq!(snap.configs.len(), 3);
    let stats = snap
        .stats
        .get("/net/openvpn/v3/sessions/ses1")
        .expect("session stats");
    assert_eq!(stats.bytes_in, 4096);
    assert_eq!(stats.tun_bytes_in, 3500);
    assert_eq!(stats.n_reconnect, 0);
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
        Some(r#"{"attempts":[1,null,false],"detail":{"phase":"handshake"}}"#)
    );
    assert_eq!(
        stats.extra.get("EXTRA_NULL").map(String::as_str),
        Some("null")
    );

    let connect_bin = operettui_cmd(&home_dir, &xdg_dir)
        .args(["connect", "OfficeVPN", "--json"])
        .output()
        .expect("run operettui connect");
    assert!(connect_bin.status.success());
    let outcome: CommandOutcome =
        serde_json::from_slice(&connect_bin.stdout).expect("connect outcome json");
    assert!(outcome.ok);
    assert_eq!(outcome.action, "connect");
    assert_eq!(outcome.target, "/net/openvpn/v3/configuration/cfg1");

    for (cmd, expected_flag) in [
        (
            Commands::Pause {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                json: true,
            },
            "--pause",
        ),
        (
            Commands::Resume {
                target: Some("OfficeVPN".to_string()),
                id: None,
                selection: None,
                json: true,
            },
            "--resume",
        ),
        (
            Commands::Restart {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                json: true,
            },
            "--restart",
        ),
        (
            Commands::Disconnect {
                target: Some("OfficeVPN".to_string()),
                id: None,
                selection: None,
                json: true,
            },
            "--disconnect",
        ),
    ] {
        let out = execute_subcommand(&vpn, cmd)
            .await
            .expect("manage subcommand succeeds");
        let parsed: CommandOutcome = serde_json::from_str(&out).expect("outcome json");
        assert!(parsed.ok);
        let recorded = fs::read_to_string(&inv_log).expect("read invocation log");
        assert!(recorded.contains(expected_flag));
    }

    let missing_bin = operettui_cmd(&home_dir, &xdg_dir)
        .args(["connect", "DoesNotExist", "--json"])
        .output()
        .expect("run missing target");
    assert!(!missing_bin.status.success());
    let err_json: serde_json::Value =
        serde_json::from_slice(&missing_bin.stderr).expect("json error on stderr");
    assert_eq!(err_json["ok"], false);
    assert!(
        err_json["error"]
            .as_str()
            .is_some_and(|s| s.contains("not found"))
    );

    let ambig = execute_subcommand(
        &vpn,
        Commands::Connect {
            target: Some("DupVPN".to_string()),
            id: None,
            selection: None,
            json: true,
        },
    )
    .await
    .expect_err("ambiguous target errors");
    assert!(matches!(err_kind(&ambig), "ambiguous"));

    // Config subcommands via compiled binary + execute_subcommand
    let ovpn_path = dir.path().join("branch.ovpn");
    fs::write(&ovpn_path, "client\n").expect("write branch.ovpn");

    let import_bin = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "config",
            "import",
            ovpn_path.to_str().expect("utf8 path"),
            "--name",
            "BranchVPN",
            "--tag",
            "branch",
            "--json",
        ])
        .output()
        .expect("run operettui config import");
    assert!(import_bin.status.success());
    let import_outcome: CommandOutcome =
        serde_json::from_slice(&import_bin.stdout).expect("import json");
    assert_eq!(import_outcome.action, "config-import");
    assert_eq!(
        import_outcome.target,
        "/net/openvpn/v3/configuration/cfg_imported"
    );

    let remove_bin = operettui_cmd(&home_dir, &xdg_dir)
        .args(["config", "remove", "OfficeVPN", "--json"])
        .output()
        .expect("run operettui config remove");
    assert!(remove_bin.status.success());
    let remove_outcome: CommandOutcome =
        serde_json::from_slice(&remove_bin.stdout).expect("remove json");
    assert_eq!(remove_outcome.action, "config-remove");
    assert_eq!(remove_outcome.target, "/net/openvpn/v3/configuration/cfg1");

    let rename_out = execute_subcommand(
        &vpn,
        Commands::Config {
            command: ConfigCommands::Rename {
                target: Some("OfficeVPN".to_string()),
                new_name: Some("HQ".to_string()),
                id: None,
                new_name_flag: None,
                selection: None,
                json: false,
            },
        },
    )
    .await
    .expect("config rename text");
    assert!(rename_out.contains("Configuration renamed"));

    let missing_remove = operettui_cmd(&home_dir, &xdg_dir)
        .args(["config", "remove", "NoSuchProfile", "--json"])
        .output()
        .expect("run missing config remove");
    assert!(!missing_remove.status.success());
    let err_remove: serde_json::Value =
        serde_json::from_slice(&missing_remove.stderr).expect("remove err json");
    assert_eq!(err_remove["ok"], false);
}

#[test]
fn update_check_queries_local_bare_git_repo() {
    let dir = TempDir::new("update_check");
    let (repo_url, expected_sha) = init_local_bare_repo(dir.path());
    let check_out = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "update", "--check", "--json", "--repo", &repo_url, "--ref", "main",
        ])
        .output()
        .expect("run operettui update --check --json");
    assert!(
        check_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let parsed: UpdateCheck =
        serde_json::from_slice(&check_out.stdout).expect("parse UpdateCheck json");
    assert_eq!(parsed.current_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(parsed.remote_ref, "main");
    assert_eq!(parsed.remote_commit, expected_sha);
    assert_eq!(
        parsed.update_available,
        parsed.dirty || parsed.current_commit.as_deref() != Some(expected_sha.as_str())
    );
}

#[test]
fn missing_config_uses_fixed_default_backend() {
    let dir = TempDir::new("missing_cfg");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");

    let out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--json"])
        .output()
        .expect("run backend show --json");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let show: BackendShowDto = serde_json::from_slice(&out.stdout).expect("parse BackendShowDto");
    assert!(!show.config_exists);
    assert_eq!(show.schema_version, 1);
    assert_eq!(show.kind, "openvpn3-linux");
    assert_eq!(show.executable, "openvpn3");
}

#[test]
fn backend_use_and_manual_config_edit_share_active_selection_and_relative_paths() {
    let dir = TempDir::new("shared_cfg");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    let other_cwd = dir.path().join("other_cwd");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");
    fs::create_dir_all(&other_cwd).expect("create other_cwd");

    let make_script = |dir: &Path, name: &str, version: &str, log_path: &Path| {
        write_executable_script(
            dir,
            name,
            &format!(
                r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{log}"
case "${{1:-}}" in
  version) printf '{version}\n' ;;
  configs-list) printf '{{}}\n' ;;
  sessions-list) printf '' ;;
  *) exit 0 ;;
esac
"#,
                log = log_path.display()
            ),
        )
    };

    let log_a = dir.path().join("a.log");
    let log_b = dir.path().join("b.log");
    let script_a = make_script(dir.path(), "vpn_a", "FakeA 1.0", &log_a);
    let script_b = make_script(dir.path(), "vpn_b", "FakeB 2.0", &log_b);

    let outcome_a = configure_fake_openvpn3(&home_dir, &xdg_dir, &script_a);
    let config_path = config_path_from_show(&home_dir, &xdg_dir);
    assert!(config_path.exists());
    let mode = fs::metadata(&config_path)
        .expect("config metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let raw = fs::read_to_string(&config_path).expect("read config.toml");
    assert!(raw.contains("schema_version = 1"));
    assert!(raw.contains("[backend]"));

    // Manual edit switches executable to script_b
    fs::write(
        &config_path,
        format!(
            "schema_version = 1\n\n[backend]\nkind = \"openvpn3-linux\"\nexecutable = {:?}\n",
            script_b.display().to_string()
        ),
    )
    .expect("write manual config");

    let show_b_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--json"])
        .output()
        .expect("run backend show");
    assert!(show_b_out.status.success());
    let show_b: BackendShowDto = serde_json::from_slice(&show_b_out.stdout).expect("parse show_b");
    assert_ne!(show_b.selection_identity, outcome_a.selection_identity);

    let status_b_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["status", "--json"])
        .output()
        .expect("run status");
    assert!(status_b_out.status.success());
    let status_b: StatusSnapshot =
        serde_json::from_slice(&status_b_out.stdout).expect("parse status_b");
    assert_eq!(status_b.version.as_deref(), Some("FakeB 2.0"));
    assert!(log_b.exists());

    // Relative path resolves relative to config dir regardless of caller CWD
    let cfg_dir = config_path.parent().expect("config parent");
    let rel_bin_dir = cfg_dir.join("bin");
    fs::create_dir_all(&rel_bin_dir).expect("create rel bin dir");
    let log_rel = dir.path().join("rel.log");
    let _script_rel = make_script(&rel_bin_dir, "fake_vpn", "FakeRel 3.0", &log_rel);
    fs::write(
        &config_path,
        "schema_version = 1\n\n[backend]\nkind = \"openvpn3-linux\"\nexecutable = \"./bin/fake_vpn\"\n",
    )
    .expect("write relative config");

    let status_rel_out = operettui_cmd(&home_dir, &xdg_dir)
        .current_dir(&other_cwd)
        .args(["status", "--json"])
        .output()
        .expect("run status from other cwd");
    assert!(
        status_rel_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_rel_out.stderr)
    );
    let status_rel: StatusSnapshot =
        serde_json::from_slice(&status_rel_out.stdout).expect("parse status_rel");
    assert_eq!(status_rel.version.as_deref(), Some("FakeRel 3.0"));
    assert!(log_rel.exists());
}

#[test]
fn malformed_or_unsupported_config_fails_vpn_but_keeps_help_version_update_working() {
    let dir = TempDir::new("bad_cfg");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");

    let config_path = config_path_from_show(&home_dir, &xdg_dir);
    fs::create_dir_all(config_path.parent().expect("parent")).expect("create config dir");
    let (repo_url, _) = init_local_bare_repo(dir.path());

    for bad_content in [
        "this is not valid toml = [",
        "schema_version = 99\n\n[backend]\nkind = \"openvpn3-linux\"\n",
    ] {
        fs::write(&config_path, bad_content).expect("write bad config");

        let status = operettui_cmd(&home_dir, &xdg_dir)
            .args(["status", "--json"])
            .output()
            .expect("run status with bad config");
        assert!(!status.status.success());
        let env: ErrorEnvelope =
            serde_json::from_slice(&status.stderr).expect("parse ErrorEnvelope");
        assert!(!env.ok);
        assert_eq!(env.code, "invalid_config");

        let help = operettui_cmd(&home_dir, &xdg_dir)
            .arg("--help")
            .output()
            .expect("run --help");
        assert!(help.status.success());

        let version = operettui_cmd(&home_dir, &xdg_dir)
            .arg("--version")
            .output()
            .expect("run --version");
        assert!(version.status.success());

        let update = operettui_cmd(&home_dir, &xdg_dir)
            .args([
                "update",
                "--check",
                "--repo",
                &repo_url,
                "--ref",
                "main",
                "--git-bin",
                "git",
                "--json",
            ])
            .output()
            .expect("run update --check");
        assert!(
            update.status.success(),
            "update --check failed: {}",
            String::from_utf8_lossy(&update.stderr)
        );
    }
}

#[test]
fn legacy_overrides_rejected_with_migration_guidance_without_side_effects() {
    let dir = TempDir::new("legacy_override");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");

    let target_a = write_executable_script(
        dir.path(),
        "target_a",
        r#"#!/usr/bin/env sh
case "${1:-}" in
  version) printf 'A\n' ;;
  configs-list) printf '{}\n' ;;
  sessions-list) printf '' ;;
  *) exit 0 ;;
esac
"#,
    );
    let evil_log = dir.path().join("evil.log");
    let evil_script = write_executable_script(
        dir.path(),
        "evil_vpn",
        &format!(
            "#!/usr/bin/env sh\necho invoked >> \"{}\"\nexit 9\n",
            evil_log.display()
        ),
    );
    configure_fake_openvpn3(&home_dir, &xdg_dir, &target_a);
    let config_path = config_path_from_show(&home_dir, &xdg_dir);
    let before = fs::read_to_string(&config_path).expect("read config before");

    let cli_flag = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "--openvpn3-bin",
            evil_script.to_str().expect("utf8"),
            "status",
            "--json",
        ])
        .output()
        .expect("run with --openvpn3-bin");
    assert!(!cli_flag.status.success());
    let env: ErrorEnvelope = serde_json::from_slice(&cli_flag.stderr).expect("parse err");
    assert_eq!(env.code, "legacy_override");
    assert!(env.error.contains("backend use openvpn3-linux"));

    for args in [
        vec!["status", "--json"],
        vec!["connect", "OfficeVPN", "--json"],
    ] {
        let out = operettui_cmd(&home_dir, &xdg_dir)
            .env("OPENVPN3_BIN", &evil_script)
            .args(args)
            .output()
            .expect("run with OPENVPN3_BIN");
        assert!(!out.status.success());
        let env: ErrorEnvelope = serde_json::from_slice(&out.stderr).expect("parse err");
        assert_eq!(env.code, "legacy_override");
        assert!(env.error.contains("backend use openvpn3-linux"));
    }

    assert!(!evil_log.exists(), "evil script must never be invoked");
    let after = fs::read_to_string(&config_path).expect("read config after");
    assert_eq!(before, after);

    let empty_env_out = operettui_cmd(&home_dir, &xdg_dir)
        .env("OPENVPN3_BIN", "")
        .args(["status", "--json"])
        .output()
        .expect("run with empty OPENVPN3_BIN");
    assert!(
        empty_env_out.status.success(),
        "empty OPENVPN3_BIN must be ignored, stderr: {}",
        String::from_utf8_lossy(&empty_env_out.stderr)
    );

    let (repo_url, _) = init_local_bare_repo(dir.path());
    for args in [
        vec!["--help"],
        vec!["--version"],
        vec![
            "update",
            "--check",
            "--repo",
            &repo_url,
            "--ref",
            "main",
            "--git-bin",
            "git",
            "--json",
        ],
        vec![
            "backend",
            "use",
            "openvpn3-linux",
            "--executable",
            target_a.to_str().expect("utf8"),
            "--json",
        ],
    ] {
        let out = operettui_cmd(&home_dir, &xdg_dir)
            .env("OPENVPN3_BIN", &evil_script)
            .args(args)
            .output()
            .expect("run allowed command with OPENVPN3_BIN");
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!evil_log.exists());
}

#[test]
fn concurrent_backend_use_writes_are_atomic_and_preserve_unrelated_settings() {
    let dir = TempDir::new("concurrent_use");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");

    let script_a = write_executable_script(dir.path(), "vpn_a", "#!/usr/bin/env sh\nexit 0\n");
    let script_b = write_executable_script(dir.path(), "vpn_b", "#!/usr/bin/env sh\nexit 0\n");

    let config_path = config_path_from_show(&home_dir, &xdg_dir);
    let config_dir = config_path.parent().expect("config parent").to_path_buf();
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::write(
        &config_path,
        "schema_version = 1\n\n[navigation]\nquit = [\"q\"]\n\n[custom]\nflag = true\n",
    )
    .expect("seed config.toml");

    let mut handles = Vec::new();
    for i in 0..8 {
        let home = home_dir.clone();
        let xdg = xdg_dir.clone();
        let exe = if i % 2 == 0 {
            script_a.clone()
        } else {
            script_b.clone()
        };
        handles.push(thread::spawn(move || {
            let out = operettui_cmd(&home, &xdg)
                .args([
                    "backend",
                    "use",
                    "openvpn3-linux",
                    "--executable",
                    exe.to_str().expect("utf8"),
                    "--json",
                ])
                .output()
                .expect("run concurrent backend use");
            assert!(
                out.status.success(),
                "worker {i} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }));
    }
    for handle in handles {
        handle.join().expect("thread join");
    }

    let final_raw = fs::read_to_string(&config_path).expect("read final config.toml");
    let parsed: toml::Value = toml::from_str(&final_raw).expect("valid TOML");
    assert_eq!(
        parsed["navigation"]["quit"][0].as_str(),
        Some("q"),
        "navigation.quit preserved"
    );
    assert_eq!(parsed["custom"]["flag"].as_bool(), Some(true));

    for entry in fs::read_dir(&config_dir).expect("read config dir") {
        let name = entry.expect("dir entry").file_name();
        let name_str = name.to_string_lossy();
        assert!(
            !name_str.contains(".tmp."),
            "leftover temp file found: {name_str}"
        );
    }
}

#[test]
fn backend_show_probe_separates_installation_and_readiness() {
    let dir = TempDir::new("probe");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");

    let healthy = write_executable_script(
        dir.path(),
        "healthy_vpn",
        r#"#!/usr/bin/env sh
case "${1:-}" in
  version) printf 'OpenVPN3/Linux v27.1 (openvpn3)\nOpenVPN core 3.11.7 linux x86_64 64-bit\n' ;;
  sessions-list) exit 0 ;;
  *) exit 0 ;;
esac
"#,
    );
    configure_fake_openvpn3(&home_dir, &xdg_dir, &healthy);
    let out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--probe", "--json"])
        .output()
        .expect("probe healthy");
    assert!(out.status.success());
    let dto: BackendShowDto = serde_json::from_slice(&out.stdout).expect("parse healthy probe");
    let probe = dto.probe.expect("probe present");
    assert!(probe.installed);
    assert!(probe.runtime_ready);
    assert!(
        probe
            .client_identity
            .as_deref()
            .is_some_and(|s| s.contains("v27.1"))
    );
    assert!(
        probe
            .service_context
            .as_deref()
            .is_some_and(|s| s.contains("net.openvpn.v3.*") && s.contains("3.11.7"))
    );
    assert!(probe.readiness_error.is_none());

    let no_daemon = write_executable_script(
        dir.path(),
        "nodaemon_vpn",
        r#"#!/usr/bin/env sh
case "${1:-}" in
  version) printf 'OpenVPN3/Linux v27.1 (openvpn3)\n' ;;
  sessions-list) echo "D-Bus service unavailable" >&2; exit 1 ;;
  *) exit 0 ;;
esac
"#,
    );
    configure_fake_openvpn3(&home_dir, &xdg_dir, &no_daemon);
    let out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--probe", "--json"])
        .output()
        .expect("probe no daemon");
    assert!(out.status.success());
    let dto: BackendShowDto = serde_json::from_slice(&out.stdout).expect("parse nodaemon probe");
    let probe = dto.probe.expect("probe present");
    assert!(probe.installed);
    assert!(!probe.runtime_ready);
    assert!(
        probe
            .readiness_error
            .as_deref()
            .is_some_and(|s| s.contains("D-Bus service unavailable"))
    );

    configure_fake_openvpn3(&home_dir, &xdg_dir, Path::new("/nonexistent/path/openvpn3"));
    let out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--probe", "--json"])
        .output()
        .expect("probe missing");
    assert!(out.status.success());
    let dto: BackendShowDto = serde_json::from_slice(&out.stdout).expect("parse missing probe");
    let probe = dto.probe.expect("probe present");
    assert!(!probe.installed);
    assert!(!probe.runtime_ready);
    assert!(probe.readiness_error.is_some());
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

struct FakeBackend {
    name: &'static str,
    selection: SelectionIdentity,
    unavailable: bool,
    calls: Arc<AtomicUsize>,
    caps: BackendCapabilities,
}

impl VpnBackend for FakeBackend {
    fn backend_name(&self) -> &'static str {
        self.name
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.caps
    }

    fn selection_identity(&self) -> SelectionIdentity {
        self.selection.clone()
    }

    fn version<'life0, 'async_trait>(&'life0 self) -> BoxFuture<'async_trait, CoreResult<String>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let unavailable = self.unavailable;
        Box::pin(async move {
            if unavailable {
                return Err(CoreError::BackendUnavailable {
                    message: "alpha unavailable".to_string(),
                });
            }
            Ok("fake 1.0".to_string())
        })
    }

    fn list_configs<'life0, 'async_trait>(
        &'life0 self,
    ) -> BoxFuture<'async_trait, CoreResult<Vec<ConfigProfile>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let unavailable = self.unavailable;
        Box::pin(async move {
            if unavailable {
                return Err(CoreError::BackendUnavailable {
                    message: "alpha unavailable".to_string(),
                });
            }
            Ok(vec![ConfigProfile {
                id: ConfigId::new("cfg:shared"),
                name: "Shared".to_string(),
                imported: None,
                imported_tstamp: None,
                last_used: None,
                last_used_tstamp: None,
                use_count: 0,
                dco: false,
                valid: true,
                transfer_owner_session: false,
                tags: Vec::new(),
                acl: None,
            }])
        })
    }

    fn list_sessions<'life0, 'async_trait>(
        &'life0 self,
    ) -> BoxFuture<'async_trait, CoreResult<Vec<Session>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let unavailable = self.unavailable;
        Box::pin(async move {
            if unavailable {
                return Err(CoreError::BackendUnavailable {
                    message: "alpha unavailable".to_string(),
                });
            }
            Ok(vec![Session {
                id: SessionId::new("ses:shared"),
                config_name: "Shared".to_string(),
                lookup_names: Vec::new(),
                created: None,
                pid: None,
                owner: None,
                device: None,
                dco: None,
                connected_to: None,
                status: "Connected".to_string(),
                status_kind: SessionStatusKind::Connected,
            }])
        })
    }

    fn session_stats<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _id: &'life1 SessionId,
    ) -> BoxFuture<'async_trait, CoreResult<SessionStats>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move { Ok(SessionStats::default()) })
    }

    fn start_session<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _id: &'life1 ConfigId,
    ) -> BoxFuture<'async_trait, CoreResult<ActionOutcome>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Ok(ActionOutcome {
                message: "started".to_string(),
            })
        })
    }

    fn manage_session<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _id: &'life1 SessionId,
        _action: SessionAction,
    ) -> BoxFuture<'async_trait, CoreResult<ActionOutcome>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Ok(ActionOutcome {
                message: "managed".to_string(),
            })
        })
    }

    fn stream_logs<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _id: &'life1 SessionId,
        _log_level: u8,
    ) -> BoxFuture<'async_trait, CoreResult<LogStream>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Err(CoreError::UnsupportedOperation {
                operation: "stream_logs".to_string(),
            })
        })
    }

    fn import_config<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _req: &'life1 ImportConfigRequest,
    ) -> BoxFuture<'async_trait, CoreResult<ImportedConfig>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Err(CoreError::UnsupportedOperation {
                operation: "import_config".to_string(),
            })
        })
    }

    fn remove_config<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _id: &'life1 ConfigId,
    ) -> BoxFuture<'async_trait, CoreResult<ActionOutcome>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Err(CoreError::UnsupportedOperation {
                operation: "remove_config".to_string(),
            })
        })
    }

    fn rename_config<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        _id: &'life1 ConfigId,
        _new_name: &'life2 str,
    ) -> BoxFuture<'async_trait, CoreResult<ActionOutcome>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            Err(CoreError::UnsupportedOperation {
                operation: "rename_config".to_string(),
            })
        })
    }
}

struct FakeAlphaFactory {
    unavailable: bool,
    calls: Arc<AtomicUsize>,
}

impl BackendFactory for FakeAlphaFactory {
    fn kind(&self) -> &'static str {
        "fake-alpha"
    }

    fn default_executable(&self) -> PathBuf {
        PathBuf::from("alpha")
    }

    fn validate_config(
        &self,
        config: &BackendSelectionConfig,
        _config_dir: &Path,
    ) -> Result<ResolvedBackendSpec, CliError> {
        for key in config.extra.keys() {
            if key != "alpha_only" {
                return Err(CliError::InvalidConfig(format!("unexpected key: {key}")));
            }
        }
        let exe = config
            .executable
            .clone()
            .unwrap_or_else(|| self.default_executable());
        Ok(ResolvedBackendSpec {
            kind: "fake-alpha".to_string(),
            configured_executable: exe.clone(),
            resolved_executable: exe,
            extra: config.extra.clone(),
        })
    }

    fn build(&self, spec: &ResolvedBackendSpec) -> Result<Arc<dyn VpnBackend>, CliError> {
        Ok(Arc::new(FakeBackend {
            name: "fake-alpha",
            selection: SelectionIdentity::new(format!(
                "v1:fake-alpha:{}",
                spec.resolved_executable.display()
            )),
            unavailable: self.unavailable,
            calls: Arc::clone(&self.calls),
            caps: BackendCapabilities {
                pause_resume: true,
                restart: true,
                session_stats: true,
                multi_session: true,
                live_logs: false,
                log_history: false,
                import_config: true,
                import_tags: true,
                import_ephemeral: true,
                remove_config: true,
                manage_config: true,
            },
        }))
    }
}

struct FakeBetaFactory {
    builds: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

impl BackendFactory for FakeBetaFactory {
    fn kind(&self) -> &'static str {
        "fake-beta"
    }

    fn default_executable(&self) -> PathBuf {
        PathBuf::from("beta")
    }

    fn validate_config(
        &self,
        config: &BackendSelectionConfig,
        _config_dir: &Path,
    ) -> Result<ResolvedBackendSpec, CliError> {
        if let Some(key) = config.extra.keys().next() {
            return Err(CliError::InvalidConfig(format!(
                "unknown key `{key}` for fake-beta"
            )));
        }
        let exe = config
            .executable
            .clone()
            .unwrap_or_else(|| self.default_executable());
        Ok(ResolvedBackendSpec {
            kind: "fake-beta".to_string(),
            configured_executable: exe.clone(),
            resolved_executable: exe,
            extra: BTreeMap::new(),
        })
    }

    fn build(&self, spec: &ResolvedBackendSpec) -> Result<Arc<dyn VpnBackend>, CliError> {
        self.builds.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(FakeBackend {
            name: "fake-beta",
            selection: SelectionIdentity::new(format!(
                "v1:fake-beta:{}",
                spec.resolved_executable.display()
            )),
            unavailable: false,
            calls: Arc::clone(&self.calls),
            caps: BackendCapabilities::none(),
        }))
    }
}

#[tokio::test]
async fn registry_isolation_and_colliding_id_stale_selection_across_two_fake_kinds() {
    let dir = TempDir::new("registry_iso");
    let config_path = dir.path().join("config.toml");

    let alpha_calls = Arc::new(AtomicUsize::new(0));
    let beta_builds = Arc::new(AtomicUsize::new(0));
    let beta_calls = Arc::new(AtomicUsize::new(0));

    let mut registry = BackendRegistry::new();
    registry.register(Arc::new(FakeAlphaFactory {
        unavailable: true,
        calls: Arc::clone(&alpha_calls),
    }));
    registry.register(Arc::new(FakeBetaFactory {
        builds: Arc::clone(&beta_builds),
        calls: Arc::clone(&beta_calls),
    }));

    let mut alpha_extra = BTreeMap::new();
    alpha_extra.insert("alpha_only".to_string(), toml::Value::Boolean(true));
    let alpha_loaded = LoadedConfig {
        path: config_path.clone(),
        exists: true,
        schema_version: 1,
        backend: BackendSelectionConfig {
            kind: "fake-alpha".to_string(),
            executable: Some(PathBuf::from("alpha")),
            extra: alpha_extra.clone(),
        },
    };
    let alpha_spec = registry.resolve(&alpha_loaded).expect("alpha resolves");
    let (_, alpha_vpn) = registry.build_active(&alpha_loaded).expect("alpha builds");
    let alpha_sel = alpha_vpn.selection_identity().as_str().to_string();
    let status = alpha_vpn
        .status(true)
        .await
        .expect_err("unavailable alpha backend fails status");
    assert!(matches!(status, CoreError::BackendUnavailable { .. }));
    assert_eq!(beta_builds.load(Ordering::Relaxed), 0);
    assert_eq!(alpha_spec.kind, "fake-alpha");

    // Persist alpha with alpha_only, then switch to beta via validate_and_save_selection
    write_backend_selection(&config_path, &alpha_loaded.backend).expect("write alpha");
    let (beta_loaded, _beta_spec, beta_vpn) = registry
        .validate_and_save_selection(&config_path, "fake-beta", None, dir.path())
        .expect("switch to beta");
    assert_eq!(beta_loaded.backend.extra, BTreeMap::new());

    // Leaving alpha_only on a manual beta config fails resolve with InvalidConfig
    let bad_beta = LoadedConfig {
        path: config_path,
        exists: true,
        schema_version: 1,
        backend: BackendSelectionConfig {
            kind: "fake-beta".to_string(),
            executable: Some(PathBuf::from("beta")),
            extra: alpha_extra,
        },
    };
    assert!(matches!(
        registry.resolve(&bad_beta),
        Err(CliError::InvalidConfig(_))
    ));

    // Machine action scoped to alpha's selection fails with StaleSelection and makes 0 calls to beta
    beta_calls.store(0, Ordering::Relaxed);
    let err = execute_subcommand(
        &beta_vpn,
        Commands::Connect {
            target: None,
            id: Some("cfg:shared".to_string()),
            selection: Some(alpha_sel.clone()),
            json: true,
        },
    )
    .await
    .expect_err("stale selection must fail");
    assert_eq!(err.code(), "stale_selection");
    assert_eq!(beta_calls.load(Ordering::Relaxed), 0);

    let pause_err = execute_subcommand(
        &beta_vpn,
        Commands::Pause {
            target: None,
            id: Some("ses:shared".to_string()),
            selection: Some(alpha_sel),
            json: true,
        },
    )
    .await
    .expect_err("stale selection must fail before capability check");
    assert_eq!(pause_err.code(), "stale_selection");
    assert_eq!(beta_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn compiled_binary_machine_actions_and_stale_selection() {
    let dir = TempDir::new("machine_actions");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("create home");
    fs::create_dir_all(&xdg_dir).expect("create xdg");

    let make_script = |name: &str, log: &Path| {
        write_executable_script(
            dir.path(),
            name,
            &format!(
                r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{log}"
case "${{1:-}}" in
  version) printf 'OpenVPN3/Linux v27.1 (openvpn3)\n' ;;
  configs-list) printf '{{}}\n' ;;
  sessions-list) printf '' ;;
  session-start) printf 'Session started\n' ;;
  session-manage) printf 'Session managed\n' ;;
  config-import) printf 'Configuration imported.  Configuration path: /net/openvpn/v3/configuration/cfg_new\n' ;;
  config-remove) printf 'Configuration removed\n' ;;
  config-manage) printf 'Configuration updated\n' ;;
  *) exit 0 ;;
esac
"#,
                log = log.display()
            ),
        )
    };

    let log_a = dir.path().join("a.log");
    let log_b = dir.path().join("b.log");
    let target_a = make_script("target_a", &log_a);
    let target_b = make_script("target_b", &log_b);
    configure_fake_openvpn3(&home_dir, &xdg_dir, &target_a);

    let status_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["status", "--json"])
        .output()
        .expect("run status");
    assert!(status_out.status.success());
    let snap: StatusSnapshot = serde_json::from_slice(&status_out.stdout).expect("parse status");
    let sel_a = snap.selection_identity;

    let ovpn = dir.path().join("test.ovpn");
    fs::write(&ovpn, "client\n").expect("write ovpn");
    let _ = fs::remove_file(&log_a);

    let machine_cmds: Vec<Vec<&str>> = vec![
        vec![
            "connect",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/configuration/cfg1",
            "--json",
        ],
        vec![
            "pause",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/sessions/ses1",
            "--json",
        ],
        vec![
            "resume",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/sessions/ses1",
            "--json",
        ],
        vec![
            "restart",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/sessions/ses1",
            "--json",
        ],
        vec![
            "disconnect",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/sessions/ses1",
            "--json",
        ],
        vec![
            "config",
            "import",
            ovpn.to_str().expect("utf8"),
            "--selection",
            &sel_a,
            "--json",
        ],
        vec![
            "config",
            "remove",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/configuration/cfg1",
            "--json",
        ],
        vec![
            "config",
            "rename",
            "--selection",
            &sel_a,
            "--id",
            "/net/openvpn/v3/configuration/cfg1",
            "--new-name",
            "Renamed",
            "--json",
        ],
    ];

    for args in &machine_cmds {
        let out = operettui_cmd(&home_dir, &xdg_dir)
            .args(args)
            .output()
            .expect("run machine action");
        assert!(
            out.status.success(),
            "args {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let inv_a = fs::read_to_string(&log_a).expect("read log_a");
    assert!(!inv_a.contains("configs-list"));
    assert!(!inv_a.contains("sessions-list"));

    // Switch to target_b and retry stale target_a machine actions
    configure_fake_openvpn3(&home_dir, &xdg_dir, &target_b);
    for args in &machine_cmds {
        let out = operettui_cmd(&home_dir, &xdg_dir)
            .args(args)
            .output()
            .expect("run stale machine action");
        assert!(!out.status.success(), "args {args:?} should fail stale");
        let env: ErrorEnvelope = serde_json::from_slice(&out.stderr).expect("parse err");
        assert_eq!(env.code, "stale_selection");
    }
    assert!(
        !log_b.exists(),
        "target_b must not be invoked on stale action"
    );
}

#[test]
fn read_commands_and_logs_follow_end_to_end() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let dir = TempDir::new("reads_and_logs");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    let inv_log = dir.path().join("inv.log");
    fs::create_dir_all(&home_dir).expect("home");
    fs::create_dir_all(&xdg_dir).expect("xdg");

    let script = write_executable_script(
        dir.path(),
        "fake_ovpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{inv}"
cmd="${{1:-}}"
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v27.2 (openvpn3)\nOpenVPN core 3.11.8 linux x86_64 64-bit\n'
    ;;
  configs-list)
    cat <<'EOF'
{{
  "/net/openvpn/v3/configuration/cfg1": {{
    "name": "OfficeVPN",
    "use_count": 2,
    "valid": true,
    "dco": false
  }}
}}
EOF
    ;;
  sessions-list)
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/ses1
     Created: 2026-12-18 22:19:15                       PID: 4242
       Owner: alice                                  Device: tun0
 Config name: OfficeVPN
Connected to: udp:198.51.100.10:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------
EOF
    ;;
  session-stats)
    cat <<'EOF'
{{
  "BYTES_IN": 1000,
  "BYTES_OUT": 500,
  "TUN_BYTES_IN": 900,
  "TUN_BYTES_OUT": 450,
  "N_RECONNECT": 1
}}
EOF
    ;;
  log)
    target="${{3:-}}"
    case "$target" in
      clean)
        printf '2026-12-18 [STATUS] Connected\n'
        printf '2026-12-18 [INFO] Done\n'
        exit 0
        ;;
      fail)
        printf '2026-12-18 [WARN] Dropping\n'
        exit 7
        ;;
      sigint)
        printf '%s\n' "$$"
        exec sleep 60
        ;;
      *)
        exit 2
        ;;
    esac
    ;;
  *)
    exit 2
    ;;
esac
"#,
            inv = inv_log.display()
        ),
    );
    let configured = configure_fake_openvpn3(&home_dir, &xdg_dir, &script);
    let sel = configured.selection_identity;

    // configs / config list / config ls parity
    let configs_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["configs", "--json"])
        .output()
        .expect("configs");
    assert!(configs_out.status.success());
    let list_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["config", "list", "--json"])
        .output()
        .expect("config list");
    assert!(list_out.status.success());
    let ls_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["config", "ls", "--json"])
        .output()
        .expect("config ls");
    assert!(ls_out.status.success());
    assert_eq!(configs_out.stdout, list_out.stdout);
    assert_eq!(configs_out.stdout, ls_out.stdout);
    let configs_json: serde_json::Value =
        serde_json::from_slice(&configs_out.stdout).expect("configs json");
    assert_eq!(configs_json["selection_identity"], sel);
    assert_eq!(configs_json["configs"][0]["name"], "OfficeVPN");

    // sessions
    let sessions_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["sessions", "--json"])
        .output()
        .expect("sessions");
    assert!(sessions_out.status.success());
    let sessions_json: serde_json::Value =
        serde_json::from_slice(&sessions_out.stdout).expect("sessions json");
    assert_eq!(sessions_json["selection_identity"], sel);
    assert_eq!(sessions_json["connected_count"], 1);
    assert_eq!(sessions_json["paused_count"], 0);
    assert_eq!(
        sessions_json["sessions"][0]["path"],
        "/net/openvpn/v3/sessions/ses1"
    );

    // stats (all, positional, machine, stale)
    let stats_all = operettui_cmd(&home_dir, &xdg_dir)
        .args(["stats", "--json"])
        .output()
        .expect("stats all");
    assert!(stats_all.status.success());
    let stats_target = operettui_cmd(&home_dir, &xdg_dir)
        .args(["stats", "tun0", "--json"])
        .output()
        .expect("stats target");
    assert!(stats_target.status.success());
    let stats_machine = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "stats",
            "--selection",
            &sel,
            "--id",
            "/net/openvpn/v3/sessions/ses1",
            "--json",
        ])
        .output()
        .expect("stats machine");
    assert!(stats_machine.status.success());
    assert_eq!(stats_all.stdout, stats_target.stdout);
    assert_eq!(stats_all.stdout, stats_machine.stdout);

    fs::write(&inv_log, "").expect("clear log");
    let stats_stale = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "stats",
            "--selection",
            "stale",
            "--id",
            "/net/openvpn/v3/sessions/ses1",
            "--json",
        ])
        .output()
        .expect("stats stale");
    assert!(!stats_stale.status.success());
    let env: ErrorEnvelope = serde_json::from_slice(&stats_stale.stderr).expect("stale envelope");
    assert_eq!(env.code, "stale_selection");
    assert_eq!(fs::read_to_string(&inv_log).expect("log"), "");

    // logs finite history rejected without touching backend
    let out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["logs", "tun0", "--json"])
        .output()
        .expect("unsupported logs");
    assert!(!out.status.success());
    let env: ErrorEnvelope = serde_json::from_slice(&out.stderr).expect("err envelope");
    assert_eq!(env.code, "unsupported_operation");
    assert_eq!(fs::read_to_string(&inv_log).expect("log"), "");

    // logs --selection stale rejected without touching backend
    let logs_stale = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            "stale",
            "--id",
            "clean",
            "--follow",
            "--json",
        ])
        .output()
        .expect("logs stale");
    assert!(!logs_stale.status.success());
    let env: ErrorEnvelope = serde_json::from_slice(&logs_stale.stderr).expect("stale logs env");
    assert_eq!(env.code, "stale_selection");
    assert_eq!(fs::read_to_string(&inv_log).expect("log"), "");

    // logs --follow clean EOF
    let clean = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "clean",
            "--follow",
            "--json",
        ])
        .output()
        .expect("logs clean");
    assert!(clean.status.success());
    assert_eq!(clean.stderr, Vec::<u8>::new());
    let clean_lines: Vec<serde_json::Value> = String::from_utf8(clean.stdout)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("ndjson"))
        .collect();
    assert_eq!(clean_lines.len(), 2);
    assert_eq!(clean_lines[0]["type"], "log");
    assert_eq!(clean_lines[0]["level"], "status");
    assert_eq!(clean_lines[0]["session"], "clean");
    assert_eq!(clean_lines[1]["level"], "info");

    // logs --follow mid-stream failure (exit 7)
    let fail = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "fail",
            "--follow",
            "--json",
        ])
        .output()
        .expect("logs fail");
    assert!(!fail.status.success());
    let fail_lines: Vec<serde_json::Value> = String::from_utf8(fail.stdout)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("ndjson"))
        .collect();
    assert_eq!(fail_lines.len(), 1);
    assert_eq!(fail_lines[0]["level"], "warn");
    let fail_env: ErrorEnvelope = serde_json::from_slice(&fail.stderr).expect("err env");
    assert_eq!(fail_env.code, "backend_failure");
    assert!(fail_env.error.contains("exit 7"));

    // logs --follow cancelled with SIGINT exits 130 and terminates child
    let mut child = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "sigint",
            "--follow",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn logs sigint");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);
    let mut first_line = String::new();
    let read_n = reader.read_line(&mut first_line).expect("read first line");
    assert!(read_n > 0);
    let first_json: serde_json::Value = serde_json::from_str(&first_line).expect("first ndjson");
    let log_child_pid: u32 = first_json["message"]
        .as_str()
        .expect("pid str")
        .trim()
        .parse()
        .expect("pid u32");

    let kill_status = StdCommand::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("send SIGINT");
    assert!(kill_status.success());

    let wait_status = child.wait().expect("wait operettui");
    assert_eq!(wait_status.code(), Some(130));
    let mut stderr_buf = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().expect("stderr"), &mut stderr_buf)
        .expect("read stderr");
    assert_eq!(stderr_buf, "");

    let child_pid_str = log_child_pid.to_string();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let alive = StdCommand::new("kill")
            .args(["-0", &child_pid_str])
            .output()
            .expect("kill -0")
            .status
            .success();
        if !alive {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !StdCommand::new("kill")
            .args(["-0", &child_pid_str])
            .output()
            .expect("kill -0 final")
            .status
            .success(),
        "log child PID {child_pid_str} should terminate after SIGINT"
    );
}

#[test]
fn v20_fake_binary_probe_fallback_and_no_tag_replay() {
    let dir = TempDir::new("v20_bin");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    let inv_log = dir.path().join("inv.log");
    let ovpn = dir.path().join("profile.ovpn");
    fs::create_dir_all(&home_dir).expect("home");
    fs::create_dir_all(&xdg_dir).expect("xdg");
    fs::write(&ovpn, "client\n").expect("ovpn");

    let script = write_executable_script(
        dir.path(),
        "fake_v20",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{inv}"
cmd="${{1:-}}"
arg2="${{2:-}}"
if [ "$arg2" = "--help" ]; then
  case "$cmd" in
    configs-list)
      printf 'openvpn3: configs-list\n   -h | --help - Help\n'
      exit 0 ;;
    config-import)
      printf 'openvpn3: config-import\n   -h | --help - Help\n   -c | --config FILE - Config\n   -p | --persistent - Persist\n'
      exit 0 ;;
    config-manage)
      printf 'openvpn3: config-manage\n   -h | --help - Help\n   -o | --path PATH - Path\n   -r | --rename NAME - Rename\n'
      exit 0 ;;
    config-remove)
      printf 'openvpn3: config-remove\n   -h | --help - Help\n   -o | --path PATH - Path\n'
      exit 0 ;;
    session-stats)
      printf 'openvpn3: session-stats\n   -h | --help - Help\n   -o | --path PATH - Path\n'
      exit 0 ;;
    session-manage)
      printf 'openvpn3: session-manage\n   -h | --help - Help\n   -P | --pause - Pause\n   -R | --resume - Resume\n   --restart - Restart\n'
      exit 0 ;;
    log)
      printf 'openvpn3: log\n   -h | --help - Help\n   --session-path PATH - Path\n'
      exit 0 ;;
  esac
fi
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v20 (openvpn3)\nOpenVPN core 3.7.2 linux x86_64 64-bit\n'
    ;;
  configs-list)
    if [ "$arg2" = "--json" ]; then
      echo "openvpn3/configs-list: unrecognized option '--json'" >&2
      exit 8
    fi
    cat <<'EOF'
Configuration path
Imported                        Last used                 Used
Name                                                      Owner
------------------------------------------------------------------------------
/net/openvpn/v3/configuration/aaaaaaaa11111111bbbbbbbb22222222cccc
Wed Dec  4 14:49:49 2024        Thu Dec  5 08:15:00 2024  5
Legacy Office VPN                                         alice
------------------------------------------------------------------------------
EOF
    ;;
  sessions-list)
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/ses_none
     Created: Thu Dec  5 08:15:00 2024                       PID: 12345
       Owner: alice                                          Device: tun0
 Session name: (None)
 Config name: Legacy Office VPN
Connected to: (None)
      Status: Connection, Client connected
-----------------------------------------------------------------------------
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
  *)
    exit 2
    ;;
esac
"#,
            inv = inv_log.display()
        ),
    );
    configure_fake_openvpn3(&home_dir, &xdg_dir, &script);

    let probe_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--probe", "--json"])
        .output()
        .expect("probe");
    assert!(probe_out.status.success());
    let probe_json: BackendShowDto = serde_json::from_slice(&probe_out.stdout).expect("probe json");
    let probe = probe_json.probe.expect("probe present");
    assert!(probe.installed);
    assert!(probe.runtime_ready);
    assert!(!probe.capabilities.import_tags);
    assert!(!probe.capabilities.log_history);
    assert!(probe.capabilities.manage_config);

    let probe_text_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["backend", "show", "--probe"])
        .output()
        .expect("probe text");
    assert!(probe_text_out.status.success());
    let probe_text = String::from_utf8_lossy(&probe_text_out.stdout);
    assert!(probe_text.contains("Capabilities:"));

    let configs_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["configs", "--json"])
        .output()
        .expect("configs fallback");
    assert!(configs_out.status.success());
    let configs_json: serde_json::Value =
        serde_json::from_slice(&configs_out.stdout).expect("configs json");
    assert_eq!(configs_json["configs"][0]["name"], "Legacy Office VPN");
    assert_eq!(configs_json["configs"][0]["acl"]["owner"], "alice");
    assert!(
        configs_json["configs"][0]["acl"]
            .get("public_access")
            .is_none()
    );
    assert!(
        configs_json["configs"][0]["acl"]
            .get("locked_down")
            .is_none()
    );

    let sessions_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["sessions", "--json"])
        .output()
        .expect("sessions fallback");
    assert!(sessions_out.status.success());
    let sessions_json: serde_json::Value =
        serde_json::from_slice(&sessions_out.stdout).expect("sessions json");
    assert!(sessions_json["sessions"][0]["connected_to"].is_null());

    fs::write(&inv_log, "").expect("clear log");
    let tag_out = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "config",
            "import",
            ovpn.to_str().expect("utf8"),
            "--tag",
            "corp",
            "--json",
        ])
        .output()
        .expect("import with tag");
    assert!(!tag_out.status.success());
    let env: ErrorEnvelope = serde_json::from_slice(&tag_out.stderr).expect("err envelope");
    assert_eq!(env.code, "unsupported_operation");
    let log_text = fs::read_to_string(&inv_log).expect("read log");
    assert_eq!(
        log_text
            .lines()
            .filter(|l| l.starts_with("config-import"))
            .count(),
        1,
        "import --tag must not replay without --tag"
    );
}

fn err_kind(err: &CliError) -> &'static str {
    match err {
        CliError::Core(CoreError::AmbiguousTarget { .. }) => "ambiguous",
        CliError::Core(CoreError::TargetNotFound { .. }) => "not_found",
        _ => "other",
    }
}

fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
    let pid_str = pid.to_string();
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        let alive = StdCommand::new("kill")
            .args(["-0", &pid_str])
            .output()
            .expect("kill -0")
            .status
            .success();
        if !alive {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    !StdCommand::new("kill")
        .args(["-0", &pid_str])
        .output()
        .expect("kill -0 final")
        .status
        .success()
}

fn wait_for_child_exit(
    label: &str,
    child: &mut std::process::Child,
    timeout: Duration,
) -> std::process::ExitStatus {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        if std::time::Instant::now() >= deadline {
            let pid = child.id();
            let _ = child.kill();
            let _ = child.wait();
            panic!("{label}: child process {pid} did not exit within {timeout:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn log_stream_graceful_sigterm_cleanup_and_forced_kill_fallback() {
    let dir = TempDir::new("log_graceful");
    let marker = dir.path().join("cleanup_done");
    let graceful_script = write_executable_script(
        dir.path(),
        "fake_log_graceful",
        &format!(
            r#"#!/bin/sh
trap 'kill "$sleep_pid" 2>/dev/null || true; printf "done\n" > "{marker}"; exit 0' TERM
printf '%s\n' "$$"
sleep 30 &
sleep_pid=$!
wait "$sleep_pid"
"#,
            marker = marker.display()
        ),
    );
    let backend = CliBackend::new(&graceful_script);
    let mut stream = backend
        .stream_logs(&SessionId::new("s1"), 4)
        .await
        .expect("start graceful log");
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("pid line")
        .expect("some")
        .expect("ok");
    let pid: u32 = first.raw.trim().parse().expect("pid");
    tokio::time::timeout(Duration::from_secs(5), stream.shutdown())
        .await
        .expect("graceful shutdown completes");
    assert!(
        marker.exists(),
        "SIGTERM trap handler must finish before shutdown returns"
    );
    assert!(wait_for_pid_exit(pid, Duration::from_secs(2)));

    let stubborn_script = write_executable_script(
        dir.path(),
        "fake_log_stubborn",
        "#!/bin/sh\ntrap '' TERM\nprintf '%s\\n' \"$$\"\nwhile true; do sleep 1; done\n",
    );
    let backend =
        CliBackend::new(&stubborn_script).with_graceful_stop_timeout(Duration::from_millis(200));
    let mut stream = backend
        .stream_logs(&SessionId::new("s2"), 4)
        .await
        .expect("start stubborn log");
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("pid line")
        .expect("some")
        .expect("ok");
    let pid: u32 = first.raw.trim().parse().expect("pid");
    tokio::time::timeout(Duration::from_secs(5), stream.shutdown())
        .await
        .expect("forced-kill fallback completes");
    assert!(wait_for_pid_exit(pid, Duration::from_secs(2)));
}

#[test]
fn logs_follow_separates_stderr_and_handles_sigterm_flood_startup_and_hangup() {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;

    let dir = TempDir::new("logs_follow_fixes");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    let marker = dir.path().join("term_cleanup");
    let sessions_ready = dir.path().join("sessions_ready");
    fs::create_dir_all(&home_dir).expect("home");
    fs::create_dir_all(&xdg_dir).expect("xdg");

    let script = write_executable_script(
        dir.path(),
        "fake_ovpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
cmd="${{1:-}}"
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v27.2 (openvpn3)\n'
    ;;
  sessions-list)
    printf 'ready\n' > "{sessions_ready}"
    exec sleep 30
    ;;
  log)
    target="${{3:-}}"
    case "$target" in
      missing)
        echo "openvpn3/log: ** ERROR ** Session not found" >&2
        exit 8
        ;;
      flood)
        printf 'PID=%s\n' "$$"
        line="$(printf '%08192d' 0)"
        while true; do
          printf '%s\n' "$line"
        done
        ;;
      graceful)
        trap 'kill "$sleep_pid" 2>/dev/null || true; printf "cleaned\n" > "{marker}"; exit 0' TERM
        printf '%s\n' "$$"
        sleep 30 &
        sleep_pid=$!
        wait "$sleep_pid"
        ;;
      quiet)
        printf '%s\n' "$$"
        exec sleep 30
        ;;
      *)
        exit 2
        ;;
    esac
    ;;
  *)
    exit 2
    ;;
esac
"#,
            marker = marker.display(),
            sessions_ready = sessions_ready.display()
        ),
    );
    let configured = configure_fake_openvpn3(&home_dir, &xdg_dir, &script);
    let sel = configured.selection_identity;

    // 1. Finding 2: stderr diagnostic stays out of stdout NDJSON and populates stderr envelope.
    let missing = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "missing",
            "--follow",
            "--json",
        ])
        .output()
        .expect("logs missing");
    assert!(!missing.status.success());
    assert_eq!(missing.stdout, Vec::<u8>::new());
    let env: ErrorEnvelope = serde_json::from_slice(&missing.stderr).expect("err env");
    assert_eq!(env.code, "backend_failure");
    assert!(env.error.contains("Session not found"));
    assert!(env.error.contains("exit 8"));

    // 2. Finding 1: slow consumer with full stdout pipe still exits 143 on SIGTERM.
    let mut flood = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "flood",
            "--follow",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn flood");
    let mut flood_reader = BufReader::new(flood.stdout.take().expect("flood stdout"));
    let mut first_line = String::new();
    assert!(flood_reader.read_line(&mut first_line).expect("read pid") > 0);
    let first_json: serde_json::Value = serde_json::from_str(&first_line).expect("ndjson");
    let flood_pid: u32 = first_json["message"]
        .as_str()
        .expect("msg")
        .strip_prefix("PID=")
        .expect("PID=")
        .trim()
        .parse()
        .expect("pid");
    // Give the child a moment to fill the OS pipe buffer without draining stdout.
    thread::sleep(Duration::from_millis(150));
    assert!(
        StdCommand::new("kill")
            .args(["-TERM", &flood.id().to_string()])
            .status()
            .expect("SIGTERM flood")
            .success()
    );
    let flood_status = wait_for_child_exit("flood", &mut flood, Duration::from_secs(5));
    assert_eq!(flood_status.code(), Some(143));
    assert!(wait_for_pid_exit(flood_pid, Duration::from_secs(5)));
    let mut drained = Vec::new();
    flood_reader.read_to_end(&mut drained).expect("drain flood");
    let drained_text = String::from_utf8(drained).expect("flood utf8");
    assert!(drained_text.ends_with('\n'));
    for line in drained_text.lines() {
        let _val: serde_json::Value = serde_json::from_str(line).expect("valid NDJSON line");
    }

    // 3. Finding 3: SIGTERM during sessions-list lookup returns 143 promptly.
    let mut startup = operettui_cmd(&home_dir, &xdg_dir)
        .args(["logs", "tun0", "--follow", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn startup");
    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !sessions_ready.exists() {
        assert!(
            std::time::Instant::now() < ready_deadline,
            "sessions-list did not start within 5s"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        StdCommand::new("kill")
            .args(["-TERM", &startup.id().to_string()])
            .status()
            .expect("SIGTERM startup")
            .success()
    );
    let startup_status = wait_for_child_exit("startup", &mut startup, Duration::from_secs(5));
    assert_eq!(startup_status.code(), Some(143));

    // 4. Finding 4: SIGTERM waits for child's TERM cleanup handler before exiting 143.
    let mut graceful = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "graceful",
            "--follow",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn graceful");
    let mut g_reader = BufReader::new(graceful.stdout.take().expect("graceful stdout"));
    let mut g_line = String::new();
    assert!(g_reader.read_line(&mut g_line).expect("read g pid") > 0);
    let g_pid: u32 = serde_json::from_str::<serde_json::Value>(&g_line).expect("ndjson")["message"]
        .as_str()
        .expect("msg")
        .trim()
        .parse()
        .expect("pid");
    assert!(
        StdCommand::new("kill")
            .args(["-TERM", &graceful.id().to_string()])
            .status()
            .expect("SIGTERM graceful")
            .success()
    );
    let g_status = wait_for_child_exit("graceful", &mut graceful, Duration::from_secs(5));
    assert_eq!(g_status.code(), Some(143));
    assert!(marker.exists(), "graceful TERM trap must have executed");
    assert!(wait_for_pid_exit(g_pid, Duration::from_secs(5)));

    // 5. Finding 5: quiet pipe reader close exits 0 and terminates child promptly.
    let mut quiet = operettui_cmd(&home_dir, &xdg_dir)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "quiet",
            "--follow",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn quiet");
    let mut q_reader = BufReader::new(quiet.stdout.take().expect("quiet stdout"));
    let mut q_line = String::new();
    assert!(q_reader.read_line(&mut q_line).expect("read q pid") > 0);
    let q_pid: u32 = serde_json::from_str::<serde_json::Value>(&q_line).expect("ndjson")["message"]
        .as_str()
        .expect("msg")
        .trim()
        .parse()
        .expect("pid");
    drop(q_reader);
    let q_status = wait_for_child_exit("quiet", &mut quiet, Duration::from_secs(5));
    assert_eq!(q_status.code(), Some(0));
    let mut q_err = String::new();
    quiet
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut q_err)
        .expect("read stderr");
    assert_eq!(q_err, "");
    assert!(wait_for_pid_exit(q_pid, Duration::from_secs(5)));
}

#[test]
fn v20_dco_device_and_57_byte_double_space_profile_resolve_end_to_end() {
    let dir = TempDir::new("v20_dco_col");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("home");
    fs::create_dir_all(&xdg_dir).expect("xdg");

    let name_57 = format!("Corp  VPN {}", "x".repeat(47));
    assert_eq!(name_57.len(), 57);
    let script = write_executable_script(
        dir.path(),
        "fake_v20_dco",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
cmd="${{1:-}}"
arg2="${{2:-}}"
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v20 (openvpn3)\n'
    ;;
  configs-list)
    if [ "$arg2" = "--json" ]; then
      echo "openvpn3/configs-list: unrecognized option '--json'" >&2
      exit 8
    fi
    cat <<'EOF'
Configuration path
Imported                        Last used                 Used
Name                                                      Owner
------------------------------------------------------------------------------
/net/openvpn/v3/configuration/cfg_57
Wed Dec  4 14:49:49 2024                                  1
{name_57} alice
------------------------------------------------------------------------------
EOF
    ;;
  sessions-list)
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/ses_dco
     Created: Wed Dec  4 14:50:00 2024                  PID: 7890
       Owner: alice                                  Device: tun0 (DCO)
 Config name: {name_57}
Session name: 198.51.100.30:1194 (udp)
      Status: Connection, Client connected
-----------------------------------------------------------------------------
EOF
    ;;
  session-stats)
    if [ "$arg2" = "--json" ]; then
      echo "openvpn3/session-stats: unrecognized option '--json'" >&2
      exit 8
    fi
    cat <<'EOF'
Connection statistics:
     BYTES_IN...............................1234
    BYTES_OUT...............................5678
EOF
    ;;
  session-start)
    printf 'Session started: /net/openvpn/v3/sessions/ses_dco\n'
    ;;
  log)
    printf 'Client INFO: Connected via DCO\n'
    exit 0
    ;;
  *)
    exit 2
    ;;
esac
"#
        ),
    );
    configure_fake_openvpn3(&home_dir, &xdg_dir, &script);

    let stats_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["stats", "tun0", "--json"])
        .output()
        .expect("stats tun0");
    assert!(
        stats_out.status.success(),
        "stats failed: {}",
        String::from_utf8_lossy(&stats_out.stderr)
    );
    let stats_json: serde_json::Value = serde_json::from_slice(&stats_out.stdout).expect("json");
    assert_eq!(
        stats_json["stats"]["/net/openvpn/v3/sessions/ses_dco"]["BYTES_IN"],
        1234
    );

    let logs_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["logs", "tun0", "--follow", "--json"])
        .output()
        .expect("logs tun0");
    assert!(
        logs_out.status.success(),
        "logs failed: {}",
        String::from_utf8_lossy(&logs_out.stderr)
    );
    let log_json: serde_json::Value = serde_json::from_slice(&logs_out.stdout).expect("ndjson");
    assert_eq!(log_json["level"], "info");

    let sessions_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["sessions", "--json"])
        .output()
        .expect("sessions");
    assert!(sessions_out.status.success());
    let sessions_json: serde_json::Value =
        serde_json::from_slice(&sessions_out.stdout).expect("sessions json");
    assert_eq!(sessions_json["sessions"][0]["device"], "tun0");
    assert_eq!(sessions_json["sessions"][0]["dco"], true);

    let conn_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["connect", &name_57, "--json"])
        .output()
        .expect("connect 57-byte profile");
    assert!(
        conn_out.status.success(),
        "connect failed: {}",
        String::from_utf8_lossy(&conn_out.stderr)
    );
    let outcome: CommandOutcome = serde_json::from_slice(&conn_out.stdout).expect("outcome");
    assert_eq!(outcome.target, "/net/openvpn/v3/configuration/cfg_57");
}

#[test]
fn v27_renamed_config_session_target_resolution() {
    let dir = TempDir::new("v27_renamed");
    let home_dir = dir.path().join("home");
    let xdg_dir = dir.path().join("xdg");
    fs::create_dir_all(&home_dir).expect("home");
    fs::create_dir_all(&xdg_dir).expect("xdg");

    let script = write_executable_script(
        dir.path(),
        "fake_v27_renamed",
        r#"#!/usr/bin/env sh
set -eu
cmd="${1:-}"
case "$cmd" in
  version)
    printf 'OpenVPN3/Linux v27.2 (openvpn3)\n'
    ;;
  sessions-list)
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/ses_renamed
     Created: 2026-12-04 14:49:59                       PID: 12345
       Owner: tester                                 Device: tun0
 Config name: OldName  (Current name: NewName)
Connected to: udp:198.51.100.10:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------
EOF
    ;;
  session-stats)
    cat <<'EOF'
{
  "BYTES_IN": 100,
  "BYTES_OUT": 200,
  "KEEPALIVE_TIMEOUT": 0,
  "N_RECONNECT": 0,
  "PACKETS_IN": 1,
  "PACKETS_OUT": 2,
  "TUN_BYTES_IN": 80,
  "TUN_BYTES_OUT": 160,
  "TUN_PACKETS_IN": 1,
  "TUN_PACKETS_OUT": 2
}
EOF
    ;;
  log)
    printf 'renamed session log line\n'
    exit 0
    ;;
  *)
    exit 2
    ;;
esac
"#,
    );
    configure_fake_openvpn3(&home_dir, &xdg_dir, &script);

    let sessions_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["sessions", "--json"])
        .output()
        .expect("sessions");
    assert!(sessions_out.status.success());
    let sessions_json: serde_json::Value =
        serde_json::from_slice(&sessions_out.stdout).expect("sessions json");
    assert_eq!(
        sessions_json["sessions"][0]["config_name"],
        "OldName  (Current name: NewName)"
    );

    let stats_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["stats", "NewName", "--json"])
        .output()
        .expect("stats NewName");
    assert!(
        stats_out.status.success(),
        "stats failed: {}",
        String::from_utf8_lossy(&stats_out.stderr)
    );
    let stats_json: serde_json::Value =
        serde_json::from_slice(&stats_out.stdout).expect("stats json");
    assert!(
        stats_json["stats"]
            .get("/net/openvpn/v3/sessions/ses_renamed")
            .is_some()
    );

    let logs_out = operettui_cmd(&home_dir, &xdg_dir)
        .args(["logs", "NewName", "--follow", "--json"])
        .output()
        .expect("logs NewName");
    assert!(
        logs_out.status.success(),
        "logs failed: {}",
        String::from_utf8_lossy(&logs_out.stderr)
    );
    let logs_text = String::from_utf8(logs_out.stdout).expect("logs utf8");
    let first: serde_json::Value =
        serde_json::from_str(logs_text.lines().next().expect("log line")).expect("ndjson");
    assert_eq!(first["session"], "/net/openvpn/v3/sessions/ses_renamed");
    assert_eq!(first["message"], "renamed session log line");
}

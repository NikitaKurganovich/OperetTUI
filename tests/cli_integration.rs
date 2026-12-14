#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use operettui_cli::cli::{Commands, ConfigCommands};
use operettui_cli::error::Error as CliError;
use operettui_cli::headless::execute_subcommand;
use operettui_cli::output::{CommandOutcome, StatusSnapshot};
use operettui_cli::update::UpdateCheck;
use operettui_core::app::action::BackendEvent;
use operettui_core::app::{App, ConfirmAction, FocusPane, ImportField, ImportModal};
use operettui_core::backend::VpnBackend;
use operettui_core::domain::{
    ConfigId, ConfigProfile, ImportConfigRequest, LogEntry, LogLevel, Session, SessionAction,
    SessionId, SessionStats, SessionStatusKind,
};
use operettui_core::error::Error as CoreError;
use operettui_platform_linux::cli_backend::CliBackend;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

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

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(usize::from(buf.area.height));
    for y in 0..buf.area.height {
        let mut line = String::with_capacity(usize::from(buf.area.width));
        for x in 0..buf.area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        lines.push(line);
    }
    lines.join("\n")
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
        .expect("line 1 present");
    assert_eq!(first.level, LogLevel::Status);
    assert!(first.raw.contains("Connected to peer"));

    let second = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("log line 2 in time")
        .expect("line 2 present");
    assert_eq!(second.level, LogLevel::Warn);
    drop(stream);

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
    let backend = CliBackend::new(script);

    let disconnected = execute_subcommand(
        &backend,
        Commands::Disconnect {
            target: "/net/openvpn/v3/sessions/explicit".to_string(),
            json: true,
        },
    )
    .await
    .expect("explicit disconnect succeeds");
    let outcome: CommandOutcome = serde_json::from_str(&disconnected).expect("valid JSON");
    assert_eq!(outcome.target, "/net/openvpn/v3/sessions/explicit");

    let connected = execute_subcommand(
        &backend,
        Commands::Connect {
            target: "/net/openvpn/v3/configuration/explicit".to_string(),
            json: true,
        },
    )
    .await
    .expect("explicit connect succeeds");
    let outcome: CommandOutcome = serde_json::from_str(&connected).expect("valid JSON");
    assert_eq!(outcome.target, "/net/openvpn/v3/configuration/explicit");

    let invocations = fs::read_to_string(inv_log).expect("read invocation log");
    assert!(!invocations.contains("sessions-list"));
    assert!(!invocations.contains("configs-list"));
    assert!(invocations.contains("session-manage"));
    assert!(invocations.contains("session-start"));
}

#[test]
fn ui_explains_when_live_logs_are_unsupported() {
    let mut app = App::new();
    app.set_capabilities(operettui_core::domain::BackendCapabilities {
        live_logs: false,
        ..operettui_core::domain::BackendCapabilities::permissive()
    });
    app.set_focus(FocusPane::Logs);
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| operettui_terminal::ui::render(frame, &app))
        .expect("draw unsupported logs");
    let text = buffer_text(&terminal)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("Live logs are not supported by this"));
    assert!(text.contains("backend."));
}

#[test]
fn ui_renders_empty_populated_modals_and_narrow_terminals_without_panic() {
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).expect("test terminal");

    // 1. Empty state
    let empty_app = App::new();
    terminal
        .draw(|f| operettui_terminal::ui::render(f, &empty_app))
        .expect("draw empty");
    let text = buffer_text(&terminal);
    assert!(text.contains("OperetTUI"));
    assert!(text.contains("[1] Sessions (0)"));
    assert!(text.contains("[2] Details & Stats"));
    assert!(text.contains("[3] Configs (0)"));
    assert!(text.contains("[4] Logs"));
    assert!(text.contains("No configuration profiles found"));

    // 2. Populated state
    let mut app = App::new();
    let now = Instant::now();
    app.apply_backend_event(
        BackendEvent::VersionLoaded(Ok("OpenVPN3/Linux v27.1".to_string())),
        now,
    );
    app.apply_backend_event(
        BackendEvent::SnapshotLoaded {
            configs: Ok(vec![ConfigProfile {
                id: ConfigId::new("/net/openvpn/v3/configuration/cfg1"),
                name: "RackNerd".to_string(),
                imported: Some("2026-12-04 14:49:49".to_string()),
                imported_tstamp: Some(1_796_384_989),
                last_used: Some("2026-12-04 14:49:59".to_string()),
                last_used_tstamp: Some(1_796_384_999),
                use_count: 1,
                dco: false,
                valid: true,
                transfer_owner_session: false,
                tags: Vec::new(),
                acl: None,
            }]),
            sessions: Ok(vec![Session {
                id: SessionId::new("/net/openvpn/v3/sessions/ses1"),
                config_name: "RackNerd".to_string(),
                created: Some("2026-12-04 14:49:59".to_string()),
                pid: Some(241_999),
                owner: Some("babananick".to_string()),
                device: Some("tun0".to_string()),
                connected_to: Some("udp:142.11.255.34:1194".to_string()),
                status: "Connection, Client connected".to_string(),
                status_kind: SessionStatusKind::Connected,
            }]),
            stats: Some((
                SessionId::new("/net/openvpn/v3/sessions/ses1"),
                Ok(SessionStats {
                    bytes_in: 1_048_576,
                    bytes_out: 524_288,
                    tun_bytes_in: 1_048_576,
                    tun_bytes_out: 524_288,
                    tun_packets_in: 1200,
                    tun_packets_out: 900,
                    n_reconnect: 2,
                    keepalive_timeout: 1,
                    ..SessionStats::default()
                }),
            )),
        },
        now,
    );
    app.apply_backend_event(
        BackendEvent::LogReceived {
            session_id: SessionId::new("/net/openvpn/v3/sessions/ses1"),
            entry: LogEntry {
                raw: "2026-12-05 [STATUS] Client connected".to_string(),
                level: LogLevel::Status,
            },
        },
        now,
    );
    app.set_focus(FocusPane::Sessions);

    terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw populated");
    let text = buffer_text(&terminal);
    assert!(text.contains("RackNerd"));
    assert!(text.contains("tun0"));
    assert!(text.contains("1.0 MiB"));
    assert!(text.contains("Client connected"));

    // 3. Help overlay
    app.set_show_help(true);
    terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw help modal");
    assert!(buffer_text(&terminal).contains("OperetTUI Keybindings"));
    app.set_show_help(false);

    // 4. Confirm modal
    app.set_confirm(Some(ConfirmAction::ManageSession {
        session_id: SessionId::new("/net/openvpn/v3/sessions/ses1"),
        config_name: "RackNerd".to_string(),
        action: SessionAction::Disconnect,
    }));
    terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw confirm modal");
    let confirm_text = buffer_text(&terminal);
    assert!(confirm_text.contains("Confirm Disconnect"));
    assert!(confirm_text.contains("Disconnect active session"));

    // 5. Narrow terminal edge case
    let narrow_backend = TestBackend::new(40, 12);
    let mut narrow_terminal = Terminal::new(narrow_backend).expect("narrow terminal");
    narrow_terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw narrow terminal without panic");

    // 6. Short terminal collapses bottom panes while preserving Sessions & Details
    let short_backend = TestBackend::new(80, 14);
    let mut short_terminal = Terminal::new(short_backend).expect("short terminal");
    short_terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw short terminal");
    let short_text = buffer_text(&short_terminal);
    assert!(short_text.contains("[1] Sessions (1)"));
    assert!(short_text.contains("[2] Details & Stats"));
    assert!(short_text.contains("[3] Configs & [4] Logs collapsed"));
    assert!(!short_text.contains("[3] Configs (1)"));
    assert!(!short_text.contains("[4] Logs (RackNerd)"));

    // 7. Tiny terminal displays too-small notice cleanly
    let tiny_backend = TestBackend::new(36, 8);
    let mut tiny_terminal = Terminal::new(tiny_backend).expect("tiny terminal");
    tiny_terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw tiny terminal");
    let tiny_text = buffer_text(&tiny_terminal);
    assert!(tiny_text.contains("Terminal too small"));
    assert!(tiny_text.contains("min 40x10"));
    assert!(!tiny_text.contains("[1] Sessions"));

    // 8. ImportModal states (default, filled with hint, validation error)
    app.set_confirm(None);
    let modal = ImportModal {
        file_path: "/tmp/office.ovpn".to_string(),
        name: "Office".to_string(),
        tags: "corp, eu".to_string(),
        active_field: ImportField::FilePath,
        completion_hint: Some("Matches: office.ovpn, office-eu.conf".to_string()),
        ..ImportModal::default()
    };
    app.set_import_modal(Some(modal));
    terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw import modal with hint");
    let import_text = buffer_text(&terminal);
    assert!(import_text.contains("Import OpenVPN Profile"));
    assert!(import_text.contains("/tmp/office.ovpn_"));
    assert!(import_text.contains("Matches: office.ovpn"));

    if let Some(m) = app.import_modal_mut() {
        m.completion_hint = None;
        m.validation_error = Some("File not found".to_string());
    }
    terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw import modal with error");
    assert!(buffer_text(&terminal).contains("Error: File not found"));

    // 9. RemoveConfig confirm modal with active-session warning
    app.set_import_modal(None);
    app.set_confirm(Some(ConfirmAction::RemoveConfig {
        config_id: ConfigId::new("/net/openvpn/v3/configuration/cfg1"),
        config_name: "RackNerd".to_string(),
        has_active_session: true,
    }));
    terminal
        .draw(|f| operettui_terminal::ui::render(f, &app))
        .expect("draw remove config confirm modal");
    let remove_confirm_text = buffer_text(&terminal);
    assert!(remove_confirm_text.contains("Confirm Remove Config"));
    assert!(remove_confirm_text.contains("WARNING"));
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
  "TUN_BYTES_OUT": 1800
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

    let backend = CliBackend::new(&script);

    let no_stats_out = execute_subcommand(
        &backend,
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

    let full_bin = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "--openvpn3-bin",
            script.to_str().expect("utf8 path"),
            "status",
            "--json",
        ])
        .output()
        .expect("run operettui status --json");
    assert!(full_bin.status.success());
    let snap: StatusSnapshot =
        serde_json::from_slice(&full_bin.stdout).expect("parse binary status json");
    assert_eq!(snap.backend, "openvpn3-linux");
    assert!(snap.capabilities.pause_resume);
    assert_eq!(snap.configs.len(), 3);
    assert_eq!(
        snap.stats
            .get("/net/openvpn/v3/sessions/ses1")
            .map(|s| s.tun_bytes_in),
        Some(3500)
    );

    let connect_bin = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "connect",
            "OfficeVPN",
            "--json",
            "--openvpn3-bin",
            script.to_str().expect("utf8 path"),
        ])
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
                target: "tun0".to_string(),
                json: true,
            },
            "--pause",
        ),
        (
            Commands::Resume {
                target: "OfficeVPN".to_string(),
                json: true,
            },
            "--resume",
        ),
        (
            Commands::Restart {
                target: "tun0".to_string(),
                json: true,
            },
            "--restart",
        ),
        (
            Commands::Disconnect {
                target: "OfficeVPN".to_string(),
                json: true,
            },
            "--disconnect",
        ),
    ] {
        let out = execute_subcommand(&backend, cmd)
            .await
            .expect("manage subcommand succeeds");
        let parsed: CommandOutcome = serde_json::from_str(&out).expect("outcome json");
        assert!(parsed.ok);
        let recorded = fs::read_to_string(&inv_log).expect("read invocation log");
        assert!(recorded.contains(expected_flag));
    }

    let missing_bin = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "--openvpn3-bin",
            script.to_str().expect("utf8 path"),
            "connect",
            "DoesNotExist",
            "--json",
        ])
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
        &backend,
        Commands::Connect {
            target: "DupVPN".to_string(),
            json: true,
        },
    )
    .await
    .expect_err("ambiguous target errors");
    assert!(matches!(err_kind(&ambig), "ambiguous"));

    // Config subcommands via compiled binary + execute_subcommand
    let ovpn_path = dir.path().join("branch.ovpn");
    fs::write(&ovpn_path, "client\n").expect("write branch.ovpn");

    let import_bin = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "--openvpn3-bin",
            script.to_str().expect("utf8 path"),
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

    let remove_bin = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "--openvpn3-bin",
            script.to_str().expect("utf8 path"),
            "config",
            "remove",
            "OfficeVPN",
            "--json",
        ])
        .output()
        .expect("run operettui config remove");
    assert!(remove_bin.status.success());
    let remove_outcome: CommandOutcome =
        serde_json::from_slice(&remove_bin.stdout).expect("remove json");
    assert_eq!(remove_outcome.action, "config-remove");
    assert_eq!(remove_outcome.target, "/net/openvpn/v3/configuration/cfg1");

    let rename_out = execute_subcommand(
        &backend,
        Commands::Config {
            command: ConfigCommands::Rename {
                target: "OfficeVPN".to_string(),
                new_name: "HQ".to_string(),
                json: false,
            },
        },
    )
    .await
    .expect("config rename text");
    assert!(rename_out.contains("Configuration renamed"));

    let missing_remove = StdCommand::new(env!("CARGO_BIN_EXE_operettui"))
        .args([
            "--openvpn3-bin",
            script.to_str().expect("utf8 path"),
            "config",
            "remove",
            "NoSuchProfile",
            "--json",
        ])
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
    let src = dir.path().join("src");
    let bare = dir.path().join("bare.git");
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

    let repo_url = format!("file://{}", bare.display());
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

fn err_kind(err: &CliError) -> &'static str {
    match err {
        CliError::AmbiguousTarget { .. } => "ambiguous",
        CliError::TargetNotFound { .. } => "not_found",
        _ => "other",
    }
}

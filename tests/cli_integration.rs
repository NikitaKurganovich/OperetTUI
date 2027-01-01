#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use clap::Parser;
use operettui::backend::cli::{
    parse_config_import_output, parse_configs_json, parse_configs_text, parse_help_flags,
    parse_log_line, parse_session_stats_json, parse_session_stats_text, parse_sessions_list,
    parse_version_details,
};
use operettui::backend::{Backend, Target};
use operettui::cli::Cli;
use operettui::config::{
    DEFAULT_BACKEND_KIND, SCHEMA_VERSION, check_legacy_overrides, config_path_from_env,
    load_config, normalize_cli_executable_for_storage, resolve_executable_path,
    save_backend_selection, selection_identity_for,
};
use operettui::error::Error;
use operettui::logs::format_log_records;
use operettui::model::{
    BackendShow, BackendUseOutcome, CommandOutcome, ConfigsList, ErrorEnvelope,
    ImportConfigRequest, LogEntry, LogLevel, SessionAction, SessionStatusKind, SessionsList,
    StatsReport, StatusSnapshot,
};
use operettui::update::{
    UpdateCheck, is_up_to_date, parse_ls_remote_commit, resolve_repo_url, validate_git_ref,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("operettui_{prefix}_{}_{id}", std::process::id()));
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
    let st = StdCommand::new("install")
        .args(["-m", "0755", src.to_str().unwrap(), dst.to_str().unwrap()])
        .status()
        .expect("install script");
    assert!(st.success());
    let _ = fs::remove_file(&src);
    dst
}

fn operettui_cmd(home: &Path, xdg: &Path) -> StdCommand {
    let mut cmd = StdCommand::new(env!("CARGO_BIN_EXE_operettui"));
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg)
        .env_remove("OPENVPN3_BIN");
    cmd
}

fn configure_fake(home: &Path, xdg: &Path, script: &Path) -> BackendUseOutcome {
    let out = operettui_cmd(home, xdg)
        .args([
            "backend",
            "use",
            "openvpn3-linux",
            "--executable",
            script.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("backend use");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse BackendUseOutcome")
}

fn wait_for_exit(
    label: &str,
    child: &mut std::process::Child,
    timeout: Duration,
) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(st) = child.try_wait().expect("try_wait") {
            return st;
        }
        assert!(
            Instant::now() < deadline,
            "{label}: process did not exit within {timeout:?}"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

fn wait_for_pid_gone(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let alive = StdCommand::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !alive {
            return true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    false
}

#[test]
fn config_parsing_atomic_updates_and_legacy_override_checks() {
    let dir = TempDir::new("cfg");
    let cfg_path = dir.path().join("operettui/config.toml");

    // Missing config returns defaults
    let def = load_config(&cfg_path).expect("default config");
    assert!(!def.exists);
    assert_eq!(def.schema_version, SCHEMA_VERSION);
    assert_eq!(def.kind, DEFAULT_BACKEND_KIND);
    assert!(def.is_default_executable);

    // Relative / bare path resolution & XDG resolution
    let cfg_dir = Path::new("/home/alice/.config/operettui");
    assert_eq!(
        resolve_executable_path(Path::new("openvpn3"), cfg_dir),
        PathBuf::from("openvpn3")
    );
    assert_eq!(
        resolve_executable_path(Path::new("./bin/vpn"), cfg_dir),
        PathBuf::from("/home/alice/.config/operettui/bin/vpn")
    );
    assert_eq!(
        normalize_cli_executable_for_storage(Path::new("./bin/vpn"), Path::new("/work")).unwrap(),
        PathBuf::from("/work/bin/vpn")
    );
    #[cfg(target_os = "macos")]
    let expected_cfg = PathBuf::from("/home/a/Library/Application Support/operettui/config.toml");
    #[cfg(not(target_os = "macos"))]
    let expected_cfg = PathBuf::from("/custom/xdg/operettui/config.toml");
    assert_eq!(
        config_path_from_env(
            Some("/custom/xdg".as_ref()),
            Some("/home/a".as_ref()),
            None,
            None
        )
        .unwrap(),
        expected_cfg
    );

    // Preserves unrelated keys and rejects corrupt/wrong schema
    fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
    fs::write(&cfg_path, "schema_version = 1\n\n[ui]\ntheme = \"dark\"\n").unwrap();
    let saved = save_backend_selection(
        &cfg_path,
        DEFAULT_BACKEND_KIND,
        Some(PathBuf::from("/usr/bin/openvpn3")),
        Path::new("/"),
    )
    .unwrap();
    assert!(saved.exists);
    assert!(!saved.is_default_executable);
    let raw = fs::read_to_string(&cfg_path).unwrap();
    assert!(raw.contains("[ui]") && raw.contains("theme = \"dark\""));

    // Concurrent writes stay valid
    let mut threads = Vec::new();
    for i in 0..6 {
        let p = cfg_path.clone();
        threads.push(thread::spawn(move || {
            save_backend_selection(
                &p,
                DEFAULT_BACKEND_KIND,
                Some(PathBuf::from(format!("/bin/vpn-{i}"))),
                Path::new("/"),
            )
            .unwrap();
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    assert!(load_config(&cfg_path).is_ok());

    // Selection identity is deterministic and strips D-Bus params
    let s1 = selection_identity_for(
        Path::new("/usr/bin/openvpn3"),
        Some("unix:path=/run/dbus/bus,guid=secret"),
    );
    let s2 = selection_identity_for(
        Path::new("/usr/bin/openvpn3"),
        Some("unix:path=/run/dbus/bus"),
    );
    let s3 = selection_identity_for(Path::new("/opt/openvpn3"), Some("unix:path=/run/dbus/bus"));
    assert_eq!(s1, s2);
    assert_ne!(s1, s3);

    // Legacy override guidance
    let err = check_legacy_overrides(
        Some("/bin/vpn".as_ref()),
        Some("/env/vpn".as_ref()),
        &cfg_path,
    )
    .unwrap_err();
    assert_eq!(err.code(), "legacy_override");
    assert!(err.to_string().contains("--openvpn3-bin") && err.to_string().contains("OPENVPN3_BIN"));
}

#[test]
fn cli_validation_and_update_helpers() {
    assert!(Cli::try_parse_from(["operettui", "--refresh-ms", "100"]).is_err());
    assert!(Cli::try_parse_from(["operettui", "--log-level", "7"]).is_err());
    assert!(Cli::try_parse_from(["operettui", "connect", "--id", "cfg:1"]).is_err());
    assert!(
        Cli::try_parse_from([
            "operettui",
            "connect",
            "Office",
            "--id",
            "c",
            "--selection",
            "s"
        ])
        .is_err()
    );
    assert!(
        Cli::try_parse_from([
            "operettui",
            "connect",
            "--selection",
            "s",
            "--id",
            "c",
            "--json"
        ])
        .is_ok()
    );
    assert!(Cli::try_parse_from(["operettui", "config", "ls", "--json"]).is_ok());
    assert!(
        Cli::try_parse_from([
            "operettui",
            "logs",
            "--selection",
            "s",
            "--id",
            "x",
            "-f",
            "--json"
        ])
        .is_ok()
    );

    assert_eq!(
        resolve_repo_url("owner/repo").unwrap(),
        "https://github.com/owner/repo.git"
    );
    assert!(resolve_repo_url("-evil").is_err());
    assert!(validate_git_ref("--upload-pack=x").is_err());
    assert_eq!(
        parse_ls_remote_commit("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\trefs/tags/v1\ncccccccccccccccccccccccccccccccccccccccc\trefs/tags/v1^{}\n", "v1").as_deref(),
        Some("cccccccccccccccccccccccccccccccccccccccc")
    );
    assert!(is_up_to_date(
        Some("9bef61eb4395"),
        false,
        "9bef61eb43955ab859d97aabb93158dfa5791e37"
    ));
    assert!(!is_up_to_date(
        Some("9bef61eb4395"),
        true,
        "9bef61eb43955ab859d97aabb93158dfa5791e37"
    ));
}

#[test]
fn parsers_handle_v20_v21_v27_configs_sessions_stats_logs_and_help() {
    let cfgs_json = parse_configs_json(r#"{
        "/net/openvpn/v3/configuration/b": {"name": "zeta", "lastused": "(never)", "lastused_tstamp": 0, "tags": ["corp"]},
        "/net/openvpn/v3/configuration/a": {"name": "Alpha", "dco": true, "acl": {"owner": "alice", "locked_down": false, "public_access": false}}
    }"#).unwrap();
    assert_eq!(cfgs_json.len(), 2);
    assert_eq!(cfgs_json[0].name, "Alpha");
    assert!(cfgs_json[0].dco);
    assert_eq!(cfgs_json[1].last_used, None);
    assert_eq!(cfgs_json[1].tags, vec!["corp"]);

    let v20_text = "\
Configuration path
Imported                        Last used                 Used
Name                                                      Owner
------------------------------------------------------------------------------
/net/openvpn/v3/configuration/cfg57
Wed Dec  4 14:49:49 2024        (never)                   3
Corp  VPN  Profile With Exact Length 57 Characters  Here  (not available)
------------------------------------------------------------------------------";
    let cfgs_text = parse_configs_text(v20_text).unwrap();
    assert_eq!(cfgs_text.len(), 1);
    assert_eq!(cfgs_text[0].use_count, 3);
    assert_eq!(
        cfgs_text[0].name,
        "Corp  VPN  Profile With Exact Length 57 Characters  Here"
    );
    assert!(cfgs_text[0].acl.is_none());

    let sessions_text = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s1
     Created: 2026-12-04 14:49:59                       PID: 4242
       Owner: alice                                  Device: tun0 (DCO)
 Config name: OldName  (Current name: NewName)
Connected to: udp:1.2.3.4:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------";
    let sessions = parse_sessions_list(sessions_text);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].device.as_deref(), Some("tun0"));
    assert_eq!(sessions[0].dco, Some(true));
    assert_eq!(sessions[0].status_kind, SessionStatusKind::Connected);
    assert!(sessions[0].matches_alias_exact("NewName"));
    assert!(sessions[0].matches_alias_ci("oldname"));

    let stats_json =
        parse_session_stats_json(r#"{"BYTES_IN":4096,"EXTRA_DEC":1.2345678901234567890123456789}"#)
            .unwrap();
    assert_eq!(stats_json.bytes_in, 4096);
    assert_eq!(
        stats_json.extra["EXTRA_DEC"].to_string(),
        "1.2345678901234567890123456789"
    );

    let stats_text = parse_session_stats_text("Connection statistics:\n  BYTES_IN..............100\n  TUN_BYTES_OUT.........250\n  CUSTOM_CNT............7\n").unwrap();
    assert_eq!(stats_text.bytes_in, 100);
    assert_eq!(stats_text.tun_bytes_out, 250);
    assert_eq!(stats_text.extra["CUSTOM_CNT"], serde_json::json!(7));

    assert_eq!(
        parse_log_line("2026-12-05 [STATUS] Connected").level,
        LogLevel::Status
    );
    assert_eq!(
        parse_log_line("Wed Dec  4 14:49:49 2024 {tag} -- ERROR -- boom").level,
        LogLevel::Error
    );
    assert_eq!(
        parse_log_line("Dec  4 14:49:49 WARN: retry").level,
        LogLevel::Warn
    );
    assert_eq!(
        parse_version_details("OpenVPN3/Linux v27.2\nOpenVPN core 3.11.8\n")
            .1
            .as_deref(),
        Some("OpenVPN core 3.11.8")
    );
    assert_eq!(
        parse_config_import_output(
            "Configuration imported.  Configuration path: /net/openvpn/v3/configuration/abc.\n"
        )
        .unwrap(),
        "/net/openvpn/v3/configuration/abc"
    );

    let flags =
        parse_help_flags("openvpn3: configs-list\n  -h | --help - Help\n  --json - JSON output\n")
            .unwrap();
    assert!(flags.contains("json"));

    // Atomic NDJSON pipe fragmentation
    let long_entry = LogEntry {
        raw: "x".repeat(400),
        level: LogLevel::Info,
    };
    let parts = format_log_records(
        "openvpn3-linux",
        "v1:sel",
        "/ses/1",
        &long_entry,
        true,
        Some(200),
    )
    .unwrap();
    assert!(parts.len() >= 3);
    let mut joined = String::new();
    for (i, line) in parts.iter().enumerate() {
        assert!(line.len() < 200);
        let rec: serde_json::Value = serde_json::from_str(line).unwrap();
        let expected = if i == 0 {
            "first"
        } else if i + 1 == parts.len() {
            "last"
        } else {
            "middle"
        };
        assert_eq!(rec["fragment"], expected);
        joined.push_str(rec["message"].as_str().unwrap());
    }
    assert_eq!(joined, long_entry.raw);
}

#[tokio::test]
async fn cli_backend_operations_and_graceful_log_shutdown() {
    let dir = TempDir::new("backend_ops");
    let inv = dir.path().join("inv.log");
    let marker = dir.path().join("term_ok");
    let ovpn = dir.path().join("office.ovpn");
    fs::write(&ovpn, "client\n").unwrap();

    let script = write_script(
        dir.path(),
        "fake_openvpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{inv}"
case "${{1:-}}" in
  version) printf 'OpenVPN3/Linux v27.2 (openvpn3)\nOpenVPN core 3.11.8\n' ;;
  configs-list) printf '{{"/net/openvpn/v3/configuration/c1":{{"name":"Office","valid":true,"use_count":2}}}}\n' ;;
  sessions-list)
    printf -- '-----------------------------------------------------------------------------\n'
    printf '        Path: /net/openvpn/v3/sessions/s1\n'
    printf '       Owner: tester                                 Device: tun0\n'
    printf ' Config name: Office\n'
    printf '      Status: Connection, Client connected\n'
    printf -- '-----------------------------------------------------------------------------\n' ;;
  session-stats) printf '{{"BYTES_IN":1024,"BYTES_OUT":512,"TUN_BYTES_IN":900,"TUN_BYTES_OUT":400}}\n' ;;
  session-start) printf 'Started\n' ;;
  session-manage) printf 'Managed\n' ;;
  config-import) printf 'Configuration path: /net/openvpn/v3/configuration/c_new\n' ;;
  config-remove) printf 'Removed\n' ;;
  config-manage) printf 'Renamed\n' ;;
  log)
    sp=""
    trap 'if [ -n "$sp" ]; then kill "$sp" 2>/dev/null || true; fi; echo ok > "{marker}"; exit 0' TERM
    sleep 30 &
    sp=$!
    printf '2026-12-05 [STATUS] Connected\n'
    wait "$sp" ;;
  *) exit 1 ;;
esac
"#,
            inv = inv.display(),
            marker = marker.display()
        ),
    );

    let backend =
        Backend::for_executable(&script).with_graceful_stop_timeout(Duration::from_secs(2));
    assert_eq!(backend.list_configs().await.unwrap()[0].name, "Office");
    assert_eq!(
        backend.list_sessions().await.unwrap()[0].device.as_deref(),
        Some("tun0")
    );
    assert_eq!(
        backend
            .session_stats("/net/openvpn/v3/sessions/s1")
            .await
            .unwrap()
            .bytes_in,
        1024
    );
    assert_eq!(
        backend
            .start_session(Target::AliasOrId("office"))
            .await
            .unwrap()
            .0,
        "/net/openvpn/v3/configuration/c1"
    );
    assert_eq!(
        backend
            .manage_session(Target::AliasOrId("tun0"), SessionAction::Pause)
            .await
            .unwrap()
            .0,
        "/net/openvpn/v3/sessions/s1"
    );
    let imp = backend
        .import_config(&ImportConfigRequest {
            file_path: ovpn,
            name: Some("Work".into()),
            persistent: true,
            tags: vec!["eu".into()],
        })
        .await
        .unwrap();
    assert_eq!(imp.path, "/net/openvpn/v3/configuration/c_new");
    backend
        .rename_config(Target::Id(&imp.path), "HQ")
        .await
        .unwrap();
    backend.remove_config(Target::Id(&imp.path)).await.unwrap();

    // Graceful log shutdown triggers TERM trap
    let mut stream = backend
        .stream_logs("/net/openvpn/v3/sessions/s1", 4)
        .unwrap();
    let first = stream.recv().await.unwrap().unwrap();
    assert_eq!(first.level, LogLevel::Status);
    stream.shutdown().await;
    assert!(marker.exists());

    // Missing binary maps to BackendUnavailable
    let missing = Backend::for_executable(dir.path().join("no_such_bin"));
    assert!(matches!(
        missing.version().await,
        Err(Error::BackendUnavailable(_))
    ));
}

#[test]
fn end_to_end_binary_reads_mutations_v20_fallback_and_update_check() {
    let dir = TempDir::new("e2e");
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg).unwrap();
    let ovpn = dir.path().join("test.ovpn");
    fs::write(&ovpn, "client\n").unwrap();

    // Fake v20 openvpn3 (no --json, no --tag, no --rename)
    let log_file = dir.path().join("v20.log");
    let script = write_script(
        dir.path(),
        "fake_v20",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{log}"
case "${{1:-}}" in
  version) printf 'OpenVPN3/Linux v20 (openvpn3)\n' ;;
  configs-list)
    if [ "${{2:-}}" = "--help" ]; then printf '  -h | --help - Help\n'; exit 0; fi
    if [ "${{2:-}}" = "--json" ]; then echo "unrecognized option '--json'" >&2; exit 2; fi
    printf 'Path\nImported   Last used   Used\nName       Owner\n-----------------------------------------------------------------------------\n/net/openvpn/v3/configuration/c1\n2024-01-01 00:00:00   (never)   1\nAlpha      alice\n-----------------------------------------------------------------------------\n' ;;
  sessions-list)
    printf -- '-----------------------------------------------------------------------------\n'
    printf '        Path: /net/openvpn/v3/sessions/s1\n'
    printf '       Owner: alice   Device: tun0 (DCO)\n'
    printf ' Config name: Alpha\n'
    printf '      Status: Connection, Client connected\n'
    printf -- '-----------------------------------------------------------------------------\n' ;;
  session-stats)
    if [ "${{2:-}}" = "--help" ]; then printf '  -h | --help - Help\n  --path PATH - Path\n'; exit 0; fi
    if [ "${{2:-}}" = "--json" ]; then echo "unknown option '--json'" >&2; exit 2; fi
    printf 'Connection statistics:\n  BYTES_IN....42\n  TUN_BYTES_IN....40\n' ;;
  config-import)
    if [ "${{2:-}}" = "--help" ]; then printf '  -h | --help - Help\n  --config FILE - Config\n'; exit 0; fi
    for a in "$@"; do if [ "$a" = "--tag" ]; then echo "unrecognized option '--tag'" >&2; exit 2; fi; done
    printf 'Configuration path: /net/openvpn/v3/configuration/c2\n' ;;
  config-manage)
    if [ "${{2:-}}" = "--help" ]; then printf '  -h | --help - Help\n  --path PATH - Path\n'; exit 0; fi
    echo "unrecognized option '--rename'" >&2; exit 2 ;;
  config-remove|session-manage|log)
    if [ "${{2:-}}" = "--help" ]; then printf '  -h | --help - Help\n  --path PATH\n  --pause\n  --resume\n  --restart\n  --session-path PATH\n'; exit 0; fi
    printf 'ok\n' ;;
  session-start) printf 'started\n' ;;
  *) exit 1 ;;
esac
"#,
            log = log_file.display()
        ),
    );

    // Default missing config shows openvpn3-linux default
    let show0: BackendShow = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args(["backend", "show", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        !show0.config_exists && show0.kind == "openvpn3-linux" && show0.executable == "openvpn3"
    );

    let used = configure_fake(&home, &xdg, &script);
    let sel = used.selection_identity;

    // Probe detects v20 capabilities accurately
    let probed: BackendShow = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args(["backend", "show", "--probe", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let caps = probed.probe.unwrap().capabilities;
    assert!(
        caps.session_stats
            && caps.live_logs
            && !caps.import_tags
            && !caps.manage_config
            && !caps.log_history
    );

    // Read commands fall back from --json to text automatically
    let status: StatusSnapshot = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args(["status", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(status.configs[0].name, "Alpha");
    assert_eq!(status.sessions[0].dco, Some(true));
    assert_eq!(status.stats["/net/openvpn/v3/sessions/s1"].bytes_in, 42);

    let cfgs: ConfigsList = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args(["configs", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(cfgs.configs.len(), 1);
    let sess: SessionsList = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args(["sessions", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(sess.connected_count, 1);
    let report: StatsReport = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args(["stats", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(report.stats["/net/openvpn/v3/sessions/s1"].tun_bytes_in, 40);

    // Unsupported --tag surfaces unsupported_operation without replaying
    let tag_err = operettui_cmd(&home, &xdg)
        .args([
            "config",
            "import",
            ovpn.to_str().unwrap(),
            "--tag",
            "eu",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!tag_err.status.success());
    let env: ErrorEnvelope = serde_json::from_slice(&tag_err.stderr).unwrap();
    assert_eq!(env.code, "unsupported_operation");

    // Machine action succeeds with valid selection, fails with stale_selection on mismatch
    let ok_act: CommandOutcome = serde_json::from_slice(
        &operettui_cmd(&home, &xdg)
            .args([
                "connect",
                "--selection",
                &sel,
                "--id",
                "/net/openvpn/v3/configuration/c1",
                "--json",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(ok_act.ok && ok_act.action == "connect");

    let stale = operettui_cmd(&home, &xdg)
        .args([
            "connect",
            "--selection",
            "v1:wrong",
            "--id",
            "/net/openvpn/v3/configuration/c1",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert_eq!(
        serde_json::from_slice::<ErrorEnvelope>(&stale.stderr)
            .unwrap()
            .code,
        "stale_selection"
    );

    // Non-follow logs reports unsupported_operation
    let logs_hist = operettui_cmd(&home, &xdg)
        .args(["logs", "tun0", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<ErrorEnvelope>(&logs_hist.stderr)
            .unwrap()
            .code,
        "unsupported_operation"
    );

    // Legacy override rejected
    let legacy = operettui_cmd(&home, &xdg)
        .env("OPENVPN3_BIN", "/bin/x")
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<ErrorEnvelope>(&legacy.stderr)
            .unwrap()
            .code,
        "legacy_override"
    );

    // Local bare git repo update --check works even with broken config.toml
    let src = dir.path().join("git_src");
    let bare = dir.path().join("bare.git");
    fs::create_dir_all(&src).unwrap();
    let git = |cwd: &Path, args: &[&str]| {
        let o = StdCommand::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(o.status.success());
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&src, &["init", "-b", "main"]);
    git(&src, &["config", "user.name", "Test"]);
    git(&src, &["config", "user.email", "t@e.com"]);
    fs::write(src.join("README.md"), "hi\n").unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-m", "init"]);
    let sha = git(&src, &["rev-parse", "HEAD"]);
    git(
        &src,
        &[
            "clone",
            "--bare",
            src.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );

    let live_cfg =
        config_path_from_env(Some(xdg.as_os_str()), Some(home.as_os_str()), None, None).unwrap();
    fs::write(&live_cfg, "broken = [").unwrap();
    assert!(
        !operettui_cmd(&home, &xdg)
            .args(["status", "--json"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let upd = operettui_cmd(&home, &xdg)
        .args([
            "update",
            "--check",
            "--repo",
            &format!("file://{}", bare.display()),
            "--ref",
            "main",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(upd.status.success());
    let check: UpdateCheck = serde_json::from_slice(&upd.stdout).unwrap();
    assert_eq!(check.remote_commit, sha);
}

#[test]
fn logs_follow_handles_stderr_flood_startup_graceful_sigterm_and_quiet_hangup() {
    let dir = TempDir::new("logs_follow");
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    let marker = dir.path().join("term_cleanup");
    let sessions_ready = dir.path().join("sessions_ready");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg).unwrap();

    let script = write_script(
        dir.path(),
        "fake_log_ovpn3",
        &format!(
            r#"#!/usr/bin/env sh
set -eu
case "${{1:-}}" in
  sessions-list) printf 'ready\n' > "{ready}"; exec sleep 30 ;;
  log)
    case "${{3:-}}" in
      missing) echo "openvpn3/log: ** ERROR ** Session not found" >&2; exit 8 ;;
      finite) printf 'first record\nsecond record\n' ;;
      flood)
        printf 'PID=%s\n' "$$"
        line="$(printf '%08192d' 0)"
        while true; do printf '%s\n' "$line"; done ;;
      graceful)
        sp=""
        trap 'if [ -n "$sp" ]; then kill "$sp" 2>/dev/null || true; fi; echo ok > "{marker}"; exit 0' TERM
        sleep 30 &
        sp=$!
        printf '%s\n' "$$"
        wait "$sp" ;;
      quiet) printf '%s\n' "$$"; exec sleep 30 ;;
      *) exit 2 ;;
    esac ;;
  *) exit 2 ;;
esac
"#,
            marker = marker.display(),
            ready = sessions_ready.display()
        ),
    );
    let sel = configure_fake(&home, &xdg, &script).selection_identity;

    // Regular-file stdout must deliver all records and preserve startup errors.
    let output_path = dir.path().join("follow.ndjson");
    let output_file = fs::File::create(&output_path).unwrap();
    let finite = operettui_cmd(&home, &xdg)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "finite",
            "--follow",
            "--json",
        ])
        .stdout(Stdio::from(output_file))
        .output()
        .unwrap();
    assert!(
        finite.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&finite.stderr)
    );
    let contents = fs::read_to_string(&output_path).unwrap();
    let records: Vec<serde_json::Value> = contents
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["message"], "first record");
    assert_eq!(records[1]["message"], "second record");

    let output_file = fs::File::create(&output_path).unwrap();
    let missing_file = operettui_cmd(&home, &xdg)
        .args([
            "logs",
            "--selection",
            &sel,
            "--id",
            "missing",
            "--follow",
            "--json",
        ])
        .stdout(Stdio::from(output_file))
        .output()
        .unwrap();
    assert!(!missing_file.status.success());
    assert_eq!(fs::read(&output_path).unwrap(), [] as [u8; 0]);
    let error: ErrorEnvelope = serde_json::from_slice(&missing_file.stderr).unwrap();
    assert_eq!(error.code, "backend_failure");
    assert!(error.error.contains("Session not found"));

    // 1. Stderr stays out of stdout NDJSON and populates stderr ErrorEnvelope
    let missing = operettui_cmd(&home, &xdg)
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
        .unwrap();
    assert!(!missing.status.success() && missing.stdout.is_empty());
    let env: ErrorEnvelope = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(env.code, "backend_failure");
    assert!(env.error.contains("Session not found") && env.error.contains("exit 8"));

    // 2. Full pipe flood + SIGTERM exits 143 with valid NDJSON lines and kills child
    let mut flood = operettui_cmd(&home, &xdg)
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
        .unwrap();
    let mut fr = BufReader::new(flood.stdout.take().unwrap());
    let mut first = String::new();
    assert!(fr.read_line(&mut first).unwrap() > 0);
    let fpid: u32 = serde_json::from_str::<serde_json::Value>(&first).unwrap()["message"]
        .as_str()
        .unwrap()
        .strip_prefix("PID=")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    thread::sleep(Duration::from_millis(120));
    StdCommand::new("kill")
        .args(["-TERM", &flood.id().to_string()])
        .status()
        .unwrap();
    assert_eq!(
        wait_for_exit("flood", &mut flood, Duration::from_secs(5)).code(),
        Some(143)
    );
    assert!(wait_for_pid_gone(fpid, Duration::from_secs(5)));
    let mut drained = String::new();
    fr.read_to_string(&mut drained).unwrap();
    for line in drained.lines() {
        let _: serde_json::Value = serde_json::from_str(line).unwrap();
    }

    // 3. SIGTERM during sessions-list lookup returns 143 promptly
    let mut startup = operettui_cmd(&home, &xdg)
        .args(["logs", "tun0", "--follow", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let dl = Instant::now() + Duration::from_secs(5);
    while !sessions_ready.exists() {
        assert!(Instant::now() < dl);
        thread::sleep(Duration::from_millis(10));
    }
    StdCommand::new("kill")
        .args(["-TERM", &startup.id().to_string()])
        .status()
        .unwrap();
    assert_eq!(
        wait_for_exit("startup", &mut startup, Duration::from_secs(5)).code(),
        Some(143)
    );

    // 4. SIGTERM waits for child's TERM handler before exiting 143
    let mut graceful = operettui_cmd(&home, &xdg)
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
        .unwrap();
    let mut gr = BufReader::new(graceful.stdout.take().unwrap());
    let mut gline = String::new();
    assert!(gr.read_line(&mut gline).unwrap() > 0);
    let gpid: u32 = serde_json::from_str::<serde_json::Value>(&gline).unwrap()["message"]
        .as_str()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    StdCommand::new("kill")
        .args(["-TERM", &graceful.id().to_string()])
        .status()
        .unwrap();
    assert_eq!(
        wait_for_exit("graceful", &mut graceful, Duration::from_secs(5)).code(),
        Some(143)
    );
    assert!(marker.exists());
    assert!(wait_for_pid_gone(gpid, Duration::from_secs(5)));

    // 5. Quiet pipe reader hangup exits 0 promptly and terminates child
    let mut quiet = operettui_cmd(&home, &xdg)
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
        .unwrap();
    let mut qr = BufReader::new(quiet.stdout.take().unwrap());
    let mut qline = String::new();
    assert!(qr.read_line(&mut qline).unwrap() > 0);
    let qpid: u32 = serde_json::from_str::<serde_json::Value>(&qline).unwrap()["message"]
        .as_str()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    drop(qr);
    assert_eq!(
        wait_for_exit("quiet", &mut quiet, Duration::from_secs(5)).code(),
        Some(0)
    );
    let mut qerr = String::new();
    quiet
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut qerr)
        .unwrap();
    assert_eq!(qerr, "");
    assert!(wait_for_pid_gone(qpid, Duration::from_secs(5)));
}

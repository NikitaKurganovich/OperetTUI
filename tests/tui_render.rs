#![cfg(feature = "tui")]

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use operettui::model::{
    BackendCapabilities, ConfigProfile, ImportedConfig, LogEntry, LogLevel, Session, SessionAction,
    SessionStats, SessionStatusKind,
};
use operettui::tui::app::{
    App, BackendCommand, BackendEvent, ConfirmAction, FocusPane, ImportField, ImportModal,
    MAX_LOG_LINES, Modal,
};
use operettui::tui::{format_bytes, format_count, format_rate, ui};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn cfg(path: &str, name: &str) -> ConfigProfile {
    ConfigProfile {
        path: path.into(),
        name: name.into(),
        imported: None,
        imported_tstamp: None,
        last_used: None,
        last_used_tstamp: None,
        use_count: 1,
        dco: false,
        valid: true,
        transfer_owner_session: false,
        tags: Vec::new(),
        acl: None,
    }
}

fn ses(path: &str, name: &str, paused: bool) -> Session {
    Session {
        path: path.into(),
        config_name: name.into(),
        lookup_names: Vec::new(),
        created: None,
        pid: Some(1234),
        owner: Some("alice".into()),
        device: Some("tun0".into()),
        dco: Some(true),
        connected_to: Some("udp:1.2.3.4:1194".into()),
        status: if paused {
            "Connection, Client paused"
        } else {
            "Connection, Client connected"
        }
        .into(),
        status_kind: if paused {
            SessionStatusKind::Paused
        } else {
            SessionStatusKind::Connected
        },
    }
}

fn render_text(app: &App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| ui::render(f, app)).unwrap();
    let buf = term.backend().buffer();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn formatters_cover_bytes_rates_and_counts() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1_572_864), "1.5 MiB");
    assert_eq!(format_rate(0.0), "0 B/s");
    assert_eq!(format_rate(f64::NAN), "0 B/s");
    assert_eq!(format_rate(12_697.6), "12.4 KiB/s");
    assert_eq!(format_count(2_338_121), "2,338,121");
}

#[test]
fn app_navigation_pause_confirm_throughput_log_cap_and_selection_invalidation() {
    let mut app = App::new();
    let t0 = Instant::now();

    // Snapshot preserves selection and emits FetchSessionStats (not a second RefreshAll!)
    let cmds = app.apply_backend_event(
        BackendEvent::SnapshotLoaded {
            configs: Ok(vec![cfg("/c/a", "Alpha"), cfg("/c/b", "Beta")]),
            sessions: Ok(vec![ses("/s/1", "Alpha", false), ses("/s/2", "Beta", true)]),
            stats: None,
        },
        t0,
    );
    assert!(
        cmds.iter().any(
            |c| matches!(c, BackendCommand::AttachLogs { session_id: Some(id) } if id == "/s/1")
        )
    );
    assert!(cmds.iter().any(
        |c| matches!(c, BackendCommand::FetchSessionStats { session_id } if session_id == "/s/1")
    ));
    assert!(
        !cmds
            .iter()
            .any(|c| matches!(c, BackendCommand::RefreshAll { .. }))
    );

    // Pause connected -> Resume paused -> Confirm disconnect
    let cmds = app.handle_key(press(KeyCode::Char('p')));
    assert_eq!(
        cmds,
        vec![BackendCommand::ManageSession {
            session_id: "/s/1".into(),
            config_name: "Alpha".into(),
            action: SessionAction::Pause
        }]
    );
    app.apply_backend_event(
        BackendEvent::ActionFinished {
            description: "Pause Alpha".into(),
            result: Ok(String::new()),
        },
        t0,
    );

    app.handle_key(press(KeyCode::Char('j')));
    let cmds = app.handle_key(press(KeyCode::Char('p')));
    assert_eq!(
        cmds,
        vec![BackendCommand::ManageSession {
            session_id: "/s/2".into(),
            config_name: "Beta".into(),
            action: SessionAction::Resume
        }]
    );
    app.apply_backend_event(
        BackendEvent::ActionFinished {
            description: "Resume Beta".into(),
            result: Ok(String::new()),
        },
        t0,
    );

    app.handle_key(press(KeyCode::Char('d')));
    assert!(matches!(
        app.handle_key(press(KeyCode::Char('y'))).as_slice(),
        [BackendCommand::ManageSession {
            action: SessionAction::Disconnect,
            ..
        }]
    ));

    // Throughput calculation + log cap
    app.apply_backend_event(
        BackendEvent::StatsLoaded {
            session_id: "/s/2".into(),
            result: Ok(SessionStats {
                tun_bytes_in: 1000,
                tun_bytes_out: 2000,
                ..Default::default()
            }),
        },
        t0,
    );
    app.apply_backend_event(
        BackendEvent::StatsLoaded {
            session_id: "/s/2".into(),
            result: Ok(SessionStats {
                tun_bytes_in: 3000,
                tun_bytes_out: 6000,
                ..Default::default()
            }),
        },
        t0 + Duration::from_secs(2),
    );
    let rate = app.selected_session_rate().unwrap();
    assert!((rate.rx_bps - 1000.0).abs() < 0.1 && (rate.tx_bps - 2000.0).abs() < 0.1);

    for i in 0..2050 {
        app.apply_backend_event(
            BackendEvent::LogReceived {
                session_id: "/s/2".into(),
                entry: LogEntry {
                    raw: format!("line {i}"),
                    level: LogLevel::Info,
                },
            },
            t0,
        );
    }
    assert!(render_text(&app, 100, 32).contains("line 2049"));
    // Scroll to top of logs to confirm ring-buffer capped at MAX_LOG_LINES (line 0..49 evicted).
    app.handle_key(press(KeyCode::Char('4')));
    app.handle_key(press(KeyCode::Char('g')));
    let top_logs = render_text(&app, 100, 32);
    assert!(top_logs.contains(&format!("line {}", 2050 - MAX_LOG_LINES)));
    assert!(!top_logs.contains("line 0\n") && !top_logs.contains("line 0 "));

    // CapabilitiesLoaded detaches logs when disabled
    let cmds = app.apply_backend_event(
        BackendEvent::CapabilitiesLoaded(BackendCapabilities {
            live_logs: false,
            ..BackendCapabilities::openvpn3_default()
        }),
        t0,
    );
    assert_eq!(cmds, vec![BackendCommand::AttachLogs { session_id: None }]);

    // Selection changed stops actions and only allows quit
    let cmds = app.mark_selection_changed("Switched to wireguard".into(), t0);
    assert_eq!(cmds, vec![BackendCommand::AttachLogs { session_id: None }]);
    assert_eq!(app.handle_key(press(KeyCode::Char('r'))), Vec::new());
    assert!(!app.should_quit());
    app.handle_key(press(KeyCode::Char('q')));
    assert!(app.should_quit());
}

#[test]
fn import_modal_tab_completion_validation_and_ui_rendering() {
    let dir = std::env::temp_dir().join(format!("operettui_tui_imp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let f1 = dir.join("office-us.ovpn");
    let f2 = dir.join("office-eu.conf");
    std::fs::write(&f1, "client\n").unwrap();
    std::fs::write(&f2, "client\n").unwrap();

    let mut app = App::new();
    app.set_focus(FocusPane::Configs);
    app.handle_key(press(KeyCode::Char('a')));
    let mut modal = ImportModal::new();
    modal.file_path = dir.join("off").display().to_string();
    modal.complete_file_path();
    assert_eq!(modal.file_path, dir.join("office-").display().to_string());
    modal.file_path.push('u');
    modal.complete_file_path();
    assert_eq!(modal.file_path, f1.display().to_string());
    assert_eq!(
        modal.default_name_placeholder().as_deref(),
        Some("office-us")
    );
    app.set_modal(Modal::Import(modal));

    let cmds = app.handle_key(press(KeyCode::Enter));
    assert!(matches!(
        cmds.as_slice(),
        [BackendCommand::ImportConfig { .. }]
    ));
    app.apply_backend_event(
        BackendEvent::ConfigImported {
            result: Ok(ImportedConfig {
                path: "/c/new".into(),
                name: "office-us".into(),
            }),
        },
        Instant::now(),
    );

    // Render all layouts and modals without panic
    assert!(render_text(&app, 36, 8).contains("Terminal too small"));
    assert!(render_text(&app, 80, 14).contains("collapsed"));

    let mut pop = App::new();
    let now = Instant::now();
    pop.apply_backend_event(
        BackendEvent::VersionLoaded(Ok("OpenVPN3/Linux v27.2 (dbus)".into())),
        now,
    );
    pop.apply_backend_event(
        BackendEvent::SnapshotLoaded {
            configs: Ok(vec![cfg("/c/1", "RackNerd")]),
            sessions: Ok(vec![ses("/s/1", "RackNerd", false)]),
            stats: Some((
                "/s/1".into(),
                Ok(SessionStats {
                    tun_bytes_in: 1_048_576,
                    ..Default::default()
                }),
            )),
        },
        now,
    );
    let main_view = render_text(&pop, 100, 32);
    assert!(
        main_view.contains("RackNerd")
            && main_view.contains("tun0 (DCO)")
            && main_view.contains("1.0 MiB")
    );

    pop.set_modal(Modal::Help);
    assert!(render_text(&pop, 100, 32).contains("OperetTUI Keybindings"));

    pop.set_modal(Modal::Confirm(ConfirmAction::RemoveConfig {
        config_id: "/c/1".into(),
        config_name: "RackNerd".into(),
        has_active_session: true,
    }));
    assert!(render_text(&pop, 100, 32).contains("WARNING"));

    let mut imp_m = ImportModal::new();
    imp_m.file_path = "/tmp/a.ovpn".into();
    imp_m.active_field = ImportField::FilePath;
    pop.set_modal(Modal::Import(imp_m));
    assert!(render_text(&pop, 100, 32).contains("Import OpenVPN Profile"));

    pop.set_modal(Modal::SelectionChanged("Changed to other".into()));
    assert!(render_text(&pop, 100, 32).contains("Backend Selection Changed"));

    let _ = std::fs::remove_dir_all(&dir);
}

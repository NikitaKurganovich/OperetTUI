use std::time::Instant;

use operettui_core::domain::{
    ConfigId, ConfigProfile, LogEntry, LogLevel, Session, SessionAction, SessionId, SessionStats,
    SessionStatusKind,
};
use operettui_tui::app::action::BackendEvent;
use operettui_tui::app::{App, ConfirmAction, FocusPane, ImportField, ImportModal};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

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
        .draw(|frame| operettui_tui::ui::render(frame, &app))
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
        .draw(|f| operettui_tui::ui::render(f, &empty_app))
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
                lookup_names: Vec::new(),
                created: Some("2026-12-04 14:49:59".to_string()),
                pid: Some(241_999),
                owner: Some("babananick".to_string()),
                device: Some("tun0".to_string()),
                dco: None,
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
        .draw(|f| operettui_tui::ui::render(f, &app))
        .expect("draw populated");
    let text = buffer_text(&terminal);
    assert!(text.contains("RackNerd"));
    assert!(text.contains("tun0"));
    assert!(text.contains("1.0 MiB"));
    assert!(text.contains("Client connected"));

    // 3. Help overlay
    app.set_show_help(true);
    terminal
        .draw(|f| operettui_tui::ui::render(f, &app))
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
        .draw(|f| operettui_tui::ui::render(f, &app))
        .expect("draw confirm modal");
    let confirm_text = buffer_text(&terminal);
    assert!(confirm_text.contains("Confirm Disconnect"));
    assert!(confirm_text.contains("Disconnect active session"));

    // 5. Narrow terminal edge case
    let narrow_backend = TestBackend::new(40, 12);
    let mut narrow_terminal = Terminal::new(narrow_backend).expect("narrow terminal");
    narrow_terminal
        .draw(|f| operettui_tui::ui::render(f, &app))
        .expect("draw narrow terminal without panic");

    // 6. Short terminal collapses bottom panes while preserving Sessions & Details
    let short_backend = TestBackend::new(80, 14);
    let mut short_terminal = Terminal::new(short_backend).expect("short terminal");
    short_terminal
        .draw(|f| operettui_tui::ui::render(f, &app))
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
        .draw(|f| operettui_tui::ui::render(f, &app))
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
        .draw(|f| operettui_tui::ui::render(f, &app))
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
        .draw(|f| operettui_tui::ui::render(f, &app))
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
        .draw(|f| operettui_tui::ui::render(f, &app))
        .expect("draw remove config confirm modal");
    let remove_confirm_text = buffer_text(&terminal);
    assert!(remove_confirm_text.contains("Confirm Remove Config"));
    assert!(remove_confirm_text.contains("WARNING"));
}

#[test]
fn renders_selection_changed_restart_prompt() {
    let mut app = App::new();
    let msg = "Active backend changed to `wireguard`. Polling and logs stopped; restart OperetTUI to use the new backend.";
    let _ = app.mark_selection_changed(msg.to_string(), Instant::now());

    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| operettui_tui::ui::render(frame, &app))
        .expect("draw selection changed modal");

    let text = buffer_text(&terminal);
    assert!(text.contains("Backend Selection Changed"));
    assert!(text.contains("wireguard"));
    assert!(text.contains("Press q or Ctrl+C to quit"));
}

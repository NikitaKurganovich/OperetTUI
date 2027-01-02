//! Ratatui rendering (borrowing `&str` directly from `&App` with minimal per-frame allocations).

use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::model::{LogLevel, SessionStatusKind};
use crate::tui::app::{App, ConfirmAction, FocusPane, ImportField, ImportModal, Modal, ToastLevel};
use crate::tui::{format_bytes, format_count, format_rate};

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
const MIN_FULL_BODY: u16 = 14;

const BORDER_FOCUSED: Style = Style::new().fg(Color::Cyan);
const BORDER_UNFOCUSED: Style = Style::new().fg(Color::DarkGray);
const TITLE_FOCUSED: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const TITLE_UNFOCUSED: Style = Style::new().fg(Color::Gray);
const HEADER_APP: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const MUTED: Style = Style::new().fg(Color::DarkGray);
const LABEL: Style = Style::new().fg(Color::Gray);
const VALUE: Style = Style::new().fg(Color::White);
const VALUE_BOLD: Style = Style::new().fg(Color::White).add_modifier(Modifier::BOLD);
const ACCENT: Style = Style::new().fg(Color::Cyan);
const ACCENT_BOLD: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const LIST_HL_FOCUSED: Style = Style::new()
    .bg(Color::Indexed(237))
    .add_modifier(Modifier::BOLD);
const LIST_HL_UNFOCUSED: Style = Style::new().add_modifier(Modifier::BOLD);
const MODAL_BORDER: Style = Style::new().fg(Color::Yellow);
const HELP_BORDER: Style = Style::new().fg(Color::Cyan);

const fn status_style(kind: SessionStatusKind) -> Style {
    match kind {
        SessionStatusKind::Connected => Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
        SessionStatusKind::Paused => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        SessionStatusKind::Connecting => Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        SessionStatusKind::AuthRequired | SessionStatusKind::Error => {
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD)
        }
        SessionStatusKind::Disconnected | SessionStatusKind::Unknown => {
            Style::new().fg(Color::DarkGray)
        }
    }
}

const fn status_glyph(kind: SessionStatusKind) -> &'static str {
    match kind {
        SessionStatusKind::Connected => "● ",
        SessionStatusKind::Paused => "◐ ",
        SessionStatusKind::Connecting => "◌ ",
        SessionStatusKind::AuthRequired => "▲ ",
        SessionStatusKind::Disconnected => "○ ",
        SessionStatusKind::Error => "✖ ",
        SessionStatusKind::Unknown => "? ",
    }
}

const fn log_style(level: LogLevel) -> Style {
    match level {
        LogLevel::Error => Style::new().fg(Color::Red),
        LogLevel::Warn => Style::new().fg(Color::Yellow),
        LogLevel::Status => Style::new().fg(Color::Green),
        LogLevel::Info => Style::new().fg(Color::White),
        LogLevel::Debug | LogLevel::Plain => Style::new().fg(Color::DarkGray),
    }
}

const fn toast_style(level: ToastLevel) -> Style {
    match level {
        ToastLevel::Info => ACCENT,
        ToastLevel::Success => Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
        ToastLevel::Error => Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
    }
}

/// Renders the entire `OperetTUI` interface into the current terminal frame.
pub fn render(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_too_small(frame, area);
        return;
    }

    let root = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(area);
    render_header(frame, root[0], app);

    let body = root[1];
    if body.height < MIN_FULL_BODY {
        let rows = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(body);
        let cols =
            Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).split(rows[0]);
        render_sessions_pane(frame, cols[0], app);
        render_details_pane(frame, cols[1], app);
        let style = if matches!(app.focus, FocusPane::Configs | FocusPane::Logs) {
            MODAL_BORDER
        } else {
            MUTED
        };
        frame.render_widget(
            Paragraph::new(
                " [3] Configs & [4] Logs collapsed — resize taller (16+ rows) to expand",
            )
            .style(style),
            rows[1],
        );
    } else {
        let rows = Layout::vertical([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).split(body);
        let top =
            Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).split(rows[0]);
        let bot =
            Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).split(rows[1]);
        render_sessions_pane(frame, top[0], app);
        render_details_pane(frame, top[1], app);
        render_configs_pane(frame, bot[0], app);
        render_logs_pane(frame, bot[1], app);
    }

    render_footer(frame, root[2], app);

    match &app.modal {
        Modal::None => {}
        Modal::SelectionChanged(msg) => render_selection_changed_modal(frame, area, msg),
        Modal::Import(modal) => render_import_modal(frame, area, modal),
        Modal::Confirm(confirm) => render_confirm_modal(frame, area, confirm),
        Modal::Help => render_help_modal(frame, area, app),
    }
}

fn render_too_small(frame: &mut Frame<'_>, area: Rect) {
    let v = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(area.height.min(2)),
        Constraint::Min(0),
    ])
    .split(area);
    let mut lines = vec![Line::from(Span::styled("Terminal too small", HEADER_APP))];
    if area.height >= 2 {
        lines.push(Line::from(Span::styled(
            format!(
                "Size: {}x{} (min {MIN_WIDTH}x{MIN_HEIGHT})",
                area.width, area.height
            ),
            MUTED,
        )));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false }),
        v[1],
    );
}

fn pane_block(title: String, focused: bool) -> Block<'static> {
    let (bs, ts) = if focused {
        (BORDER_FOCUSED, TITLE_FOCUSED)
    } else {
        (BORDER_UNFOCUSED, TITLE_UNFOCUSED)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_style(bs)
        .title(Span::styled(title, ts))
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let up = app
        .sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Connected)
        .count();
    let mut spans = vec![
        Span::styled(" OperetTUI ", HEADER_APP),
        Span::styled("│ ", MUTED),
        Span::styled(
            app.backend_version.as_deref().unwrap_or("backend ..."),
            LABEL,
        ),
        Span::styled(" │ ", MUTED),
        Span::styled(format!("Configs: {}", app.configs.len()), VALUE),
        Span::styled(" │ ", MUTED),
        Span::styled(
            format!("Sessions: {} ({up} up)", app.sessions.len()),
            if up > 0 {
                status_style(SessionStatusKind::Connected)
            } else {
                VALUE
            },
        ),
    ];
    if let Some(act) = app.action_in_flight.as_deref() {
        spans.push(Span::styled(" │ ", MUTED));
        spans.push(Span::styled(act, ACCENT));
    } else if app.refresh_in_flight {
        spans.push(Span::styled(" │ ", MUTED));
        spans.push(Span::styled("[sync]", MUTED));
    }
    if app.last_error.is_some() {
        spans.push(Span::styled(" │ ", MUTED));
        spans.push(Span::styled(
            "[ERR]",
            status_style(SessionStatusKind::Error),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_configs_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus == FocusPane::Configs;
    let block = pane_block(format!(" [3] Configs ({}) ", app.configs.len()), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if app.configs.is_empty() {
        frame.render_widget(
            Paragraph::new("No configuration profiles found.\nPress 'a' or 'i' to import an .ovpn file, or run:\n  operettui config import <file.ovpn>")
                .style(MUTED)
                .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }

    let active: HashSet<&str> = app
        .sessions
        .iter()
        .map(|s| s.config_name.as_str())
        .collect();
    let items: Vec<ListItem<'_>> = app
        .configs
        .iter()
        .map(|cfg| {
            let mut l1 = vec![
                if active.contains(cfg.name.as_str()) {
                    Span::styled("● ", status_style(SessionStatusKind::Connected))
                } else {
                    Span::styled("○ ", MUTED)
                },
                Span::styled(
                    cfg.name.as_str(),
                    if cfg.valid {
                        VALUE_BOLD
                    } else {
                        status_style(SessionStatusKind::Error)
                    },
                ),
            ];
            if cfg.dco {
                l1.push(Span::styled(" [DCO]", ACCENT));
            }
            if !cfg.valid {
                l1.push(Span::styled(
                    " [INVALID]",
                    status_style(SessionStatusKind::Error),
                ));
            }
            let l2 = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!(
                        "uses: {} · last: {}",
                        cfg.use_count,
                        cfg.last_used.as_deref().unwrap_or("never")
                    ),
                    MUTED,
                ),
            ]);
            ListItem::new(vec![Line::from(l1), l2])
        })
        .collect();

    render_selectable_list(frame, inner, items, app.selected_config_index(), focused);
}

fn render_sessions_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus == FocusPane::Sessions;
    let block = pane_block(format!(" [1] Sessions ({}) ", app.sessions.len()), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if app.sessions.is_empty() {
        frame.render_widget(
            Paragraph::new("No active VPN sessions.\nSelect a profile in [3] Configs and press Enter or 's' to connect.")
                .style(MUTED)
                .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }

    let items: Vec<ListItem<'_>> = app
        .sessions
        .iter()
        .map(|s| {
            let st = status_style(s.status_kind);
            let mut l1 = vec![
                Span::styled(status_glyph(s.status_kind), st),
                Span::styled(s.config_name.as_str(), VALUE_BOLD),
            ];
            if let Some(dev) = s.device.as_deref() {
                let tag = if s.dco == Some(true) {
                    format!(" ({dev} DCO)")
                } else {
                    format!(" ({dev})")
                };
                l1.push(Span::styled(tag, ACCENT));
            }
            let l2 = Line::from(vec![
                Span::raw("  "),
                Span::styled(s.status_kind.label(), st),
                Span::styled(
                    format!(" · {}", s.connected_to.as_deref().unwrap_or("pending")),
                    MUTED,
                ),
            ]);
            ListItem::new(vec![Line::from(l1), l2])
        })
        .collect();

    render_selectable_list(frame, inner, items, app.selected_session_index(), focused);
}

fn render_selectable_list(
    frame: &mut Frame<'_>,
    area: Rect,
    items: Vec<ListItem<'_>>,
    selected: Option<usize>,
    focused: bool,
) {
    let mut state = ListState::default();
    state.select(selected);
    let list = List::new(items)
        .highlight_symbol(if focused { "▸ " } else { "  " })
        .highlight_style(if focused {
            LIST_HL_FOCUSED
        } else {
            LIST_HL_UNFOCUSED
        });
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_details_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let block = pane_block(
        " [2] Details & Stats ".into(),
        app.focus == FocusPane::Stats,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let mut lines: Vec<Line<'_>> = Vec::new();
    if let Some(s) = app.selected_session() {
        lines.push(kv(
            "Session",
            Span::styled(s.config_name.as_str(), VALUE_BOLD),
        ));
        lines.push(kv(
            "Status",
            Span::styled(s.status.as_str(), status_style(s.status_kind)),
        ));
        lines.push(kv(
            "Device",
            match (s.device.as_deref(), s.dco) {
                (Some(d), Some(true)) => Span::styled(format!("{d} (DCO)"), ACCENT),
                (Some(d), _) => Span::styled(d, ACCENT),
                (None, _) => Span::styled("-", ACCENT),
            },
        ));
        lines.push(kv(
            "Endpoint",
            Span::styled(s.connected_to.as_deref().unwrap_or("-"), VALUE),
        ));
        lines.push(kv(
            "PID / Owner",
            Span::styled(
                format!(
                    "{} / {}",
                    s.pid.map_or_else(|| "-".into(), |p| p.to_string()),
                    s.owner.as_deref().unwrap_or("-")
                ),
                LABEL,
            ),
        ));
        if let Some(created) = s.created.as_deref() {
            lines.push(kv("Created", Span::styled(created, MUTED)));
        }
        lines.push(Line::from(""));

        if let Some(st) = app.selected_session_stats() {
            let rate = app.selected_session_rate();
            let rx_r = rate.map_or_else(String::new, |r| format!(" ({})", format_rate(r.rx_bps)));
            let tx_r = rate.map_or_else(String::new, |r| format!(" ({})", format_rate(r.tx_bps)));
            lines.push(kv(
                "Tunnel RX",
                Span::styled(
                    format!(
                        "{}{rx_r} · {} pkts",
                        format_bytes(st.tun_bytes_in),
                        format_count(st.tun_packets_in)
                    ),
                    status_style(SessionStatusKind::Connected),
                ),
            ));
            lines.push(kv(
                "Tunnel TX",
                Span::styled(
                    format!(
                        "{}{tx_r} · {} pkts",
                        format_bytes(st.tun_bytes_out),
                        format_count(st.tun_packets_out)
                    ),
                    ACCENT,
                ),
            ));
            lines.push(kv(
                "Wire I/O",
                Span::styled(
                    format!(
                        "↓ {}  ↑ {}",
                        format_bytes(st.bytes_in),
                        format_bytes(st.bytes_out)
                    ),
                    VALUE,
                ),
            ));
            lines.push(kv(
                "Health",
                Span::styled(
                    format!(
                        "reconnects: {} · keepalive timeouts: {}",
                        st.n_reconnect, st.keepalive_timeout
                    ),
                    LABEL,
                ),
            ));
        } else {
            lines.push(Line::from(Span::styled(
                "Session statistics unavailable or pending...",
                MUTED,
            )));
        }
    } else if let Some(c) = app.selected_config() {
        lines.push(kv("Config", Span::styled(c.name.as_str(), VALUE_BOLD)));
        lines.push(kv(
            "Valid / DCO",
            Span::styled(
                format!(
                    "{} / {}",
                    if c.valid { "yes" } else { "no" },
                    if c.dco { "enabled" } else { "disabled" }
                ),
                VALUE,
            ),
        ));
        lines.push(kv(
            "Use count",
            Span::styled(c.use_count.to_string(), VALUE),
        ));
        lines.push(kv(
            "Imported",
            Span::styled(c.imported.as_deref().unwrap_or("-"), LABEL),
        ));
        lines.push(kv(
            "Last used",
            Span::styled(c.last_used.as_deref().unwrap_or("never"), LABEL),
        ));
        if let Some(acl) = &c.acl {
            lines.push(kv("Owner", Span::styled(acl.owner.as_str(), LABEL)));
        }
        if !c.tags.is_empty() {
            lines.push(kv("Tags", Span::styled(c.tags.join(", "), ACCENT)));
        }
        lines.push(kv("Path", Span::styled(c.path.as_str(), MUTED)));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Press Enter or 's' in [3] Configs to start a session.",
            MUTED,
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "No active session or configuration profile selected.",
            MUTED,
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_logs_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let mode = if app.log_follow { "FOLLOW" } else { "PAUSED" };
    let label = app
        .active_log_session
        .as_deref()
        .and_then(|id| app.sessions.iter().find(|s| s.path == id))
        .map(|s| format!(" ({})", s.config_name))
        .unwrap_or_default();
    let block = pane_block(
        format!(" [4] Logs{label} [{mode}] "),
        app.focus == FocusPane::Logs,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let empty_msg = if !app.capabilities.live_logs {
        Some("Live logs are not supported by this backend.")
    } else if app.active_log_session.is_none() {
        Some("No active session attached for live logs.")
    } else if app.logs.is_empty() {
        Some("Waiting for log events from the backend...")
    } else {
        None
    };
    if let Some(msg) = empty_msg {
        frame.render_widget(
            Paragraph::new(msg).style(MUTED).wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }

    let total = app.logs.len();
    let height = usize::from(inner.height);
    let scroll = if app.log_follow {
        0
    } else {
        app.log_scroll.min(total.saturating_sub(height))
    };
    let end = total.saturating_sub(scroll);
    let start = end.saturating_sub(height);
    let visible: Vec<Line<'_>> = app
        .logs
        .range(start..end)
        .map(|e| Line::from(Span::styled(e.raw.as_str(), log_style(e.level))))
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if let Some(toast) = &app.toast {
        let prefix = match toast.level {
            ToastLevel::Info => " [INFO] ",
            ToastLevel::Success => " [OK] ",
            ToastLevel::Error => " [ERR] ",
        };
        let st = toast_style(toast.level);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(prefix, st),
                Span::styled(toast.message.as_str(), st),
            ])),
            area,
        );
        return;
    }

    let caps = app.capabilities;
    let mut parts = vec!["Tab/1-4:pane"];
    match app.focus {
        FocusPane::Configs => {
            parts.extend(["j/k:move", "Enter/s:start"]);
            if caps.import_config {
                parts.push("a:import");
            }
            if caps.remove_config {
                parts.push("x:remove");
            }
        }
        FocusPane::Sessions => {
            parts.push("j/k:move");
            if caps.pause_resume {
                parts.push("p:pause/resume");
            }
            if caps.restart {
                parts.push("R:restart");
            }
            parts.push("d:disconnect");
        }
        FocusPane::Stats => {
            if caps.pause_resume {
                parts.push("p:pause/resume");
            }
            if caps.restart {
                parts.push("R:restart");
            }
            parts.push("d:disconnect");
        }
        FocusPane::Logs => {
            parts.push("j/k/PgUp/PgDn:scroll");
            if caps.live_logs {
                parts.extend(["f:follow", "c:clear"]);
            }
            if caps.pause_resume {
                parts.push("p:pause");
            }
        }
    }
    parts.extend(["r:refresh", "?:help", "q:quit"]);
    frame.render_widget(
        Paragraph::new(Span::styled(format!(" {} ", parts.join(" │ ")), MUTED)),
        area,
    );
}

fn render_modal_frame(
    frame: &mut Frame<'_>,
    area: Rect,
    w: u16,
    h: u16,
    border: Style,
    title: impl Into<String>,
    title_style: Style,
) -> Option<Rect> {
    let width = w.min(area.width).max(1);
    let height = h.min(area.height).max(1);
    let popup = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border)
        .title(Span::styled(title.into(), title_style));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    (inner.width > 0 && inner.height > 0).then_some(inner)
}

fn render_selection_changed_modal(frame: &mut Frame<'_>, area: Rect, message: &str) {
    let Some(inner) = render_modal_frame(
        frame,
        area,
        64,
        9,
        MODAL_BORDER,
        " Backend Selection Changed ",
        TITLE_FOCUSED,
    ) else {
        return;
    };
    let text = vec![
        Line::from(Span::styled(message, VALUE)),
        Line::from(""),
        Line::from(Span::styled(
            "Press q or Ctrl+C to quit and restart OperetTUI.",
            ACCENT,
        )),
    ];
    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
}

fn render_import_modal(frame: &mut Frame<'_>, area: Rect, modal: &ImportModal) {
    let Some(inner) = render_modal_frame(
        frame,
        area,
        70,
        15,
        HELP_BORDER,
        " Import OpenVPN Profile ",
        TITLE_FOCUSED,
    ) else {
        return;
    };
    let name_ph = modal
        .default_name_placeholder()
        .map_or_else(|| "(optional)".into(), |s| format!("(default: {s})"));
    let pers = if modal.persistent {
        "[x] Yes (survives service restart)"
    } else {
        "[ ] No (ephemeral)"
    };

    let mut lines = vec![
        Line::from(""),
        import_field_line(
            "File path",
            &modal.file_path,
            "(path to .ovpn or .conf file)",
            modal.active_field == ImportField::FilePath,
            false,
        ),
        import_field_line(
            "Name",
            &modal.name,
            &name_ph,
            modal.active_field == ImportField::Name,
            false,
        ),
        import_field_line(
            "Persistent",
            pers,
            "",
            modal.active_field == ImportField::Persistent,
            true,
        ),
        import_field_line(
            "Tags",
            &modal.tags,
            "tag1, tag2 (optional)",
            modal.active_field == ImportField::Tags,
            false,
        ),
        Line::from(""),
    ];
    if let Some(err) = modal.validation_error.as_deref() {
        let st = status_style(SessionStatusKind::Error);
        lines.push(Line::from(vec![
            Span::styled(" Error: ", st),
            Span::styled(err, st),
        ]));
    } else if let Some(hint) = modal.completion_hint.as_deref() {
        lines.push(Line::from(Span::styled(format!(" {hint}"), ACCENT)));
    } else {
        lines.push(Line::from(""));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" [↑/↓]", ACCENT),
        Span::styled(" Field  ", LABEL),
        Span::styled("[Tab]", ACCENT),
        Span::styled(" Complete  ", LABEL),
        Span::styled("[Space]", ACCENT),
        Span::styled(" Toggle  ", LABEL),
        Span::styled("[Enter]", status_style(SessionStatusKind::Connected)),
        Span::styled(" Import  ", LABEL),
        Span::styled("[Esc]", status_style(SessionStatusKind::Error)),
        Span::styled(" Cancel", LABEL),
    ]));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn import_field_line<'a>(
    label: &'static str,
    value: &'a str,
    placeholder: &'a str,
    active: bool,
    is_toggle: bool,
) -> Line<'a> {
    let marker = if active { "▸ " } else { "  " };
    let val_span = if is_toggle {
        Span::styled(value, if active { ACCENT_BOLD } else { VALUE })
    } else if active {
        Span::styled(format!("{value}_"), VALUE_BOLD)
    } else if value.is_empty() {
        Span::styled(placeholder, MUTED)
    } else {
        Span::styled(value, VALUE)
    };
    Line::from(vec![
        Span::styled(marker, ACCENT),
        Span::styled(
            format!("{label:<11}: "),
            if active { ACCENT_BOLD } else { LABEL },
        ),
        val_span,
    ])
}

fn render_confirm_modal(frame: &mut Frame<'_>, area: Rect, confirm: &ConfirmAction) {
    let Some(inner) = render_modal_frame(
        frame,
        area,
        58,
        8,
        MODAL_BORDER,
        format!(" {} ", confirm.title()),
        MODAL_BORDER.add_modifier(Modifier::BOLD),
    ) else {
        return;
    };
    let text = vec![
        Line::from(""),
        Line::from(Span::styled(confirm.prompt(), VALUE)),
        Line::from(""),
        Line::from(vec![
            Span::styled("[y/Enter]", status_style(SessionStatusKind::Connected)),
            Span::styled(" Confirm   ", LABEL),
            Span::styled("[n/Esc]", status_style(SessionStatusKind::Error)),
            Span::styled(" Cancel", LABEL),
        ]),
    ];
    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
}

fn render_help_modal(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(inner) = render_modal_frame(
        frame,
        area,
        64,
        20,
        HELP_BORDER,
        " OperetTUI Keybindings ",
        TITLE_FOCUSED,
    ) else {
        return;
    };
    let caps = app.capabilities;
    let items: [(&str, &str, bool); 14] = [
        ("Tab / Shift+Tab / h / l", "Cycle active pane", true),
        (
            "1 / 2 / 3 / 4",
            "Jump directly to Sessions / Stats / Configs / Logs",
            true,
        ),
        ("j / k / Up / Down", "Move selection or scroll logs", true),
        (
            "g / G / PageUp / PageDown",
            "Jump to top/bottom or page logs",
            true,
        ),
        (
            "Enter / s  (in Configs)",
            "Start selected config in background",
            true,
        ),
        (
            "a / i      (in Configs)",
            "Import .ovpn configuration profile",
            caps.import_config,
        ),
        (
            "x / Del    (in Configs)",
            "Remove selected profile (confirmation)",
            caps.remove_config,
        ),
        (
            "p          (with Session)",
            "Pause connected session or resume paused",
            caps.pause_resume,
        ),
        (
            "R          (with Session)",
            "Restart active session (confirmation)",
            caps.restart,
        ),
        (
            "d          (with Session)",
            "Disconnect active session (confirmation)",
            true,
        ),
        (
            "f / c      (in Logs)",
            "Toggle auto-follow / clear log buffer",
            caps.live_logs,
        ),
        ("r", "Refresh configs, sessions, and stats now", true),
        ("? / Esc", "Toggle or close this help dialog", true),
        ("q / Ctrl+c", "Quit OperetTUI", true),
    ];
    let rows: Vec<Line<'_>> = items
        .into_iter()
        .filter(|(_, _, show)| *show)
        .map(|(k, d, _)| {
            Line::from(vec![
                Span::styled(format!(" {k:<26}"), ACCENT),
                Span::styled(d, VALUE),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(rows).wrap(Wrap { trim: false }), inner);
}

fn kv<'a>(label: &'static str, value: Span<'a>) -> Line<'a> {
    Line::from(vec![Span::styled(format!("{label:<12}: "), LABEL), value])
}

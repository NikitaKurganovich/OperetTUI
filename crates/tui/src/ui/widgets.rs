use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{App, ConfirmAction, FocusPane, ImportField, ImportModal, ToastLevel};
use crate::ui::format::{format_bytes, format_count, format_rate};
use crate::ui::theme;
use operettui_core::domain::SessionStatusKind;

const MIN_TERMINAL_WIDTH: u16 = 40;
const MIN_TERMINAL_HEIGHT: u16 = 10;
const MIN_FULL_BODY_HEIGHT: u16 = 14;

const fn status_glyph(status: SessionStatusKind) -> &'static str {
    match status {
        SessionStatusKind::Connected => "●",
        SessionStatusKind::Paused => "◐",
        SessionStatusKind::Connecting => "◌",
        SessionStatusKind::AuthRequired => "▲",
        SessionStatusKind::Disconnected => "○",
        SessionStatusKind::Error => "✖",
        SessionStatusKind::Unknown => "?",
    }
}

/// Renders the entire `OperetTUI` interface into the current terminal frame.
pub fn render(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    if area.width < MIN_TERMINAL_WIDTH || area.height < MIN_TERMINAL_HEIGHT {
        render_too_small(frame, area);
        return;
    }

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, root[0], app);

    let body = root[1];
    if body.height < MIN_FULL_BODY_HEIGHT {
        let short_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(0), Constraint::Length(1)])
            .split(body);
        let top_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)])
            .split(short_rows[0]);
        render_sessions_pane(frame, top_cols[0], app);
        render_details_pane(frame, top_cols[1], app);
        render_collapsed_notice(frame, short_rows[1], app);
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)])
            .split(body);
        let top_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)])
            .split(rows[0]);
        let bottom_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)])
            .split(rows[1]);

        render_sessions_pane(frame, top_cols[0], app);
        render_details_pane(frame, top_cols[1], app);
        render_configs_pane(frame, bottom_cols[0], app);
        render_logs_pane(frame, bottom_cols[1], app);
    }

    render_footer(frame, root[2], app);

    if let Some(message) = app.selection_changed() {
        render_selection_changed_modal(frame, area, message);
    } else if let Some(modal) = app.import_modal() {
        render_import_modal(frame, area, modal, app.import_paths());
    } else if let Some(confirm) = app.confirm() {
        render_confirm_modal(frame, area, confirm);
    } else if app.show_help() {
        render_help_modal(frame, area, app);
    }
}

fn render_too_small(frame: &mut Frame<'_>, area: Rect) {
    let msg_height = area.height.min(2);
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(msg_height),
            Constraint::Min(0),
        ])
        .split(area);
    let mut lines = vec![Line::from(Span::styled(
        "Terminal too small",
        theme::HEADER_APP,
    ))];
    if area.height >= 2 {
        lines.push(Line::from(Span::styled(
            format!(
                "Size: {}x{} (min {}x{})",
                area.width, area.height, MIN_TERMINAL_WIDTH, MIN_TERMINAL_HEIGHT
            ),
            theme::MUTED,
        )));
    }
    let notice = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: false });
    frame.render_widget(notice, vertical[1]);
}

fn render_collapsed_notice(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let style = if matches!(app.focus(), FocusPane::Configs | FocusPane::Logs) {
        theme::MODAL_BORDER
    } else {
        theme::MUTED
    };
    let text =
        Paragraph::new(" [3] Configs & [4] Logs collapsed — resize taller (16+ rows) to expand")
            .style(style);
    frame.render_widget(text, area);
}

fn pane_block(title: String, focused: bool) -> Block<'static> {
    let (border_style, title_style) = if focused {
        (theme::BORDER_FOCUSED, theme::TITLE_FOCUSED)
    } else {
        (theme::BORDER_UNFOCUSED, theme::TITLE_UNFOCUSED)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(title, title_style))
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let connected_count = app
        .sessions()
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Connected)
        .count();

    let mut spans = vec![
        Span::styled(" OperetTUI ", theme::HEADER_APP),
        Span::styled("│ ", theme::MUTED),
        Span::styled(app.version().unwrap_or("backend ..."), theme::LABEL),
        Span::styled(" │ ", theme::MUTED),
        Span::styled(format!("Configs: {}", app.configs().len()), theme::VALUE),
        Span::styled(" │ ", theme::MUTED),
        Span::styled(
            format!("Sessions: {} ({connected_count} up)", app.sessions().len()),
            if connected_count > 0 {
                theme::status_style(SessionStatusKind::Connected)
            } else {
                theme::VALUE
            },
        ),
    ];

    if let Some(action) = app.action_in_flight() {
        spans.push(Span::styled(" │ ", theme::MUTED));
        spans.push(Span::styled(action.to_string(), theme::ACCENT));
    } else if app.refresh_in_flight() {
        spans.push(Span::styled(" │ ", theme::MUTED));
        spans.push(Span::styled("[sync]", theme::MUTED));
    }

    if app.last_error().is_some() {
        spans.push(Span::styled(" │ ", theme::MUTED));
        spans.push(Span::styled(
            "[ERR]",
            theme::status_style(SessionStatusKind::Error),
        ));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_configs_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus() == FocusPane::Configs;
    let block = pane_block(format!(" [3] Configs ({}) ", app.configs().len()), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if app.configs().is_empty() {
        let empty = Paragraph::new(
            "No configuration profiles found.\nPress 'a' or 'i' to import an .ovpn file, or run:\n  operettui config import <file.ovpn>",
        )
        .style(theme::MUTED)
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, inner);
        return;
    }

    let active_names: HashSet<&str> = app
        .sessions()
        .iter()
        .map(|s| s.config_name.as_str())
        .collect();

    let items: Vec<ListItem<'_>> = app
        .configs()
        .iter()
        .map(|cfg| {
            let is_active = active_names.contains(cfg.name.as_str());
            let mut line1 = vec![
                if is_active {
                    Span::styled("● ", theme::status_style(SessionStatusKind::Connected))
                } else {
                    Span::styled("○ ", theme::MUTED)
                },
                Span::styled(
                    cfg.name.clone(),
                    if cfg.valid {
                        theme::VALUE.add_modifier(Modifier::BOLD)
                    } else {
                        theme::status_style(SessionStatusKind::Error)
                    },
                ),
            ];
            if cfg.dco {
                line1.push(Span::styled(" [DCO]", theme::ACCENT));
            }
            if !cfg.valid {
                line1.push(Span::styled(
                    " [INVALID]",
                    theme::status_style(SessionStatusKind::Error),
                ));
            }

            let last_used = cfg.last_used.as_deref().unwrap_or("never");
            let line2 = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("uses: {} · last: {last_used}", cfg.use_count),
                    theme::MUTED,
                ),
            ]);

            ListItem::new(vec![Line::from(line1), line2])
        })
        .collect();

    let mut state = ListState::default();
    state.select(app.selected_config_index());

    let list = List::new(items)
        .highlight_symbol(if focused { "▸ " } else { "  " })
        .highlight_style(if focused {
            theme::LIST_HIGHLIGHT_FOCUSED
        } else {
            theme::LIST_HIGHLIGHT_UNFOCUSED
        });
    frame.render_stateful_widget(list, inner, &mut state);
}

fn render_sessions_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus() == FocusPane::Sessions;
    let block = pane_block(
        format!(" [1] Sessions ({}) ", app.sessions().len()),
        focused,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if app.sessions().is_empty() {
        let empty = Paragraph::new(
            "No active VPN sessions.\nSelect a profile in [3] Configs and press Enter or 's' to connect.",
        )
        .style(theme::MUTED)
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, inner);
        return;
    }

    let items: Vec<ListItem<'_>> = app
        .sessions()
        .iter()
        .map(|session| {
            let status_style = theme::status_style(session.status_kind);
            let mut line1 = vec![
                Span::styled(
                    format!("{} ", status_glyph(session.status_kind)),
                    status_style,
                ),
                Span::styled(
                    session.config_name.clone(),
                    theme::VALUE.add_modifier(Modifier::BOLD),
                ),
            ];
            if let Some(dev) = &session.device {
                let label = if session.dco == Some(true) {
                    format!(" ({dev} DCO)")
                } else {
                    format!(" ({dev})")
                };
                line1.push(Span::styled(label, theme::ACCENT));
            }

            let endpoint = session.connected_to.as_deref().unwrap_or("pending");
            let line2 = Line::from(vec![
                Span::raw("  "),
                Span::styled(session.status_kind.label(), status_style),
                Span::styled(format!(" · {endpoint}"), theme::MUTED),
            ]);

            ListItem::new(vec![Line::from(line1), line2])
        })
        .collect();

    let mut state = ListState::default();
    state.select(app.selected_session_index());

    let list = List::new(items)
        .highlight_symbol(if focused { "▸ " } else { "  " })
        .highlight_style(if focused {
            theme::LIST_HIGHLIGHT_FOCUSED
        } else {
            theme::LIST_HIGHLIGHT_UNFOCUSED
        });
    frame.render_stateful_widget(list, inner, &mut state);
}

fn render_details_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus() == FocusPane::Stats;
    let block = pane_block(" [2] Details & Stats ".to_string(), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let mut lines: Vec<Line<'_>> = Vec::new();

    if let Some(session) = app.selected_session() {
        let st_style = theme::status_style(session.status_kind);
        lines.push(kv_line(
            "Session",
            Span::styled(
                session.config_name.clone(),
                theme::VALUE.add_modifier(Modifier::BOLD),
            ),
        ));
        lines.push(kv_line(
            "Status",
            Span::styled(session.status.clone(), st_style),
        ));
        lines.push(kv_line(
            "Device",
            Span::styled(
                match (session.device.as_deref(), session.dco) {
                    (Some(dev), Some(true)) => format!("{dev} (DCO)"),
                    (Some(dev), _) => dev.to_string(),
                    (None, _) => "-".to_string(),
                },
                theme::ACCENT,
            ),
        ));
        lines.push(kv_line(
            "Endpoint",
            Span::styled(
                session.connected_to.as_deref().unwrap_or("-").to_string(),
                theme::VALUE,
            ),
        ));
        lines.push(kv_line(
            "PID / Owner",
            Span::styled(
                format!(
                    "{} / {}",
                    session
                        .pid
                        .map_or_else(|| "-".to_string(), |p| p.to_string()),
                    session.owner.as_deref().unwrap_or("-")
                ),
                theme::LABEL,
            ),
        ));
        if let Some(created) = &session.created {
            lines.push(kv_line(
                "Created",
                Span::styled(created.clone(), theme::MUTED),
            ));
        }

        lines.push(Line::from(""));

        if let Some(stats) = app.selected_session_stats() {
            let rate = app.selected_session_rate();
            let rx_rate =
                rate.map_or_else(String::new, |r| format!(" ({})", format_rate(r.rx_bps)));
            let tx_rate =
                rate.map_or_else(String::new, |r| format!(" ({})", format_rate(r.tx_bps)));

            lines.push(kv_line(
                "Tunnel RX",
                Span::styled(
                    format!(
                        "{}{rx_rate} · {} pkts",
                        format_bytes(stats.tun_bytes_in),
                        format_count(stats.tun_packets_in)
                    ),
                    theme::status_style(SessionStatusKind::Connected),
                ),
            ));
            lines.push(kv_line(
                "Tunnel TX",
                Span::styled(
                    format!(
                        "{}{tx_rate} · {} pkts",
                        format_bytes(stats.tun_bytes_out),
                        format_count(stats.tun_packets_out)
                    ),
                    theme::ACCENT,
                ),
            ));
            lines.push(kv_line(
                "Wire I/O",
                Span::styled(
                    format!(
                        "↓ {}  ↑ {}",
                        format_bytes(stats.bytes_in),
                        format_bytes(stats.bytes_out)
                    ),
                    theme::VALUE,
                ),
            ));
            lines.push(kv_line(
                "Health",
                Span::styled(
                    format!(
                        "reconnects: {} · keepalive timeouts: {}",
                        stats.n_reconnect, stats.keepalive_timeout
                    ),
                    theme::LABEL,
                ),
            ));
        } else {
            lines.push(Line::from(Span::styled(
                "Session statistics unavailable or pending...",
                theme::MUTED,
            )));
        }
    } else if let Some(cfg) = app.selected_config() {
        lines.push(kv_line(
            "Config",
            Span::styled(cfg.name.clone(), theme::VALUE.add_modifier(Modifier::BOLD)),
        ));
        lines.push(kv_line(
            "Valid / DCO",
            Span::styled(
                format!(
                    "{} / {}",
                    if cfg.valid { "yes" } else { "no" },
                    if cfg.dco { "enabled" } else { "disabled" }
                ),
                theme::VALUE,
            ),
        ));
        lines.push(kv_line(
            "Use count",
            Span::styled(cfg.use_count.to_string(), theme::VALUE),
        ));
        lines.push(kv_line(
            "Imported",
            Span::styled(
                cfg.imported.as_deref().unwrap_or("-").to_string(),
                theme::LABEL,
            ),
        ));
        lines.push(kv_line(
            "Last used",
            Span::styled(
                cfg.last_used.as_deref().unwrap_or("never").to_string(),
                theme::LABEL,
            ),
        ));
        if let Some(acl) = &cfg.acl {
            lines.push(kv_line(
                "Owner",
                Span::styled(acl.owner.clone(), theme::LABEL),
            ));
        }
        if !cfg.tags.is_empty() {
            lines.push(kv_line(
                "Tags",
                Span::styled(cfg.tags.join(", "), theme::ACCENT),
            ));
        }
        lines.push(kv_line(
            "Path",
            Span::styled(cfg.id.to_string(), theme::MUTED),
        ));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Press Enter or 's' in [3] Configs to start a session.",
            theme::MUTED,
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "No active session or configuration profile selected.",
            theme::MUTED,
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_logs_pane(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus() == FocusPane::Logs;
    let mode = if app.log_follow() { "FOLLOW" } else { "PAUSED" };
    let session_label = app
        .active_log_session()
        .and_then(|id| app.sessions().iter().find(|s| &s.id == id))
        .map(|s| format!(" ({})", s.config_name))
        .unwrap_or_default();

    let block = pane_block(format!(" [4] Logs{session_label} [{mode}] "), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if !app.capabilities().live_logs {
        let empty = Paragraph::new("Live logs are not supported by this backend.")
            .style(theme::MUTED)
            .wrap(Wrap { trim: false });
        frame.render_widget(empty, inner);
        return;
    }

    if app.active_log_session().is_none() {
        let empty = Paragraph::new("No active session attached for live logs.")
            .style(theme::MUTED)
            .wrap(Wrap { trim: false });
        frame.render_widget(empty, inner);
        return;
    }

    if app.logs().is_empty() {
        let empty = Paragraph::new("Waiting for log events from the backend...")
            .style(theme::MUTED)
            .wrap(Wrap { trim: false });
        frame.render_widget(empty, inner);
        return;
    }

    let total = app.logs().len();
    let height = usize::from(inner.height);
    let max_scroll = total.saturating_sub(height);
    let scroll = if app.log_follow() {
        0
    } else {
        app.log_scroll().min(max_scroll)
    };
    let end = total.saturating_sub(scroll);
    let start = end.saturating_sub(height);

    let visible_lines: Vec<Line<'_>> = app
        .logs()
        .range(start..end)
        .map(|entry| {
            Line::from(Span::styled(
                entry.raw.clone(),
                theme::log_style(entry.level),
            ))
        })
        .collect();

    frame.render_widget(Paragraph::new(visible_lines), inner);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if let Some(toast) = app.toast() {
        let prefix = match toast.level {
            ToastLevel::Info => "[INFO] ",
            ToastLevel::Success => "[OK] ",
            ToastLevel::Error => "[ERR] ",
        };
        let line = Line::from(vec![
            Span::styled(format!(" {prefix}"), theme::toast_style(toast.level)),
            Span::styled(toast.message.clone(), theme::toast_style(toast.level)),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }

    let caps = app.capabilities();
    let mut parts: Vec<&str> = vec!["Tab/1-4:pane"];
    match app.focus() {
        FocusPane::Configs => {
            parts.push("j/k:move");
            parts.push("Enter/s:start");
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
                parts.push("f:follow");
                parts.push("c:clear");
            }
            if caps.pause_resume {
                parts.push("p:pause");
            }
        }
    }
    parts.push("r:refresh");
    parts.push("?:help");
    parts.push("q:quit");
    let hints = format!(" {} ", parts.join(" │ "));

    frame.render_widget(Paragraph::new(Span::styled(hints, theme::MUTED)), area);
}

fn render_selection_changed_modal(frame: &mut Frame<'_>, area: Rect, message: &str) {
    let popup = centered_rect(64, 9, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme::MODAL_BORDER)
        .title(Span::styled(
            " Backend Selection Changed ",
            theme::TITLE_FOCUSED,
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let text = vec![
        Line::from(Span::styled(message.to_string(), theme::VALUE)),
        Line::from(""),
        Line::from(Span::styled(
            "Press q or Ctrl+C to quit and restart OperetTUI.",
            theme::ACCENT,
        )),
    ];

    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
}

fn render_import_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &ImportModal,
    paths: &dyn crate::ports::ImportPathPort,
) {
    let popup = centered_rect(70, 15, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme::HELP_BORDER)
        .title(Span::styled(
            " Import OpenVPN Profile ",
            theme::TITLE_FOCUSED,
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let name_placeholder = modal
        .default_name_placeholder(paths)
        .map_or_else(|| "(optional)".to_string(), |s| format!("(default: {s})"));

    let persistent_label = if modal.persistent {
        "[x] Yes (survives service restart)"
    } else {
        "[ ] No (ephemeral)"
    };

    let mut lines = vec![
        Line::from(""),
        import_text_field_line(
            "File path",
            &modal.file_path,
            "(path to .ovpn or .conf file)",
            modal.active_field == ImportField::FilePath,
        ),
        import_text_field_line(
            "Name",
            &modal.name,
            &name_placeholder,
            modal.active_field == ImportField::Name,
        ),
        import_toggle_line(
            "Persistent",
            persistent_label,
            modal.active_field == ImportField::Persistent,
        ),
        import_text_field_line(
            "Tags",
            &modal.tags,
            "tag1, tag2 (optional)",
            modal.active_field == ImportField::Tags,
        ),
        Line::from(""),
    ];

    if let Some(err) = &modal.validation_error {
        lines.push(Line::from(vec![
            Span::styled(" Error: ", theme::status_style(SessionStatusKind::Error)),
            Span::styled(err.clone(), theme::status_style(SessionStatusKind::Error)),
        ]));
    } else if let Some(hint) = &modal.completion_hint {
        lines.push(Line::from(Span::styled(format!(" {hint}"), theme::ACCENT)));
    } else {
        lines.push(Line::from(""));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" [↑/↓]", theme::ACCENT),
        Span::styled(" Field  ", theme::LABEL),
        Span::styled("[Tab]", theme::ACCENT),
        Span::styled(" Complete  ", theme::LABEL),
        Span::styled("[Space]", theme::ACCENT),
        Span::styled(" Toggle  ", theme::LABEL),
        Span::styled("[Enter]", theme::status_style(SessionStatusKind::Connected)),
        Span::styled(" Import  ", theme::LABEL),
        Span::styled("[Esc]", theme::status_style(SessionStatusKind::Error)),
        Span::styled(" Cancel", theme::LABEL),
    ]));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn import_text_field_line<'a>(
    label: &'static str,
    value: &str,
    placeholder: &str,
    active: bool,
) -> Line<'a> {
    let marker = if active { "▸ " } else { "  " };
    let label_style = if active {
        theme::ACCENT.add_modifier(Modifier::BOLD)
    } else {
        theme::LABEL
    };
    let mut spans = vec![
        Span::styled(marker, theme::ACCENT),
        Span::styled(format!("{label:<11}: "), label_style),
    ];

    if active {
        spans.push(Span::styled(
            format!("{value}_"),
            theme::VALUE.add_modifier(Modifier::BOLD),
        ));
    } else if value.is_empty() {
        spans.push(Span::styled(placeholder.to_string(), theme::MUTED));
    } else {
        spans.push(Span::styled(value.to_string(), theme::VALUE));
    }

    Line::from(spans)
}

fn import_toggle_line<'a>(label: &'static str, value: &'static str, active: bool) -> Line<'a> {
    let marker = if active { "▸ " } else { "  " };
    let label_style = if active {
        theme::ACCENT.add_modifier(Modifier::BOLD)
    } else {
        theme::LABEL
    };
    let val_style = if active {
        theme::ACCENT.add_modifier(Modifier::BOLD)
    } else {
        theme::VALUE
    };
    Line::from(vec![
        Span::styled(marker, theme::ACCENT),
        Span::styled(format!("{label:<11}: "), label_style),
        Span::styled(value, val_style),
    ])
}

fn render_confirm_modal(frame: &mut Frame<'_>, area: Rect, confirm: &ConfirmAction) {
    let popup = centered_rect(58, 8, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme::MODAL_BORDER)
        .title(Span::styled(
            format!(" {} ", confirm.title()),
            theme::MODAL_BORDER.add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let text = vec![
        Line::from(""),
        Line::from(Span::styled(confirm.prompt(), theme::VALUE)),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "[y/Enter]",
                theme::status_style(SessionStatusKind::Connected),
            ),
            Span::styled(" Confirm   ", theme::LABEL),
            Span::styled("[n/Esc]", theme::status_style(SessionStatusKind::Error)),
            Span::styled(" Cancel", theme::LABEL),
        ]),
    ];

    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
}

fn render_help_modal(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let popup = centered_rect(64, 20, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme::HELP_BORDER)
        .title(Span::styled(
            " OperetTUI Keybindings ",
            theme::TITLE_FOCUSED,
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let caps = app.capabilities();
    let mut rows = vec![
        help_line("Tab / Shift+Tab / h / l", "Cycle active pane"),
        help_line(
            "1 / 2 / 3 / 4",
            "Jump directly to Sessions / Stats / Configs / Logs",
        ),
        help_line("j / k / Up / Down", "Move selection or scroll logs"),
        help_line(
            "g / G / PageUp / PageDown",
            "Jump to top/bottom or page logs",
        ),
        help_line(
            "Enter / s  (in Configs)",
            "Start selected config in background",
        ),
    ];
    if caps.import_config {
        rows.push(help_line(
            "a / i      (in Configs)",
            "Import .ovpn configuration profile",
        ));
    }
    if caps.remove_config {
        rows.push(help_line(
            "x / Del    (in Configs)",
            "Remove selected profile (confirmation)",
        ));
    }
    if caps.pause_resume {
        rows.push(help_line(
            "p          (with Session)",
            "Pause connected session or resume paused",
        ));
    }
    if caps.restart {
        rows.push(help_line(
            "R          (with Session)",
            "Restart active session (confirmation)",
        ));
    }
    rows.push(help_line(
        "d          (with Session)",
        "Disconnect active session (confirmation)",
    ));
    if caps.live_logs {
        rows.push(help_line(
            "f / c      (in Logs)",
            "Toggle auto-follow / clear log buffer",
        ));
    }
    rows.push(help_line("r", "Refresh configs, sessions, and stats now"));
    rows.push(help_line("? / Esc", "Toggle or close this help dialog"));
    rows.push(help_line("q / Ctrl+c", "Quit OperetTUI"));

    frame.render_widget(Paragraph::new(rows).wrap(Wrap { trim: false }), inner);
}

fn kv_line<'a>(label: &'static str, value: Span<'a>) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label:<12}: "), theme::LABEL),
        value,
    ])
}

fn help_line(keys: &'static str, desc: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!(" {keys:<26}"), theme::ACCENT),
        Span::styled(desc, theme::VALUE),
    ])
}

fn centered_rect(desired_width: u16, desired_height: u16, area: Rect) -> Rect {
    let width = desired_width.min(area.width).max(1);
    let height = desired_height.min(area.height).max(1);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

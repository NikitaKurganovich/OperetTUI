use ratatui::style::{Color, Modifier, Style};

use operettui_core::app::ToastLevel;
use operettui_core::domain::{LogLevel, SessionStatusKind};

pub const BORDER_FOCUSED: Style = Style::new().fg(Color::Cyan);
pub const BORDER_UNFOCUSED: Style = Style::new().fg(Color::DarkGray);

pub const TITLE_FOCUSED: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
pub const TITLE_UNFOCUSED: Style = Style::new().fg(Color::Gray);

pub const HEADER_APP: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
pub const MUTED: Style = Style::new().fg(Color::DarkGray);
pub const LABEL: Style = Style::new().fg(Color::Gray);
pub const VALUE: Style = Style::new().fg(Color::White);
pub const ACCENT: Style = Style::new().fg(Color::Cyan);

pub const LIST_HIGHLIGHT_FOCUSED: Style = Style::new()
    .bg(Color::Indexed(237))
    .add_modifier(Modifier::BOLD);
pub const LIST_HIGHLIGHT_UNFOCUSED: Style = Style::new().add_modifier(Modifier::BOLD);

pub const MODAL_BORDER: Style = Style::new().fg(Color::Yellow);
pub const HELP_BORDER: Style = Style::new().fg(Color::Cyan);

#[must_use]
pub const fn status_style(kind: SessionStatusKind) -> Style {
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

#[must_use]
pub const fn log_style(level: LogLevel) -> Style {
    match level {
        LogLevel::Error => Style::new().fg(Color::Red),
        LogLevel::Warn => Style::new().fg(Color::Yellow),
        LogLevel::Status => Style::new().fg(Color::Green),
        LogLevel::Info => Style::new().fg(Color::White),
        LogLevel::Debug | LogLevel::Plain => Style::new().fg(Color::DarkGray),
    }
}

#[must_use]
pub const fn toast_style(level: ToastLevel) -> Style {
    match level {
        ToastLevel::Info => Style::new().fg(Color::Cyan),
        ToastLevel::Success => Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
        ToastLevel::Error => Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
    }
}

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::app::action::{BackendCommand, BackendEvent};
use crate::openvpn3::models::{
    ConfigProfile, LogEntry, LogLevel, Session, SessionAction, SessionStats, SessionStatusKind,
};

pub mod action;
pub mod runner;

const MAX_LOG_LINES: usize = 2000;
const TOAST_DURATION: Duration = Duration::from_secs(4);
const LOG_PAGE_STEP: usize = 10;

/// Active UI pane receiving navigation and context actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Configs,
    Sessions,
    Stats,
    Logs,
}

impl FocusPane {
    /// Cycles clockwise to the next pane.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Sessions => Self::Stats,
            Self::Stats => Self::Configs,
            Self::Configs => Self::Logs,
            Self::Logs => Self::Sessions,
        }
    }

    /// Cycles counter-clockwise to the previous pane.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Sessions => Self::Logs,
            Self::Stats => Self::Sessions,
            Self::Configs => Self::Stats,
            Self::Logs => Self::Configs,
        }
    }

    /// Maps number shortcut `'1'`..=`'4'` to its corresponding pane.
    #[must_use]
    pub const fn from_digit(digit: char) -> Option<Self> {
        match digit {
            '1' => Some(Self::Sessions),
            '2' => Some(Self::Stats),
            '3' => Some(Self::Configs),
            '4' => Some(Self::Logs),
            _ => None,
        }
    }
}

/// Pending confirmation modal before running a disruptive session operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    ManageSession {
        session_path: String,
        config_name: String,
        action: SessionAction,
    },
}

impl ConfirmAction {
    /// Modal title displayed on the confirmation dialog border.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        match self {
            Self::ManageSession {
                action: SessionAction::Disconnect,
                ..
            } => "Confirm Disconnect",
            Self::ManageSession {
                action: SessionAction::Restart,
                ..
            } => "Confirm Restart",
            Self::ManageSession { .. } => "Confirm Action",
        }
    }

    /// Confirmation question shown inside the modal.
    #[must_use]
    pub fn prompt(&self) -> String {
        match self {
            Self::ManageSession {
                config_name,
                action,
                ..
            } => {
                format!(
                    "{} active session for `{config_name}`?",
                    capitalize(action.label())
                )
            }
        }
    }
}

/// Severity level for transient footer toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Error,
}

/// Transient footer status message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub message: String,
    pub level: ToastLevel,
    pub expires_at: Instant,
}

#[derive(Debug, Clone)]
struct ThroughputSample {
    stats: SessionStats,
    captured_at: Instant,
}

/// Derived RX/TX byte rates in bytes per second between consecutive stats polls.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ThroughputRate {
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// Pure application state for `OperetTUI`.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct App {
    pub should_quit: bool,
    pub focus: FocusPane,
    pub show_help: bool,
    pub confirm: Option<ConfirmAction>,
    pub openvpn3_version: Option<String>,
    pub configs: Vec<ConfigProfile>,
    pub selected_config_path: Option<String>,
    pub sessions: Vec<Session>,
    pub selected_session_path: Option<String>,
    pub stats_by_session: HashMap<String, SessionStats>,
    prev_stats: HashMap<String, ThroughputSample>,
    pub rates_by_session: HashMap<String, ThroughputRate>,
    pub active_log_session: Option<String>,
    pub logs: VecDeque<LogEntry>,
    pub log_scroll: usize,
    pub log_follow: bool,
    pub refresh_in_flight: bool,
    pub action_in_flight: Option<String>,
    pub last_refresh: Option<Instant>,
    pub last_error: Option<String>,
    pub toast: Option<Toast>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// Creates a new [`App`] in its initial idle state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            should_quit: false,
            focus: FocusPane::Sessions,
            show_help: false,
            confirm: None,
            openvpn3_version: None,
            configs: Vec::new(),
            selected_config_path: None,
            sessions: Vec::new(),
            selected_session_path: None,
            stats_by_session: HashMap::new(),
            prev_stats: HashMap::new(),
            rates_by_session: HashMap::new(),
            active_log_session: None,
            logs: VecDeque::new(),
            log_scroll: 0,
            log_follow: true,
            refresh_in_flight: false,
            action_in_flight: None,
            last_refresh: None,
            last_error: None,
            toast: None,
        }
    }

    /// Returns the index of the currently selected configuration profile, if any.
    #[must_use]
    pub fn selected_config_index(&self) -> Option<usize> {
        let selected = self.selected_config_path.as_deref()?;
        self.configs.iter().position(|c| c.path == selected)
    }

    /// Returns the currently selected configuration profile, if any.
    #[must_use]
    pub fn selected_config(&self) -> Option<&ConfigProfile> {
        self.selected_config_index()
            .and_then(|idx| self.configs.get(idx))
    }

    /// Returns the index of the currently selected session, if any.
    #[must_use]
    pub fn selected_session_index(&self) -> Option<usize> {
        let selected = self.selected_session_path.as_deref()?;
        self.sessions.iter().position(|s| s.path == selected)
    }

    /// Returns the currently selected session, if any.
    #[must_use]
    pub fn selected_session(&self) -> Option<&Session> {
        self.selected_session_index()
            .and_then(|idx| self.sessions.get(idx))
    }

    /// Returns stats for the currently selected session, if loaded.
    #[must_use]
    pub fn selected_session_stats(&self) -> Option<&SessionStats> {
        let path = self.selected_session_path.as_deref()?;
        self.stats_by_session.get(path)
    }

    /// Returns the most recently computed throughput rates for the selected session, if any.
    #[must_use]
    pub fn selected_session_rate(&self) -> Option<ThroughputRate> {
        let path = self.selected_session_path.as_deref()?;
        self.rates_by_session.get(path).copied()
    }

    /// Handles a terminal key event and returns any asynchronous backend commands to run.
    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<BackendCommand> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }

        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return Vec::new();
        }

        if let Some(confirm) = self.confirm.clone() {
            return self.handle_confirm_key(key, confirm);
        }

        if self.show_help {
            if matches!(
                key.code,
                KeyCode::Char('?' | 'q') | KeyCode::Esc | KeyCode::Enter
            ) {
                self.show_help = false;
            }
            return Vec::new();
        }

        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                Vec::new()
            }
            KeyCode::Char('?') => {
                self.show_help = true;
                Vec::new()
            }
            KeyCode::Tab | KeyCode::Char('l') | KeyCode::Right => {
                self.focus = self.focus.next();
                Vec::new()
            }
            KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Left => {
                self.focus = self.focus.prev();
                Vec::new()
            }
            KeyCode::Char(digit @ '1'..='4') => {
                if let Some(pane) = FocusPane::from_digit(digit) {
                    self.focus = pane;
                }
                Vec::new()
            }
            KeyCode::Char('r') => self.request_refresh(),
            KeyCode::Char('j') | KeyCode::Down => self.move_selection(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_selection(-1),
            KeyCode::PageDown => self.move_selection(LOG_PAGE_STEP.cast_signed()),
            KeyCode::PageUp => self.move_selection(-LOG_PAGE_STEP.cast_signed()),
            KeyCode::Char('g') | KeyCode::Home => self.jump_start(),
            KeyCode::Char('G') | KeyCode::End => self.jump_end(),
            KeyCode::Enter | KeyCode::Char('s') if self.focus == FocusPane::Configs => {
                self.start_selected_config()
            }
            KeyCode::Char('p')
                if matches!(
                    self.focus,
                    FocusPane::Sessions | FocusPane::Stats | FocusPane::Logs
                ) =>
            {
                self.toggle_pause_selected_session()
            }
            KeyCode::Char('R')
                if matches!(
                    self.focus,
                    FocusPane::Sessions | FocusPane::Stats | FocusPane::Logs
                ) =>
            {
                self.prompt_confirm_action(SessionAction::Restart);
                Vec::new()
            }
            KeyCode::Char('d')
                if matches!(
                    self.focus,
                    FocusPane::Sessions | FocusPane::Stats | FocusPane::Logs
                ) =>
            {
                self.prompt_confirm_action(SessionAction::Disconnect);
                Vec::new()
            }
            KeyCode::Char('f') if self.focus == FocusPane::Logs => {
                self.log_follow = !self.log_follow;
                if self.log_follow {
                    self.log_scroll = 0;
                }
                Vec::new()
            }
            KeyCode::Char('c') if self.focus == FocusPane::Logs => {
                self.logs.clear();
                self.log_scroll = 0;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Incorporates a backend event into [`App`] state and emits follow-up commands.
    pub fn apply_backend_event(
        &mut self,
        event: BackendEvent,
        now: Instant,
    ) -> Vec<BackendCommand> {
        match event {
            BackendEvent::VersionLoaded(res) => {
                match res {
                    Ok(version) => {
                        self.openvpn3_version = Some(version);
                    }
                    Err(err) => {
                        self.last_error = Some(err.to_string());
                        self.set_toast(err.to_string(), ToastLevel::Error, now);
                    }
                }
                Vec::new()
            }
            BackendEvent::SnapshotLoaded {
                configs,
                sessions,
                stats,
            } => self.apply_snapshot(configs, sessions, stats, now),
            BackendEvent::ActionFinished {
                description,
                result,
            } => {
                self.action_in_flight = None;
                match result {
                    Ok(output) => {
                        let first_line = output.lines().map(str::trim).find(|l| !l.is_empty());
                        let message = match first_line {
                            Some(line) if line.len() <= 64 => {
                                format!("{description}: {line}")
                            }
                            _ => format!("{description} succeeded"),
                        };
                        self.set_toast(message, ToastLevel::Success, now);
                    }
                    Err(err) => {
                        let msg = format!("{description} failed: {err}");
                        self.last_error = Some(msg.clone());
                        self.set_toast(msg, ToastLevel::Error, now);
                    }
                }
                self.request_refresh()
            }
            BackendEvent::LogReceived {
                session_path,
                entry,
            } => {
                if self.active_log_session.as_deref() == Some(session_path.as_str()) {
                    self.push_log_entry(entry);
                }
                Vec::new()
            }
            BackendEvent::LogStreamEnded {
                session_path,
                reason,
            } => {
                if self.active_log_session.as_deref() == Some(session_path.as_str())
                    && let Some(msg) = reason
                {
                    self.push_log_entry(LogEntry {
                        raw: format!("[stream ended] {msg}"),
                        level: LogLevel::Warn,
                    });
                }
                Vec::new()
            }
        }
    }

    /// Expires stale toasts on UI ticks.
    pub fn expire_toast(&mut self, now: Instant) {
        if self
            .toast
            .as_ref()
            .is_some_and(|toast| now >= toast.expires_at)
        {
            self.toast = None;
        }
    }

    /// Advances periodic background polling when no refresh is currently in flight.
    pub fn tick(&mut self, now: Instant) -> Vec<BackendCommand> {
        self.expire_toast(now);
        self.request_refresh()
    }

    fn handle_confirm_key(&mut self, key: KeyEvent, confirm: ConfirmAction) -> Vec<BackendCommand> {
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                self.confirm = None;
                match confirm {
                    ConfirmAction::ManageSession {
                        session_path,
                        config_name,
                        action,
                    } => self.dispatch_manage_session(session_path, config_name, action),
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                self.confirm = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn request_refresh(&mut self) -> Vec<BackendCommand> {
        if self.refresh_in_flight {
            return Vec::new();
        }
        self.refresh_in_flight = true;
        vec![BackendCommand::RefreshAll {
            selected_session_path: self.selected_session_path.clone(),
        }]
    }

    fn move_selection(&mut self, delta: isize) -> Vec<BackendCommand> {
        match self.focus {
            FocusPane::Configs => {
                self.selected_config_path = step_path_selection(
                    &self.configs,
                    self.selected_config_path.as_deref(),
                    |c| c.path.as_str(),
                    delta,
                );
                Vec::new()
            }
            FocusPane::Sessions => {
                let next = step_path_selection(
                    &self.sessions,
                    self.selected_session_path.as_deref(),
                    |s| s.path.as_str(),
                    delta,
                );
                self.set_selected_session(next.as_deref())
            }
            FocusPane::Logs => {
                self.scroll_logs(delta);
                Vec::new()
            }
            FocusPane::Stats => Vec::new(),
        }
    }

    fn jump_start(&mut self) -> Vec<BackendCommand> {
        match self.focus {
            FocusPane::Configs => {
                self.selected_config_path = self.configs.first().map(|c| c.path.clone());
                Vec::new()
            }
            FocusPane::Sessions => {
                let first = self.sessions.first().map(|s| s.path.clone());
                self.set_selected_session(first.as_deref())
            }
            FocusPane::Logs => {
                if !self.logs.is_empty() {
                    self.log_follow = false;
                    self.log_scroll = self.logs.len().saturating_sub(1);
                }
                Vec::new()
            }
            FocusPane::Stats => Vec::new(),
        }
    }

    fn jump_end(&mut self) -> Vec<BackendCommand> {
        match self.focus {
            FocusPane::Configs => {
                self.selected_config_path = self.configs.last().map(|c| c.path.clone());
                Vec::new()
            }
            FocusPane::Sessions => {
                let last = self.sessions.last().map(|s| s.path.clone());
                self.set_selected_session(last.as_deref())
            }
            FocusPane::Logs => {
                self.log_scroll = 0;
                self.log_follow = true;
                Vec::new()
            }
            FocusPane::Stats => Vec::new(),
        }
    }

    fn scroll_logs(&mut self, delta: isize) {
        let max_scroll = self.logs.len().saturating_sub(1);
        if delta < 0 {
            let step = delta.unsigned_abs();
            self.log_follow = false;
            self.log_scroll = self.log_scroll.saturating_add(step).min(max_scroll);
        } else if delta > 0 {
            let step = delta as usize;
            self.log_scroll = self.log_scroll.saturating_sub(step);
            if self.log_scroll == 0 {
                self.log_follow = true;
            }
        }
    }

    fn set_selected_session(&mut self, next_path: Option<&str>) -> Vec<BackendCommand> {
        if self.selected_session_path.as_deref() == next_path {
            return Vec::new();
        }
        let next_owned = next_path.map(str::to_string);
        self.selected_session_path.clone_from(&next_owned);
        self.active_log_session.clone_from(&next_owned);
        self.logs.clear();
        self.log_scroll = 0;
        self.log_follow = true;

        let mut cmds = vec![BackendCommand::AttachLogs {
            session_path: next_owned.clone(),
        }];
        if let Some(path) = next_owned
            && !self.stats_by_session.contains_key(&path)
            && !self.refresh_in_flight
        {
            self.refresh_in_flight = true;
            cmds.push(BackendCommand::RefreshAll {
                selected_session_path: Some(path),
            });
        }
        cmds
    }

    fn start_selected_config(&mut self) -> Vec<BackendCommand> {
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        let Some(cfg) = self.selected_config().cloned() else {
            return Vec::new();
        };
        self.action_in_flight = Some(format!("Starting {}...", cfg.name));
        vec![BackendCommand::StartSession {
            config_path: cfg.path,
            config_name: cfg.name,
        }]
    }

    fn toggle_pause_selected_session(&mut self) -> Vec<BackendCommand> {
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        let Some(session) = self.selected_session().cloned() else {
            return Vec::new();
        };
        let action = if session.status_kind == SessionStatusKind::Paused {
            SessionAction::Resume
        } else {
            SessionAction::Pause
        };
        self.dispatch_manage_session(session.path, session.config_name, action)
    }

    fn prompt_confirm_action(&mut self, action: SessionAction) {
        if self.action_in_flight.is_some() {
            return;
        }
        let Some(session) = self.selected_session() else {
            return;
        };
        self.confirm = Some(ConfirmAction::ManageSession {
            session_path: session.path.clone(),
            config_name: session.config_name.clone(),
            action,
        });
    }

    fn dispatch_manage_session(
        &mut self,
        session_path: String,
        config_name: String,
        action: SessionAction,
    ) -> Vec<BackendCommand> {
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        self.action_in_flight = Some(format!("{} {config_name}...", capitalize(action.label())));
        vec![BackendCommand::ManageSession {
            session_path,
            config_name,
            action,
        }]
    }

    fn apply_snapshot(
        &mut self,
        configs_res: crate::error::Result<Vec<ConfigProfile>>,
        sessions_res: crate::error::Result<Vec<Session>>,
        stats_res: Option<(String, crate::error::Result<SessionStats>)>,
        now: Instant,
    ) -> Vec<BackendCommand> {
        self.refresh_in_flight = false;
        self.last_refresh = Some(now);

        let mut had_error = false;

        match configs_res {
            Ok(configs) => {
                self.configs = configs;
                let still_exists = self
                    .selected_config_path
                    .as_deref()
                    .is_some_and(|p| self.configs.iter().any(|c| c.path == p));
                if !still_exists {
                    self.selected_config_path = self.configs.first().map(|c| c.path.clone());
                }
            }
            Err(err) => {
                had_error = true;
                let msg = err.to_string();
                self.last_error = Some(msg.clone());
                self.set_toast(msg, ToastLevel::Error, now);
            }
        }

        let mut follow_up = Vec::new();
        let prev_session = self.selected_session_path.clone();

        match sessions_res {
            Ok(sessions) => {
                self.sessions = sessions;
                let live_paths: HashSet<&str> =
                    self.sessions.iter().map(|s| s.path.as_str()).collect();
                self.stats_by_session
                    .retain(|path, _| live_paths.contains(path.as_str()));
                self.prev_stats
                    .retain(|path, _| live_paths.contains(path.as_str()));
                self.rates_by_session
                    .retain(|path, _| live_paths.contains(path.as_str()));

                let still_exists = self
                    .selected_session_path
                    .as_deref()
                    .is_some_and(|p| live_paths.contains(p));
                if !still_exists {
                    self.selected_session_path = self.sessions.first().map(|s| s.path.clone());
                }

                if self.selected_session_path != prev_session {
                    self.active_log_session
                        .clone_from(&self.selected_session_path);
                    self.logs.clear();
                    self.log_scroll = 0;
                    self.log_follow = true;
                    follow_up.push(BackendCommand::AttachLogs {
                        session_path: self.selected_session_path.clone(),
                    });
                }
            }
            Err(err) => {
                had_error = true;
                let msg = err.to_string();
                self.last_error = Some(msg.clone());
                self.set_toast(msg, ToastLevel::Error, now);
            }
        }

        let fetched_stats_path = stats_res.as_ref().map(|(path, _)| path.clone());
        if let Some((session_path, Ok(new_stats))) = stats_res
            && self.sessions.iter().any(|s| s.path == session_path)
        {
            if let Some(prev) = self.prev_stats.get(&session_path) {
                let elapsed = now
                    .saturating_duration_since(prev.captured_at)
                    .as_secs_f64();
                if elapsed > 0.01 {
                    let rate = compute_throughput_rate(&prev.stats, &new_stats, elapsed);
                    self.rates_by_session.insert(session_path.clone(), rate);
                }
            }
            self.prev_stats.insert(
                session_path.clone(),
                ThroughputSample {
                    stats: new_stats.clone(),
                    captured_at: now,
                },
            );
            self.stats_by_session.insert(session_path, new_stats);
        }

        if let Some(ref current_session) = self.selected_session_path
            && self.selected_session_path != prev_session
            && fetched_stats_path.as_deref() != Some(current_session.as_str())
            && !self.refresh_in_flight
        {
            self.refresh_in_flight = true;
            follow_up.push(BackendCommand::RefreshAll {
                selected_session_path: Some(current_session.clone()),
            });
        }

        if !had_error {
            self.last_error = None;
        }

        follow_up
    }

    fn push_log_entry(&mut self, entry: LogEntry) {
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(entry);
        self.log_scroll = self.log_scroll.min(self.logs.len().saturating_sub(1));
    }

    fn set_toast(&mut self, message: impl Into<String>, level: ToastLevel, now: Instant) {
        self.toast = Some(Toast {
            message: message.into(),
            level,
            expires_at: now + TOAST_DURATION,
        });
    }
}

fn step_path_selection<T, F>(
    items: &[T],
    current_path: Option<&str>,
    path_of: F,
    delta: isize,
) -> Option<String>
where
    F: Fn(&T) -> &str,
{
    if items.is_empty() {
        return None;
    }
    let current_idx = current_path
        .and_then(|path| items.iter().position(|item| path_of(item) == path))
        .unwrap_or(0);
    let max_idx = items.len().saturating_sub(1).cast_signed();
    let next_idx = (current_idx.cast_signed() + delta).clamp(0, max_idx) as usize;
    Some(path_of(&items[next_idx]).to_string())
}

fn compute_throughput_rate(
    prev: &SessionStats,
    curr: &SessionStats,
    elapsed_secs: f64,
) -> ThroughputRate {
    let use_tun = curr.tun_bytes_in > 0
        || curr.tun_bytes_out > 0
        || prev.tun_bytes_in > 0
        || prev.tun_bytes_out > 0;
    let (rx_delta, tx_delta) = if use_tun {
        (
            curr.tun_bytes_in.saturating_sub(prev.tun_bytes_in),
            curr.tun_bytes_out.saturating_sub(prev.tun_bytes_out),
        )
    } else {
        (
            curr.bytes_in.saturating_sub(prev.bytes_in),
            curr.bytes_out.saturating_sub(prev.bytes_out),
        )
    };
    ThroughputRate {
        rx_bps: rx_delta as f64 / elapsed_secs,
        tx_bps: tx_delta as f64 / elapsed_secs,
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().collect::<String>();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn sample_config(path: &str, name: &str) -> ConfigProfile {
        ConfigProfile {
            path: path.to_string(),
            name: name.to_string(),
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
        }
    }

    fn sample_session(path: &str, name: &str, status: &str) -> Session {
        Session {
            path: path.to_string(),
            config_name: name.to_string(),
            created: None,
            pid: None,
            owner: None,
            device: Some("tun0".to_string()),
            connected_to: None,
            status: status.to_string(),
            status_kind: SessionStatusKind::from_status_text(status),
        }
    }

    #[test]
    fn cycles_panes_and_handles_number_shortcuts() {
        let mut app = App::new();
        assert_eq!(app.focus, FocusPane::Sessions);
        app.handle_key(press(KeyCode::Tab));
        assert_eq!(app.focus, FocusPane::Stats);
        app.handle_key(press(KeyCode::Char('4')));
        assert_eq!(app.focus, FocusPane::Logs);
        app.handle_key(press(KeyCode::BackTab));
        assert_eq!(app.focus, FocusPane::Configs);
        app.handle_key(press(KeyCode::Char('h')));
        assert_eq!(app.focus, FocusPane::Stats);
        app.handle_key(press(KeyCode::Char('3')));
        assert_eq!(app.focus, FocusPane::Configs);
        app.handle_key(press(KeyCode::Char('1')));
        assert_eq!(app.focus, FocusPane::Sessions);
    }

    #[test]
    fn preserves_selection_by_path_across_refresh() {
        let mut app = App::new();
        let now = Instant::now();
        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(vec![
                    sample_config("/cfg/a", "Alpha"),
                    sample_config("/cfg/b", "Beta"),
                ]),
                sessions: Ok(vec![
                    sample_session("/ses/1", "Alpha", "Connection, Client connected"),
                    sample_session("/ses/2", "Beta", "Connection, Client paused"),
                ]),
                stats: None,
            },
            now,
        );
        assert_eq!(app.selected_config_path.as_deref(), Some("/cfg/a"));
        assert_eq!(app.selected_session_path.as_deref(), Some("/ses/1"));

        let cmds = app.handle_key(press(KeyCode::Char('j')));
        assert_eq!(app.selected_session_path.as_deref(), Some("/ses/2"));
        assert!(cmds.iter().any(|c| matches!(
            c,
            BackendCommand::AttachLogs {
                session_path: Some(p)
            } if p == "/ses/2"
        )));

        app.handle_key(press(KeyCode::Char('3')));
        app.handle_key(press(KeyCode::Char('j')));
        assert_eq!(app.selected_config_path.as_deref(), Some("/cfg/b"));

        // Reorder/insert before Beta: selection stays on /cfg/b and /ses/2
        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(vec![
                    sample_config("/cfg/0", "000"),
                    sample_config("/cfg/a", "Alpha"),
                    sample_config("/cfg/b", "Beta"),
                ]),
                sessions: Ok(vec![
                    sample_session("/ses/0", "000", "Connection, Client connected"),
                    sample_session("/ses/2", "Beta", "Connection, Client paused"),
                ]),
                stats: None,
            },
            now + Duration::from_secs(2),
        );
        assert_eq!(app.selected_config_path.as_deref(), Some("/cfg/b"));
        assert_eq!(app.selected_session_path.as_deref(), Some("/ses/2"));
    }

    #[test]
    fn smart_pause_resume_and_confirm_disconnect() {
        let mut app = App::new();
        let now = Instant::now();
        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(Vec::new()),
                sessions: Ok(vec![
                    sample_session("/ses/1", "Alpha", "Connection, Client connected"),
                    sample_session("/ses/2", "Beta", "Connection, Client paused"),
                ]),
                stats: None,
            },
            now,
        );
        app.focus = FocusPane::Sessions;

        // Connected session -> Pause
        let cmds = app.handle_key(press(KeyCode::Char('p')));
        assert_eq!(
            cmds,
            vec![BackendCommand::ManageSession {
                session_path: "/ses/1".to_string(),
                config_name: "Alpha".to_string(),
                action: SessionAction::Pause,
            }]
        );
        app.apply_backend_event(
            BackendEvent::ActionFinished {
                description: "Pause Alpha".to_string(),
                result: Ok(String::new()),
            },
            now + Duration::from_secs(1),
        );

        // Move to paused session -> Resume
        app.handle_key(press(KeyCode::Char('j')));
        let cmds = app.handle_key(press(KeyCode::Char('p')));
        assert_eq!(
            cmds,
            vec![BackendCommand::ManageSession {
                session_path: "/ses/2".to_string(),
                config_name: "Beta".to_string(),
                action: SessionAction::Resume,
            }]
        );
        app.apply_backend_event(
            BackendEvent::ActionFinished {
                description: "Resume Beta".to_string(),
                result: Ok(String::new()),
            },
            now + Duration::from_secs(2),
        );

        // Disconnect prompts confirmation first
        let cmds = app.handle_key(press(KeyCode::Char('d')));
        assert_eq!(cmds, Vec::<BackendCommand>::new());
        assert!(app.confirm.is_some());

        // Cancel with 'n'
        let cmds = app.handle_key(press(KeyCode::Char('n')));
        assert_eq!(cmds, Vec::<BackendCommand>::new());
        assert!(app.confirm.is_none());

        // Confirm with 'd' then 'y'
        app.handle_key(press(KeyCode::Char('d')));
        let cmds = app.handle_key(press(KeyCode::Char('y')));
        assert!(app.confirm.is_none());
        assert_eq!(
            cmds,
            vec![BackendCommand::ManageSession {
                session_path: "/ses/2".to_string(),
                config_name: "Beta".to_string(),
                action: SessionAction::Disconnect,
            }]
        );
    }

    #[test]
    fn calculates_throughput_rate_and_caps_logs() {
        let mut app = App::new();
        let t0 = Instant::now();
        let s1 = SessionStats {
            tun_bytes_in: 1000,
            tun_bytes_out: 2000,
            ..SessionStats::default()
        };
        let s2 = SessionStats {
            tun_bytes_in: 3000,
            tun_bytes_out: 6000,
            ..SessionStats::default()
        };

        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(Vec::new()),
                sessions: Ok(vec![sample_session(
                    "/ses/1",
                    "Alpha",
                    "Connection, Client connected",
                )]),
                stats: Some(("/ses/1".to_string(), Ok(s1))),
            },
            t0,
        );
        assert!(app.selected_session_rate().is_none());

        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(Vec::new()),
                sessions: Ok(vec![sample_session(
                    "/ses/1",
                    "Alpha",
                    "Connection, Client connected",
                )]),
                stats: Some(("/ses/1".to_string(), Ok(s2))),
            },
            t0 + Duration::from_secs(2),
        );
        let rate = app.selected_session_rate().expect("rate calculated");
        assert!((rate.rx_bps - 1000.0).abs() < 0.01);
        assert!((rate.tx_bps - 2000.0).abs() < 0.01);

        // Log cap at 2000 entries
        for i in 0..2050 {
            app.apply_backend_event(
                BackendEvent::LogReceived {
                    session_path: "/ses/1".to_string(),
                    entry: LogEntry {
                        raw: format!("line {i}"),
                        level: LogLevel::Info,
                    },
                },
                t0,
            );
        }
        assert_eq!(app.logs.len(), MAX_LOG_LINES);
        assert_eq!(app.logs.front().map(|e| e.raw.as_str()), Some("line 50"));
    }
}

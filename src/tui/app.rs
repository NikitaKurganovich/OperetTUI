//! Pure TUI state machine, modals, and backend command/event protocol.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::config::expand_tilde_path;
use crate::error::Result;
use crate::model::{
    BackendCapabilities, ConfigProfile, ImportConfigRequest, ImportedConfig, LogEntry, LogLevel,
    Session, SessionAction, SessionStats, SessionStatusKind,
};

pub const MAX_LOG_LINES: usize = 2000;
const TOAST_DURATION: Duration = Duration::from_secs(4);
const LOG_PAGE_STEP: isize = 10;

/// Commands emitted by [`App`] for asynchronous execution by the runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendCommand {
    FetchVersion,
    ProbeCapabilities,
    RefreshAll {
        selected_session_id: Option<String>,
    },
    FetchSessionStats {
        session_id: String,
    },
    StartSession {
        config_id: String,
        config_name: String,
    },
    ManageSession {
        session_id: String,
        config_name: String,
        action: SessionAction,
    },
    ImportConfig {
        request: ImportConfigRequest,
    },
    RemoveConfig {
        config_id: String,
        config_name: String,
    },
    AttachLogs {
        session_id: Option<String>,
    },
}

/// Asynchronous results delivered back to [`App`].
#[derive(Debug)]
pub enum BackendEvent {
    VersionLoaded(Result<String>),
    CapabilitiesLoaded(BackendCapabilities),
    SnapshotLoaded {
        configs: Result<Vec<ConfigProfile>>,
        sessions: Result<Vec<Session>>,
        stats: Option<(String, Result<SessionStats>)>,
    },
    StatsLoaded {
        session_id: String,
        result: Result<SessionStats>,
    },
    ActionFinished {
        description: String,
        result: Result<String>,
    },
    ConfigImported {
        result: Result<ImportedConfig>,
    },
    LogReceived {
        session_id: String,
        entry: LogEntry,
    },
    LogStreamEnded {
        session_id: String,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Configs,
    Sessions,
    Stats,
    Logs,
}

impl FocusPane {
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Sessions => Self::Stats,
            Self::Stats => Self::Configs,
            Self::Configs => Self::Logs,
            Self::Logs => Self::Sessions,
        }
    }

    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Sessions => Self::Logs,
            Self::Stats => Self::Sessions,
            Self::Configs => Self::Stats,
            Self::Logs => Self::Configs,
        }
    }

    #[must_use]
    pub const fn from_digit(d: char) -> Option<Self> {
        match d {
            '1' => Some(Self::Sessions),
            '2' => Some(Self::Stats),
            '3' => Some(Self::Configs),
            '4' => Some(Self::Logs),
            _ => None,
        }
    }
}

/// Mutually exclusive modal state (compile-time guarantee: at most one modal is ever open).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Modal {
    #[default]
    None,
    Help,
    Confirm(ConfirmAction),
    Import(ImportModal),
    SelectionChanged(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    ManageSession {
        session_id: String,
        config_name: String,
        action: SessionAction,
    },
    RemoveConfig {
        config_id: String,
        config_name: String,
        has_active_session: bool,
    },
}

impl ConfirmAction {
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
            Self::RemoveConfig { .. } => "Confirm Remove Config",
        }
    }

    #[must_use]
    pub fn prompt(&self) -> String {
        match self {
            Self::ManageSession {
                config_name,
                action,
                ..
            } => format!("{} active session for `{config_name}`?", action.title()),
            Self::RemoveConfig {
                config_name,
                has_active_session: true,
                ..
            } => format!(
                "Remove profile `{config_name}`? WARNING: An active session is using this profile."
            ),
            Self::RemoveConfig {
                config_name,
                has_active_session: false,
                ..
            } => format!("Remove configuration profile `{config_name}`?"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportField {
    FilePath,
    Name,
    Persistent,
    Tags,
}

impl ImportField {
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::FilePath => Self::Name,
            Self::Name => Self::Persistent,
            Self::Persistent => Self::Tags,
            Self::Tags => Self::FilePath,
        }
    }

    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::FilePath => Self::Tags,
            Self::Name => Self::FilePath,
            Self::Persistent => Self::Name,
            Self::Tags => Self::Persistent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportModal {
    pub file_path: String,
    pub name: String,
    pub persistent: bool,
    pub tags: String,
    pub active_field: ImportField,
    pub validation_error: Option<String>,
    pub completion_hint: Option<String>,
}

impl Default for ImportModal {
    fn default() -> Self {
        Self::new()
    }
}

impl ImportModal {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            file_path: String::new(),
            name: String::new(),
            persistent: true,
            tags: String::new(),
            active_field: ImportField::FilePath,
            validation_error: None,
            completion_hint: None,
        }
    }

    #[must_use]
    pub fn default_name_placeholder(&self) -> Option<String> {
        let trimmed = self.file_path.trim();
        if trimmed.is_empty() || trimmed == "~" || trimmed.ends_with('/') || trimmed.ends_with('\\')
        {
            return None;
        }
        let expanded = expand_tilde_path(Path::new(trimmed));
        if expanded.is_dir() {
            return None;
        }
        expanded
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn complete_file_path(&mut self) {
        let mut matches = match complete_local_path(self.file_path.trim()) {
            Ok(m) => m,
            Err(err) => {
                self.completion_hint = Some(err);
                return;
            }
        };
        matches.sort();
        if matches.is_empty() {
            self.completion_hint = Some("No matching directories or .ovpn/.conf files".into());
        } else if matches.len() == 1 {
            self.file_path = matches.remove(0);
            self.completion_hint = None;
            self.validation_error = None;
        } else {
            self.file_path = longest_common_prefix(&matches);
            let preview: Vec<&str> = matches.iter().take(4).map(String::as_str).collect();
            let extra = if matches.len() > 4 {
                format!(" (+{} more)", matches.len() - 4)
            } else {
                String::new()
            };
            self.completion_hint = Some(format!("Matches: {}{extra}", preview.join(", ")));
            self.validation_error = None;
        }
    }

    pub fn validate_and_build(&self) -> std::result::Result<ImportConfigRequest, String> {
        let trimmed_path = self.file_path.trim();
        if trimmed_path.is_empty() {
            return Err("File path is required".into());
        }
        let expanded = expand_tilde_path(Path::new(trimmed_path));
        validate_local_file(&expanded)?;

        let trimmed_name = self.name.trim();
        let name = if trimmed_name.is_empty() {
            self.default_name_placeholder()
                .filter(|s| !s.starts_with('-') && !s.chars().any(char::is_control))
        } else if trimmed_name.starts_with('-') {
            return Err("Profile name must not start with `-`".into());
        } else if trimmed_name.chars().any(char::is_control) {
            return Err("Profile name contains invalid characters".into());
        } else {
            Some(trimmed_name.to_string())
        };

        let mut tags = Vec::new();
        for raw in self.tags.split(',') {
            let tag = raw.trim();
            if tag.is_empty() {
                continue;
            }
            if tag.starts_with('-') {
                return Err(format!("Tag `{tag}` must not start with `-`"));
            }
            if tag.chars().any(char::is_control) {
                return Err("Tag contains invalid characters".into());
            }
            tags.push(tag.to_string());
        }

        Ok(ImportConfigRequest {
            file_path: expanded,
            name,
            persistent: self.persistent,
            tags,
        })
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.active_field {
            ImportField::FilePath => Some(&mut self.file_path),
            ImportField::Name => Some(&mut self.name),
            ImportField::Persistent => None,
            ImportField::Tags => Some(&mut self.tags),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Error,
}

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

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ThroughputRate {
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// Interactive TUI application state.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct App {
    pub(crate) should_quit: bool,
    pub(crate) focus: FocusPane,
    pub(crate) modal: Modal,
    pub(crate) backend_version: Option<String>,
    pub(crate) configs: Vec<ConfigProfile>,
    pub(crate) selected_config_id: Option<String>,
    pub(crate) pending_select_config_id: Option<String>,
    pub(crate) sessions: Vec<Session>,
    pub(crate) selected_session_id: Option<String>,
    pub(crate) stats_by_session: HashMap<String, SessionStats>,
    prev_stats: HashMap<String, ThroughputSample>,
    pub(crate) rates_by_session: HashMap<String, ThroughputRate>,
    pub(crate) active_log_session: Option<String>,
    pub(crate) logs: VecDeque<LogEntry>,
    pub(crate) log_scroll: usize,
    pub(crate) log_follow: bool,
    pub(crate) refresh_in_flight: bool,
    pub(crate) pending_refresh: bool,
    pub(crate) action_in_flight: Option<String>,
    pub(crate) last_error: Option<String>,
    pub(crate) toast: Option<Toast>,
    pub(crate) capabilities: BackendCapabilities,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    #[must_use]
    pub fn new() -> Self {
        Self {
            should_quit: false,
            focus: FocusPane::Sessions,
            modal: Modal::None,
            backend_version: None,
            configs: Vec::new(),
            selected_config_id: None,
            pending_select_config_id: None,
            sessions: Vec::new(),
            selected_session_id: None,
            stats_by_session: HashMap::new(),
            prev_stats: HashMap::new(),
            rates_by_session: HashMap::new(),
            active_log_session: None,
            logs: VecDeque::new(),
            log_scroll: 0,
            log_follow: true,
            refresh_in_flight: false,
            pending_refresh: false,
            action_in_flight: None,
            last_error: None,
            toast: None,
            capabilities: BackendCapabilities::openvpn3_default(),
        }
    }

    pub fn set_capabilities(&mut self, caps: BackendCapabilities) {
        self.capabilities = caps;
    }

    pub fn set_focus(&mut self, focus: FocusPane) {
        self.focus = focus;
    }

    pub fn set_modal(&mut self, modal: Modal) {
        self.modal = modal;
    }

    #[must_use]
    pub const fn should_quit(&self) -> bool {
        self.should_quit
    }

    #[must_use]
    pub fn is_selection_changed(&self) -> bool {
        matches!(self.modal, Modal::SelectionChanged(_))
    }

    pub fn mark_selection_changed(&mut self, message: String, now: Instant) -> Vec<BackendCommand> {
        self.modal = Modal::SelectionChanged(message.clone());
        self.pending_refresh = false;
        self.refresh_in_flight = false;
        self.action_in_flight = None;
        self.active_log_session = None;
        self.last_error = Some(message.clone());
        self.set_toast(message, ToastLevel::Error, now);
        vec![BackendCommand::AttachLogs { session_id: None }]
    }

    #[must_use]
    pub fn selected_config_index(&self) -> Option<usize> {
        let id = self.selected_config_id.as_deref()?;
        self.configs.iter().position(|c| c.path == id)
    }

    #[must_use]
    pub fn selected_config(&self) -> Option<&ConfigProfile> {
        self.selected_config_index()
            .and_then(|i| self.configs.get(i))
    }

    #[must_use]
    pub fn selected_session_index(&self) -> Option<usize> {
        let id = self.selected_session_id.as_deref()?;
        self.sessions.iter().position(|s| s.path == id)
    }

    #[must_use]
    pub fn selected_session(&self) -> Option<&Session> {
        self.selected_session_index()
            .and_then(|i| self.sessions.get(i))
    }

    #[must_use]
    pub fn selected_session_stats(&self) -> Option<&SessionStats> {
        self.selected_session_id
            .as_deref()
            .and_then(|id| self.stats_by_session.get(id))
    }

    #[must_use]
    pub fn selected_session_rate(&self) -> Option<ThroughputRate> {
        self.selected_session_id
            .as_deref()
            .and_then(|id| self.rates_by_session.get(id))
            .copied()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<BackendCommand> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return Vec::new();
        }

        match &self.modal {
            Modal::SelectionChanged(_) => {
                if key.code == KeyCode::Char('q') {
                    self.should_quit = true;
                }
                return Vec::new();
            }
            Modal::Import(_) => return self.handle_import_key(key),
            Modal::Confirm(_) => return self.handle_confirm_key(key),
            Modal::Help => {
                if matches!(
                    key.code,
                    KeyCode::Char('?' | 'q') | KeyCode::Esc | KeyCode::Enter
                ) {
                    self.modal = Modal::None;
                }
                return Vec::new();
            }
            Modal::None => {}
        }

        let session_pane = matches!(
            self.focus,
            FocusPane::Sessions | FocusPane::Stats | FocusPane::Logs
        );
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                Vec::new()
            }
            KeyCode::Char('?') => {
                self.modal = Modal::Help;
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
            KeyCode::Char(d @ '1'..='4') => {
                if let Some(p) = FocusPane::from_digit(d) {
                    self.focus = p;
                }
                Vec::new()
            }
            KeyCode::Char('r') => self.request_refresh(),
            KeyCode::Char('j') | KeyCode::Down => self.move_selection(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_selection(-1),
            KeyCode::PageDown => self.move_selection(LOG_PAGE_STEP),
            KeyCode::PageUp => self.move_selection(-LOG_PAGE_STEP),
            KeyCode::Char('g') | KeyCode::Home => self.jump_boundary(true),
            KeyCode::Char('G') | KeyCode::End => self.jump_boundary(false),
            KeyCode::Enter | KeyCode::Char('s') if self.focus == FocusPane::Configs => {
                self.start_selected_config()
            }
            KeyCode::Char('a' | 'i') if self.focus == FocusPane::Configs => {
                if self.action_in_flight.is_none() && self.capabilities.import_config {
                    self.modal = Modal::Import(ImportModal::new());
                }
                Vec::new()
            }
            KeyCode::Char('x') | KeyCode::Delete if self.focus == FocusPane::Configs => {
                self.prompt_remove_config();
                Vec::new()
            }
            KeyCode::Char('p') if session_pane => self.toggle_pause(),
            KeyCode::Char('R') if session_pane => {
                self.prompt_confirm_session(SessionAction::Restart);
                Vec::new()
            }
            KeyCode::Char('d') if session_pane => {
                self.prompt_confirm_session(SessionAction::Disconnect);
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

    pub fn apply_backend_event(
        &mut self,
        event: BackendEvent,
        now: Instant,
    ) -> Vec<BackendCommand> {
        if self.is_selection_changed() {
            return Vec::new();
        }
        match event {
            BackendEvent::VersionLoaded(res) => {
                match res {
                    Ok(v) => self.backend_version = Some(v),
                    Err(e) => {
                        let msg = e.to_string();
                        self.last_error = Some(msg.clone());
                        self.set_toast(msg, ToastLevel::Error, now);
                    }
                }
                Vec::new()
            }
            BackendEvent::CapabilitiesLoaded(caps) => {
                self.capabilities = caps;
                if !caps.live_logs && self.active_log_session.is_some() {
                    self.active_log_session = None;
                    vec![BackendCommand::AttachLogs { session_id: None }]
                } else if caps.live_logs && self.active_log_session.is_none() {
                    if let Some(id) = self.selected_session_id.clone() {
                        self.active_log_session = Some(id.clone());
                        vec![BackendCommand::AttachLogs {
                            session_id: Some(id),
                        }]
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            }
            BackendEvent::SnapshotLoaded {
                configs,
                sessions,
                stats,
            } => self.apply_snapshot(configs, sessions, stats, now),
            BackendEvent::StatsLoaded { session_id, result } => {
                if let Ok(stats) = result {
                    self.record_stats(session_id, stats, now);
                }
                Vec::new()
            }
            BackendEvent::ActionFinished {
                description,
                result,
            } => {
                self.action_in_flight = None;
                match result {
                    Ok(out) => {
                        let first = out.lines().map(str::trim).find(|l| !l.is_empty());
                        let msg = match first {
                            Some(line) if line.len() <= 64 => format!("{description}: {line}"),
                            _ => format!("{description} succeeded"),
                        };
                        self.set_toast(msg, ToastLevel::Success, now);
                    }
                    Err(e) => {
                        let msg = format!("{description} failed: {e}");
                        self.last_error = Some(msg.clone());
                        self.set_toast(msg, ToastLevel::Error, now);
                    }
                }
                self.request_refresh()
            }
            BackendEvent::ConfigImported { result } => {
                self.action_in_flight = None;
                match result {
                    Ok(imp) => {
                        self.pending_select_config_id = Some(imp.path.clone());
                        self.selected_config_id = Some(imp.path);
                        self.set_toast(
                            format!("Imported `{}`", imp.name),
                            ToastLevel::Success,
                            now,
                        );
                    }
                    Err(e) => {
                        let msg = format!("Import failed: {e}");
                        self.last_error = Some(msg.clone());
                        self.set_toast(msg, ToastLevel::Error, now);
                    }
                }
                self.request_refresh()
            }
            BackendEvent::LogReceived { session_id, entry } => {
                if self.active_log_session.as_deref() == Some(session_id.as_str()) {
                    self.push_log(entry);
                }
                Vec::new()
            }
            BackendEvent::LogStreamEnded { session_id, reason } => {
                if self.active_log_session.as_deref() == Some(session_id.as_str())
                    && let Some(msg) = reason
                {
                    self.push_log(LogEntry {
                        raw: format!("[stream ended] {msg}"),
                        level: LogLevel::Warn,
                    });
                }
                Vec::new()
            }
        }
    }

    pub fn expire_toast(&mut self, now: Instant) -> bool {
        if self.toast.as_ref().is_some_and(|t| now >= t.expires_at) {
            self.toast = None;
            true
        } else {
            false
        }
    }

    pub fn tick(&mut self, now: Instant) -> Vec<BackendCommand> {
        if self.is_selection_changed() {
            return Vec::new();
        }
        self.expire_toast(now);
        self.request_refresh()
    }

    fn handle_import_key(&mut self, key: KeyEvent) -> Vec<BackendCommand> {
        if key.code == KeyCode::Esc {
            self.modal = Modal::None;
            return Vec::new();
        }
        let caps = self.capabilities;
        let Modal::Import(modal) = &mut self.modal else {
            return Vec::new();
        };

        match key.code {
            KeyCode::Down => {
                modal.active_field = modal.active_field.next();
                modal.completion_hint = None;
            }
            KeyCode::Up | KeyCode::BackTab => {
                modal.active_field = modal.active_field.prev();
                modal.completion_hint = None;
            }
            KeyCode::Tab => {
                if modal.active_field == ImportField::FilePath {
                    modal.complete_file_path();
                } else {
                    modal.active_field = modal.active_field.next();
                    modal.completion_hint = None;
                }
            }
            KeyCode::Enter => {
                if !caps.import_config {
                    modal.validation_error =
                        Some("operation `config-import` is not supported by this backend".into());
                    modal.completion_hint = None;
                    return Vec::new();
                }
                match modal.validate_and_build() {
                    Ok(req) => {
                        if !req.persistent && !caps.import_ephemeral {
                            modal.validation_error = Some("operation `config-import --ephemeral` is not supported by this backend".into());
                            modal.completion_hint = None;
                            return Vec::new();
                        }
                        if !req.tags.is_empty() && !caps.import_tags {
                            modal.validation_error = Some(
                                "operation `config-import --tag` is not supported by this backend"
                                    .into(),
                            );
                            modal.completion_hint = None;
                            return Vec::new();
                        }
                        let label = req
                            .name
                            .clone()
                            .or_else(|| modal.default_name_placeholder())
                            .unwrap_or_else(|| req.file_path.display().to_string());
                        self.modal = Modal::None;
                        self.action_in_flight = Some(format!("Importing {label}..."));
                        return vec![BackendCommand::ImportConfig { request: req }];
                    }
                    Err(err) => {
                        modal.validation_error = Some(err);
                        modal.completion_hint = None;
                    }
                }
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                if modal.active_field == ImportField::Persistent =>
            {
                modal.persistent = !modal.persistent;
            }
            KeyCode::Backspace => {
                if let Some(buf) = modal.active_text_mut() {
                    buf.pop();
                    modal.validation_error = None;
                    modal.completion_hint = None;
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(buf) = modal.active_text_mut() {
                    buf.clear();
                    modal.validation_error = None;
                    modal.completion_hint = None;
                }
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let Some(buf) = modal.active_text_mut() {
                    buf.push(ch);
                    modal.validation_error = None;
                    modal.completion_hint = None;
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn handle_confirm_key(&mut self, key: KeyEvent) -> Vec<BackendCommand> {
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                let Modal::Confirm(action) = std::mem::take(&mut self.modal) else {
                    return Vec::new();
                };
                match action {
                    ConfirmAction::ManageSession {
                        session_id,
                        config_name,
                        action,
                    } => self.dispatch_manage_session(session_id, config_name, action),
                    ConfirmAction::RemoveConfig {
                        config_id,
                        config_name,
                        ..
                    } => self.dispatch_remove_config(config_id, config_name),
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                self.modal = Modal::None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn request_refresh(&mut self) -> Vec<BackendCommand> {
        if self.refresh_in_flight {
            self.pending_refresh = true;
            return Vec::new();
        }
        self.refresh_in_flight = true;
        vec![BackendCommand::RefreshAll {
            selected_session_id: self.selected_session_id.clone(),
        }]
    }

    fn move_selection(&mut self, delta: isize) -> Vec<BackendCommand> {
        match self.focus {
            FocusPane::Configs => {
                self.selected_config_id = step_selection(
                    &self.configs,
                    self.selected_config_id.as_deref(),
                    |c| c.path.as_str(),
                    delta,
                );
                Vec::new()
            }
            FocusPane::Sessions => {
                let next = step_selection(
                    &self.sessions,
                    self.selected_session_id.as_deref(),
                    |s| s.path.as_str(),
                    delta,
                );
                self.set_selected_session(next.as_deref())
            }
            FocusPane::Logs => {
                let max_scroll = self.logs.len().saturating_sub(1);
                if delta < 0 {
                    self.log_follow = false;
                    self.log_scroll = self
                        .log_scroll
                        .saturating_add(delta.unsigned_abs())
                        .min(max_scroll);
                } else if delta > 0 {
                    self.log_scroll = self.log_scroll.saturating_sub(delta as usize);
                    if self.log_scroll == 0 {
                        self.log_follow = true;
                    }
                }
                Vec::new()
            }
            FocusPane::Stats => Vec::new(),
        }
    }

    fn jump_boundary(&mut self, start: bool) -> Vec<BackendCommand> {
        match self.focus {
            FocusPane::Configs => {
                self.selected_config_id = if start {
                    self.configs.first()
                } else {
                    self.configs.last()
                }
                .map(|c| c.path.clone());
                Vec::new()
            }
            FocusPane::Sessions => {
                let target = if start {
                    self.sessions.first()
                } else {
                    self.sessions.last()
                }
                .map(|s| s.path.clone());
                self.set_selected_session(target.as_deref())
            }
            FocusPane::Logs => {
                if start && !self.logs.is_empty() {
                    self.log_follow = false;
                    self.log_scroll = self.logs.len().saturating_sub(1);
                } else if !start {
                    self.log_scroll = 0;
                    self.log_follow = true;
                }
                Vec::new()
            }
            FocusPane::Stats => Vec::new(),
        }
    }

    fn set_selected_session(&mut self, next_id: Option<&str>) -> Vec<BackendCommand> {
        if self.selected_session_id.as_deref() == next_id {
            return Vec::new();
        }
        let next = next_id.map(str::to_string);
        self.selected_session_id.clone_from(&next);
        self.active_log_session = self.capabilities.live_logs.then(|| next.clone()).flatten();
        self.logs.clear();
        self.log_scroll = 0;
        self.log_follow = true;

        let mut cmds = Vec::new();
        if self.capabilities.live_logs {
            cmds.push(BackendCommand::AttachLogs {
                session_id: next.clone(),
            });
        }
        if let Some(id) = next
            && self.capabilities.session_stats
            && !self.stats_by_session.contains_key(&id)
        {
            cmds.push(BackendCommand::FetchSessionStats { session_id: id });
        }
        cmds
    }

    fn start_selected_config(&mut self) -> Vec<BackendCommand> {
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        let Some(cfg) = self.selected_config() else {
            return Vec::new();
        };
        let (id, name) = (cfg.path.clone(), cfg.name.clone());
        self.action_in_flight = Some(format!("Starting {name}..."));
        vec![BackendCommand::StartSession {
            config_id: id,
            config_name: name,
        }]
    }

    fn toggle_pause(&mut self) -> Vec<BackendCommand> {
        if !self.capabilities.pause_resume || self.action_in_flight.is_some() {
            return Vec::new();
        }
        let Some(s) = self.selected_session() else {
            return Vec::new();
        };
        let action = if s.status_kind == SessionStatusKind::Paused {
            SessionAction::Resume
        } else {
            SessionAction::Pause
        };
        let (id, name) = (s.path.clone(), s.config_name.clone());
        self.dispatch_manage_session(id, name, action)
    }

    fn prompt_confirm_session(&mut self, action: SessionAction) {
        if !self.capabilities.supports_session_action(action) || self.action_in_flight.is_some() {
            return;
        }
        if let Some(s) = self.selected_session() {
            self.modal = Modal::Confirm(ConfirmAction::ManageSession {
                session_id: s.path.clone(),
                config_name: s.config_name.clone(),
                action,
            });
        }
    }

    fn dispatch_manage_session(
        &mut self,
        session_id: String,
        config_name: String,
        action: SessionAction,
    ) -> Vec<BackendCommand> {
        if !self.capabilities.supports_session_action(action) || self.action_in_flight.is_some() {
            return Vec::new();
        }
        self.action_in_flight = Some(format!("{} {config_name}...", action.title()));
        vec![BackendCommand::ManageSession {
            session_id,
            config_name,
            action,
        }]
    }

    fn prompt_remove_config(&mut self) {
        if !self.capabilities.remove_config || self.action_in_flight.is_some() {
            return;
        }
        if let Some(cfg) = self.selected_config() {
            let has_active_session = self.sessions.iter().any(|s| s.config_name == cfg.name);
            self.modal = Modal::Confirm(ConfirmAction::RemoveConfig {
                config_id: cfg.path.clone(),
                config_name: cfg.name.clone(),
                has_active_session,
            });
        }
    }

    fn dispatch_remove_config(
        &mut self,
        config_id: String,
        config_name: String,
    ) -> Vec<BackendCommand> {
        if !self.capabilities.remove_config {
            self.last_error =
                Some("operation `config-remove` is not supported by this backend".into());
            return Vec::new();
        }
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        self.action_in_flight = Some(format!("Removing {config_name}..."));
        vec![BackendCommand::RemoveConfig {
            config_id,
            config_name,
        }]
    }

    fn apply_snapshot(
        &mut self,
        configs_res: Result<Vec<ConfigProfile>>,
        sessions_res: Result<Vec<Session>>,
        stats_res: Option<(String, Result<SessionStats>)>,
        now: Instant,
    ) -> Vec<BackendCommand> {
        self.refresh_in_flight = false;
        let mut had_error = false;

        match configs_res {
            Ok(configs) => {
                self.configs = configs;
                if let Some(pending) = self.pending_select_config_id.clone() {
                    if self.configs.iter().any(|c| c.path == pending) {
                        self.selected_config_id = Some(pending);
                        self.pending_select_config_id = None;
                    } else if !self.pending_refresh {
                        self.pending_select_config_id = None;
                    }
                }
                if self
                    .selected_config_id
                    .as_deref()
                    .is_none_or(|id| !self.configs.iter().any(|c| c.path == id))
                {
                    self.selected_config_id = self.configs.first().map(|c| c.path.clone());
                }
            }
            Err(e) => {
                had_error = true;
                let msg = e.to_string();
                self.last_error = Some(msg.clone());
                self.set_toast(msg, ToastLevel::Error, now);
            }
        }

        let mut follow_up = Vec::new();
        let prev_session = self.selected_session_id.clone();

        match sessions_res {
            Ok(sessions) => {
                self.sessions = sessions;
                let live: HashSet<&str> = self.sessions.iter().map(|s| s.path.as_str()).collect();
                self.stats_by_session
                    .retain(|id, _| live.contains(id.as_str()));
                self.prev_stats.retain(|id, _| live.contains(id.as_str()));
                self.rates_by_session
                    .retain(|id, _| live.contains(id.as_str()));

                if self
                    .selected_session_id
                    .as_deref()
                    .is_none_or(|id| !live.contains(id))
                {
                    self.selected_session_id = self.sessions.first().map(|s| s.path.clone());
                }
                if self.selected_session_id != prev_session {
                    self.active_log_session = self
                        .capabilities
                        .live_logs
                        .then(|| self.selected_session_id.clone())
                        .flatten();
                    self.logs.clear();
                    self.log_scroll = 0;
                    self.log_follow = true;
                    if self.capabilities.live_logs {
                        follow_up.push(BackendCommand::AttachLogs {
                            session_id: self.selected_session_id.clone(),
                        });
                    }
                }
            }
            Err(e) => {
                had_error = true;
                let msg = e.to_string();
                self.last_error = Some(msg.clone());
                self.set_toast(msg, ToastLevel::Error, now);
            }
        }

        let fetched_id = stats_res.as_ref().map(|(id, _)| id.clone());
        if let Some((id, Ok(stats))) = stats_res {
            self.record_stats(id, stats, now);
        }

        // Only fetch stats for newly auto-selected session instead of triggering a second full RefreshAll!
        if let Some(ref cur) = self.selected_session_id
            && self.selected_session_id != prev_session
            && fetched_id.as_ref() != Some(cur)
            && self.capabilities.session_stats
        {
            follow_up.push(BackendCommand::FetchSessionStats {
                session_id: cur.clone(),
            });
        }

        if !had_error {
            self.last_error = None;
        }
        if self.pending_refresh && !self.refresh_in_flight {
            self.pending_refresh = false;
            self.refresh_in_flight = true;
            follow_up.push(BackendCommand::RefreshAll {
                selected_session_id: self.selected_session_id.clone(),
            });
        }
        follow_up
    }

    fn record_stats(&mut self, session_id: String, new_stats: SessionStats, now: Instant) {
        if !self.sessions.iter().any(|s| s.path == session_id) {
            return;
        }
        if let Some(prev) = self.prev_stats.get(&session_id) {
            let dt = now
                .saturating_duration_since(prev.captured_at)
                .as_secs_f64();
            if dt > 0.01 {
                let rate = compute_rate(&prev.stats, &new_stats, dt);
                self.rates_by_session.insert(session_id.clone(), rate);
            }
        }
        self.prev_stats.insert(
            session_id.clone(),
            ThroughputSample {
                stats: new_stats.clone(),
                captured_at: now,
            },
        );
        self.stats_by_session.insert(session_id, new_stats);
    }

    fn push_log(&mut self, entry: LogEntry) {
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

fn step_selection<T>(
    items: &[T],
    current: Option<&str>,
    id_of: impl Fn(&T) -> &str,
    delta: isize,
) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let idx = current
        .and_then(|id| items.iter().position(|i| id_of(i) == id))
        .unwrap_or(0);
    let next =
        (idx.cast_signed() + delta).clamp(0, items.len().saturating_sub(1).cast_signed()) as usize;
    Some(id_of(&items[next]).to_string())
}

fn compute_rate(prev: &SessionStats, curr: &SessionStats, dt: f64) -> ThroughputRate {
    let use_tun = curr.tun_bytes_in > 0
        || curr.tun_bytes_out > 0
        || prev.tun_bytes_in > 0
        || prev.tun_bytes_out > 0;
    let (rx, tx) = if use_tun {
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
        rx_bps: rx as f64 / dt,
        tx_bps: tx as f64 / dt,
    }
}

fn complete_local_path(raw: &str) -> std::result::Result<Vec<String>, String> {
    if raw == "~" {
        return Ok(vec!["~/".into()]);
    }
    let sep = std::path::MAIN_SEPARATOR;
    let (search_dir, prefix, display_prefix) = if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set".to_string())?;
        let (dir, pfx, disp) = split_dir_prefix(rest);
        (home.join(dir), pfx, format!("~/{disp}"))
    } else {
        split_dir_prefix(raw)
    };

    let read_dir = std::fs::read_dir(&search_dir)
        .map_err(|e| format!("Cannot read {}: {e}", search_dir.display()))?;
    let mut out = Vec::new();
    for entry in read_dir.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        if (name.starts_with('.') && !prefix.starts_with('.')) || !name.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            out.push(format!("{display_prefix}{name}{sep}"));
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ovpn") || e.eq_ignore_ascii_case("conf"))
        {
            out.push(format!("{display_prefix}{name}"));
        }
    }
    Ok(out)
}

fn split_dir_prefix(raw: &str) -> (PathBuf, String, String) {
    if raw.is_empty() {
        return (PathBuf::from("."), String::new(), String::new());
    }
    if raw.ends_with('/') || (cfg!(windows) && raw.ends_with('\\')) {
        return (PathBuf::from(raw), String::new(), raw.to_string());
    }
    if let Some(i) = raw.rfind(|c| c == '/' || (cfg!(windows) && c == '\\')) {
        let dir = if i == 0 { &raw[..=0] } else { &raw[..i] };
        return (
            PathBuf::from(dir),
            raw[i + 1..].to_string(),
            raw[..=i].to_string(),
        );
    }
    (PathBuf::from("."), raw.to_string(), String::new())
}

fn validate_local_file(path: &Path) -> std::result::Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            format!("File not found: {}", path.display())
        } else {
            format!("Cannot access file: {e}")
        }
    })?;
    if !meta.is_file() {
        return Err(format!("Path is not a regular file: {}", path.display()));
    }
    std::fs::File::open(path).map_err(|e| format!("File is not readable: {e}"))?;
    Ok(())
}

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix = String::new();
    let mut iters: Vec<_> = items.iter().skip(1).map(|s| s.chars()).collect();
    for ch in first.chars() {
        if iters.iter_mut().all(|it| it.next() == Some(ch)) {
            prefix.push(ch);
        } else {
            break;
        }
    }
    prefix
}

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::app::action::{BackendCommand, BackendEvent};
use crate::openvpn3::expand_tilde_path;
use crate::openvpn3::models::{
    ConfigProfile, ImportConfigRequest, LogEntry, LogLevel, Session, SessionAction, SessionStats,
    SessionStatusKind,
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

/// Pending confirmation modal before running a disruptive operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    ManageSession {
        session_path: String,
        config_name: String,
        action: SessionAction,
    },
    RemoveConfig {
        config_path: String,
        config_name: String,
        has_active_session: bool,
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
            Self::RemoveConfig { .. } => "Confirm Remove Config",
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
            Self::RemoveConfig {
                config_name,
                has_active_session,
                ..
            } => {
                if *has_active_session {
                    format!(
                        "Remove profile `{config_name}`? WARNING: An active session is using this profile."
                    )
                } else {
                    format!("Remove configuration profile `{config_name}`?")
                }
            }
        }
    }
}

/// Active input field inside the configuration import modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportField {
    FilePath,
    Name,
    Persistent,
    Tags,
}

impl ImportField {
    /// Advances focus to the next field in the import modal.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::FilePath => Self::Name,
            Self::Name => Self::Persistent,
            Self::Persistent => Self::Tags,
            Self::Tags => Self::FilePath,
        }
    }

    /// Moves focus to the previous field in the import modal.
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

/// State for the interactive `.ovpn` configuration profile import modal.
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
    /// Creates an empty import modal with `persistent` enabled by default.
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

    /// Derives the default profile name shown as placeholder from the entered file path.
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

    /// Completes `file_path` against directories and `.ovpn` / `.conf` files on disk.
    pub fn complete_file_path(&mut self) {
        let raw = self.file_path.trim().to_string();
        if raw == "~" {
            self.file_path = "~/".to_string();
            self.completion_hint = None;
            self.validation_error = None;
            return;
        }

        let (search_dir, file_prefix, display_dir_prefix) =
            if let Some(after_tilde) = raw.strip_prefix("~/") {
                let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
                    self.completion_hint = Some("HOME is not set".to_string());
                    return;
                };
                let home_dir = PathBuf::from(home);
                if after_tilde.is_empty() {
                    (home_dir, String::new(), "~/".to_string())
                } else if after_tilde.ends_with('/') {
                    (
                        home_dir.join(after_tilde),
                        String::new(),
                        format!("~/{after_tilde}"),
                    )
                } else if let Some((dir_part, name_part)) = after_tilde.rsplit_once('/') {
                    (
                        home_dir.join(dir_part),
                        name_part.to_string(),
                        format!("~/{dir_part}/"),
                    )
                } else {
                    (home_dir, after_tilde.to_string(), "~/".to_string())
                }
            } else if raw.is_empty() {
                (PathBuf::from("."), String::new(), String::new())
            } else if raw.ends_with('/') {
                (PathBuf::from(&raw), String::new(), raw)
            } else if let Some((dir_part, name_part)) = raw.rsplit_once('/') {
                if dir_part.is_empty() {
                    (PathBuf::from("/"), name_part.to_string(), "/".to_string())
                } else {
                    (
                        PathBuf::from(dir_part),
                        name_part.to_string(),
                        format!("{dir_part}/"),
                    )
                }
            } else {
                (PathBuf::from("."), raw, String::new())
            };

        let entries = match std::fs::read_dir(&search_dir) {
            Ok(rd) => rd,
            Err(err) => {
                self.completion_hint = Some(format!("Cannot read {}: {err}", search_dir.display()));
                return;
            }
        };

        let mut matches = Vec::new();
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if name_str.starts_with('.') && !file_prefix.starts_with('.') {
                continue;
            }
            if !name_str.starts_with(&file_prefix) {
                continue;
            }
            let path = entry.path();
            let is_dir = path.is_dir();
            let is_ovpn = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("ovpn") || ext.eq_ignore_ascii_case("conf")
                });
            if is_dir {
                matches.push(format!("{name_str}/"));
            } else if is_ovpn {
                matches.push(name_str.to_string());
            }
        }
        matches.sort();

        if matches.is_empty() {
            self.completion_hint = Some("No matching directories or .ovpn/.conf files".to_string());
            return;
        }

        if matches.len() == 1 {
            self.file_path = format!("{display_dir_prefix}{}", matches[0]);
            self.completion_hint = None;
            self.validation_error = None;
            return;
        }

        let lcp = longest_common_prefix(&matches);
        self.file_path = format!("{display_dir_prefix}{lcp}");
        let preview: Vec<&str> = matches.iter().take(4).map(String::as_str).collect();
        let extra = if matches.len() > 4 {
            format!(" (+{} more)", matches.len() - 4)
        } else {
            String::new()
        };
        self.completion_hint = Some(format!("Matches: {}{extra}", preview.join(", ")));
        self.validation_error = None;
    }

    /// Validates modal inputs and builds an [`ImportConfigRequest`].
    pub fn validate_and_build(&self) -> std::result::Result<ImportConfigRequest, String> {
        let trimmed_path = self.file_path.trim();
        if trimmed_path.is_empty() {
            return Err("File path is required".to_string());
        }

        let expanded = expand_tilde_path(Path::new(trimmed_path));
        let meta = std::fs::metadata(&expanded).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                format!("File not found: {}", expanded.display())
            } else {
                format!("Cannot access file: {err}")
            }
        })?;
        if !meta.is_file() {
            return Err(format!(
                "Path is not a regular file: {}",
                expanded.display()
            ));
        }
        std::fs::File::open(&expanded).map_err(|err| format!("File is not readable: {err}"))?;

        let trimmed_name = self.name.trim();
        let name = if trimmed_name.is_empty() {
            self.default_name_placeholder()
                .filter(|s| !s.starts_with('-') && !s.chars().any(char::is_control))
        } else {
            if trimmed_name.starts_with('-') {
                return Err("Profile name must not start with `-`".to_string());
            }
            if trimmed_name.chars().any(char::is_control) {
                return Err("Profile name contains invalid characters".to_string());
            }
            Some(trimmed_name.to_string())
        };

        let mut tags = Vec::new();
        for raw_tag in self.tags.split(',') {
            let tag = raw_tag.trim();
            if tag.is_empty() {
                continue;
            }
            if tag.starts_with('-') {
                return Err(format!("Tag `{tag}` must not start with `-`"));
            }
            if tag.chars().any(char::is_control) {
                return Err("Tag contains invalid characters".to_string());
            }
            tags.push(tag.to_string());
        }

        Ok(ImportConfigRequest {
            file_path: PathBuf::from(trimmed_path),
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

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix = String::new();
    let mut iterators: Vec<_> = items.iter().skip(1).map(|s| s.chars()).collect();
    for ch in first.chars() {
        if iterators.iter_mut().all(|it| it.next() == Some(ch)) {
            prefix.push(ch);
        } else {
            break;
        }
    }
    prefix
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
    pub import_modal: Option<ImportModal>,
    pub openvpn3_version: Option<String>,
    pub configs: Vec<ConfigProfile>,
    pub selected_config_path: Option<String>,
    pub pending_select_config_path: Option<String>,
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
    pending_refresh: bool,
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
            import_modal: None,
            openvpn3_version: None,
            configs: Vec::new(),
            selected_config_path: None,
            pending_select_config_path: None,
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
            pending_refresh: false,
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

        if let Some(mut modal) = self.import_modal.take() {
            return self.handle_import_key(key, &mut modal);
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
            KeyCode::Char('a' | 'i') if self.focus == FocusPane::Configs => {
                if self.action_in_flight.is_none() {
                    self.import_modal = Some(ImportModal::default());
                }
                Vec::new()
            }
            KeyCode::Char('x') | KeyCode::Delete if self.focus == FocusPane::Configs => {
                self.prompt_remove_selected_config();
                Vec::new()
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
            BackendEvent::ConfigImported { result } => {
                self.action_in_flight = None;
                match result {
                    Ok(imported) => {
                        self.pending_select_config_path = Some(imported.path.clone());
                        self.selected_config_path = Some(imported.path);
                        self.set_toast(
                            format!("Imported `{}`", imported.name),
                            ToastLevel::Success,
                            now,
                        );
                    }
                    Err(err) => {
                        let msg = format!("Import failed: {err}");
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

    fn handle_import_key(&mut self, key: KeyEvent, modal: &mut ImportModal) -> Vec<BackendCommand> {
        match key.code {
            KeyCode::Esc => Vec::new(),
            KeyCode::Down => {
                modal.active_field = modal.active_field.next();
                modal.completion_hint = None;
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Up | KeyCode::BackTab => {
                modal.active_field = modal.active_field.prev();
                modal.completion_hint = None;
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Tab => {
                if modal.active_field == ImportField::FilePath {
                    modal.complete_file_path();
                } else {
                    modal.active_field = modal.active_field.next();
                    modal.completion_hint = None;
                }
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Enter => match modal.validate_and_build() {
                Ok(request) => {
                    let label = request
                        .name
                        .clone()
                        .or_else(|| modal.default_name_placeholder())
                        .unwrap_or_else(|| request.file_path.display().to_string());
                    self.action_in_flight = Some(format!("Importing {label}..."));
                    vec![BackendCommand::ImportConfig { request }]
                }
                Err(err) => {
                    modal.validation_error = Some(err);
                    modal.completion_hint = None;
                    self.import_modal = Some(modal.clone());
                    Vec::new()
                }
            },
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                if modal.active_field == ImportField::Persistent =>
            {
                modal.persistent = !modal.persistent;
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Backspace => {
                if let Some(buf) = modal.active_text_mut() {
                    buf.pop();
                    modal.validation_error = None;
                    modal.completion_hint = None;
                }
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(buf) = modal.active_text_mut() {
                    buf.clear();
                    modal.validation_error = None;
                    modal.completion_hint = None;
                }
                self.import_modal = Some(modal.clone());
                Vec::new()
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
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            _ => {
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
        }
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
                    ConfirmAction::RemoveConfig {
                        config_path,
                        config_name,
                        ..
                    } => self.dispatch_remove_config(config_path, config_name),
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
            self.pending_refresh = true;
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

    fn prompt_remove_selected_config(&mut self) {
        if self.action_in_flight.is_some() {
            return;
        }
        let Some(cfg) = self.selected_config() else {
            return;
        };
        let has_active_session = self.sessions.iter().any(|s| s.config_name == cfg.name);
        self.confirm = Some(ConfirmAction::RemoveConfig {
            config_path: cfg.path.clone(),
            config_name: cfg.name.clone(),
            has_active_session,
        });
    }

    fn dispatch_remove_config(
        &mut self,
        config_path: String,
        config_name: String,
    ) -> Vec<BackendCommand> {
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        self.action_in_flight = Some(format!("Removing {config_name}..."));
        vec![BackendCommand::RemoveConfig {
            config_path,
            config_name,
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
                if let Some(pending_path) = self.pending_select_config_path.as_deref() {
                    if self.configs.iter().any(|c| c.path == pending_path) {
                        self.selected_config_path = Some(pending_path.to_string());
                        self.pending_select_config_path = None;
                    } else if !self.pending_refresh {
                        self.pending_select_config_path = None;
                    }
                }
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

        if self.pending_refresh && !self.refresh_in_flight {
            self.pending_refresh = false;
            self.refresh_in_flight = true;
            follow_up.push(BackendCommand::RefreshAll {
                selected_session_path: self.selected_session_path.clone(),
            });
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

    #[test]
    fn import_modal_handles_completion_validation_submit_and_auto_select() {
        let unique = format!(
            "operettui_import_modal_{}_{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        );
        let temp_dir = std::env::temp_dir().join(unique);
        let sub_dir = temp_dir.join("nested");
        std::fs::create_dir_all(&sub_dir).expect("create temp dirs");
        let ovpn_a = temp_dir.join("office-us.ovpn");
        let ovpn_b = temp_dir.join("office-eu.conf");
        let ignored = temp_dir.join("notes.txt");
        std::fs::write(&ovpn_a, "client\n").expect("write ovpn_a");
        std::fs::write(&ovpn_b, "client\n").expect("write ovpn_b");
        std::fs::write(&ignored, "ignore\n").expect("write notes");

        let mut app = App::new();
        app.focus = FocusPane::Configs;
        app.handle_key(press(KeyCode::Char('a')));
        let mut modal = app.import_modal.as_ref().expect("modal opened").clone();
        assert!(modal.persistent);
        assert_eq!(modal.active_field, ImportField::FilePath);

        // Multiple matches extend to longest common prefix and show completion hint
        modal.file_path = format!("{}/off", temp_dir.display());
        app.import_modal = Some(modal);
        app.handle_key(press(KeyCode::Tab));
        let modal = app.import_modal.as_ref().expect("modal open after tab");
        assert_eq!(modal.file_path, format!("{}/office-", temp_dir.display()));
        assert!(
            modal
                .completion_hint
                .as_deref()
                .is_some_and(|h| h.contains("office-us.ovpn") && h.contains("office-eu.conf"))
        );

        // Unique match completes full file path
        let mut modal = modal.clone();
        modal.file_path.push('u');
        app.import_modal = Some(modal);
        app.handle_key(press(KeyCode::Tab));
        let modal = app.import_modal.as_ref().expect("modal open after 2nd tab");
        assert_eq!(modal.file_path, ovpn_a.display().to_string());
        assert_eq!(
            modal.default_name_placeholder().as_deref(),
            Some("office-us")
        );
        let default_req = modal
            .validate_and_build()
            .expect("blank name defaults to file stem");
        assert_eq!(default_req.name.as_deref(), Some("office-us"));

        // Cycle through fields, toggle persistent off, set tags, and submit
        app.handle_key(press(KeyCode::Down));
        assert_eq!(
            app.import_modal.as_ref().map(|m| m.active_field),
            Some(ImportField::Name)
        );
        for ch in "OfficeUS".chars() {
            app.handle_key(press(KeyCode::Char(ch)));
        }
        app.handle_key(press(KeyCode::Down));
        assert_eq!(
            app.import_modal.as_ref().map(|m| m.active_field),
            Some(ImportField::Persistent)
        );
        app.handle_key(press(KeyCode::Char(' ')));
        assert_eq!(app.import_modal.as_ref().map(|m| m.persistent), Some(false));
        app.handle_key(press(KeyCode::Down));
        assert_eq!(
            app.import_modal.as_ref().map(|m| m.active_field),
            Some(ImportField::Tags)
        );
        for ch in "corp, us".chars() {
            app.handle_key(press(KeyCode::Char(ch)));
        }

        let cmds = app.handle_key(press(KeyCode::Enter));
        assert!(app.import_modal.is_none());
        assert_eq!(
            cmds,
            vec![BackendCommand::ImportConfig {
                request: ImportConfigRequest {
                    file_path: ovpn_a.clone(),
                    name: Some("OfficeUS".to_string()),
                    persistent: false,
                    tags: vec!["corp".to_string(), "us".to_string()],
                }
            }]
        );

        let now = Instant::now();
        let follow_up = app.apply_backend_event(
            BackendEvent::ConfigImported {
                result: Ok(crate::openvpn3::models::ImportedConfig {
                    path: "/cfg/new".to_string(),
                    name: "OfficeUS".to_string(),
                }),
            },
            now,
        );
        assert!(matches!(
            follow_up.as_slice(),
            [BackendCommand::RefreshAll { .. }]
        ));
        assert_eq!(app.selected_config_path.as_deref(), Some("/cfg/new"));

        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(vec![
                    sample_config("/cfg/alpha", "Alpha"),
                    sample_config("/cfg/new", "OfficeUS"),
                ]),
                sessions: Ok(Vec::new()),
                stats: None,
            },
            now + Duration::from_secs(1),
        );
        assert_eq!(app.selected_config_path.as_deref(), Some("/cfg/new"));
        assert!(app.pending_select_config_path.is_none());

        // Validation error keeps modal open
        app.handle_key(press(KeyCode::Char('i')));
        let cmds = app.handle_key(press(KeyCode::Enter));
        assert_eq!(cmds, Vec::<BackendCommand>::new());
        assert!(
            app.import_modal
                .as_ref()
                .and_then(|m| m.validation_error.as_deref())
                .is_some_and(|e| e.contains("required"))
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn remove_config_confirmation_warns_when_active_session_exists() {
        let mut app = App::new();
        let now = Instant::now();
        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(vec![
                    sample_config("/cfg/a", "Alpha"),
                    sample_config("/cfg/b", "Beta"),
                ]),
                sessions: Ok(vec![sample_session(
                    "/ses/1",
                    "Alpha",
                    "Connection, Client connected",
                )]),
                stats: None,
            },
            now,
        );
        app.focus = FocusPane::Configs;

        // Removing Alpha warns about active session
        app.handle_key(press(KeyCode::Char('x')));
        match &app.confirm {
            Some(ConfirmAction::RemoveConfig {
                config_path,
                has_active_session,
                ..
            }) => {
                assert_eq!(config_path, "/cfg/a");
                assert!(*has_active_session);
            }
            other => panic!("expected RemoveConfig confirm, got {other:?}"),
        }
        assert!(
            app.confirm
                .as_ref()
                .expect("confirm")
                .prompt()
                .contains("WARNING")
        );

        app.handle_key(press(KeyCode::Esc));
        assert!(app.confirm.is_none());

        // Removing Beta has no active session warning and confirms with Delete + y
        app.handle_key(press(KeyCode::Char('j')));
        app.handle_key(press(KeyCode::Delete));
        match &app.confirm {
            Some(ConfirmAction::RemoveConfig {
                has_active_session, ..
            }) => assert!(!*has_active_session),
            other => panic!("expected RemoveConfig confirm, got {other:?}"),
        }
        let cmds = app.handle_key(press(KeyCode::Char('y')));
        assert_eq!(
            cmds,
            vec![BackendCommand::RemoveConfig {
                config_path: "/cfg/b".to_string(),
                config_name: "Beta".to_string(),
            }]
        );
    }
}

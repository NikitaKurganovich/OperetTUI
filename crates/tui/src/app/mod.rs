use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
#[cfg(all(test, unix))]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::key::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::app::action::{BackendCommand, BackendEvent};
use crate::ports::{ImportPathPort, NullImportPaths};
use operettui_core::domain::{
    BackendCapabilities, ConfigId, ConfigProfile, ImportConfigRequest, LogEntry, LogLevel, Session,
    SessionAction, SessionId, SessionStats, SessionStatusKind,
};

pub mod action;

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
        session_id: SessionId,
        config_name: String,
        action: SessionAction,
    },
    RemoveConfig {
        config_id: ConfigId,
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
    pub fn default_name_placeholder(&self, paths: &dyn ImportPathPort) -> Option<String> {
        let trimmed = self.file_path.trim();
        if trimmed.is_empty() || trimmed == "~" || trimmed.ends_with('/') || trimmed.ends_with('\\')
        {
            return None;
        }
        let expanded = paths.resolve_path(Path::new(trimmed));
        if paths.path_is_dir(&expanded) {
            return None;
        }
        expanded
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Completes `file_path` through the host's native path port.
    pub fn complete_file_path(&mut self, paths: &dyn ImportPathPort) {
        let raw = self.file_path.trim().to_string();
        let mut matches = match paths.complete_path(&raw) {
            Ok(matches) => matches,
            Err(err) => {
                self.completion_hint = Some(err);
                return;
            }
        };
        matches.sort();

        if matches.is_empty() {
            self.completion_hint = Some("No matching directories or .ovpn/.conf files".to_string());
            return;
        }

        if matches.len() == 1 {
            self.file_path = matches.remove(0);
            self.completion_hint = None;
            self.validation_error = None;
            return;
        }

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

    /// Validates modal inputs and builds an [`ImportConfigRequest`].
    pub fn validate_and_build(
        &self,
        paths: &dyn ImportPathPort,
    ) -> std::result::Result<ImportConfigRequest, String> {
        let trimmed_path = self.file_path.trim();
        if trimmed_path.is_empty() {
            return Err("File path is required".to_string());
        }

        let expanded = paths.resolve_path(Path::new(trimmed_path));
        paths.validate_import_file(&expanded)?;

        let trimmed_name = self.name.trim();
        let name = if trimmed_name.is_empty() {
            self.default_name_placeholder(paths)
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
    should_quit: bool,
    focus: FocusPane,
    show_help: bool,
    confirm: Option<ConfirmAction>,
    import_modal: Option<ImportModal>,
    backend_version: Option<String>,
    configs: Vec<ConfigProfile>,
    selected_config_id: Option<ConfigId>,
    pending_select_config_id: Option<ConfigId>,
    sessions: Vec<Session>,
    selected_session_id: Option<SessionId>,
    stats_by_session: HashMap<SessionId, SessionStats>,
    prev_stats: HashMap<SessionId, ThroughputSample>,
    rates_by_session: HashMap<SessionId, ThroughputRate>,
    active_log_session: Option<SessionId>,
    logs: VecDeque<LogEntry>,
    log_scroll: usize,
    log_follow: bool,
    refresh_in_flight: bool,
    pending_refresh: bool,
    action_in_flight: Option<String>,
    last_refresh: Option<Instant>,
    last_error: Option<String>,
    toast: Option<Toast>,
    selection_changed: Option<String>,
    capabilities: BackendCapabilities,
    import_paths: Arc<dyn ImportPathPort>,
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
            last_refresh: None,
            last_error: None,
            toast: None,
            selection_changed: None,
            capabilities: BackendCapabilities::permissive(),
            import_paths: Arc::new(NullImportPaths),
        }
    }

    /// Creates an `App` backed by the given filesystem port (production wiring).
    #[must_use]
    pub fn with_import_paths(import_paths: Arc<dyn ImportPathPort>) -> Self {
        Self {
            import_paths,
            ..Self::new()
        }
    }

    /// Replaces the active backend capabilities (gates actions and help).
    pub fn set_capabilities(&mut self, capabilities: BackendCapabilities) {
        self.capabilities = capabilities;
    }

    /// Returns the active backend capabilities.
    #[must_use]
    pub const fn capabilities(&self) -> BackendCapabilities {
        self.capabilities
    }

    /// Returns the filesystem port used by the import flow.
    #[must_use]
    pub fn import_paths(&self) -> &dyn ImportPathPort {
        self.import_paths.as_ref()
    }

    /// Requests application shutdown (named mutation for `should_quit`).
    pub fn request_quit(&mut self) {
        self.should_quit = true;
    }

    /// Returns whether shutdown has been requested.
    #[must_use]
    pub const fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// Returns the focused pane.
    #[must_use]
    pub const fn focus(&self) -> FocusPane {
        self.focus
    }

    /// Moves focus to the given pane.
    pub fn set_focus(&mut self, focus: FocusPane) {
        self.focus = focus;
    }

    /// Returns whether the help overlay is visible.
    #[must_use]
    pub const fn show_help(&self) -> bool {
        self.show_help
    }

    /// Shows or hides the help overlay, keeping modal states mutually exclusive.
    pub fn set_show_help(&mut self, show: bool) {
        self.show_help = show;
        if show {
            self.confirm = None;
            self.import_modal = None;
        }
    }

    /// Returns the pending confirmation, if any.
    #[must_use]
    pub const fn confirm(&self) -> Option<&ConfirmAction> {
        self.confirm.as_ref()
    }

    /// Sets or clears the pending confirmation, keeping modal states mutually exclusive.
    pub fn set_confirm(&mut self, confirm: Option<ConfirmAction>) {
        self.confirm = confirm;
        if self.confirm.is_some() {
            self.show_help = false;
            self.import_modal = None;
        }
    }

    /// Returns the open import modal, if any.
    #[must_use]
    pub const fn import_modal(&self) -> Option<&ImportModal> {
        self.import_modal.as_ref()
    }

    /// Returns the open import modal mutably, if any.
    pub fn import_modal_mut(&mut self) -> Option<&mut ImportModal> {
        self.import_modal.as_mut()
    }

    /// Opens or closes (`None`) the import modal, keeping modal states mutually exclusive.
    pub fn set_import_modal(&mut self, modal: Option<ImportModal>) {
        self.import_modal = modal;
        if self.import_modal.is_some() {
            self.show_help = false;
            self.confirm = None;
        }
    }

    /// Returns the backend version string, if loaded.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.backend_version.as_deref()
    }

    /// Returns all configuration profiles.
    #[must_use]
    pub fn configs(&self) -> &[ConfigProfile] {
        &self.configs
    }

    /// Returns all sessions.
    #[must_use]
    pub fn sessions(&self) -> &[Session] {
        &self.sessions
    }

    /// Returns the selected configuration id, if any.
    #[must_use]
    pub const fn selected_config_id(&self) -> Option<&ConfigId> {
        self.selected_config_id.as_ref()
    }

    /// Returns the selected session id, if any.
    #[must_use]
    pub const fn selected_session_id(&self) -> Option<&SessionId> {
        self.selected_session_id.as_ref()
    }

    /// Returns per-session stats keyed by session id.
    #[must_use]
    pub fn stats_by_session(&self) -> &HashMap<SessionId, SessionStats> {
        &self.stats_by_session
    }

    /// Returns per-session throughput rates keyed by session id.
    #[must_use]
    pub fn rates_by_session(&self) -> &HashMap<SessionId, ThroughputRate> {
        &self.rates_by_session
    }

    /// Returns the session whose logs are attached, if any.
    #[must_use]
    pub const fn active_log_session(&self) -> Option<&SessionId> {
        self.active_log_session.as_ref()
    }

    /// Returns the log buffer.
    #[must_use]
    pub fn logs(&self) -> &VecDeque<LogEntry> {
        &self.logs
    }

    /// Returns the log scroll offset.
    #[must_use]
    pub const fn log_scroll(&self) -> usize {
        self.log_scroll
    }

    /// Returns whether log follow mode is enabled.
    #[must_use]
    pub const fn log_follow(&self) -> bool {
        self.log_follow
    }

    /// Returns whether a refresh is in flight.
    #[must_use]
    pub const fn refresh_in_flight(&self) -> bool {
        self.refresh_in_flight
    }

    /// Returns the in-flight action description, if any.
    #[must_use]
    pub fn action_in_flight(&self) -> Option<&str> {
        self.action_in_flight.as_deref()
    }

    /// Returns the last error message, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns the active toast, if any.
    #[must_use]
    pub const fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }

    /// Returns the restart prompt message when the active backend configuration changed or broke.
    #[must_use]
    pub fn selection_changed(&self) -> Option<&str> {
        self.selection_changed.as_deref()
    }

    /// Stops polling/log tracking, clears pending modals/actions, and records a restart prompt.
    pub fn mark_selection_changed(&mut self, message: String, now: Instant) -> Vec<BackendCommand> {
        self.selection_changed = Some(message.clone());
        self.confirm = None;
        self.import_modal = None;
        self.show_help = false;
        self.pending_refresh = false;
        self.refresh_in_flight = false;
        self.action_in_flight = None;
        self.active_log_session = None;
        self.last_error = Some(message.clone());
        self.set_toast(message, ToastLevel::Error, now);
        vec![BackendCommand::AttachLogs { session_id: None }]
    }

    /// Returns the index of the currently selected configuration profile, if any.
    #[must_use]
    pub fn selected_config_index(&self) -> Option<usize> {
        let selected = self.selected_config_id.as_ref()?;
        self.configs.iter().position(|c| &c.id == selected)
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
        let selected = self.selected_session_id.as_ref()?;
        self.sessions.iter().position(|s| &s.id == selected)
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
        let id = self.selected_session_id.as_ref()?;
        self.stats_by_session.get(id)
    }

    /// Returns the most recently computed throughput rates for the selected session, if any.
    #[must_use]
    pub fn selected_session_rate(&self) -> Option<ThroughputRate> {
        let id = self.selected_session_id.as_ref()?;
        self.rates_by_session.get(id).copied()
    }

    /// Handles a terminal key event and returns any asynchronous backend commands to run.
    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<BackendCommand> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }

        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.request_quit();
            return Vec::new();
        }

        if self.selection_changed.is_some() {
            if key.code == KeyCode::Char('q') {
                self.request_quit();
            }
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
                self.request_quit();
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
                if self.action_in_flight.is_none() && self.capabilities.import_config {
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
        if self.selection_changed.is_some() {
            return Vec::new();
        }
        match event {
            BackendEvent::VersionLoaded(res) => {
                match res {
                    Ok(version) => {
                        self.backend_version = Some(version);
                    }
                    Err(err) => {
                        self.last_error = Some(err.to_string());
                        self.set_toast(err.to_string(), ToastLevel::Error, now);
                    }
                }
                Vec::new()
            }
            BackendEvent::CapabilitiesLoaded(capabilities) => {
                self.capabilities = capabilities;
                if !capabilities.live_logs && self.active_log_session.is_some() {
                    self.active_log_session = None;
                    self.logs.clear();
                    self.log_scroll = 0;
                    self.log_follow = true;
                    vec![BackendCommand::AttachLogs { session_id: None }]
                } else if capabilities.live_logs
                    && self.active_log_session.is_none()
                    && let Some(id) = self.selected_session_id.clone()
                {
                    self.active_log_session = Some(id.clone());
                    vec![BackendCommand::AttachLogs {
                        session_id: Some(id),
                    }]
                } else {
                    Vec::new()
                }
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
                    Ok(outcome) => {
                        let first_line = outcome
                            .message
                            .lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty());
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
                        self.pending_select_config_id = Some(imported.id.clone());
                        self.selected_config_id = Some(imported.id);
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
            BackendEvent::LogReceived { session_id, entry } => {
                if self.active_log_session.as_ref() == Some(&session_id) {
                    self.push_log_entry(entry);
                }
                Vec::new()
            }
            BackendEvent::LogStreamEnded { session_id, reason } => {
                if self.active_log_session.as_ref() == Some(&session_id)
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
        if self.selection_changed.is_some() {
            return Vec::new();
        }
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
                    modal.complete_file_path(self.import_paths.as_ref());
                } else {
                    modal.active_field = modal.active_field.next();
                    modal.completion_hint = None;
                }
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Enter if !self.capabilities.import_config => {
                modal.validation_error =
                    Some("operation `config-import` is not supported by this backend".to_string());
                modal.completion_hint = None;
                self.import_modal = Some(modal.clone());
                Vec::new()
            }
            KeyCode::Enter => match modal.validate_and_build(self.import_paths.as_ref()) {
                Ok(request) => {
                    if !self.capabilities.import_ephemeral && !request.persistent {
                        modal.validation_error = Some(
                            "operation `config-import --ephemeral` is not supported by this backend"
                                .to_string(),
                        );
                        modal.completion_hint = None;
                        self.import_modal = Some(modal.clone());
                        return Vec::new();
                    }
                    if !self.capabilities.import_tags
                        && request.tags.iter().any(|tag| !tag.trim().is_empty())
                    {
                        modal.validation_error = Some(
                            "operation `config-import --tag` is not supported by this backend"
                                .to_string(),
                        );
                        modal.completion_hint = None;
                        self.import_modal = Some(modal.clone());
                        return Vec::new();
                    }
                    let label = request
                        .name
                        .clone()
                        .or_else(|| modal.default_name_placeholder(self.import_paths.as_ref()))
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
            selected_session_id: self.selected_session_id.clone(),
        }]
    }

    fn move_selection(&mut self, delta: isize) -> Vec<BackendCommand> {
        match self.focus {
            FocusPane::Configs => {
                self.selected_config_id = step_id_selection(
                    &self.configs,
                    self.selected_config_id.as_ref(),
                    |c| &c.id,
                    delta,
                );
                Vec::new()
            }
            FocusPane::Sessions => {
                let next = step_id_selection(
                    &self.sessions,
                    self.selected_session_id.as_ref(),
                    |s| &s.id,
                    delta,
                );
                self.set_selected_session(next.as_ref())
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
                self.selected_config_id = self.configs.first().map(|c| c.id.clone());
                Vec::new()
            }
            FocusPane::Sessions => {
                let first = self.sessions.first().map(|s| s.id.clone());
                self.set_selected_session(first.as_ref())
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
                self.selected_config_id = self.configs.last().map(|c| c.id.clone());
                Vec::new()
            }
            FocusPane::Sessions => {
                let last = self.sessions.last().map(|s| s.id.clone());
                self.set_selected_session(last.as_ref())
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

    fn set_selected_session(&mut self, next_id: Option<&SessionId>) -> Vec<BackendCommand> {
        if self.selected_session_id.as_ref() == next_id {
            return Vec::new();
        }
        let next_owned = next_id.cloned();
        self.selected_session_id.clone_from(&next_owned);
        self.active_log_session.clone_from(&next_owned);
        self.logs.clear();
        self.log_scroll = 0;
        self.log_follow = true;

        let mut cmds = if self.capabilities.live_logs {
            vec![BackendCommand::AttachLogs {
                session_id: next_owned.clone(),
            }]
        } else {
            Vec::new()
        };
        if let Some(id) = next_owned.clone()
            && !self.stats_by_session.contains_key(&id)
            && !self.refresh_in_flight
        {
            self.refresh_in_flight = true;
            cmds.push(BackendCommand::RefreshAll {
                selected_session_id: Some(id),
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
            config_id: cfg.id,
            config_name: cfg.name,
        }]
    }

    fn toggle_pause_selected_session(&mut self) -> Vec<BackendCommand> {
        if !self.capabilities.pause_resume {
            return Vec::new();
        }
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
        self.dispatch_manage_session(session.id, session.config_name, action)
    }

    fn prompt_confirm_action(&mut self, action: SessionAction) {
        if !self.capabilities.supports_session_action(action) {
            return;
        }
        if self.action_in_flight.is_some() {
            return;
        }
        let Some(session) = self.selected_session() else {
            return;
        };
        self.confirm = Some(ConfirmAction::ManageSession {
            session_id: session.id.clone(),
            config_name: session.config_name.clone(),
            action,
        });
    }

    fn dispatch_manage_session(
        &mut self,
        session_id: SessionId,
        config_name: String,
        action: SessionAction,
    ) -> Vec<BackendCommand> {
        if !self.capabilities.supports_session_action(action) {
            return Vec::new();
        }
        if self.action_in_flight.is_some() {
            return Vec::new();
        }
        self.action_in_flight = Some(format!("{} {config_name}...", capitalize(action.label())));
        vec![BackendCommand::ManageSession {
            session_id,
            config_name,
            action,
        }]
    }

    fn prompt_remove_selected_config(&mut self) {
        if !self.capabilities.remove_config {
            return;
        }
        if self.action_in_flight.is_some() {
            return;
        }
        let Some(cfg) = self.selected_config() else {
            return;
        };
        let has_active_session = self.sessions.iter().any(|s| s.config_name == cfg.name);
        self.confirm = Some(ConfirmAction::RemoveConfig {
            config_id: cfg.id.clone(),
            config_name: cfg.name.clone(),
            has_active_session,
        });
    }

    fn dispatch_remove_config(
        &mut self,
        config_id: ConfigId,
        config_name: String,
    ) -> Vec<BackendCommand> {
        if !self.capabilities.remove_config {
            self.last_error =
                Some("operation `config-remove` is not supported by this backend".to_string());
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
        configs_res: operettui_core::error::Result<Vec<ConfigProfile>>,
        sessions_res: operettui_core::error::Result<Vec<Session>>,
        stats_res: Option<(SessionId, operettui_core::error::Result<SessionStats>)>,
        now: Instant,
    ) -> Vec<BackendCommand> {
        self.refresh_in_flight = false;
        self.last_refresh = Some(now);

        let mut had_error = false;

        match configs_res {
            Ok(configs) => {
                self.configs = configs;
                if let Some(pending_id) = self.pending_select_config_id.clone() {
                    if self.configs.iter().any(|c| c.id == pending_id) {
                        self.selected_config_id = Some(pending_id.clone());
                        self.pending_select_config_id = None;
                    } else if !self.pending_refresh {
                        self.pending_select_config_id = None;
                    }
                }
                let still_exists = self
                    .selected_config_id
                    .as_ref()
                    .is_some_and(|p| self.configs.iter().any(|c| &c.id == p));
                if !still_exists {
                    self.selected_config_id = self.configs.first().map(|c| c.id.clone());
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
        let prev_session = self.selected_session_id.clone();

        match sessions_res {
            Ok(sessions) => {
                self.sessions = sessions;
                let live_ids: HashSet<&SessionId> = self.sessions.iter().map(|s| &s.id).collect();
                self.stats_by_session.retain(|id, _| live_ids.contains(id));
                self.prev_stats.retain(|id, _| live_ids.contains(id));
                self.rates_by_session.retain(|id, _| live_ids.contains(id));

                let still_exists = self
                    .selected_session_id
                    .as_ref()
                    .is_some_and(|p| live_ids.contains(p));
                if !still_exists {
                    self.selected_session_id = self.sessions.first().map(|s| s.id.clone());
                }

                if self.selected_session_id != prev_session {
                    self.active_log_session
                        .clone_from(&self.selected_session_id);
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
            Err(err) => {
                had_error = true;
                let msg = err.to_string();
                self.last_error = Some(msg.clone());
                self.set_toast(msg, ToastLevel::Error, now);
            }
        }

        let fetched_stats_path = stats_res.as_ref().map(|(path, _)| path.clone());
        if let Some((session_id, Ok(new_stats))) = stats_res
            && self.sessions.iter().any(|s| s.id == session_id)
        {
            if let Some(prev) = self.prev_stats.get(&session_id) {
                let elapsed = now
                    .saturating_duration_since(prev.captured_at)
                    .as_secs_f64();
                if elapsed > 0.01 {
                    let rate = compute_throughput_rate(&prev.stats, &new_stats, elapsed);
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

        if let Some(ref current_session) = self.selected_session_id
            && self.selected_session_id != prev_session
            && fetched_stats_path.as_ref() != Some(current_session)
            && !self.refresh_in_flight
        {
            self.refresh_in_flight = true;
            follow_up.push(BackendCommand::RefreshAll {
                selected_session_id: Some(current_session.clone()),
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

fn step_id_selection<T, Id, F>(
    items: &[T],
    current_id: Option<&Id>,
    id_of: F,
    delta: isize,
) -> Option<Id>
where
    Id: Clone + PartialEq,
    F: Fn(&T) -> &Id,
{
    if items.is_empty() {
        return None;
    }
    let current_idx = current_id
        .and_then(|id| items.iter().position(|item| id_of(item) == id))
        .unwrap_or(0);
    let max_idx = items.len().saturating_sub(1).cast_signed();
    let next_idx = (current_idx.cast_signed() + delta).clamp(0, max_idx) as usize;
    Some(id_of(&items[next_idx]).clone())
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
    use operettui_core::domain::ActionOutcome;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Test fake backed by the real temp filesystem (test-only dependency).
    #[cfg(unix)]
    #[derive(Debug, Default)]
    struct TestImportPaths {
        home_dir: Option<PathBuf>,
    }

    #[cfg(unix)]
    impl ImportPathPort for TestImportPaths {
        fn home_dir(&self) -> Option<PathBuf> {
            self.home_dir.clone().or_else(|| {
                std::env::var_os("HOME")
                    .filter(|h| !h.is_empty())
                    .map(PathBuf::from)
            })
        }

        fn complete_path(&self, input: &str) -> Result<Vec<String>, String> {
            let input_path = Path::new(input);
            let (search_dir, file_prefix) = if input.ends_with('/') {
                (input_path, "")
            } else {
                (
                    input_path.parent().unwrap_or_else(|| Path::new(".")),
                    input_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(""),
                )
            };
            let display_prefix = &input[..input.len() - file_prefix.len()];
            let read_dir = std::fs::read_dir(search_dir).map_err(|err| err.to_string())?;
            let mut matches = Vec::new();
            for entry in read_dir.flatten() {
                let path = entry.path();
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if !name.starts_with(file_prefix) {
                    continue;
                }
                if path.is_dir() {
                    matches.push(format!("{display_prefix}{name}/"));
                } else if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("ovpn") || ext.eq_ignore_ascii_case("conf")
                    })
                {
                    matches.push(format!("{display_prefix}{name}"));
                }
            }
            Ok(matches)
        }

        fn path_is_dir(&self, path: &Path) -> bool {
            path.is_dir()
        }

        fn validate_import_file(&self, path: &Path) -> Result<(), String> {
            let meta = std::fs::metadata(path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    format!("File not found: {}", path.display())
                } else {
                    format!("Cannot access file: {err}")
                }
            })?;
            if !meta.is_file() {
                return Err(format!("Path is not a regular file: {}", path.display()));
            }
            std::fs::File::open(path).map_err(|err| format!("File is not readable: {err}"))?;
            Ok(())
        }
    }

    fn sample_config(path: &str, name: &str) -> ConfigProfile {
        ConfigProfile {
            id: ConfigId::new(path),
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
            id: SessionId::new(path),
            config_name: name.to_string(),
            lookup_names: Vec::new(),
            created: None,
            pid: None,
            owner: None,
            device: Some("tun0".to_string()),
            dco: None,
            connected_to: None,
            status: status.to_string(),
            status_kind: if status.contains("paused") {
                SessionStatusKind::Paused
            } else {
                SessionStatusKind::Connected
            },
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
        assert_eq!(app.selected_config_id, Some(ConfigId::new("/cfg/a")));
        assert_eq!(app.selected_session_id, Some(SessionId::new("/ses/1")));

        let cmds = app.handle_key(press(KeyCode::Char('j')));
        assert_eq!(app.selected_session_id, Some(SessionId::new("/ses/2")));
        assert!(cmds.iter().any(|c| matches!(
            c,
            BackendCommand::AttachLogs {
                session_id: Some(p)
            } if p == &SessionId::new("/ses/2")
        )));

        app.handle_key(press(KeyCode::Char('3')));
        app.handle_key(press(KeyCode::Char('j')));
        assert_eq!(app.selected_config_id, Some(ConfigId::new("/cfg/b")));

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
        assert_eq!(app.selected_config_id, Some(ConfigId::new("/cfg/b")));
        assert_eq!(app.selected_session_id, Some(SessionId::new("/ses/2")));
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
                session_id: SessionId::new("/ses/1"),
                config_name: "Alpha".to_string(),
                action: SessionAction::Pause,
            }]
        );
        app.apply_backend_event(
            BackendEvent::ActionFinished {
                description: "Pause Alpha".to_string(),
                result: Ok(ActionOutcome {
                    message: String::new(),
                }),
            },
            now + Duration::from_secs(1),
        );

        // Move to paused session -> Resume
        app.handle_key(press(KeyCode::Char('j')));
        let cmds = app.handle_key(press(KeyCode::Char('p')));
        assert_eq!(
            cmds,
            vec![BackendCommand::ManageSession {
                session_id: SessionId::new("/ses/2"),
                config_name: "Beta".to_string(),
                action: SessionAction::Resume,
            }]
        );
        app.apply_backend_event(
            BackendEvent::ActionFinished {
                description: "Resume Beta".to_string(),
                result: Ok(ActionOutcome {
                    message: String::new(),
                }),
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
                session_id: SessionId::new("/ses/2"),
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
                stats: Some((SessionId::new("/ses/1"), Ok(s1))),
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
                stats: Some((SessionId::new("/ses/1"), Ok(s2))),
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
                    session_id: SessionId::new("/ses/1"),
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

    #[cfg(unix)]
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

        let mut app = App::with_import_paths(Arc::new(TestImportPaths::default()));
        app.set_focus(FocusPane::Configs);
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
            modal
                .default_name_placeholder(&TestImportPaths::default())
                .as_deref(),
            Some("office-us")
        );
        let default_req = modal
            .validate_and_build(&TestImportPaths::default())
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
                result: Ok(operettui_core::domain::ImportedConfig {
                    id: ConfigId::new("/cfg/new"),
                    name: "OfficeUS".to_string(),
                }),
            },
            now,
        );
        assert!(matches!(
            follow_up.as_slice(),
            [BackendCommand::RefreshAll { .. }]
        ));
        assert_eq!(app.selected_config_id, Some(ConfigId::new("/cfg/new")));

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
        assert_eq!(app.selected_config_id, Some(ConfigId::new("/cfg/new")));
        assert!(app.pending_select_config_id.is_none());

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

    #[cfg(unix)]
    #[test]
    fn import_submits_the_same_resolved_path_it_validates() {
        let unique = format!(
            "operettui_resolved_import_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        );
        let temp_dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        std::fs::write(temp_dir.join("office.ovpn"), "client\n").expect("write profile");
        let paths = TestImportPaths {
            home_dir: Some(temp_dir.clone()),
        };
        let modal = ImportModal {
            file_path: "~/office.ovpn".to_string(),
            ..ImportModal::default()
        };

        let request = modal.validate_and_build(&paths).expect("valid request");
        assert_eq!(request.file_path, temp_dir.join("office.ovpn"));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn modal_transitions_are_mutually_exclusive() {
        let mut app = App::new();
        app.set_import_modal(Some(ImportModal::default()));
        app.set_show_help(true);
        assert!(app.show_help());
        assert!(app.import_modal().is_none());
        assert!(app.confirm().is_none());

        app.set_confirm(Some(ConfirmAction::RemoveConfig {
            config_id: ConfigId::new("/cfg/a"),
            config_name: "Alpha".to_string(),
            has_active_session: false,
        }));
        assert!(!app.show_help());
        assert!(app.confirm().is_some());
        assert!(app.import_modal().is_none());

        app.set_import_modal(Some(ImportModal::default()));
        assert!(!app.show_help());
        assert!(app.confirm().is_none());
        assert!(app.import_modal().is_some());
    }

    #[test]
    fn unsupported_capabilities_gate_actions() {
        let mut app = App::new();
        let now = Instant::now();
        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(vec![sample_config("/cfg/a", "Alpha")]),
                sessions: Ok(vec![sample_session(
                    "/ses/1",
                    "Alpha",
                    "Connection, Client connected",
                )]),
                stats: None,
            },
            now,
        );
        app.set_capabilities(BackendCapabilities {
            pause_resume: false,
            restart: false,
            import_config: false,
            remove_config: false,
            ..BackendCapabilities::permissive()
        });

        // Pause/resume and restart are gated off.
        assert_eq!(app.handle_key(press(KeyCode::Char('p'))), Vec::new());
        assert_eq!(app.handle_key(press(KeyCode::Char('R'))), Vec::new());
        assert!(app.confirm.is_none());

        // Import and remove are gated off in the Configs pane.
        app.set_focus(FocusPane::Configs);
        assert_eq!(app.handle_key(press(KeyCode::Char('a'))), Vec::new());
        assert!(app.import_modal.is_none());
        assert_eq!(app.handle_key(press(KeyCode::Char('x'))), Vec::new());
        assert!(app.confirm.is_none());

        // Public modal APIs cannot bypass dispatch-time capability checks.
        app.set_import_modal(Some(ImportModal::default()));
        assert_eq!(app.handle_key(press(KeyCode::Enter)), Vec::new());
        assert!(
            app.import_modal
                .as_ref()
                .and_then(|modal| modal.validation_error.as_deref())
                .is_some_and(|error| error.contains("not supported"))
        );
        app.set_confirm(Some(ConfirmAction::RemoveConfig {
            config_id: ConfigId::new("/cfg/a"),
            config_name: "Alpha".to_string(),
            has_active_session: false,
        }));
        assert_eq!(app.handle_key(press(KeyCode::Enter)), Vec::new());
        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|error| error.contains("not supported"))
        );
    }

    #[test]
    fn live_logs_capability_gates_attach_commands() {
        let mut app = App::new();
        let now = Instant::now();
        app.set_capabilities(BackendCapabilities {
            live_logs: false,
            ..BackendCapabilities::permissive()
        });
        let follow_up = app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(Vec::new()),
                sessions: Ok(vec![
                    sample_session("/ses/1", "Alpha", "Connection, Client connected"),
                    sample_session("/ses/2", "Beta", "Connection, Client connected"),
                ]),
                stats: None,
            },
            now,
        );
        assert!(
            !follow_up
                .iter()
                .any(|cmd| matches!(cmd, BackendCommand::AttachLogs { .. })),
            "no AttachLogs when live_logs unsupported: {follow_up:?}"
        );
    }

    #[test]
    fn key_modifiers_compose_and_match() {
        let mods = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert!(mods.contains(KeyModifiers::CONTROL));
        assert!(mods.contains(KeyModifiers::ALT));
        assert!(mods.intersects(KeyModifiers::CONTROL | KeyModifiers::SHIFT));
        assert!(!mods.intersects(KeyModifiers::SHIFT));
        assert!(!KeyModifiers::NONE.contains(KeyModifiers::CONTROL));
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
                config_id,
                has_active_session,
                ..
            }) => {
                assert_eq!(config_id.as_str(), "/cfg/a");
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
                config_id: ConfigId::new("/cfg/b"),
                config_name: "Beta".to_string(),
            }]
        );
    }

    #[test]
    fn mark_selection_changed_stops_state_and_blocks_non_quit_events() {
        let mut app = App::new();
        let now = Instant::now();
        app.set_confirm(Some(ConfirmAction::RemoveConfig {
            config_id: ConfigId::new("/cfg/a"),
            config_name: "Alpha".to_string(),
            has_active_session: false,
        }));
        app.set_import_modal(Some(ImportModal::default()));
        app.set_show_help(true);
        app.active_log_session = Some(SessionId::new("/ses/1"));
        app.refresh_in_flight = true;
        app.pending_refresh = true;
        app.action_in_flight = Some("Starting...".to_string());

        let msg = "Active backend changed to `other`. Restart OperetTUI.".to_string();
        let cmds = app.mark_selection_changed(msg.clone(), now);
        assert_eq!(cmds, vec![BackendCommand::AttachLogs { session_id: None }]);
        assert_eq!(app.selection_changed(), Some(msg.as_str()));
        assert!(app.confirm().is_none());
        assert!(app.import_modal().is_none());
        assert!(!app.show_help());
        assert!(app.active_log_session().is_none());
        assert!(!app.refresh_in_flight());
        assert!(!app.pending_refresh);
        assert!(app.action_in_flight().is_none());
        assert_eq!(app.last_error(), Some(msg.as_str()));
        assert_eq!(
            app.toast().map(|t| (t.message.as_str(), t.level)),
            Some((msg.as_str(), ToastLevel::Error))
        );

        // tick() returns empty
        assert_eq!(app.tick(now), Vec::<BackendCommand>::new());

        // apply_backend_event() returns empty and does not mutate backend_version
        let event_cmds =
            app.apply_backend_event(BackendEvent::VersionLoaded(Ok("v99".to_string())), now);
        assert_eq!(event_cmds, Vec::<BackendCommand>::new());
        assert!(app.version().is_none());

        // Non-quit keys are ignored
        for code in [
            KeyCode::Char('r'),
            KeyCode::Enter,
            KeyCode::Char('a'),
            KeyCode::Char('d'),
            KeyCode::Char('p'),
            KeyCode::Char('?'),
        ] {
            assert_eq!(app.handle_key(press(code)), Vec::<BackendCommand>::new());
            assert!(!app.should_quit());
        }

        // 'q' requests quit
        assert_eq!(
            app.handle_key(press(KeyCode::Char('q'))),
            Vec::<BackendCommand>::new()
        );
        assert!(app.should_quit());

        // Ctrl+C also requests quit
        let mut app2 = App::new();
        let _ = app2.mark_selection_changed("changed".to_string(), now);
        assert_eq!(
            app2.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Vec::<BackendCommand>::new()
        );
        assert!(app2.should_quit());
    }

    #[test]
    fn import_modal_rejects_unsupported_tags_and_ephemeral() {
        #[derive(Debug)]
        struct AllowAllImportPaths;
        impl ImportPathPort for AllowAllImportPaths {
            fn home_dir(&self) -> Option<std::path::PathBuf> {
                None
            }
            fn resolve_path(&self, path: &Path) -> std::path::PathBuf {
                path.to_path_buf()
            }
            fn validate_import_file(&self, _path: &Path) -> Result<(), String> {
                Ok(())
            }
            fn complete_path(&self, _input: &str) -> Result<Vec<String>, String> {
                Ok(Vec::new())
            }
            fn path_is_dir(&self, _path: &Path) -> bool {
                false
            }
        }

        let mut app = App::with_import_paths(Arc::new(AllowAllImportPaths));
        app.set_capabilities(BackendCapabilities {
            import_tags: false,
            import_ephemeral: false,
            ..BackendCapabilities::permissive()
        });
        let mut modal = ImportModal::new();
        modal.file_path = "/tmp/office.ovpn".to_string();
        modal.persistent = false;
        app.set_import_modal(Some(modal));
        let cmds = app.handle_key(press(KeyCode::Enter));
        assert_eq!(cmds, Vec::<BackendCommand>::new());
        assert!(
            app.import_modal()
                .and_then(|m| m.validation_error.as_deref())
                .is_some_and(|e| e.contains("--ephemeral"))
        );

        let mut modal2 = ImportModal::new();
        modal2.file_path = "/tmp/office.ovpn".to_string();
        modal2.tags = "corp".to_string();
        app.set_import_modal(Some(modal2));
        let cmds = app.handle_key(press(KeyCode::Enter));
        assert_eq!(cmds, Vec::<BackendCommand>::new());
        assert!(
            app.import_modal()
                .and_then(|m| m.validation_error.as_deref())
                .is_some_and(|e| e.contains("--tag"))
        );
    }

    #[test]
    fn capabilities_loaded_updates_app_and_detaches_logs_when_disabled() {
        let now = Instant::now();
        let mut app = App::new();
        app.apply_backend_event(
            BackendEvent::SnapshotLoaded {
                configs: Ok(Vec::new()),
                sessions: Ok(vec![sample_session("/ses/1", "Alpha", "connected")]),
                stats: None,
            },
            now,
        );
        assert_eq!(
            app.active_log_session().map(SessionId::as_str),
            Some("/ses/1")
        );

        let cmds = app.apply_backend_event(
            BackendEvent::CapabilitiesLoaded(BackendCapabilities {
                live_logs: false,
                import_tags: false,
                ..BackendCapabilities::permissive()
            }),
            now,
        );
        assert_eq!(cmds, vec![BackendCommand::AttachLogs { session_id: None }]);
        assert!(!app.capabilities().import_tags);
        assert!(app.active_log_session().is_none());

        let cmds = app.apply_backend_event(
            BackendEvent::CapabilitiesLoaded(BackendCapabilities::permissive()),
            now,
        );
        assert_eq!(
            cmds,
            vec![BackendCommand::AttachLogs {
                session_id: Some(SessionId::new("/ses/1"))
            }]
        );
        assert_eq!(
            app.active_log_session().map(SessionId::as_str),
            Some("/ses/1")
        );
    }
}

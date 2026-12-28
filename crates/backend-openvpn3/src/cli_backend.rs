use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures::Stream;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};

use crate::error::{Error as ProcessError, Result as ProcessResult};
use crate::parser::{
    parse_config_import_output, parse_configs_json, parse_configs_text, parse_help_flags,
    parse_log_line, parse_session_stats_json, parse_session_stats_text, parse_sessions_list,
    parse_version_details, parse_version_output,
};
use operettui_core::backend::{LogStream, VpnBackend};
use operettui_core::domain::{
    ActionOutcome, BackendCapabilities, BackendProbe, ConfigId, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, SelectionIdentity, Session, SessionAction, SessionId, SessionStats,
};
use operettui_core::error::{Error, Result};

/// Expands a leading `~` or `~/...` component using `$HOME` or `%USERPROFILE%`.
#[must_use]
pub fn expand_tilde_path(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
    {
        if rest.as_os_str().is_empty() {
            return PathBuf::from(home);
        }
        return PathBuf::from(home).join(rest);
    }
    path.to_path_buf()
}

const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_ACTION_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const LOG_CHANNEL_CAPACITY: usize = 256;
const MAX_LOG_STDERR_BYTES: usize = 8 * 1024;

type StopSignal = Arc<Mutex<Option<oneshot::Sender<()>>>>;

fn signal_stop(stop_tx: &StopSignal) {
    let tx = stop_tx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(tx) = tx {
        let _ = tx.send(());
    }
}

fn append_stderr_line(buf: &mut String, truncated: &mut bool, line: &str) {
    const MARKER: &str = "\n... (stderr truncated)";
    if *truncated {
        return;
    }
    let sep_len = usize::from(!buf.is_empty());
    if buf.len() + sep_len + line.len() > MAX_LOG_STDERR_BYTES {
        let remaining = MAX_LOG_STDERR_BYTES.saturating_sub(buf.len() + sep_len);
        if remaining > 0 {
            if sep_len == 1 {
                buf.push('\n');
            }
            let mut end = remaining.min(line.len());
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            buf.push_str(&line[..end]);
        }
        buf.push_str(MARKER);
        *truncated = true;
        return;
    }
    if sep_len == 1 {
        buf.push('\n');
    }
    buf.push_str(line);
}

async fn drain_and_wait_child(
    child: &mut Child,
    mut stdout_lines: Option<tokio::io::Lines<BufReader<ChildStdout>>>,
    mut stderr_lines: Option<tokio::io::Lines<BufReader<ChildStderr>>>,
) {
    loop {
        tokio::select! {
            status = child.wait() => {
                let _ = status;
                return;
            }
            res = async {
                match stdout_lines.as_mut() {
                    Some(reader) => reader.next_line().await,
                    None => std::future::pending().await,
                }
            }, if stdout_lines.is_some() => {
                if !matches!(res, Ok(Some(_))) {
                    stdout_lines = None;
                }
            }
            res = async {
                match stderr_lines.as_mut() {
                    Some(reader) => reader.next_line().await,
                    None => std::future::pending().await,
                }
            }, if stderr_lines.is_some() => {
                if !matches!(res, Ok(Some(_))) {
                    stderr_lines = None;
                }
            }
        }
    }
}

async fn graceful_terminate_child(
    child: &mut Child,
    stdout_lines: Option<tokio::io::Lines<BufReader<ChildStdout>>>,
    stderr_lines: Option<tokio::io::Lines<BufReader<ChildStderr>>>,
    timeout: Duration,
) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }

    #[cfg(unix)]
    if let Some(raw_pid) = child.id()
        && let Ok(pid_i32) = i32::try_from(raw_pid)
        && let Some(pid) = rustix::process::Pid::from_raw(pid_i32)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }

    #[cfg(not(unix))]
    {
        let _ = child.start_kill();
    }

    if tokio::time::timeout(
        timeout,
        drain_and_wait_child(child, stdout_lines, stderr_lines),
    )
    .await
    .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

/// Linux log stream owning the Tokio channel receiver and graceful-stop signal.
///
/// Dropping it signals the reader task to terminate `openvpn3 log` with
/// `SIGTERM` (falling back to a forced kill after the configured timeout)
/// without aborting the cleanup task. Calling [`LogStream::shutdown`] also
/// awaits child exit.
#[derive(Debug)]
pub struct CliLogStream {
    rx: mpsc::Receiver<Result<LogEntry>>,
    stop_tx: StopSignal,
}

impl CliLogStream {
    #[must_use]
    pub fn new(rx: mpsc::Receiver<Result<LogEntry>>, stop_tx: StopSignal) -> Self {
        Self { rx, stop_tx }
    }
}

impl Stream for CliLogStream {
    type Item = Result<LogEntry>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for CliLogStream {
    fn drop(&mut self) {
        signal_stop(&self.stop_tx);
    }
}

/// Maps a domain [`SessionAction`] to its `openvpn3 session-manage` CLI flag.
///
/// Kept in the Linux adapter: core/presentation code must not know CLI flags.
#[must_use]
pub const fn session_action_flag(action: SessionAction) -> &'static str {
    match action {
        SessionAction::Pause => "--pause",
        SessionAction::Resume => "--resume",
        SessionAction::Restart => "--restart",
        SessionAction::Disconnect => "--disconnect",
    }
}

/// Observed CLI feature flags captured from `probe()` `--help` screens and
/// confirmed unsupported-flag errors. `None` means not yet observed.
#[derive(Debug, Default)]
struct ObservedFeatures {
    configs_list_json: Option<bool>,
    session_stats: Option<bool>,
    session_stats_json: Option<bool>,
    pause_resume: Option<bool>,
    restart: Option<bool>,
    live_logs: Option<bool>,
    import_config: Option<bool>,
    import_tags: Option<bool>,
    import_ephemeral: Option<bool>,
    remove_config: Option<bool>,
    manage_config: Option<bool>,
}

/// Returns `true` only when `err` is a confirmed CLI unsupported-option error for `--<flag>`.
///
/// Permission errors, D-Bus errors, timeouts, missing binaries, and parse errors
/// always return `false`.
#[must_use]
pub fn is_unsupported_flag_error(err: &ProcessError, flag: &str) -> bool {
    let ProcessError::CommandFailed { message, .. } = err else {
        return false;
    };
    if flag.is_empty() {
        return false;
    }
    let needle = format!("--{}", flag.to_ascii_lowercase());
    let phrases = [
        "unrecognized option",
        "unknown option",
        "unknown argument",
        "invalid option",
    ];
    for line in message.lines() {
        let lower = line.to_ascii_lowercase();
        for phrase in phrases {
            let mut offset = 0;
            while let Some(rel) = lower[offset..].find(phrase) {
                let start = offset + rel;
                let prev_ok = start == 0 || !lower.as_bytes()[start - 1].is_ascii_alphanumeric();
                let after_start = start + phrase.len();
                offset = after_start;
                if !prev_ok {
                    continue;
                }
                let after = &lower[after_start..];
                if !matches!(after.as_bytes().first(), Some(b' ' | b'\t' | b':')) {
                    continue;
                }
                let mut rest = after.trim_start_matches([' ', '\t', ':']);
                let closing_quote = match rest.chars().next() {
                    Some('\'') => Some('\''),
                    Some('"') => Some('"'),
                    Some('`') => Some('`'),
                    Some('‘') => Some('’'),
                    Some('“') => Some('”'),
                    _ => None,
                };
                if closing_quote.is_some() {
                    rest = &rest[rest.chars().next().unwrap().len_utf8()..];
                }
                if let Some(tail) = rest.strip_prefix(&needle) {
                    let boundary_ok = match closing_quote {
                        Some(quote) => tail.starts_with(quote),
                        None => {
                            tail.is_empty() || tail.chars().next().is_some_and(char::is_whitespace)
                        }
                    };
                    if boundary_ok {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// [`VpnBackend`] implementation that shells out to the `openvpn3` CLI.
///
/// # Identifier stability and reuse
///
/// `OpenVPN` 3 Linux exposes D-Bus object paths as backend-issued identifiers:
/// - Configuration IDs under `/net/openvpn/v3/configuration/...` are owned by
///   `openvpn3-service-configmgr`.
/// - Session IDs under `/net/openvpn/v3/sessions/...` are owned by
///   `openvpn3-service-sessionmgr`, remain valid for the session lifetime, and
///   are validated by daemon ACLs and object existence on every call.
#[derive(Debug, Clone)]
pub struct CliBackend {
    binary: PathBuf,
    query_timeout: Duration,
    action_timeout: Duration,
    graceful_stop_timeout: Duration,
    observed: Arc<RwLock<ObservedFeatures>>,
}

impl CliBackend {
    /// Creates a new [`CliBackend`] invoking the given `openvpn3` executable.
    #[must_use]
    pub fn new(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            query_timeout: DEFAULT_QUERY_TIMEOUT,
            action_timeout: DEFAULT_ACTION_TIMEOUT,
            graceful_stop_timeout: DEFAULT_GRACEFUL_STOP_TIMEOUT,
            observed: Arc::new(RwLock::new(ObservedFeatures::default())),
        }
    }

    /// Creates a [`CliBackend`] with custom timeouts (primarily for testing).
    #[must_use]
    pub fn with_timeouts(
        binary: impl Into<PathBuf>,
        query_timeout: Duration,
        action_timeout: Duration,
    ) -> Self {
        Self {
            binary: binary.into(),
            query_timeout,
            action_timeout,
            graceful_stop_timeout: DEFAULT_GRACEFUL_STOP_TIMEOUT,
            observed: Arc::new(RwLock::new(ObservedFeatures::default())),
        }
    }

    /// Overrides the bounded wait after `SIGTERM` before force-killing `openvpn3 log`.
    #[must_use]
    pub fn with_graceful_stop_timeout(mut self, timeout: Duration) -> Self {
        self.graceful_stop_timeout = timeout;
        self
    }

    fn read_observed<R>(&self, f: impl FnOnce(&ObservedFeatures) -> R) -> R {
        let guard = self
            .observed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&guard)
    }

    fn write_observed(&self, f: impl FnOnce(&mut ObservedFeatures)) {
        let mut guard = self
            .observed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard);
    }

    async fn probe_help_flags(
        &self,
        subcommand: &str,
    ) -> Option<std::collections::BTreeSet<String>> {
        let stdout = self
            .run_command(&[subcommand, "--help"], self.query_timeout)
            .await
            .ok()?;
        parse_help_flags(&stdout)
    }

    async fn run_command<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        timeout: Duration,
    ) -> ProcessResult<String> {
        let joined_args = args
            .iter()
            .map(|a| a.as_ref().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let command_desc = format!("{} {joined_args}", self.binary.display());
        let child = Command::new(&self.binary)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    ProcessError::BinaryNotFound {
                        binary: self.binary.display().to_string(),
                    }
                } else {
                    ProcessError::Io(err)
                }
            })?;

        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| ProcessError::CommandTimeout {
                command: command_desc.clone(),
                timeout_secs: timeout.as_secs(),
            })??;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout_trimmed = stdout.trim();
            let message = if !stderr.is_empty() {
                stderr
            } else if !stdout_trimmed.is_empty() {
                stdout_trimmed.to_string()
            } else {
                "process exited with non-zero status".to_string()
            };
            return Err(ProcessError::CommandFailed {
                command: command_desc,
                code: output.status.code(),
                message,
            });
        }

        Ok(stdout)
    }
}

#[async_trait]
impl VpnBackend for CliBackend {
    fn backend_name(&self) -> &'static str {
        "openvpn3-linux"
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.read_observed(|obs| BackendCapabilities {
            pause_resume: obs.pause_resume.unwrap_or(true),
            restart: obs.restart.unwrap_or(true),
            session_stats: obs.session_stats.unwrap_or(true),
            multi_session: true,
            live_logs: obs.live_logs.unwrap_or(true),
            log_history: false,
            import_config: obs.import_config.unwrap_or(true),
            import_tags: obs.import_tags.unwrap_or(true),
            import_ephemeral: obs.import_ephemeral.unwrap_or(true),
            remove_config: obs.remove_config.unwrap_or(true),
            manage_config: obs.manage_config.unwrap_or(true),
        })
    }

    fn selection_identity(&self) -> SelectionIdentity {
        let bus_address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok();
        selection_identity_for(&self.binary, bus_address.as_deref())
    }

    async fn probe(&self) -> BackendProbe {
        let backend = self.backend_name();
        let selection_identity = self.selection_identity();
        let binary_display = self.binary.display().to_string();

        let (cli_version, core_version) =
            match self.run_command(&["version"], self.query_timeout).await {
                Ok(stdout) => parse_version_details(&stdout),
                Err(err @ ProcessError::BinaryNotFound { .. }) => {
                    return BackendProbe {
                        backend,
                        selection_identity,
                        installed: false,
                        client_identity: Some(binary_display),
                        service_context: Some(dbus_service_context(None)),
                        runtime_ready: false,
                        readiness_error: Some(err.to_string()),
                        capabilities: self.capabilities(),
                    };
                }
                Err(err) => {
                    return BackendProbe {
                        backend,
                        selection_identity,
                        installed: true,
                        client_identity: Some(binary_display),
                        service_context: Some(dbus_service_context(None)),
                        runtime_ready: false,
                        readiness_error: Some(err.to_string()),
                        capabilities: self.capabilities(),
                    };
                }
            };

        let client_identity = if cli_version.is_empty() {
            binary_display
        } else {
            format!("{cli_version} ({binary_display})")
        };
        let service_context = dbus_service_context(core_version.as_deref());

        let (
            configs_list_flags,
            session_stats_flags,
            config_import_flags,
            config_manage_flags,
            config_remove_flags,
            session_manage_flags,
            log_flags,
        ) = futures::join!(
            self.probe_help_flags("configs-list"),
            self.probe_help_flags("session-stats"),
            self.probe_help_flags("config-import"),
            self.probe_help_flags("config-manage"),
            self.probe_help_flags("config-remove"),
            self.probe_help_flags("session-manage"),
            self.probe_help_flags("log"),
        );

        self.write_observed(|obs| {
            if let Some(flags) = &configs_list_flags {
                obs.configs_list_json = Some(flags.contains("json"));
            }
            if let Some(flags) = &session_stats_flags {
                obs.session_stats_json = Some(flags.contains("json"));
                obs.session_stats = Some(flags.contains("path") || flags.contains("session-path"));
            }
            if let Some(flags) = &config_import_flags {
                let has_config = flags.contains("config");
                obs.import_config = Some(has_config);
                obs.import_tags = Some(flags.contains("tag"));
                obs.import_ephemeral = Some(has_config);
            }
            if let Some(flags) = &config_manage_flags {
                obs.manage_config = Some(flags.contains("rename"));
            }
            if let Some(flags) = &config_remove_flags {
                obs.remove_config = Some(flags.contains("path") || flags.contains("config-path"));
            }
            if let Some(flags) = &session_manage_flags {
                obs.pause_resume = Some(flags.contains("pause") && flags.contains("resume"));
                obs.restart = Some(flags.contains("restart"));
            }
            if let Some(flags) = &log_flags {
                obs.live_logs = Some(flags.contains("session-path"));
            }
        });

        let (runtime_ready, readiness_error) = match self.list_sessions().await {
            Ok(_) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        };

        BackendProbe {
            backend,
            selection_identity,
            installed: true,
            client_identity: Some(client_identity),
            service_context: Some(service_context),
            runtime_ready,
            readiness_error,
            capabilities: self.capabilities(),
        }
    }

    fn parse_config_id(&self, target: &str) -> Option<ConfigId> {
        let trimmed = target.trim();
        trimmed
            .starts_with("/net/openvpn/v3/configuration/")
            .then(|| ConfigId::new(trimmed))
    }

    fn parse_session_id(&self, target: &str) -> Option<SessionId> {
        let trimmed = target.trim();
        trimmed
            .starts_with("/net/openvpn/v3/sessions/")
            .then(|| SessionId::new(trimmed))
    }

    async fn version(&self) -> Result<String> {
        let stdout = self.run_command(&["version"], self.query_timeout).await?;
        Ok(parse_version_output(&stdout))
    }

    async fn list_configs(&self) -> Result<Vec<ConfigProfile>> {
        if self.read_observed(|obs| obs.configs_list_json) == Some(false) {
            let stdout = self
                .run_command(&["configs-list"], self.query_timeout)
                .await?;
            return parse_configs_text(&stdout);
        }

        match self
            .run_command(&["configs-list", "--json"], self.query_timeout)
            .await
        {
            Ok(stdout) => {
                self.write_observed(|obs| obs.configs_list_json = Some(true));
                parse_configs_json(&stdout)
            }
            Err(err) if is_unsupported_flag_error(&err, "json") => {
                self.write_observed(|obs| obs.configs_list_json = Some(false));
                let stdout = self
                    .run_command(&["configs-list"], self.query_timeout)
                    .await?;
                parse_configs_text(&stdout)
            }
            Err(err) => Err(err.into()),
        }
    }

    async fn list_sessions(&self) -> Result<Vec<Session>> {
        let stdout = self
            .run_command(&["sessions-list"], self.query_timeout)
            .await?;
        Ok(parse_sessions_list(&stdout))
    }

    async fn session_stats(&self, session_id: &SessionId) -> Result<SessionStats> {
        if self.read_observed(|obs| obs.session_stats_json) == Some(false) {
            let stdout = self
                .run_command(
                    &["session-stats", "--path", session_id.as_str()],
                    self.query_timeout,
                )
                .await?;
            return parse_session_stats_text(&stdout);
        }

        match self
            .run_command(
                &["session-stats", "--json", "--path", session_id.as_str()],
                self.query_timeout,
            )
            .await
        {
            Ok(stdout) => {
                self.write_observed(|obs| obs.session_stats_json = Some(true));
                parse_session_stats_json(&stdout)
            }
            Err(err) if is_unsupported_flag_error(&err, "json") => {
                self.write_observed(|obs| obs.session_stats_json = Some(false));
                let stdout = self
                    .run_command(
                        &["session-stats", "--path", session_id.as_str()],
                        self.query_timeout,
                    )
                    .await?;
                parse_session_stats_text(&stdout)
            }
            Err(err) => Err(err.into()),
        }
    }

    async fn start_session(&self, config_id: &ConfigId) -> Result<ActionOutcome> {
        let stdout = self
            .run_command(
                &[
                    "session-start",
                    "--config-path",
                    config_id.as_str(),
                    "--background",
                ],
                self.action_timeout,
            )
            .await?;
        Ok(ActionOutcome {
            message: stdout.trim().to_string(),
        })
    }

    async fn manage_session(
        &self,
        session_id: &SessionId,
        action: SessionAction,
    ) -> Result<ActionOutcome> {
        let stdout = self
            .run_command(
                &[
                    "session-manage",
                    "--path",
                    session_id.as_str(),
                    session_action_flag(action),
                ],
                self.action_timeout,
            )
            .await?;
        Ok(ActionOutcome {
            message: stdout.trim().to_string(),
        })
    }

    async fn stream_logs(&self, session_id: &SessionId, log_level: u8) -> Result<LogStream> {
        validate_cli_arg("session ID", session_id.as_str())?;
        let level_arg = log_level.to_string();
        let mut child = Command::new(&self.binary)
            .args([
                "log",
                "--session-path",
                session_id.as_str(),
                "--log-level",
                &level_arg,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    ProcessError::BinaryNotFound {
                        binary: self.binary.display().to_string(),
                    }
                } else {
                    ProcessError::Io(err)
                }
            })?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel(LOG_CHANNEL_CAPACITY);
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let stop_tx = Arc::new(Mutex::new(Some(stop_tx)));
        let stop_tx_shutdown = Arc::clone(&stop_tx);
        let graceful_stop_timeout = self.graceful_stop_timeout;

        let task = tokio::spawn(async move {
            let mut stdout_lines = stdout.map(|out| BufReader::new(out).lines());
            let mut stderr_lines = stderr.map(|err| BufReader::new(err).lines());
            let mut stderr_buf = String::new();
            let mut stderr_truncated = false;
            let mut stop_requested = false;

            while stdout_lines.is_some() || stderr_lines.is_some() {
                tokio::select! {
                    biased;
                    _ = &mut stop_rx => {
                        stop_requested = true;
                        break;
                    }
                    res = async {
                        match stdout_lines.as_mut() {
                            Some(reader) => reader.next_line().await,
                            None => std::future::pending().await,
                        }
                    }, if stdout_lines.is_some() => {
                        match res {
                            Ok(Some(line)) => {
                                let entry = parse_log_line(&line);
                                let stop_or_closed = tokio::select! {
                                    biased;
                                    _ = &mut stop_rx => true,
                                    send_res = tx.send(Ok(entry)) => send_res.is_err(),
                                };
                                if stop_or_closed {
                                    stop_requested = true;
                                    break;
                                }
                            }
                            Ok(None) => stdout_lines = None,
                            Err(err) => {
                                let _ = tx.send(Err(ProcessError::Io(err).into())).await;
                                graceful_terminate_child(
                                    &mut child,
                                    stdout_lines,
                                    stderr_lines,
                                    graceful_stop_timeout,
                                )
                                .await;
                                return;
                            }
                        }
                    }
                    res = async {
                        match stderr_lines.as_mut() {
                            Some(reader) => reader.next_line().await,
                            None => std::future::pending().await,
                        }
                    }, if stderr_lines.is_some() => {
                        match res {
                            Ok(Some(line)) => {
                                append_stderr_line(&mut stderr_buf, &mut stderr_truncated, &line);
                            }
                            Ok(None) => stderr_lines = None,
                            Err(err) => {
                                let _ = tx.send(Err(ProcessError::Io(err).into())).await;
                                graceful_terminate_child(
                                    &mut child,
                                    stdout_lines,
                                    stderr_lines,
                                    graceful_stop_timeout,
                                )
                                .await;
                                return;
                            }
                        }
                    }
                }
            }

            if stop_requested {
                graceful_terminate_child(
                    &mut child,
                    stdout_lines,
                    stderr_lines,
                    graceful_stop_timeout,
                )
                .await;
                return;
            }

            let wait_result = tokio::select! {
                biased;
                _ = &mut stop_rx => {
                    graceful_terminate_child(&mut child, None, None, graceful_stop_timeout).await;
                    return;
                }
                res = child.wait() => res,
            };

            let error = match wait_result {
                Ok(status) if status.success() => return,
                Ok(status) => {
                    let message = if stderr_buf.trim().is_empty() {
                        "log process exited unsuccessfully".to_string()
                    } else {
                        stderr_buf.trim().to_string()
                    };
                    ProcessError::CommandFailed {
                        command: "openvpn3 log".to_string(),
                        code: status.code(),
                        message,
                    }
                }
                Err(err) => ProcessError::Io(err),
            };
            let _ = tx.send(Err(error.into())).await;
        });

        Ok(LogStream::with_shutdown(
            CliLogStream::new(rx, stop_tx),
            move || async move {
                signal_stop(&stop_tx_shutdown);
                let _ = task.await;
            },
        ))
    }

    async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig> {
        let expanded = expand_tilde_path(&req.file_path);
        if expanded.as_os_str().is_empty() {
            return Err(Error::InvalidInput(
                "configuration file path cannot be empty".to_string(),
            ));
        }

        let path_for_check = expanded.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let meta = std::fs::metadata(&path_for_check).map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    Error::InvalidInput(format!(
                        "configuration file not found: {}",
                        path_for_check.display()
                    ))
                } else {
                    Error::InvalidInput(format!(
                        "cannot access configuration file `{}`: {err}",
                        path_for_check.display()
                    ))
                }
            })?;
            if !meta.is_file() {
                return Err(Error::InvalidInput(format!(
                    "configuration path is not a regular file: {}",
                    path_for_check.display()
                )));
            }
            std::fs::File::open(&path_for_check).map_err(|err| {
                Error::InvalidInput(format!(
                    "configuration file is not readable `{}`: {err}",
                    path_for_check.display()
                ))
            })?;
            Ok(())
        })
        .await
        .map_err(|err| ProcessError::Io(std::io::Error::other(err)))??;

        let validated_name = match req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => Some(validate_cli_arg("profile name", name)?),
            None => None,
        };

        let mut validated_tags = Vec::new();
        for raw_tag in &req.tags {
            let trimmed = raw_tag.trim();
            if trimmed.is_empty() {
                continue;
            }
            validated_tags.push(validate_cli_arg("tag", trimmed)?);
        }

        if !validated_tags.is_empty() && self.read_observed(|obs| obs.import_tags) == Some(false) {
            return Err(Error::UnsupportedOperation {
                operation: "config-import --tag".to_string(),
            });
        }

        let safe_path = if expanded.to_string_lossy().starts_with('-') {
            Path::new(".").join(&expanded)
        } else {
            expanded.clone()
        };

        let mut args: Vec<OsString> = vec![
            OsString::from("config-import"),
            OsString::from("--config"),
            safe_path.into_os_string(),
        ];
        if let Some(name) = validated_name {
            args.push(OsString::from("--name"));
            args.push(OsString::from(name));
        }
        if req.persistent {
            args.push(OsString::from("--persistent"));
        }
        for tag in &validated_tags {
            args.push(OsString::from("--tag"));
            args.push(OsString::from(tag));
        }

        let stdout = match self.run_command(&args, self.action_timeout).await {
            Ok(stdout) => stdout,
            Err(err) if !validated_tags.is_empty() && is_unsupported_flag_error(&err, "tag") => {
                self.write_observed(|obs| obs.import_tags = Some(false));
                return Err(Error::UnsupportedOperation {
                    operation: "config-import --tag".to_string(),
                });
            }
            Err(err) => return Err(err.into()),
        };
        let path = parse_config_import_output(&stdout)?;

        let effective_name = validated_name.map_or_else(
            || {
                expanded
                    .file_stem()
                    .or_else(|| expanded.file_name())
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| expanded.display().to_string(), str::to_string)
            },
            str::to_string,
        );

        Ok(ImportedConfig {
            id: ConfigId::new(path),
            name: effective_name,
        })
    }

    async fn remove_config(&self, config_id: &ConfigId) -> Result<ActionOutcome> {
        let trimmed_path = validate_cli_arg("configuration path", config_id.as_str())?;
        let stdout = self
            .run_command(
                &["config-remove", "--path", trimmed_path, "--force"],
                self.action_timeout,
            )
            .await?;
        Ok(ActionOutcome {
            message: stdout.trim().to_string(),
        })
    }

    async fn rename_config(&self, config_id: &ConfigId, new_name: &str) -> Result<ActionOutcome> {
        if self.read_observed(|obs| obs.manage_config) == Some(false) {
            return Err(Error::UnsupportedOperation {
                operation: "config-manage --rename".to_string(),
            });
        }
        let trimmed_path = validate_cli_arg("configuration path", config_id.as_str())?;
        let trimmed_name = validate_cli_arg("new profile name", new_name)?;
        let stdout = match self
            .run_command(
                &[
                    "config-manage",
                    "--path",
                    trimmed_path,
                    "--rename",
                    trimmed_name,
                ],
                self.action_timeout,
            )
            .await
        {
            Ok(stdout) => stdout,
            Err(err) if is_unsupported_flag_error(&err, "rename") => {
                self.write_observed(|obs| obs.manage_config = Some(false));
                return Err(Error::UnsupportedOperation {
                    operation: "config-manage --rename".to_string(),
                });
            }
            Err(err) => return Err(err.into()),
        };
        Ok(ActionOutcome {
            message: stdout.trim().to_string(),
        })
    }
}

fn validate_cli_arg<'a>(label: &str, raw: &'a str) -> Result<&'a str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(format!("{label} cannot be empty")));
    }
    if trimmed.starts_with('-') {
        return Err(Error::InvalidInput(format!(
            "invalid {label} `{trimmed}`: must not start with `-`"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidInput(format!(
            "invalid {label}: control characters are not allowed"
        )));
    }
    Ok(trimmed)
}

fn dbus_service_context(core_version: Option<&str>) -> String {
    let base = "OpenVPN 3 D-Bus service (net.openvpn.v3.*); CLI executable is a client of the D-Bus service";
    match core_version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(core) => format!("{base} [core: {core}]"),
        None => base.to_string(),
    }
}

fn sanitize_dbus_bus_context(raw: Option<&str>) -> &str {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "default-system-bus";
    };
    let end = trimmed.find([',', ';']).unwrap_or(trimmed.len());
    let sanitized = trimmed[..end].trim();
    if sanitized.is_empty() {
        "default-system-bus"
    } else {
        sanitized
    }
}

fn selection_identity_for(binary: &Path, bus_address: Option<&str>) -> SelectionIdentity {
    let mut hasher = Sha256::new();
    hasher.update(b"operettui-selection-v1\0");
    hasher.update(b"openvpn3-linux\0");
    hasher.update(binary.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
    hasher.update(sanitize_dbus_bus_context(bus_address).as_bytes());
    let digest = hasher.finalize();

    let mut value = String::with_capacity(3 + digest.len() * 2);
    value.push_str("v1:");
    for byte in digest {
        let _ = write!(value, "{byte:02x}");
    }
    SelectionIdentity::new(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_identity_is_deterministic_opaque_and_context_sensitive() {
        let bin_a = Path::new("/usr/bin/openvpn3");
        let bin_b = Path::new("/opt/openvpn3/bin/openvpn3");
        let bus_with_params =
            Some("unix:path=/run/dbus/system_bus_socket,guid=secret123;auth=token");
        let bus_without_params = Some("unix:path=/run/dbus/system_bus_socket");

        let id_a1 = selection_identity_for(bin_a, bus_with_params);
        let id_a2 = selection_identity_for(bin_a, bus_without_params);
        let id_b = selection_identity_for(bin_b, bus_without_params);

        assert_eq!(id_a1, id_a2);
        assert_ne!(id_a1, id_b);

        let hex = id_a1.as_str().strip_prefix("v1:").expect("v1 prefix");
        assert_eq!(hex.len(), 64);
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert!(!id_a1.as_str().contains("/usr/bin/openvpn3"));
        assert!(!id_a1.as_str().contains("secret123"));
        assert!(!id_a1.as_str().contains("token"));
    }

    #[test]
    fn sanitize_dbus_bus_context_strips_parameters_and_defaults() {
        assert_eq!(sanitize_dbus_bus_context(None), "default-system-bus");
        assert_eq!(sanitize_dbus_bus_context(Some("   ")), "default-system-bus");
        assert_eq!(
            sanitize_dbus_bus_context(Some("unix:path=/run/dbus/bus,guid=abc;foo=bar")),
            "unix:path=/run/dbus/bus"
        );
    }
}

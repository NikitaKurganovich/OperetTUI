//! Lean `OpenVPN` 3 CLI subprocess adapter and output parsers (v20–v27+).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::config::expand_tilde_path;
use crate::error::{Error, Result};
use crate::model::{
    BackendCapabilities, BackendProbe, ConfigAcl, ConfigProfile, ImportConfigRequest,
    ImportedConfig, LogEntry, LogLevel, Session, SessionAction, SessionStats, SessionStatusKind,
};

const QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const LOG_CHANNEL_CAP: usize = 256;
const MAX_LOG_STDERR_BYTES: usize = 8 * 1024;

type StopSignal = Arc<Mutex<Option<oneshot::Sender<()>>>>;

fn signal_stop(tx: &StopSignal) {
    if let Some(sender) = tx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        let _ = sender.send(());
    }
}

/// Live log stream owning the channel receiver and graceful-stop task.
pub struct LogStream {
    rx: mpsc::Receiver<Result<LogEntry>>,
    stop_tx: StopSignal,
    task: Option<JoinHandle<()>>,
}

impl LogStream {
    pub async fn recv(&mut self) -> Option<Result<LogEntry>> {
        self.rx.recv().await
    }

    pub async fn shutdown(mut self) {
        signal_stop(&self.stop_tx);
        self.rx.close();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        signal_stop(&self.stop_tx);
    }
}

#[derive(Debug, Default)]
pub struct ObservedFeatures {
    pub configs_list_json: Option<bool>,
    pub session_stats: Option<bool>,
    pub session_stats_json: Option<bool>,
    pub pause_resume: Option<bool>,
    pub restart: Option<bool>,
    pub live_logs: Option<bool>,
    pub import_config: Option<bool>,
    pub import_tags: Option<bool>,
    pub import_ephemeral: Option<bool>,
    pub remove_config: Option<bool>,
    pub manage_config: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct CliAdapter {
    pub binary: PathBuf,
    pub selection_identity: String,
    pub query_timeout: Duration,
    pub action_timeout: Duration,
    pub graceful_stop_timeout: Duration,
    pub observed: Arc<RwLock<ObservedFeatures>>,
}

impl CliAdapter {
    #[must_use]
    pub fn new(binary: PathBuf, selection_identity: String) -> Self {
        Self {
            binary,
            selection_identity,
            query_timeout: QUERY_TIMEOUT,
            action_timeout: ACTION_TIMEOUT,
            graceful_stop_timeout: GRACEFUL_STOP_TIMEOUT,
            observed: Arc::new(RwLock::new(ObservedFeatures::default())),
        }
    }

    pub fn capabilities(&self) -> BackendCapabilities {
        let obs = self
            .observed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        BackendCapabilities {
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
        }
    }

    fn read_obs<R>(&self, f: impl FnOnce(&ObservedFeatures) -> R) -> R {
        f(&self
            .observed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn write_obs(&self, f: impl FnOnce(&mut ObservedFeatures)) {
        f(&mut self
            .observed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner));
    }

    pub async fn run_command<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        timeout: Duration,
    ) -> Result<String> {
        let joined = args
            .iter()
            .map(|a| a.as_ref().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let desc = format!("{} {joined}", self.binary.display());
        let child = Command::new(&self.binary)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    Error::BackendUnavailable(format!(
                        "openvpn3 binary not found: `{}`",
                        self.binary.display()
                    ))
                } else {
                    Error::BackendFailure(format!("I/O error: {err}"))
                }
            })?;

        let out = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                Error::BackendFailure(format!(
                    "command `{desc}` timed out after {}s",
                    timeout.as_secs()
                ))
            })?
            .map_err(|err| Error::BackendFailure(format!("I/O error: {err}")))?;

        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout_t = stdout.trim();
            let msg = if !stderr.is_empty() {
                stderr
            } else if !stdout_t.is_empty() {
                stdout_t.to_string()
            } else {
                "process exited with non-zero status".into()
            };
            let code = out
                .status
                .code()
                .map_or_else(|| "signal".into(), |c| c.to_string());
            return Err(Error::BackendFailure(format!(
                "command `{desc}` failed (exit {code}): {msg}"
            )));
        }
        Ok(stdout)
    }

    async fn probe_help(&self, sub: &str) -> Option<BTreeSet<String>> {
        let out = self
            .run_command(&[sub, "--help"], self.query_timeout)
            .await
            .ok()?;
        parse_help_flags(&out)
    }

    pub async fn probe(&self) -> BackendProbe {
        let bin = self.binary.display().to_string();
        let (cli_ver, core_ver) = match self.run_command(&["version"], self.query_timeout).await {
            Ok(out) => parse_version_details(&out),
            Err(err @ Error::BackendUnavailable(_)) => {
                return BackendProbe {
                    backend: "openvpn3-linux".into(),
                    selection_identity: self.selection_identity.clone(),
                    installed: false,
                    client_identity: Some(bin),
                    service_context: Some(dbus_service_context(None)),
                    runtime_ready: false,
                    readiness_error: Some(err.to_string()),
                    capabilities: self.capabilities(),
                };
            }
            Err(err) => {
                return BackendProbe {
                    backend: "openvpn3-linux".into(),
                    selection_identity: self.selection_identity.clone(),
                    installed: true,
                    client_identity: Some(bin),
                    service_context: Some(dbus_service_context(None)),
                    runtime_ready: false,
                    readiness_error: Some(err.to_string()),
                    capabilities: self.capabilities(),
                };
            }
        };

        let (cl, ss, ci, cm, cr, sm, lg) = tokio::join!(
            self.probe_help("configs-list"),
            self.probe_help("session-stats"),
            self.probe_help("config-import"),
            self.probe_help("config-manage"),
            self.probe_help("config-remove"),
            self.probe_help("session-manage"),
            self.probe_help("log"),
        );

        self.write_obs(|obs| {
            if let Some(f) = &cl {
                obs.configs_list_json = Some(f.contains("json"));
            }
            if let Some(f) = &ss {
                obs.session_stats_json = Some(f.contains("json"));
                obs.session_stats = Some(f.contains("path"));
            }
            if let Some(f) = &ci {
                let has_cfg = f.contains("config");
                obs.import_config = Some(has_cfg);
                obs.import_tags = Some(f.contains("tag"));
                obs.import_ephemeral = Some(has_cfg);
            }
            if let Some(f) = &cm {
                obs.manage_config = Some(f.contains("rename"));
            }
            if let Some(f) = &cr {
                obs.remove_config = Some(f.contains("path"));
            }
            if let Some(f) = &sm {
                obs.pause_resume = Some(f.contains("pause") && f.contains("resume"));
                obs.restart = Some(f.contains("restart"));
            }
            if let Some(f) = &lg {
                obs.live_logs = Some(f.contains("session-path"));
            }
        });

        let (ready, err) = match self.list_sessions().await {
            Ok(_) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        };
        let client_identity = if cli_ver.is_empty() {
            bin
        } else {
            format!("{cli_ver} ({bin})")
        };
        BackendProbe {
            backend: "openvpn3-linux".into(),
            selection_identity: self.selection_identity.clone(),
            installed: true,
            client_identity: Some(client_identity),
            service_context: Some(dbus_service_context(core_ver.as_deref())),
            runtime_ready: ready,
            readiness_error: err,
            capabilities: self.capabilities(),
        }
    }

    pub async fn version(&self) -> Result<String> {
        Ok(parse_version_output(
            &self.run_command(&["version"], self.query_timeout).await?,
        ))
    }

    pub async fn list_configs(&self) -> Result<Vec<ConfigProfile>> {
        if self.read_obs(|o| o.configs_list_json) == Some(false) {
            return parse_configs_text(
                &self
                    .run_command(&["configs-list"], self.query_timeout)
                    .await?,
            );
        }
        match self
            .run_command(&["configs-list", "--json"], self.query_timeout)
            .await
        {
            Ok(out) => {
                self.write_obs(|o| o.configs_list_json = Some(true));
                parse_configs_json(&out)
            }
            Err(err) if is_unsupported_flag_error(&err, "json") => {
                self.write_obs(|o| o.configs_list_json = Some(false));
                parse_configs_text(
                    &self
                        .run_command(&["configs-list"], self.query_timeout)
                        .await?,
                )
            }
            Err(err) => Err(err),
        }
    }

    pub async fn list_sessions(&self) -> Result<Vec<Session>> {
        Ok(parse_sessions_list(
            &self
                .run_command(&["sessions-list"], self.query_timeout)
                .await?,
        ))
    }

    pub async fn session_stats(&self, session_id: &str) -> Result<SessionStats> {
        if self.read_obs(|o| o.session_stats_json) == Some(false) {
            let out = self
                .run_command(&["session-stats", "--path", session_id], self.query_timeout)
                .await?;
            return parse_session_stats_text(&out);
        }
        match self
            .run_command(
                &["session-stats", "--json", "--path", session_id],
                self.query_timeout,
            )
            .await
        {
            Ok(out) => {
                self.write_obs(|o| o.session_stats_json = Some(true));
                parse_session_stats_json(&out)
            }
            Err(err) if is_unsupported_flag_error(&err, "json") => {
                self.write_obs(|o| o.session_stats_json = Some(false));
                let out = self
                    .run_command(&["session-stats", "--path", session_id], self.query_timeout)
                    .await?;
                parse_session_stats_text(&out)
            }
            Err(err) => Err(err),
        }
    }

    pub async fn start_session(&self, config_id: &str) -> Result<String> {
        let out = self
            .run_command(
                &["session-start", "--config-path", config_id, "--background"],
                self.action_timeout,
            )
            .await?;
        Ok(out.trim().to_string())
    }

    pub async fn manage_session(&self, session_id: &str, action: SessionAction) -> Result<String> {
        let out = self
            .run_command(
                &["session-manage", "--path", session_id, action.cli_flag()],
                self.action_timeout,
            )
            .await?;
        Ok(out.trim().to_string())
    }

    pub async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig> {
        let expanded = expand_tilde_path(&req.file_path);
        if expanded.as_os_str().is_empty() {
            return Err(Error::InvalidInput(
                "configuration file path cannot be empty".into(),
            ));
        }
        let check_path = expanded.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let meta = std::fs::metadata(&check_path).map_err(|e| {
                if e.kind() == ErrorKind::NotFound {
                    Error::InvalidInput(format!(
                        "configuration file not found: {}",
                        check_path.display()
                    ))
                } else {
                    Error::InvalidInput(format!(
                        "cannot access configuration file `{}`: {e}",
                        check_path.display()
                    ))
                }
            })?;
            if !meta.is_file() {
                return Err(Error::InvalidInput(format!(
                    "configuration path is not a regular file: {}",
                    check_path.display()
                )));
            }
            std::fs::File::open(&check_path).map_err(|e| {
                Error::InvalidInput(format!(
                    "configuration file is not readable `{}`: {e}",
                    check_path.display()
                ))
            })?;
            Ok(())
        })
        .await
        .map_err(|e| Error::BackendFailure(e.to_string()))??;

        let name = match req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => Some(validate_cli_arg("profile name", n)?),
            None => None,
        };
        let mut tags = Vec::new();
        for raw in &req.tags {
            let t = raw.trim();
            if !t.is_empty() {
                tags.push(validate_cli_arg("tag", t)?);
            }
        }
        if !tags.is_empty() && self.read_obs(|o| o.import_tags) == Some(false) {
            return Err(Error::UnsupportedOperation("config-import --tag".into()));
        }

        let safe_path = if expanded.to_string_lossy().starts_with('-') {
            Path::new(".").join(&expanded)
        } else {
            expanded.clone()
        };
        let mut args: Vec<OsString> = vec![
            "config-import".into(),
            "--config".into(),
            safe_path.into_os_string(),
        ];
        if let Some(n) = name {
            args.push("--name".into());
            args.push(n.into());
        }
        if req.persistent {
            args.push("--persistent".into());
        }
        for t in &tags {
            args.push("--tag".into());
            args.push((*t).into());
        }

        let stdout = match self.run_command(&args, self.action_timeout).await {
            Ok(out) => out,
            Err(err) if !tags.is_empty() && is_unsupported_flag_error(&err, "tag") => {
                self.write_obs(|o| o.import_tags = Some(false));
                return Err(Error::UnsupportedOperation("config-import --tag".into()));
            }
            Err(err) => return Err(err),
        };
        let path = parse_config_import_output(&stdout)?;
        let effective_name = name.map_or_else(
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
            path,
            name: effective_name,
        })
    }

    pub async fn remove_config(&self, config_id: &str) -> Result<String> {
        let p = validate_cli_arg("configuration path", config_id)?;
        let out = self
            .run_command(
                &["config-remove", "--path", p, "--force"],
                self.action_timeout,
            )
            .await?;
        Ok(out.trim().to_string())
    }

    pub async fn rename_config(&self, config_id: &str, new_name: &str) -> Result<String> {
        if self.read_obs(|o| o.manage_config) == Some(false) {
            return Err(Error::UnsupportedOperation("config-rename".into()));
        }
        let p = validate_cli_arg("configuration path", config_id)?;
        let n = validate_cli_arg("new profile name", new_name)?;
        let out = match self
            .run_command(
                &["config-manage", "--path", p, "--rename", n],
                self.action_timeout,
            )
            .await
        {
            Ok(o) => o,
            Err(err) if is_unsupported_flag_error(&err, "rename") => {
                self.write_obs(|o| o.manage_config = Some(false));
                return Err(Error::UnsupportedOperation("config-rename".into()));
            }
            Err(err) => return Err(err),
        };
        Ok(out.trim().to_string())
    }

    pub fn stream_logs(&self, session_id: &str, log_level: u8) -> Result<LogStream> {
        let sid = validate_cli_arg("session ID", session_id)?;
        let level_arg = log_level.to_string();
        let mut child = Command::new(&self.binary)
            .args(["log", "--session-path", sid, "--log-level", &level_arg])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    Error::BackendUnavailable(format!(
                        "openvpn3 binary not found: `{}`",
                        self.binary.display()
                    ))
                } else {
                    Error::BackendFailure(format!("I/O error: {err}"))
                }
            })?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel(LOG_CHANNEL_CAP);
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let stop_signal = Arc::new(Mutex::new(Some(stop_tx)));
        let graceful_timeout = self.graceful_stop_timeout;

        let task = tokio::spawn(async move {
            let mut out_lines = stdout.map(|o| BufReader::new(o).lines());
            let mut err_lines = stderr.map(|e| BufReader::new(e).lines());
            let mut stderr_buf = String::new();
            let mut stopped = false;

            while out_lines.is_some() || err_lines.is_some() {
                tokio::select! {
                    biased;
                    _ = &mut stop_rx => { stopped = true; break; }
                    res = next_line_opt(&mut out_lines), if out_lines.is_some() => match res {
                        Ok(Some(line)) => {
                            let entry = parse_log_line(&line);
                            let abort = tokio::select! {
                                biased;
                                _ = &mut stop_rx => true,
                                sent = tx.send(Ok(entry)) => sent.is_err(),
                            };
                            if abort { stopped = true; break; }
                        }
                        Ok(None) => out_lines = None,
                        Err(e) => {
                            let _ = tx.send(Err(Error::BackendFailure(format!("I/O error: {e}")))).await;
                            graceful_stop(&mut child, out_lines, err_lines, graceful_timeout).await;
                            return;
                        }
                    },
                    res = next_line_opt(&mut err_lines), if err_lines.is_some() => match res {
                        Ok(Some(line)) => append_stderr(&mut stderr_buf, &line),
                        Ok(None) => err_lines = None,
                        Err(e) => {
                            let _ = tx.send(Err(Error::BackendFailure(format!("I/O error: {e}")))).await;
                            graceful_stop(&mut child, out_lines, err_lines, graceful_timeout).await;
                            return;
                        }
                    },
                }
            }

            if stopped {
                graceful_stop(&mut child, out_lines, err_lines, graceful_timeout).await;
                return;
            }
            let wait_res = tokio::select! {
                biased;
                _ = &mut stop_rx => { graceful_stop(&mut child, None, None, graceful_timeout).await; return; }
                r = child.wait() => r,
            };
            let err = match wait_res {
                Ok(s) if s.success() => return,
                Ok(s) => {
                    let msg = if stderr_buf.trim().is_empty() {
                        "log process exited unsuccessfully"
                    } else {
                        stderr_buf.trim()
                    };
                    let code = s.code().map_or_else(|| "signal".into(), |c| c.to_string());
                    Error::BackendFailure(format!(
                        "command `openvpn3 log` failed (exit {code}): {msg}"
                    ))
                }
                Err(e) => Error::BackendFailure(format!("I/O error: {e}")),
            };
            let _ = tx.send(Err(err)).await;
        });

        Ok(LogStream {
            rx,
            stop_tx: stop_signal,
            task: Some(task),
        })
    }
}

async fn next_line_opt<R: tokio::io::AsyncBufRead + Unpin>(
    lines: &mut Option<tokio::io::Lines<R>>,
) -> std::io::Result<Option<String>> {
    match lines.as_mut() {
        Some(l) => l.next_line().await,
        None => std::future::pending().await,
    }
}

fn append_stderr(buf: &mut String, line: &str) {
    if buf.len() >= MAX_LOG_STDERR_BYTES {
        return;
    }
    if !buf.is_empty() {
        buf.push('\n');
    }
    let rem = MAX_LOG_STDERR_BYTES.saturating_sub(buf.len());
    if line.len() <= rem {
        buf.push_str(line);
    } else {
        let mut end = rem;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        buf.push_str(&line[..end]);
        buf.push_str("\n... (stderr truncated)");
    }
}

async fn graceful_stop(
    child: &mut Child,
    mut out_lines: Option<tokio::io::Lines<BufReader<ChildStdout>>>,
    mut err_lines: Option<tokio::io::Lines<BufReader<ChildStderr>>>,
    timeout: Duration,
) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(unix)]
    if let Some(pid) = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    #[cfg(not(unix))]
    {
        let _ = child.start_kill();
    }

    let drain = async {
        loop {
            tokio::select! {
                _ = child.wait() => return,
                r = next_line_opt(&mut out_lines), if out_lines.is_some() => {
                    if !matches!(r, Ok(Some(_))) { out_lines = None; }
                }
                r = next_line_opt(&mut err_lines), if err_lines.is_some() => {
                    if !matches!(r, Ok(Some(_))) { err_lines = None; }
                }
            }
        }
    };
    if tokio::time::timeout(timeout, drain).await.is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

fn validate_cli_arg<'a>(label: &str, raw: &'a str) -> Result<&'a str> {
    let t = raw.trim();
    if t.is_empty() {
        Err(Error::InvalidInput(format!("{label} cannot be empty")))
    } else if t.starts_with('-') {
        Err(Error::InvalidInput(format!(
            "invalid {label} `{t}`: must not start with `-`"
        )))
    } else if t.chars().any(char::is_control) {
        Err(Error::InvalidInput(format!(
            "invalid {label}: control characters are not allowed"
        )))
    } else {
        Ok(t)
    }
}

pub fn dbus_service_context(core_version: Option<&str>) -> String {
    let base = "OpenVPN 3 D-Bus service (net.openvpn.v3.*); CLI executable is a client of the D-Bus service";
    match core_version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(core) => format!("{base} [core: {core}]"),
        None => base.to_string(),
    }
}

#[must_use]
pub fn is_unsupported_flag_error(err: &Error, flag: &str) -> bool {
    const PHRASES: [&str; 4] = [
        "unrecognized option",
        "unknown option",
        "unknown argument",
        "invalid option",
    ];
    let Error::BackendFailure(message) = err else {
        return false;
    };
    if flag.is_empty() {
        return false;
    }
    let needle = format!("--{}", flag.to_ascii_lowercase());
    for line in message.lines() {
        let lower = line.to_ascii_lowercase();
        for phrase in PHRASES {
            let mut offset = 0;
            while let Some(rel) = lower[offset..].find(phrase) {
                let start = offset + rel;
                let after = start + phrase.len();
                offset = after;
                if start > 0 && lower.as_bytes()[start - 1].is_ascii_alphanumeric() {
                    continue;
                }
                let rest = &lower[after..];
                if !matches!(rest.as_bytes().first(), Some(b' ' | b'\t' | b':')) {
                    continue;
                }
                let rest = rest.trim_start_matches([' ', '\t', ':']);
                let (closing, rest) = match rest.chars().next() {
                    Some(q @ ('\'' | '"' | '`')) => (Some(q), &rest[q.len_utf8()..]),
                    Some('‘') => (Some('’'), &rest['‘'.len_utf8()..]),
                    Some('“') => (Some('”'), &rest['“'.len_utf8()..]),
                    _ => (None, rest),
                };
                if let Some(tail) = rest.strip_prefix(&needle) {
                    let ok = match closing {
                        Some(q) => tail.starts_with(q),
                        None => tail.is_empty() || tail.starts_with(char::is_whitespace),
                    };
                    if ok {
                        return true;
                    }
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawConfigEntry {
    #[serde(default)]
    acl: Option<ConfigAcl>,
    #[serde(default)]
    dco: bool,
    #[serde(default)]
    imported: Option<String>,
    #[serde(default)]
    imported_tstamp: Option<u64>,
    #[serde(default)]
    lastused: Option<String>,
    #[serde(default)]
    lastused_tstamp: Option<u64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    transfer_owner_session: bool,
    #[serde(default)]
    use_count: u64,
    #[serde(default = "default_true")]
    valid: bool,
}

const fn default_true() -> bool {
    true
}

#[must_use]
pub fn classify_status_text(status: &str) -> SessionStatusKind {
    let lower = status.trim().to_ascii_lowercase();
    if lower.is_empty() {
        SessionStatusKind::Unknown
    } else if lower.contains("disconnect") {
        SessionStatusKind::Disconnected
    } else if lower.contains("pause") || lower.contains("suspend") {
        SessionStatusKind::Paused
    } else if lower.contains("auth") || lower.contains("credential") || lower.contains("webauth") {
        SessionStatusKind::AuthRequired
    } else if lower.contains("error") || lower.contains("fail") || lower.contains("abort") {
        SessionStatusKind::Error
    } else if lower.contains("connecting")
        || lower.contains("reconnect")
        || lower.contains("initializ")
        || lower.contains("wait")
        || lower.contains("starting")
    {
        SessionStatusKind::Connecting
    } else if lower.contains("connected") {
        SessionStatusKind::Connected
    } else {
        SessionStatusKind::Unknown
    }
}

fn norm_ts(val: Option<String>) -> Option<String> {
    val.and_then(|s| {
        let t = s.trim();
        (!t.is_empty() && !t.eq_ignore_ascii_case("(never)")).then(|| t.to_string())
    })
}

fn is_placeholder(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t == "-"
        || t.eq_ignore_ascii_case("(none)")
        || t.eq_ignore_ascii_case("(not available)")
}

fn is_empty_configs_msg(text: &str) -> bool {
    let mut non_empty = text.lines().map(str::trim).filter(|l| !l.is_empty());
    matches!(
        (non_empty.next(), non_empty.next()),
        (Some(only), None) if only.trim_end_matches('.').eq_ignore_ascii_case("no configurations available")
    )
}

pub fn parse_configs_json(input: &str) -> Result<Vec<ConfigProfile>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "{}" || is_empty_configs_msg(trimmed) {
        return Ok(Vec::new());
    }
    let raw_map: BTreeMap<String, RawConfigEntry> =
        serde_json::from_str(trimmed).map_err(|e| Error::Parse {
            context: "configs-list JSON".into(),
            message: e.to_string(),
        })?;
    let mut profiles: Vec<ConfigProfile> = raw_map
        .into_iter()
        .map(|(path, r)| {
            let fallback = path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&path);
            let name = r
                .name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| fallback.to_string());
            let last_used = norm_ts(r.lastused);
            let last_used_tstamp = last_used
                .as_ref()
                .and_then(|_| r.lastused_tstamp.filter(|&t| t > 0));
            ConfigProfile {
                path,
                name,
                imported: norm_ts(r.imported),
                imported_tstamp: r.imported_tstamp.filter(|&t| t > 0),
                last_used,
                last_used_tstamp,
                use_count: r.use_count,
                dco: r.dco,
                valid: r.valid,
                transfer_owner_session: r.transfer_owner_session,
                tags: r.tags,
                acl: r.acl,
            }
        })
        .collect();
    profiles.sort_by_cached_key(|c| (c.name.to_lowercase(), c.path.clone()));
    Ok(profiles)
}

pub fn parse_configs_text(input: &str) -> Result<Vec<ConfigProfile>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || is_empty_configs_msg(trimmed) {
        return Ok(Vec::new());
    }
    let lines: Vec<&str> = input.lines().collect();
    let sep = |l: &&str| {
        let t = l.trim();
        t.len() >= 10 && t.bytes().all(|b| b == b'-')
    };
    let (owner_col, body) = if let Some(first) = lines.iter().position(sep) {
        let col = lines[..first].iter().find_map(|l| {
            let p = l.trim_end().strip_suffix("Owner")?;
            (!p.trim().is_empty() && p.ends_with(' ')).then_some(p.len())
        });
        let after = &lines[first + 1..];
        let body = after
            .iter()
            .position(sep)
            .map_or(after, |end| &after[..end]);
        (col, body)
    } else if lines
        .iter()
        .any(|l| l.trim().starts_with("/net/openvpn/v3/configuration/"))
    {
        (None, &lines[..])
    } else {
        return Err(Error::Parse {
            context: "configs-list text".into(),
            message: "unrecognized configs-list output format".into(),
        });
    };

    if !body
        .iter()
        .any(|l| l.trim().starts_with("/net/openvpn/v3/configuration/"))
    {
        let joined = body.join("\n");
        if joined.trim().is_empty() || is_empty_configs_msg(&joined) {
            return Ok(Vec::new());
        }
    }

    let mut profiles = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for &line in body {
        let t = line.trim();
        if t.is_empty() {
            if !cur.is_empty() {
                profiles.push(parse_config_block(&cur, owner_col)?);
                cur.clear();
            }
            continue;
        }
        if cur.len() >= 3
            && !line.starts_with(char::is_whitespace)
            && t.starts_with("/net/openvpn/v3/configuration/")
            && !t.chars().any(char::is_whitespace)
        {
            profiles.push(parse_config_block(&cur, owner_col)?);
            cur.clear();
        }
        cur.push(line);
    }
    if !cur.is_empty() {
        profiles.push(parse_config_block(&cur, owner_col)?);
    }
    profiles.sort_by_cached_key(|c| (c.name.to_lowercase(), c.path.clone()));
    Ok(profiles)
}

fn parse_config_block(block: &[&str], owner_col: Option<usize>) -> Result<ConfigProfile> {
    let id = block[0].trim();
    if block.len() < 3 {
        return Err(Error::Parse {
            context: "configs-list text".into(),
            message: format!("incomplete configuration block for `{id}`"),
        });
    }
    let ts_line = block[1].trim();
    let (ts_prefix, count_s) =
        ts_line
            .rsplit_once(char::is_whitespace)
            .ok_or_else(|| Error::Parse {
                context: "configs-list text".into(),
                message: format!("missing use count on line `{ts_line}`"),
            })?;
    let use_count: u64 = count_s.trim().parse().map_err(|e| Error::Parse {
        context: "configs-list text".into(),
        message: format!("invalid use count `{count_s}`: {e}"),
    })?;
    let (imported, last_used) = split_timestamps(ts_prefix);
    let (parsed_name, acl) = split_name_owner(block[2], owner_col)?;
    let fallback = id
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let name = if parsed_name.is_empty() {
        fallback.to_string()
    } else {
        parsed_name
    };

    let (mut valid, mut tags, mut in_tags) = (true, Vec::new(), false);
    for &raw in &block[3..] {
        let t = raw.trim();
        if t.is_empty() {
            in_tags = false;
        } else if t.starts_with("Invalid:") {
            valid = false;
            in_tags = false;
        } else if let Some(rest) = t.strip_prefix("Tags:") {
            let v = rest.trim();
            if is_placeholder(v) {
                tags.clear();
                in_tags = false;
            } else {
                tags.extend(
                    v.split(',')
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(str::to_string),
                );
                in_tags = true;
            }
        } else if in_tags && raw.starts_with(char::is_whitespace) {
            tags.extend(
                t.split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(str::to_string),
            );
        } else {
            in_tags = false;
        }
    }

    Ok(ConfigProfile {
        path: id.to_string(),
        name,
        imported,
        imported_tstamp: None,
        last_used,
        last_used_tstamp: None,
        use_count,
        dco: false,
        valid,
        transfer_owner_session: false,
        tags,
        acl,
    })
}

fn split_space_run(s: &str, min_spaces: usize, from_right: bool) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    let (mut i, mut best) = (0, None);
    while i < b.len() {
        if b[i] == b' ' {
            let start = i;
            while i < b.len() && b[i] == b' ' {
                i += 1;
            }
            if i - start >= min_spaces {
                if !from_right {
                    return Some((s[..start].trim(), s[i..].trim()));
                }
                best = Some((start, i));
            }
        } else {
            i += 1;
        }
    }
    best.map(|(a, b)| (s[..a].trim(), s[b..].trim()))
}

fn split_timestamps(prefix: &str) -> (Option<String>, Option<String>) {
    let t = prefix.trim();
    if t.is_empty() {
        return (None, None);
    }
    if let Some((l, r)) = split_space_run(t, 3, false) {
        return (
            norm_ts((!l.is_empty()).then(|| l.into())),
            norm_ts((!r.is_empty()).then(|| r.into())),
        );
    }
    let is_iso = |s: &str| {
        let b = s.as_bytes();
        b.len() >= 11
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b' '
            && b[0..4].iter().all(u8::is_ascii_digit)
            && b[5..7].iter().all(u8::is_ascii_digit)
            && b[8..10].iter().all(u8::is_ascii_digit)
    };
    if is_iso(t) {
        for (idx, _) in t.match_indices("  ") {
            if idx >= 10 && is_iso(t[idx..].trim()) {
                return (
                    norm_ts(Some(t[..idx].trim().into())),
                    norm_ts(Some(t[idx..].trim().into())),
                );
            }
        }
    }
    (norm_ts(Some(t.into())), None)
}

fn strip_owner_placeholder(s: &str, min_idx: usize) -> Option<(&str, &str)> {
    for ph in ["(not available)", "(none)"] {
        if s.len() > ph.len() {
            let idx = s.len() - ph.len();
            if s.is_char_boundary(idx) && s[idx..].eq_ignore_ascii_case(ph) {
                let left = s[..idx].trim_end();
                if left.len() < idx && left.len() >= min_idx {
                    return Some((left.trim(), &s[idx..]));
                }
            }
        }
    }
    None
}

fn split_name_owner(line: &str, owner_col: Option<usize>) -> Result<(String, Option<ConfigAcl>)> {
    let te = line.trim_end();
    let t = te.trim();
    if t.is_empty() {
        return Err(Error::Parse {
            context: "configs-list text".into(),
            message: "missing configuration name and owner line".into(),
        });
    }

    let (name, owner) = if let Some(col) = owner_col.filter(|&c| c > 0) {
        if te.len() <= col {
            (t, None)
        } else if te.is_char_boundary(col)
            && te.as_bytes()[col - 1] == b' '
            && !te.as_bytes()[col].is_ascii_whitespace()
            && {
                let r = te[col..].trim();
                is_placeholder(r) || (!r.is_empty() && !r.chars().any(char::is_whitespace))
            }
        {
            (te[..col].trim(), Some(te[col..].trim()))
        } else if let Some(pair) = strip_owner_placeholder(te, col) {
            (pair.0, Some(pair.1))
        } else if let Some((idx, ch)) = te.char_indices().rev().find(|(_, c)| c.is_whitespace())
            && idx >= col
        {
            (te[..idx].trim(), Some(te[idx + ch.len_utf8()..].trim()))
        } else {
            (t, None)
        }
    } else if let Some(pair) = strip_owner_placeholder(t, 1) {
        (pair.0, Some(pair.1))
    } else if let Some(pair) = split_space_run(t, 2, true) {
        (pair.0, Some(pair.1))
    } else if let Some((l, r)) = t.rsplit_once(char::is_whitespace) {
        (l.trim(), Some(r.trim()))
    } else {
        (t, None)
    };

    let acl = owner.filter(|o| !is_placeholder(o)).map(|o| ConfigAcl {
        owner: o.to_string(),
        locked_down: None,
        public_access: None,
    });
    Ok((name.to_string(), acl))
}

#[must_use]
pub fn parse_sessions_list(input: &str) -> Vec<Session> {
    #[derive(Default)]
    struct Block {
        path: Option<String>,
        created: Option<String>,
        pid: Option<u32>,
        owner: Option<String>,
        device: Option<String>,
        dco: Option<bool>,
        config_name: Option<String>,
        connected_to: Option<String>,
        session_name: Option<String>,
        status: Option<String>,
    }
    impl Block {
        fn finish(self) -> Option<Session> {
            let path = self.path?;
            let status = self.status.unwrap_or_else(|| "Unknown".into());
            let status_kind = classify_status_text(&status);
            let config_name = self.config_name.unwrap_or_else(|| {
                path.rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&path)
                    .to_string()
            });
            let lookup_names = extract_session_lookup_names(&config_name);
            Some(Session {
                path,
                config_name,
                lookup_names,
                created: self.created,
                pid: self.pid,
                owner: self.owner,
                device: self.device,
                dco: self.dco,
                connected_to: self.connected_to.or(self.session_name),
                status,
                status_kind,
            })
        }
    }

    fn split_sec<'a>(rest: &'a str, key: &str) -> (&'a str, Option<&'a str>) {
        let b = rest.as_bytes();
        for (i, _) in rest.match_indices(key) {
            if i > 0 && b[i - 1].is_ascii_whitespace() {
                let r = rest[i + key.len()..].trim();
                return (rest[..i].trim(), (!r.is_empty()).then_some(r));
            }
        }
        (rest.trim(), None)
    }

    let mut sessions = Vec::new();
    let mut cur = Block::default();
    for line in input.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.len() >= 10 && t.bytes().all(|b| b == b'-') {
            if let Some(s) = std::mem::take(&mut cur).finish() {
                sessions.push(s);
            }
        } else if let Some(rest) = t.strip_prefix("Path:") {
            if cur.path.is_some()
                && let Some(s) = std::mem::take(&mut cur).finish()
            {
                sessions.push(s);
            }
            let v = rest.trim();
            if !v.is_empty() {
                cur.path = Some(v.to_string());
            }
        } else if let Some(rest) = t.strip_prefix("Created:") {
            let (c, p) = split_sec(rest, "PID:");
            if !c.is_empty() {
                cur.created = Some(c.to_string());
            }
            cur.pid = p.and_then(|s| s.parse().ok());
        } else if let Some(rest) = t.strip_prefix("Owner:") {
            let (o, d) = split_sec(rest, "Device:");
            if !is_placeholder(o) {
                cur.owner = Some(o.to_string());
            }
            if let Some(dev) = d {
                let (device, dco) = parse_session_device(dev);
                cur.device = device;
                cur.dco = dco;
            }
        } else if let Some(rest) = t.strip_prefix("Config name:") {
            let v = rest.trim();
            if !v.is_empty() {
                cur.config_name = Some(v.to_string());
            }
        } else if let Some(rest) = t.strip_prefix("Connected to:") {
            let v = rest.trim();
            if !is_placeholder(v) {
                cur.connected_to = Some(v.to_string());
            }
        } else if let Some(rest) = t.strip_prefix("Session name:") {
            let v = rest.trim();
            if !is_placeholder(v) {
                cur.session_name = Some(v.to_string());
            }
        } else if let Some(rest) = t.strip_prefix("Status:") {
            let v = rest.trim();
            if !v.is_empty() {
                cur.status = Some(v.to_string());
            }
        }
    }
    if let Some(s) = cur.finish() {
        sessions.push(s);
    }
    sessions.sort_by_cached_key(|s| (s.config_name.to_lowercase(), s.path.clone()));
    sessions
}

fn extract_session_lookup_names(name: &str) -> Vec<String> {
    let t = name.trim();
    let b = t.as_bytes();
    let marker = b"  (current name:";
    if t.ends_with(')')
        && let Some(pos) = b
            .windows(marker.len())
            .position(|w| w.eq_ignore_ascii_case(marker))
        && pos + marker.len() < b.len()
    {
        let orig = t[..pos].trim_end();
        let curr = t[pos + marker.len()..t.len() - 1].trim();
        let mut out = Vec::new();
        if !curr.is_empty() {
            out.push(curr.to_string());
        }
        if !orig.is_empty() && orig != curr {
            out.push(orig.to_string());
        }
        return out;
    }
    for suffix in [
        b"(config not available)".as_slice(),
        b"(configuration deleted)".as_slice(),
    ] {
        if b.len() > suffix.len() && b[b.len() - suffix.len()..].eq_ignore_ascii_case(suffix) {
            let before = &t[..b.len() - suffix.len()];
            if before.ends_with(char::is_whitespace) && !before.trim_end().is_empty() {
                return vec![before.trim_end().to_string()];
            }
        }
    }
    Vec::new()
}

fn parse_session_device(raw: &str) -> (Option<String>, Option<bool>) {
    let t = raw.trim();
    if is_placeholder(t) {
        return (None, None);
    }
    let b = t.as_bytes();
    if b.len() > 5 && b[b.len() - 5..].eq_ignore_ascii_case(b"(dco)") {
        let prefix = &t[..b.len() - 5];
        if prefix.ends_with(char::is_whitespace) {
            let iface = prefix.trim_end();
            return if iface.is_empty() || is_placeholder(iface) {
                (None, None)
            } else {
                (Some(iface.to_string()), Some(true))
            };
        }
    }
    (Some(t.to_string()), None)
}

pub fn parse_session_stats_json(input: &str) -> Result<SessionStats> {
    let t = input.trim();
    if t.is_empty() {
        return Err(Error::Parse {
            context: "session-stats JSON".into(),
            message: "empty output".into(),
        });
    }
    serde_json::from_str(t).map_err(|e| Error::Parse {
        context: "session-stats JSON".into(),
        message: e.to_string(),
    })
}

pub fn parse_session_stats_text(input: &str) -> Result<SessionStats> {
    let t = input.trim();
    if t.is_empty() {
        return Err(Error::Parse {
            context: "session-stats text".into(),
            message: "empty output".into(),
        });
    }
    let (mut stats, mut matched) = (SessionStats::default(), 0_usize);
    for line in input.lines() {
        let l = line.trim();
        let Some(dot) = l.find('.') else { continue };
        let key = l[..dot].trim();
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            continue;
        }
        let val_s = l[dot..].trim_start_matches('.').trim();
        let val: u64 = val_s.parse().map_err(|e| Error::Parse {
            context: "session-stats text".into(),
            message: format!("invalid counter value `{val_s}` for `{key}`: {e}"),
        })?;
        matched += 1;
        match key {
            "BYTES_IN" => stats.bytes_in = val,
            "BYTES_OUT" => stats.bytes_out = val,
            "PACKETS_IN" => stats.packets_in = val,
            "PACKETS_OUT" => stats.packets_out = val,
            "TUN_BYTES_IN" => stats.tun_bytes_in = val,
            "TUN_BYTES_OUT" => stats.tun_bytes_out = val,
            "TUN_PACKETS_IN" => stats.tun_packets_in = val,
            "TUN_PACKETS_OUT" => stats.tun_packets_out = val,
            "KEEPALIVE_TIMEOUT" => stats.keepalive_timeout = val,
            "N_RECONNECT" => stats.n_reconnect = val,
            other => {
                stats
                    .extra
                    .insert(other.to_string(), serde_json::Value::from(val));
            }
        }
    }
    if matched == 0 {
        return Err(Error::Parse {
            context: "session-stats text".into(),
            message: "no statistics counters found".into(),
        });
    }
    Ok(stats)
}

#[must_use]
pub fn parse_help_flags(stdout: &str) -> Option<BTreeSet<String>> {
    let (mut flags, mut saw_help) = (BTreeSet::new(), false);
    for line in stdout.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("- ") {
            continue;
        }
        let opt_col = t.split(" - ").next().unwrap_or(t);
        for tok in opt_col.split(|c: char| c.is_whitespace() || c == '|') {
            if tok == "-h" {
                saw_help = true;
            } else if let Some(rest) = tok.strip_prefix("--") {
                let len = rest
                    .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
                    .unwrap_or(rest.len());
                let name = &rest[..len];
                if !name.is_empty() && name.as_bytes()[0].is_ascii_lowercase() {
                    if name == "help" {
                        saw_help = true;
                    }
                    flags.insert(name.to_string());
                }
            }
        }
    }
    (saw_help && !flags.is_empty()).then_some(flags)
}

#[must_use]
pub fn parse_log_line(line: &str) -> LogEntry {
    let rest = strip_log_prefix(line);
    let level = classify_bracket(rest)
        .or_else(|| classify_banner_prefix(rest))
        .or_else(|| {
            rest.split_once(':')
                .and_then(|(p, _)| classify_colon_prefix(p).or_else(|| find_bracket_level(p)))
        })
        .or_else(|| find_bracket_level(rest))
        .unwrap_or(LogLevel::Plain);
    LogEntry {
        raw: line.to_string(),
        level,
    }
}

fn classify_banner_prefix(s: &str) -> Option<LogLevel> {
    let u = s.trim_start().to_ascii_uppercase();
    ["**!! FATAL !!**", "!! CRITICAL !!", "-- ERROR --"]
        .into_iter()
        .any(|tok| {
            u.strip_prefix(tok).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with(':')
            })
        })
        .then_some(LogLevel::Error)
}

fn strip_log_prefix(line: &str) -> &str {
    let mut s = line.trim_start();
    let b = s.as_bytes();
    let hhmmss = |x: &[u8]| {
        x.len() == 8
            && x[2] == b':'
            && x[5] == b':'
            && [0, 1, 3, 4, 6, 7]
                .into_iter()
                .all(|i| x[i].is_ascii_digit())
    };
    let month = |x: &[u8]| {
        matches!(
            x,
            b"Jan"
                | b"Feb"
                | b"Mar"
                | b"Apr"
                | b"May"
                | b"Jun"
                | b"Jul"
                | b"Aug"
                | b"Sep"
                | b"Oct"
                | b"Nov"
                | b"Dec"
        )
    };
    // ISO date/timestamp
    if b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        let mut r = &s[10..];
        if r.len() >= 9 && matches!(r.as_bytes()[0], b' ' | b'T') && hhmmss(&r.as_bytes()[1..9]) {
            r = &r[9..];
            if let Some(d) = r.strip_prefix('.') {
                let n = d.bytes().take_while(u8::is_ascii_digit).count();
                if n > 0 {
                    r = &d[n..];
                }
            }
            if let Some(z) = r.strip_prefix('Z') {
                r = z;
            } else if r.len() >= 6
                && matches!(r.as_bytes()[0], b'+' | b'-')
                && r.as_bytes()[3] == b':'
            {
                r = &r[6..];
            }
        }
        if r.is_empty() || r.starts_with(char::is_whitespace) {
            s = r.trim_start();
        }
    } else if b.len() >= 24
        && b[3] == b' '
        && month(&b[4..7])
        && b[10] == b' '
        && hhmmss(&b[11..19])
        && b[19] == b' '
    {
        if s[24..].is_empty() || s[24..].starts_with(char::is_whitespace) {
            s = s[24..].trim_start();
        }
    } else if b.len() >= 15
        && month(&b[0..3])
        && b[3] == b' '
        && b[6] == b' '
        && hhmmss(&b[7..15])
        && (s[15..].is_empty() || s[15..].starts_with(char::is_whitespace))
    {
        s = s[15..].trim_start();
    }
    if let Some(after) = s.strip_prefix('{')
        && let Some(end) = after.find('}')
    {
        s = after[end + 1..].trim_start();
    }
    s
}

fn classify_bracket(s: &str) -> Option<LogLevel> {
    let tag = s
        .strip_prefix('[')?
        .split_once(']')?
        .0
        .trim()
        .to_ascii_uppercase();
    match tag.as_str() {
        "CRIT" | "CRITICAL" | "FATAL" | "ERROR" => Some(LogLevel::Error),
        "WARN" | "WARNING" => Some(LogLevel::Warn),
        "STATUS" => Some(LogLevel::Status),
        "INFO" => Some(LogLevel::Info),
        "DEBUG" => Some(LogLevel::Debug),
        t if t.starts_with("VERB") => Some(LogLevel::Debug),
        _ => None,
    }
}

fn find_bracket_level(s: &str) -> Option<LogLevel> {
    let b = s.as_bytes();
    s.match_indices('[').find_map(|(i, _)| {
        (i == 0 || b[i - 1].is_ascii_whitespace())
            .then(|| classify_bracket(&s[i..]))
            .flatten()
    })
}

fn classify_colon_prefix(prefix: &str) -> Option<LogLevel> {
    let u = prefix.trim().to_ascii_uppercase();
    let ends = |tok: &str| {
        u == tok
            || u.strip_suffix(tok)
                .is_some_and(|p| p.ends_with(char::is_whitespace))
    };
    if [
        "**!! FATAL !!**",
        "!! CRITICAL !!",
        "-- ERROR --",
        "FATAL ERROR",
        "FATAL",
        "CRITICAL",
        "ERROR",
    ]
    .into_iter()
    .any(ends)
    {
        Some(LogLevel::Error)
    } else if ["WARNING", "WARN"].into_iter().any(ends) {
        Some(LogLevel::Warn)
    } else if ends("STATUS") {
        Some(LogLevel::Status)
    } else if ends("INFO") {
        Some(LogLevel::Info)
    } else if ["VERB1", "VERB2", "DEBUG"].into_iter().any(ends) {
        Some(LogLevel::Debug)
    } else {
        None
    }
}

#[must_use]
pub fn parse_version_output(input: &str) -> String {
    input
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("openvpn3")
        .to_string()
}

#[must_use]
pub fn parse_version_details(stdout: &str) -> (String, Option<String>) {
    let mut lines = stdout.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default().to_string();
    let core = if first.contains("OpenVPN core") {
        Some(first.clone())
    } else {
        lines
            .find(|l| l.contains("OpenVPN core"))
            .map(str::to_string)
    };
    (first, core)
}

pub fn parse_config_import_output(input: &str) -> Result<String> {
    const PREFIX: &str = "/net/openvpn/v3/configuration/";
    for line in input.lines() {
        if let Some(i) = line.find(PREFIX) {
            let cand = line[i..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ';', ':']);
            if cand.strip_prefix(PREFIX).is_some_and(|s| !s.is_empty()) {
                return Ok(cand.to_string());
            }
        }
    }
    for line in input.lines() {
        if let Some(i) = line.to_ascii_lowercase().find("configuration path:") {
            let rest = line[i + "configuration path:".len()..]
                .trim()
                .trim_end_matches(['.', ',', ';', ':']);
            if !rest.is_empty() && !rest.chars().any(char::is_whitespace) {
                return Ok(rest.to_string());
            }
        }
    }
    Err(Error::Parse {
        context: "config-import output".into(),
        message: if input.trim().is_empty() {
            "empty output".into()
        } else {
            format!(
                "missing configuration D-Bus path in output `{}`",
                input.trim()
            )
        },
    })
}

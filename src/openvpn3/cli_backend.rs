use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::error::{Error, Result};
use crate::openvpn3::models::{
    BackendCapabilities, ConfigProfile, ImportConfigRequest, ImportedConfig, Session,
    SessionAction, SessionStats,
};
use crate::openvpn3::parser::{
    parse_config_import_output, parse_configs_json, parse_log_line, parse_session_stats_json,
    parse_sessions_list, parse_version_output,
};
use crate::openvpn3::{LogStream, OpenVpn3Backend, expand_tilde_path};

const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_ACTION_TIMEOUT: Duration = Duration::from_secs(30);
const LOG_CHANNEL_CAPACITY: usize = 256;

/// [`OpenVpn3Backend`] implementation that shells out to the `openvpn3` CLI.
#[derive(Debug, Clone)]
pub struct CliBackend {
    binary: PathBuf,
    query_timeout: Duration,
    action_timeout: Duration,
}

impl CliBackend {
    /// Creates a new [`CliBackend`] invoking the given `openvpn3` executable.
    #[must_use]
    pub fn new(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            query_timeout: DEFAULT_QUERY_TIMEOUT,
            action_timeout: DEFAULT_ACTION_TIMEOUT,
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
        }
    }

    async fn run_command<S: AsRef<OsStr>>(&self, args: &[S], timeout: Duration) -> Result<String> {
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
                    Error::BinaryNotFound {
                        binary: self.binary.display().to_string(),
                    }
                } else {
                    Error::Io(err)
                }
            })?;

        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| Error::CommandTimeout {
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
            return Err(Error::CommandFailed {
                command: command_desc,
                code: output.status.code(),
                message,
            });
        }

        Ok(stdout)
    }
}

#[async_trait]
impl OpenVpn3Backend for CliBackend {
    fn backend_name(&self) -> &'static str {
        "openvpn3-linux"
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            pause_resume: true,
            restart: true,
            session_stats: true,
            multi_session: true,
            live_logs: true,
            import_config: true,
            remove_config: true,
            manage_config: true,
        }
    }

    async fn version(&self) -> Result<String> {
        let stdout = self.run_command(&["version"], self.query_timeout).await?;
        Ok(parse_version_output(&stdout))
    }

    async fn list_configs(&self) -> Result<Vec<ConfigProfile>> {
        let stdout = self
            .run_command(&["configs-list", "--json"], self.query_timeout)
            .await?;
        parse_configs_json(&stdout)
    }

    async fn list_sessions(&self) -> Result<Vec<Session>> {
        let stdout = self
            .run_command(&["sessions-list"], self.query_timeout)
            .await?;
        Ok(parse_sessions_list(&stdout))
    }

    async fn session_stats(&self, session_path: &str) -> Result<SessionStats> {
        let stdout = self
            .run_command(
                &["session-stats", "--json", "--path", session_path],
                self.query_timeout,
            )
            .await?;
        parse_session_stats_json(&stdout)
    }

    async fn start_session(&self, config_path: &str) -> Result<String> {
        let stdout = self
            .run_command(
                &[
                    "session-start",
                    "--config-path",
                    config_path,
                    "--background",
                ],
                self.action_timeout,
            )
            .await?;
        Ok(stdout.trim().to_string())
    }

    async fn manage_session(&self, session_path: &str, action: SessionAction) -> Result<String> {
        let stdout = self
            .run_command(
                &["session-manage", "--path", session_path, action.as_flag()],
                self.action_timeout,
            )
            .await?;
        Ok(stdout.trim().to_string())
    }

    async fn stream_logs(&self, session_path: &str, log_level: u8) -> Result<LogStream> {
        let level_arg = log_level.to_string();
        let mut child = Command::new(&self.binary)
            .args([
                "log",
                "--session-path",
                session_path,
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
                    Error::BinaryNotFound {
                        binary: self.binary.display().to_string(),
                    }
                } else {
                    Error::Io(err)
                }
            })?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel(LOG_CHANNEL_CAPACITY);

        let task = tokio::spawn(async move {
            let mut stdout_lines = stdout.map(|out| BufReader::new(out).lines());
            let mut stderr_lines = stderr.map(|err| BufReader::new(err).lines());

            while stdout_lines.is_some() || stderr_lines.is_some() {
                tokio::select! {
                    res = async {
                        match stdout_lines.as_mut() {
                            Some(reader) => reader.next_line().await,
                            None => std::future::pending().await,
                        }
                    }, if stdout_lines.is_some() => {
                        match res {
                            Ok(Some(line)) => {
                                if tx.send(parse_log_line(&line)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(None) | Err(_) => {
                                stdout_lines = None;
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
                                if tx.send(parse_log_line(&line)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(None) | Err(_) => {
                                stderr_lines = None;
                            }
                        }
                    }
                }
            }

            let _ = child.wait().await;
        });

        Ok(LogStream::new(rx, task))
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
        .map_err(|err| Error::Io(std::io::Error::other(err)))??;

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

        let stdout = self.run_command(&args, self.action_timeout).await?;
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
            path,
            name: effective_name,
        })
    }

    async fn remove_config(&self, config_path: &str) -> Result<String> {
        let trimmed_path = validate_cli_arg("configuration path", config_path)?;
        let stdout = self
            .run_command(
                &["config-remove", "--path", trimmed_path, "--force"],
                self.action_timeout,
            )
            .await?;
        Ok(stdout.trim().to_string())
    }

    async fn rename_config(&self, config_path: &str, new_name: &str) -> Result<String> {
        let trimmed_path = validate_cli_arg("configuration path", config_path)?;
        let trimmed_name = validate_cli_arg("new profile name", new_name)?;
        let stdout = self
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
            .await?;
        Ok(stdout.trim().to_string())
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

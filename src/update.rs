//! Build version metadata, upstream commit checks, and in-place upgrades via `install.sh`.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::{Error, Result};
use crate::model::CommandOutcome;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CURRENT_GIT_SHA: &str = env!("OPERETTUI_GIT_SHA");
pub const CURRENT_GIT_DIRTY: bool =
    matches!(option_env!("OPERETTUI_GIT_DIRTY"), Some(s) if matches!(s.as_bytes(), b"1"));
pub const CLAP_VERSION: &str = env!("OPERETTUI_CLAP_VERSION");
pub const DEFAULT_REPO: &str = "NikitaKurganovich/OperetTUI";
pub const DEFAULT_REF: &str = "main";

const GIT_LS_TIMEOUT: Duration = Duration::from_secs(15);
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(120);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(900);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub current_version: String,
    pub current_commit: Option<String>,
    pub dirty: bool,
    pub repo: String,
    pub remote_ref: String,
    pub remote_commit: String,
    pub update_available: bool,
    pub upgrade_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct UpdateOptions {
    pub check_only: bool,
    pub repo: String,
    pub git_ref: String,
    pub force: bool,
    pub with_omarchy: bool,
    pub git_bin: PathBuf,
    pub json: bool,
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn resolve_repo_url(repo: &str) -> Result<String> {
    let s = repo.trim();
    if s.is_empty() || s.starts_with('-') || s.chars().any(char::is_control) {
        return Err(Error::InvalidInput(format!("invalid repository `{s}`")));
    }
    if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("file://"))
    {
        if rest.is_empty() || s.chars().any(char::is_whitespace) {
            return Err(Error::InvalidInput(format!("invalid repository URL `{s}`")));
        }
        return Ok(s.to_string());
    }
    if is_github_slug(s) {
        return Ok(format!("https://github.com/{s}.git"));
    }
    if Path::new(s).is_dir() {
        return Ok(s.to_string());
    }
    Err(Error::InvalidInput(format!(
        "invalid repository `{s}` (expected OWNER/NAME, https://, http://, file:// URL, or local directory)"
    )))
}

pub fn validate_git_ref(git_ref: &str) -> Result<&str> {
    let s = git_ref.trim();
    if s.is_empty() || s.starts_with('-') || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Error::InvalidInput(format!("invalid git ref `{s}`")));
    }
    Ok(s)
}

#[must_use]
pub fn parse_ls_remote_commit(stdout: &str, git_ref: &str) -> Option<String> {
    let r = git_ref.trim();
    if r.is_empty() {
        return None;
    }
    let (peeled, tag, head) = (
        format!("refs/tags/{r}^{{}}"),
        format!("refs/tags/{r}"),
        format!("refs/heads/{r}"),
    );
    let (mut m_peeled, mut m_tag, mut m_head, mut m_exact) = (None, None, None, None);
    for line in stdout.lines() {
        let Some((sha, name)) = line.trim().split_once('\t') else {
            continue;
        };
        let (sha, name) = (sha.trim(), name.trim());
        if !is_hex_sha(sha) {
            continue;
        }
        let lower = sha.to_ascii_lowercase();
        if name == peeled {
            m_peeled = Some(lower);
        } else if name == tag {
            m_tag = Some(lower);
        } else if name == head {
            m_head = Some(lower);
        } else if name == r {
            m_exact = Some(lower);
        }
    }
    m_peeled.or(m_tag).or(m_head).or(m_exact)
}

#[must_use]
pub fn is_up_to_date(current_commit: Option<&str>, dirty: bool, remote_commit: &str) -> bool {
    if dirty {
        return false;
    }
    let Some(cur) = current_commit.map(str::trim) else {
        return false;
    };
    let rem = remote_commit.trim();
    if !is_hex_sha(cur) || !is_hex_sha(rem) {
        return false;
    }
    let (c, r) = (cur.to_ascii_lowercase(), rem.to_ascii_lowercase());
    r.starts_with(&c) || c.starts_with(&r)
}

pub async fn check_for_update(git_bin: &Path, repo: &str, git_ref: &str) -> Result<UpdateCheck> {
    let url = resolve_repo_url(repo)?;
    let valid_ref = validate_git_ref(git_ref)?;
    let repo_trimmed = repo.trim();
    let args = [
        "ls-remote".to_string(),
        url,
        format!("refs/heads/{valid_ref}"),
        format!("refs/tags/{valid_ref}"),
        format!("refs/tags/{valid_ref}^{{}}"),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let stdout = run_git(git_bin, None, &refs, GIT_LS_TIMEOUT).await?;
    let remote_commit = parse_ls_remote_commit(&stdout, valid_ref)
        .or_else(|| {
            (valid_ref.len() == 40 && is_hex_sha(valid_ref)).then(|| valid_ref.to_ascii_lowercase())
        })
        .ok_or_else(|| Error::UpdateTargetNotFound {
            kind: "remote ref",
            target: format!("{valid_ref} in {repo_trimmed}"),
        })?;

    let current_commit = (CURRENT_GIT_SHA != "unknown" && !CURRENT_GIT_SHA.trim().is_empty())
        .then(|| CURRENT_GIT_SHA.to_string());
    let update_available =
        !is_up_to_date(current_commit.as_deref(), CURRENT_GIT_DIRTY, &remote_commit);

    let upgrade_command = if is_github_slug(repo_trimmed) {
        let mut cmd = format!(
            "curl -fsSL https://raw.githubusercontent.com/{repo_trimmed}/{valid_ref}/install.sh | bash -s -- --upgrade"
        );
        if repo_trimmed != DEFAULT_REPO {
            let _ = write!(cmd, " --repo {repo_trimmed}");
        }
        if valid_ref != DEFAULT_REF {
            let _ = write!(cmd, " --ref {valid_ref}");
        }
        cmd
    } else {
        format!("install.sh --upgrade --repo {repo_trimmed} --ref {valid_ref}")
    };

    Ok(UpdateCheck {
        current_version: CURRENT_VERSION.into(),
        current_commit,
        dirty: CURRENT_GIT_DIRTY,
        repo: repo_trimmed.into(),
        remote_ref: valid_ref.into(),
        remote_commit,
        update_available,
        upgrade_command,
    })
}

pub async fn execute_update(opts: UpdateOptions) -> Result<String> {
    let check = check_for_update(&opts.git_bin, &opts.repo, &opts.git_ref).await?;
    if opts.check_only {
        return if opts.json {
            to_json(&check)
        } else {
            Ok(format_check_text(&check))
        };
    }
    if !check.update_available && !opts.force {
        let msg = format!(
            "OperetTUI is already up to date ({}).",
            short_sha(&check.remote_commit)
        );
        return if opts.json {
            to_json(&CommandOutcome {
                ok: true,
                action: "update".into(),
                target: check.remote_commit,
                message: msg,
            })
        } else {
            Ok(msg)
        };
    }

    let url = resolve_repo_url(&opts.repo)?;
    let valid_ref = validate_git_ref(&opts.git_ref)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = TempDir(
        std::env::temp_dir().join(format!("operettui_update_{}_{seq}", std::process::id())),
    );
    let repo_dir = tmp.0.join("repo");
    fs::create_dir_all(&tmp.0)?;

    if valid_ref.len() == 40 && is_hex_sha(valid_ref) {
        fs::create_dir_all(&repo_dir)?;
        run_git(&opts.git_bin, Some(&repo_dir), &["init"], GIT_LS_TIMEOUT).await?;
        run_git(
            &opts.git_bin,
            Some(&repo_dir),
            &["remote", "add", "origin", &url],
            GIT_LS_TIMEOUT,
        )
        .await?;
        run_git(
            &opts.git_bin,
            Some(&repo_dir),
            &["fetch", "--depth", "1", "origin", valid_ref],
            GIT_CLONE_TIMEOUT,
        )
        .await?;
        run_git(
            &opts.git_bin,
            Some(&repo_dir),
            &["checkout", "--detach", "FETCH_HEAD"],
            GIT_LS_TIMEOUT,
        )
        .await?;
    } else {
        let dest = repo_dir.to_string_lossy().into_owned();
        run_git(
            &opts.git_bin,
            None,
            &["clone", "--depth", "1", "--branch", valid_ref, &url, &dest],
            GIT_CLONE_TIMEOUT,
        )
        .await?;
    }

    let script = repo_dir.join("install.sh");
    if !script.is_file() {
        return Err(Error::UpdateTargetNotFound {
            kind: "installer script",
            target: script.display().to_string(),
        });
    }

    let mut args = vec!["--upgrade".to_string(), "--force".to_string()];
    if opts.with_omarchy {
        args.push("--with-omarchy".into());
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        if bin_dir == Path::new("/usr/local/bin") {
            args.push("--system".into());
        } else if bin_dir.file_name() == Some(OsStr::new("bin"))
            && let Some(prefix) = bin_dir.parent()
        {
            args.push("--prefix".into());
            args.push(prefix.to_string_lossy().into_owned());
        }
    }

    run_installer(&script, &args, &check.remote_commit, opts.json).await?;
    let summary = format!(
        "Upgraded OperetTUI to {} ({}).",
        short_sha(&check.remote_commit),
        check.remote_ref
    );
    if opts.json {
        to_json(&CommandOutcome {
            ok: true,
            action: "update".into(),
            target: check.remote_commit,
            message: summary,
        })
    } else {
        Ok(summary)
    }
}

async fn run_git(
    git_bin: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    timeout: Duration,
) -> Result<String> {
    let desc = format!("{} {}", git_bin.display(), args.join(" "));
    let mut cmd = Command::new(git_bin);
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .map_err(|e| map_spawn(&git_bin.display().to_string(), e))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| Error::CommandTimeout {
            command: desc.clone(),
            timeout_secs: timeout.as_secs(),
        })??;
    if !out.status.success() {
        return Err(cmd_failed(&desc, &out));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn run_installer(script: &Path, args: &[String], commit: &str, capture: bool) -> Result<()> {
    let desc = format!("bash {} {}", script.display(), args.join(" "));
    let mut cmd = Command::new("bash");
    cmd.arg(script)
        .args(args)
        .env("OPERETTUI_GIT_SHA", commit)
        .kill_on_drop(true);
    if capture {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().map_err(|e| map_spawn("bash", e))?;
        let out = tokio::time::timeout(INSTALL_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| Error::CommandTimeout {
                command: desc.clone(),
                timeout_secs: INSTALL_TIMEOUT.as_secs(),
            })??;
        if !out.status.success() {
            return Err(cmd_failed(&desc, &out));
        }
    } else {
        let mut child = cmd.spawn().map_err(|e| map_spawn("bash", e))?;
        let status = tokio::time::timeout(INSTALL_TIMEOUT, child.wait())
            .await
            .map_err(|_| Error::CommandTimeout {
                command: desc.clone(),
                timeout_secs: INSTALL_TIMEOUT.as_secs(),
            })??;
        if !status.success() {
            return Err(Error::CommandFailed {
                command: desc,
                code: status.code(),
                message: "installer exited with non-zero status".into(),
            });
        }
    }
    Ok(())
}

fn map_spawn(bin: &str, err: std::io::Error) -> Error {
    if err.kind() == ErrorKind::NotFound {
        Error::BinaryNotFound { binary: bin.into() }
    } else {
        Error::Io(err)
    }
}

fn cmd_failed(desc: &str, out: &std::process::Output) -> Error {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let message = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "process exited with non-zero status".into()
    };
    Error::CommandFailed {
        command: desc.into(),
        code: out.status.code(),
        message,
    }
}

fn is_github_slug(s: &str) -> bool {
    let Some((owner, name)) = s.split_once('/') else {
        return false;
    };
    let ok = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    ok(owner) && !name.contains('/') && ok(name)
}

fn is_hex_sha(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(12).collect()
}

fn format_check_text(c: &UpdateCheck) -> String {
    let cur = c.current_commit.as_deref().map_or_else(
        || "unknown".into(),
        |s| {
            if c.dirty {
                format!("{}-dirty", short_sha(s))
            } else {
                short_sha(s)
            }
        },
    );
    let mut lines = vec![
        format!("Current: {} ({cur})", c.current_version),
        format!(
            "Remote ({}@{}): {}",
            c.repo,
            c.remote_ref,
            short_sha(&c.remote_commit)
        ),
    ];
    if c.update_available {
        lines.push("Status: Update available".into());
        lines.push(format!("Upgrade: {}", c.upgrade_command));
    } else {
        lines.push("Status: Up to date".into());
    }
    lines.join("\n")
}

fn to_json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| Error::OutputSerialization {
        context: "JSON output".into(),
        message: e.to_string(),
    })
}

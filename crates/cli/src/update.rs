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
use crate::output::CommandOutcome;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CURRENT_GIT_SHA: &str = env!("OPERETTUI_GIT_SHA");
pub const CURRENT_GIT_DIRTY: bool =
    matches!(option_env!("OPERETTUI_GIT_DIRTY"), Some(s) if matches!(s.as_bytes(), b"1"));
pub const CLAP_VERSION: &str = env!("OPERETTUI_CLAP_VERSION");
pub const DEFAULT_REPO: &str = "NikitaKurganovich/OperetTUI";
pub const DEFAULT_REF: &str = "main";

const GIT_LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(15);
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(120);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(900);

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Result of comparing the current binary build against a remote repository ref.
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

/// Options controlling `operettui update`.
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

struct TempCleanupDir {
    path: PathBuf,
}

impl TempCleanupDir {
    fn new(prefix: &str) -> Result<Self> {
        let id = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("operettui_{prefix}_{pid}_{id}"));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCleanupDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Validates and resolves `--repo` (`OWNER/NAME`, `https://...`, `http://...`, `file://...`, or local dir).
pub fn resolve_repo_url(repo: &str) -> Result<String> {
    let trimmed = repo.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "repository cannot be empty".to_string(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(Error::InvalidInput(format!(
            "invalid repository `{trimmed}`: must not start with `-`"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidInput(
            "repository cannot contain control characters".to_string(),
        ));
    }

    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("file://"))
    {
        if rest.is_empty() || trimmed.chars().any(char::is_whitespace) {
            return Err(Error::InvalidInput(format!(
                "invalid repository URL `{trimmed}`"
            )));
        }
        return Ok(trimmed.to_string());
    }

    if is_github_slug(trimmed) {
        return Ok(format!("https://github.com/{trimmed}.git"));
    }

    if Path::new(trimmed).is_dir() {
        return Ok(trimmed.to_string());
    }

    Err(Error::InvalidInput(format!(
        "invalid repository `{trimmed}` (expected OWNER/NAME, https://, http://, file:// URL, or local directory)"
    )))
}

/// Validates `--ref` against empty values, leading `-`, whitespace, and control chars.
pub fn validate_git_ref(git_ref: &str) -> Result<&str> {
    let trimmed = git_ref.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("git ref cannot be empty".to_string()));
    }
    if trimmed.starts_with('-') {
        return Err(Error::InvalidInput(format!(
            "invalid git ref `{trimmed}`: must not start with `-`"
        )));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::InvalidInput(format!(
            "invalid git ref `{trimmed}`: whitespace and control characters are not allowed"
        )));
    }
    Ok(trimmed)
}

/// Parses `git ls-remote` output and selects the commit SHA for `git_ref`.
#[must_use]
pub fn parse_ls_remote_commit(stdout: &str, git_ref: &str) -> Option<String> {
    let trimmed_ref = git_ref.trim();
    if trimmed_ref.is_empty() {
        return None;
    }

    let peeled_tag = format!("refs/tags/{trimmed_ref}^{{}}");
    let tag_ref = format!("refs/tags/{trimmed_ref}");
    let head_ref = format!("refs/heads/{trimmed_ref}");

    let mut peeled_match = None;
    let mut tag_match = None;
    let mut head_match = None;
    let mut exact_match = None;

    for line in stdout.lines() {
        let Some((sha_raw, ref_raw)) = line.trim().split_once('\t') else {
            continue;
        };
        let sha = sha_raw.trim();
        let name = ref_raw.trim();
        if !is_hex_sha(sha) {
            continue;
        }
        if name == peeled_tag {
            peeled_match = Some(sha.to_ascii_lowercase());
        } else if name == tag_ref {
            tag_match = Some(sha.to_ascii_lowercase());
        } else if name == head_ref {
            head_match = Some(sha.to_ascii_lowercase());
        } else if name == trimmed_ref {
            exact_match = Some(sha.to_ascii_lowercase());
        }
    }

    peeled_match.or(tag_match).or(head_match).or(exact_match)
}

/// Returns `true` when the running build cleanly matches `remote_commit`.
#[must_use]
pub fn is_up_to_date(current_commit: Option<&str>, dirty: bool, remote_commit: &str) -> bool {
    if dirty {
        return false;
    }
    let Some(cur) = current_commit.map(str::trim) else {
        return false;
    };
    let rem = remote_commit.trim();
    if cur.len() < 7 || rem.len() < 7 || !is_hex_sha(cur) || !is_hex_sha(rem) {
        return false;
    }
    let cur_lower = cur.to_ascii_lowercase();
    let rem_lower = rem.to_ascii_lowercase();
    rem_lower.starts_with(&cur_lower) || cur_lower.starts_with(&rem_lower)
}

/// Queries the remote repository via `git ls-remote` without modifying any local files.
pub async fn check_for_update(git_bin: &Path, repo: &str, git_ref: &str) -> Result<UpdateCheck> {
    let url = resolve_repo_url(repo)?;
    let valid_ref = validate_git_ref(git_ref)?;
    let repo_trimmed = repo.trim();

    let head_arg = format!("refs/heads/{valid_ref}");
    let tag_arg = format!("refs/tags/{valid_ref}");
    let peeled_tag_arg = format!("refs/tags/{valid_ref}^{{}}");
    let args = ["ls-remote", &url, &head_arg, &tag_arg, &peeled_tag_arg];

    let stdout = run_git_captured(git_bin, None, &args, GIT_LS_REMOTE_TIMEOUT).await?;
    let remote_commit = if let Some(sha) = parse_ls_remote_commit(&stdout, valid_ref) {
        sha
    } else if valid_ref.len() == 40 && is_hex_sha(valid_ref) {
        valid_ref.to_ascii_lowercase()
    } else {
        return Err(Error::UpdateTargetNotFound {
            kind: "remote ref",
            target: format!("{valid_ref} in {repo_trimmed}"),
        });
    };

    let current_commit = if CURRENT_GIT_SHA == "unknown" || CURRENT_GIT_SHA.trim().is_empty() {
        None
    } else {
        Some(CURRENT_GIT_SHA.to_string())
    };
    let update_available =
        !is_up_to_date(current_commit.as_deref(), CURRENT_GIT_DIRTY, &remote_commit);

    Ok(UpdateCheck {
        current_version: CURRENT_VERSION.to_string(),
        current_commit,
        dirty: CURRENT_GIT_DIRTY,
        repo: repo_trimmed.to_string(),
        remote_ref: valid_ref.to_string(),
        remote_commit,
        update_available,
        upgrade_command: build_upgrade_command(repo_trimmed, valid_ref),
    })
}

/// Checks for updates and, unless `opts.check_only` is set, upgrades the installation via `install.sh`.
pub async fn execute_update(opts: UpdateOptions) -> Result<String> {
    let check = check_for_update(&opts.git_bin, &opts.repo, &opts.git_ref).await?;

    if opts.check_only {
        if opts.json {
            return serialize_json(&check);
        }
        return Ok(format_check_text(&check));
    }

    if !check.update_available && !opts.force {
        let short = short_sha(&check.remote_commit);
        let msg = format!("OperetTUI is already up to date ({short}).");
        if opts.json {
            let outcome = CommandOutcome {
                ok: true,
                action: "update".to_string(),
                target: check.remote_commit,
                message: msg,
            };
            return serialize_json(&outcome);
        }
        return Ok(msg);
    }

    let url = resolve_repo_url(&opts.repo)?;
    let valid_ref = validate_git_ref(&opts.git_ref)?;
    let tmp = TempCleanupDir::new("update")?;
    let repo_dir = tmp.path().join("repo");

    clone_ref(&opts.git_bin, &url, valid_ref, &repo_dir).await?;

    let install_script = repo_dir.join("install.sh");
    if !install_script.is_file() {
        return Err(Error::UpdateTargetNotFound {
            kind: "installer script",
            target: install_script.display().to_string(),
        });
    }

    let mut install_args: Vec<String> = vec!["--upgrade".to_string(), "--force".to_string()];
    if opts.with_omarchy {
        install_args.push("--with-omarchy".to_string());
    }
    if let Ok(exe) = std::env::current_exe() {
        append_install_target_args(&exe, &mut install_args);
    }

    run_installer(
        &install_script,
        &install_args,
        &check.remote_commit,
        opts.json,
    )
    .await?;

    let summary = format!(
        "Upgraded OperetTUI to {} ({}).",
        short_sha(&check.remote_commit),
        check.remote_ref
    );
    if opts.json {
        let outcome = CommandOutcome {
            ok: true,
            action: "update".to_string(),
            target: check.remote_commit,
            message: summary,
        };
        serialize_json(&outcome)
    } else {
        Ok(summary)
    }
}

async fn clone_ref(git_bin: &Path, url: &str, git_ref: &str, dest: &Path) -> Result<()> {
    let dest_str = dest.to_string_lossy().into_owned();
    if git_ref.len() == 40 && is_hex_sha(git_ref) {
        fs::create_dir_all(dest)?;
        run_git_captured(git_bin, Some(dest), &["init"], GIT_LS_REMOTE_TIMEOUT).await?;
        run_git_captured(
            git_bin,
            Some(dest),
            &["remote", "add", "origin", url],
            GIT_LS_REMOTE_TIMEOUT,
        )
        .await?;
        run_git_captured(
            git_bin,
            Some(dest),
            &["fetch", "--depth", "1", "origin", git_ref],
            GIT_CLONE_TIMEOUT,
        )
        .await?;
        run_git_captured(
            git_bin,
            Some(dest),
            &["checkout", "--detach", "FETCH_HEAD"],
            GIT_LS_REMOTE_TIMEOUT,
        )
        .await?;
    } else {
        run_git_captured(
            git_bin,
            None,
            &["clone", "--depth", "1", "--branch", git_ref, url, &dest_str],
            GIT_CLONE_TIMEOUT,
        )
        .await?;
    }
    Ok(())
}

async fn run_installer(
    install_script: &Path,
    args: &[String],
    remote_commit: &str,
    capture_output: bool,
) -> Result<()> {
    let command_desc = format!("bash {} {}", install_script.display(), args.join(" "));
    let mut cmd = Command::new("bash");
    cmd.arg(install_script)
        .args(args)
        .env("OPERETTUI_GIT_SHA", remote_commit)
        .kill_on_drop(true);

    if capture_output {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().map_err(|err| map_spawn_err("bash", err))?;
        let output = tokio::time::timeout(INSTALL_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| Error::CommandTimeout {
                command: command_desc.clone(),
                timeout_secs: INSTALL_TIMEOUT.as_secs(),
            })??;
        if !output.status.success() {
            return Err(command_failed_err(&command_desc, &output));
        }
    } else {
        let mut child = cmd
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|err| map_spawn_err("bash", err))?;
        let status = tokio::time::timeout(INSTALL_TIMEOUT, child.wait())
            .await
            .map_err(|_| Error::CommandTimeout {
                command: command_desc.clone(),
                timeout_secs: INSTALL_TIMEOUT.as_secs(),
            })??;
        if !status.success() {
            return Err(Error::CommandFailed {
                command: command_desc,
                code: status.code(),
                message: "installer exited with non-zero status".to_string(),
            });
        }
    }

    Ok(())
}

async fn run_git_captured(
    git_bin: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    timeout: Duration,
) -> Result<String> {
    let command_desc = format!("{} {}", git_bin.display(), args.join(" "));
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
        .map_err(|err| map_spawn_err(&git_bin.display().to_string(), err))?;
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| Error::CommandTimeout {
            command: command_desc.clone(),
            timeout_secs: timeout.as_secs(),
        })??;

    if !output.status.success() {
        return Err(command_failed_err(&command_desc, &output));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn append_install_target_args(exe: &Path, args: &mut Vec<String>) {
    let Some(bin_dir) = exe.parent() else {
        return;
    };
    if bin_dir == Path::new("/usr/local/bin") {
        args.push("--system".to_string());
    } else if bin_dir.file_name() == Some(OsStr::new("bin"))
        && let Some(prefix) = bin_dir.parent()
    {
        args.push("--prefix".to_string());
        args.push(prefix.to_string_lossy().into_owned());
    }
}

fn map_spawn_err(binary: &str, err: std::io::Error) -> Error {
    if err.kind() == ErrorKind::NotFound {
        Error::BinaryNotFound {
            binary: binary.to_string(),
        }
    } else {
        Error::Io(err)
    }
}

fn command_failed_err(command_desc: &str, output: &std::process::Output) -> Error {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let message = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "process exited with non-zero status".to_string()
    };
    Error::CommandFailed {
        command: command_desc.to_string(),
        code: output.status.code(),
        message,
    }
}

fn is_github_slug(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    if owner.is_empty()
        || name.is_empty()
        || owner == "."
        || owner == ".."
        || name == "."
        || name == ".."
        || name.contains('/')
    {
        return false;
    }
    let valid_part = |part: &str| {
        part.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    valid_part(owner) && valid_part(name)
}

fn is_hex_sha(value: &str) -> bool {
    (7..=40).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(12).collect()
}

fn build_upgrade_command(repo: &str, git_ref: &str) -> String {
    if is_github_slug(repo) {
        let mut cmd = format!(
            "curl -fsSL https://raw.githubusercontent.com/{repo}/{git_ref}/install.sh | bash -s -- --upgrade"
        );
        if repo != DEFAULT_REPO {
            let _ = write!(cmd, " --repo {repo}");
        }
        if git_ref != DEFAULT_REF {
            let _ = write!(cmd, " --ref {git_ref}");
        }
        cmd
    } else {
        format!("install.sh --upgrade --repo {repo} --ref {git_ref}")
    }
}

fn format_check_text(check: &UpdateCheck) -> String {
    let cur_commit = check.current_commit.as_deref().map_or_else(
        || "unknown".to_string(),
        |c| {
            let short = short_sha(c);
            if check.dirty {
                format!("{short}-dirty")
            } else {
                short
            }
        },
    );
    let mut lines = vec![
        format!("Current: {} ({cur_commit})", check.current_version),
        format!(
            "Remote ({}@{}): {}",
            check.repo,
            check.remote_ref,
            short_sha(&check.remote_commit)
        ),
    ];
    if check.update_available {
        lines.push("Status: Update available".to_string());
        lines.push(format!("Upgrade: {}", check.upgrade_command));
    } else {
        lines.push("Status: Up to date".to_string());
    }
    lines.join("\n")
}

fn serialize_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|err| Error::OutputSerialization {
        context: "JSON output".to_string(),
        message: err.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_update_executable_is_identified_without_backend_wording() {
        let error = map_spawn_err("git", std::io::Error::from(ErrorKind::NotFound));
        assert_eq!(error.to_string(), "required executable not found: `git`");
    }

    #[test]
    fn resolves_and_validates_repo_urls() {
        assert_eq!(
            resolve_repo_url("NikitaKurganovich/OperetTUI").expect("slug"),
            "https://github.com/NikitaKurganovich/OperetTUI.git"
        );
        assert_eq!(
            resolve_repo_url("https://example.com/org/repo.git").expect("https"),
            "https://example.com/org/repo.git"
        );
        assert_eq!(
            resolve_repo_url("file:///tmp/some/repo.git").expect("file"),
            "file:///tmp/some/repo.git"
        );
        assert!(resolve_repo_url("").is_err());
        assert!(resolve_repo_url("-bad").is_err());
        assert!(resolve_repo_url("owner/repo/extra").is_err());
        assert!(resolve_repo_url("bad repo").is_err());
    }

    #[test]
    fn validates_git_refs() {
        assert_eq!(validate_git_ref("main").expect("main"), "main");
        assert_eq!(validate_git_ref("v0.2.0").expect("tag"), "v0.2.0");
        assert!(validate_git_ref("").is_err());
        assert!(validate_git_ref("--upload-pack=evil").is_err());
        assert!(validate_git_ref("bad ref").is_err());
        assert!(validate_git_ref("bad\nref").is_err());
    }

    #[test]
    fn parses_ls_remote_output_preferring_peeled_tags() {
        let branch_out = "0123456789abcdef0123456789abcdef01234567\trefs/heads/main\n";
        assert_eq!(
            parse_ls_remote_commit(branch_out, "main").as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );

        let lightweight_tag = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\trefs/tags/v0.1.0\n";
        assert_eq!(
            parse_ls_remote_commit(lightweight_tag, "v0.1.0").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );

        let annotated_tag = "\
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\trefs/tags/v0.1.0
cccccccccccccccccccccccccccccccccccccccc\trefs/tags/v0.1.0^{}
";
        assert_eq!(
            parse_ls_remote_commit(annotated_tag, "v0.1.0").as_deref(),
            Some("cccccccccccccccccccccccccccccccccccccccc")
        );

        assert_eq!(parse_ls_remote_commit("", "main"), None);
    }

    #[test]
    fn compares_commit_shas_for_up_to_date_state() {
        let full = "9bef61eb43955ab859d97aabb93158dfa5791e37";
        assert!(is_up_to_date(Some(full), false, full));
        assert!(is_up_to_date(Some("9bef61eb4395"), false, full));
        assert!(!is_up_to_date(Some(full), true, full));
        assert!(!is_up_to_date(None, false, full));
        assert!(!is_up_to_date(
            Some("0000000000000000000000000000000000000000"),
            false,
            full
        ));
    }
}

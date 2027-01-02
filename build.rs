use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=OPERETTUI_GIT_SHA");
    let dir = env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);

    if let Some(head) = git_path(&dir, "HEAD") {
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(text) = fs::read_to_string(&head)
            && let Some(ref_name) = text.trim().strip_prefix("ref: ")
            && let Some(ref_path) = git_path(&dir, ref_name.trim())
        {
            println!("cargo:rerun-if-changed={}", ref_path.display());
        }
    }
    if let Some(packed) = git_path(&dir, "packed-refs") {
        println!("cargo:rerun-if-changed={}", packed.display());
    }

    let forced_sha = env::var("OPERETTUI_GIT_SHA")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let (sha, dirty) = if let Some(val) = forced_sha {
        (val, "0")
    } else {
        let sha = run_git(&dir, &["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
        let dirty = if sha != "unknown"
            && run_git(&dir, &["status", "--porcelain", "--untracked-files=no"]).is_some()
        {
            "1"
        } else {
            "0"
        };
        (sha, dirty)
    };

    let short: String = if sha == "unknown" {
        "unknown".into()
    } else {
        sha.chars().take(12).collect()
    };
    let ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let clap_ver = match (sha.as_str(), dirty) {
        ("unknown", _) => ver,
        (_, "1") => format!("{ver} ({short}-dirty)"),
        _ => format!("{ver} ({short})"),
    };

    println!("cargo:rustc-env=OPERETTUI_GIT_SHA={sha}");
    println!("cargo:rustc-env=OPERETTUI_GIT_DIRTY={dirty}");
    println!("cargo:rustc-env=OPERETTUI_CLAP_VERSION={clap_ver}");
}

fn git_path(dir: &Path, target: &str) -> Option<PathBuf> {
    let raw = run_git(dir, &["rev-parse", "--git-path", target])?;
    let p = PathBuf::from(raw);
    let resolved = if p.is_absolute() { p } else { dir.join(p) };
    resolved.exists().then_some(resolved)
}

fn run_git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).ok())
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=OPERETTUI_GIT_SHA");

    let manifest_dir =
        env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);

    emit_git_rerun_hints(&manifest_dir);

    let env_sha = env::var("OPERETTUI_GIT_SHA")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (sha, forced_sha) = match env_sha {
        Some(val) => (val, true),
        None => (
            run_git(&manifest_dir, &["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_string()),
            false,
        ),
    };

    let dirty = if !forced_sha && sha != "unknown" {
        match run_git(
            &manifest_dir,
            &["status", "--porcelain", "--untracked-files=no"],
        ) {
            Some(status) if !status.is_empty() => "1",
            _ => "0",
        }
    } else {
        "0"
    };

    let short_sha = if sha == "unknown" {
        "unknown".to_string()
    } else {
        sha.chars().take(12).collect()
    };

    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let clap_version = if sha == "unknown" {
        pkg_version
    } else if dirty == "1" {
        format!("{pkg_version} ({short_sha}-dirty)")
    } else {
        format!("{pkg_version} ({short_sha})")
    };

    println!("cargo:rustc-env=OPERETTUI_GIT_SHA={sha}");
    println!("cargo:rustc-env=OPERETTUI_GIT_SHORT_SHA={short_sha}");
    println!("cargo:rustc-env=OPERETTUI_GIT_DIRTY={dirty}");
    println!("cargo:rustc-env=OPERETTUI_CLAP_VERSION={clap_version}");
}

fn emit_git_rerun_hints(manifest_dir: &Path) {
    if let Some(head_path) = git_path(manifest_dir, "HEAD") {
        println!("cargo:rerun-if-changed={}", head_path.display());
        if let Ok(head_contents) = fs::read_to_string(&head_path)
            && let Some(ref_name) = head_contents.trim().strip_prefix("ref: ")
        {
            let trimmed_ref = ref_name.trim();
            if !trimmed_ref.is_empty()
                && let Some(ref_path) = git_path(manifest_dir, trimmed_ref)
            {
                println!("cargo:rerun-if-changed={}", ref_path.display());
            }
        }
    }
    if let Some(packed_refs) = git_path(manifest_dir, "packed-refs") {
        println!("cargo:rerun-if-changed={}", packed_refs.display());
    }
}

fn git_path(manifest_dir: &Path, target: &str) -> Option<PathBuf> {
    let raw = run_git(manifest_dir, &["rev-parse", "--git-path", target])?;
    let path = PathBuf::from(raw);
    let resolved = if path.is_absolute() {
        path
    } else {
        manifest_dir.join(path)
    };
    resolved.exists().then_some(resolved)
}

fn run_git(manifest_dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(manifest_dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

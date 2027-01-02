//! Persistent TOML v1 configuration loading, validation, path resolution, and atomic updates.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_BACKEND_KIND: &str = "openvpn3-linux";
pub const DEFAULT_OPENVPN3_EXECUTABLE: &str = "openvpn3";
pub const CONFIG_FILE_NAME: &str = "config.toml";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub path: PathBuf,
    pub exists: bool,
    pub schema_version: u32,
    pub kind: String,
    pub configured_executable: PathBuf,
    pub resolved_executable: PathBuf,
    pub selection_identity: String,
    pub is_default_executable: bool,
}

/// Expands a leading `~` or `~/...` component using `$HOME` or `%USERPROFILE%`.
#[must_use]
pub fn expand_tilde_path(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
    {
        return if rest.as_os_str().is_empty() {
            PathBuf::from(home)
        } else {
            PathBuf::from(home).join(rest)
        };
    }
    path.to_path_buf()
}

pub fn default_config_path() -> Result<PathBuf> {
    config_path_from_env(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("APPDATA").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

pub fn config_path_from_env(
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
    appdata: Option<&OsStr>,
    userprofile: Option<&OsStr>,
) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_config_home, appdata, userprofile);
        let home = home.filter(|v| !v.is_empty()).ok_or_else(|| {
            Error::InvalidConfig("HOME is not set; cannot determine configuration path".into())
        })?;
        Ok(PathBuf::from(home)
            .join("Library/Application Support/operettui")
            .join(CONFIG_FILE_NAME))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (appdata, userprofile);
        if let Some(xdg) = xdg_config_home.filter(|v| !v.is_empty()) {
            let p = Path::new(xdg);
            if p.is_absolute() {
                return Ok(p.join("operettui").join(CONFIG_FILE_NAME));
            }
        }
        let home = home.filter(|v| !v.is_empty()).ok_or_else(|| {
            Error::InvalidConfig(
                "neither absolute XDG_CONFIG_HOME nor HOME is set; cannot determine configuration path".into(),
            )
        })?;
        Ok(PathBuf::from(home)
            .join(".config/operettui")
            .join(CONFIG_FILE_NAME))
    }
    #[cfg(windows)]
    {
        let _ = (xdg_config_home, home);
        if let Some(appdata) = appdata.filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(appdata)
                .join("operettui")
                .join(CONFIG_FILE_NAME));
        }
        let profile = userprofile.filter(|v| !v.is_empty()).ok_or_else(|| {
            Error::InvalidConfig(
                "neither APPDATA nor USERPROFILE is set; cannot determine configuration path"
                    .into(),
            )
        })?;
        Ok(PathBuf::from(profile)
            .join("AppData/Roaming/operettui")
            .join(CONFIG_FILE_NAME))
    }
}

pub fn load_config(path: &Path) -> Result<LoadedConfig> {
    match fs::read_to_string(path) {
        Ok(contents) => parse_config_table(path, &contents).map(|(_, loaded)| loaded),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            build_loaded(path, false, DEFAULT_BACKEND_KIND, None)
        }
        Err(err) => Err(Error::InvalidConfig(format!(
            "failed to read config `{}`: {err}",
            path.display()
        ))),
    }
}

fn parse_config_table(path: &Path, contents: &str) -> Result<(toml::Table, LoadedConfig)> {
    let table: toml::Table = toml::from_str(contents).map_err(|err| {
        Error::InvalidConfig(format!(
            "failed to parse config `{}`: {err}",
            path.display()
        ))
    })?;

    match table.get("schema_version") {
        Some(toml::Value::Integer(v)) if *v == i64::from(SCHEMA_VERSION) => {}
        Some(toml::Value::Integer(v)) => {
            return Err(Error::InvalidConfig(format!(
                "unsupported schema_version `{v}` in `{}` (expected {SCHEMA_VERSION})",
                path.display()
            )));
        }
        Some(_) => {
            return Err(Error::InvalidConfig(format!(
                "schema_version in `{}` must be integer {SCHEMA_VERSION}",
                path.display()
            )));
        }
        None => {
            return Err(Error::InvalidConfig(format!(
                "missing required `schema_version = {SCHEMA_VERSION}` in `{}`",
                path.display()
            )));
        }
    }

    let (kind, executable) = match table.get("backend") {
        None => (DEFAULT_BACKEND_KIND.to_string(), None),
        Some(toml::Value::Table(bt)) => {
            let kind = match bt.get("kind") {
                Some(toml::Value::String(s)) => validate_non_empty(s, "`backend.kind`", path)?,
                Some(_) => {
                    return Err(Error::InvalidConfig(format!(
                        "`backend.kind` in `{}` must be a string",
                        path.display()
                    )));
                }
                None => {
                    return Err(Error::InvalidConfig(format!(
                        "missing required `backend.kind` in `{}`",
                        path.display()
                    )));
                }
            };
            if kind != DEFAULT_BACKEND_KIND {
                return Err(Error::InvalidConfig(format!(
                    "unknown backend `{kind}` (available: {DEFAULT_BACKEND_KIND})"
                )));
            }
            if let Some(extra_key) = bt
                .keys()
                .find(|k| k.as_str() != "kind" && k.as_str() != "executable")
            {
                return Err(Error::InvalidConfig(format!(
                    "unknown setting `{extra_key}` in [backend] for backend `{kind}`"
                )));
            }
            let executable = match bt.get("executable") {
                None => None,
                Some(toml::Value::String(raw)) => {
                    let s = validate_executable_value(Path::new(raw), "backend.executable")?;
                    Some(PathBuf::from(s))
                }
                Some(_) => {
                    return Err(Error::InvalidConfig(format!(
                        "`backend.executable` in `{}` must be a string",
                        path.display()
                    )));
                }
            };
            (kind, executable)
        }
        Some(_) => {
            return Err(Error::InvalidConfig(format!(
                "`[backend]` in `{}` must be a table",
                path.display()
            )));
        }
    };

    let loaded = build_loaded(path, true, &kind, executable)?;
    Ok((table, loaded))
}

fn build_loaded(
    path: &Path,
    exists: bool,
    kind: &str,
    executable: Option<PathBuf>,
) -> Result<LoadedConfig> {
    let is_default_executable = executable
        .as_deref()
        .is_none_or(|p| p == Path::new(DEFAULT_OPENVPN3_EXECUTABLE));
    let configured_executable =
        executable.unwrap_or_else(|| PathBuf::from(DEFAULT_OPENVPN3_EXECUTABLE));
    validate_executable_value(&configured_executable, "backend.executable")?;
    let config_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let resolved_executable = resolve_executable_path(&configured_executable, config_dir);
    let bus = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok();
    let selection_identity = selection_identity_for(&resolved_executable, bus.as_deref());

    Ok(LoadedConfig {
        path: path.to_path_buf(),
        exists,
        schema_version: SCHEMA_VERSION,
        kind: kind.to_string(),
        configured_executable,
        resolved_executable,
        selection_identity,
        is_default_executable,
    })
}

/// Validates and atomically persists `[backend]` in `path`, preserving unrelated top-level keys.
pub fn save_backend_selection(
    path: &Path,
    kind: &str,
    executable: Option<PathBuf>,
    cwd: &Path,
) -> Result<LoadedConfig> {
    if kind != DEFAULT_BACKEND_KIND {
        return Err(Error::InvalidInput(format!(
            "unknown backend `{kind}` (available: {DEFAULT_BACKEND_KIND})"
        )));
    }
    let normalized_exe = match executable {
        Some(exe) => Some(normalize_cli_executable_for_storage(&exe, cwd)?),
        None => None,
    };

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    let parent_existed = parent.exists();
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    if !parent_existed {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(CONFIG_FILE_NAME);
    let lock_path = parent.join(format!(".{file_name}.lock"));
    let mut lock_opts = OpenOptions::new();
    lock_opts
        .read(true)
        .write(true)
        .create(true)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        lock_opts.mode(0o600);
    }
    let lock_file = lock_opts.open(&lock_path)?;
    lock_file.lock().map_err(|err| {
        Error::InvalidConfig(format!("failed to lock config `{}`: {err}", path.display()))
    })?;

    let mut table = match fs::read_to_string(path) {
        Ok(existing) => parse_config_table(path, &existing)?.0,
        Err(err) if err.kind() == ErrorKind::NotFound => toml::Table::new(),
        Err(err) => {
            return Err(Error::InvalidConfig(format!(
                "failed to read config `{}`: {err}",
                path.display()
            )));
        }
    };

    table.insert(
        "schema_version".into(),
        toml::Value::Integer(i64::from(SCHEMA_VERSION)),
    );
    let mut backend_table = toml::Table::new();
    backend_table.insert("kind".into(), toml::Value::String(kind.to_string()));
    if let Some(ref exe) = normalized_exe {
        let exe_str = validate_executable_value(exe, "backend.executable")?;
        backend_table.insert("executable".into(), toml::Value::String(exe_str));
    }
    table.insert("backend".into(), toml::Value::Table(backend_table));

    let serialized = toml::to_string_pretty(&table).map_err(|err| {
        Error::InvalidConfig(format!(
            "failed to serialize config `{}`: {err}",
            path.display()
        ))
    })?;

    let (tmp_path, mut tmp_file) = create_unique_temp_file(parent, file_name)?;
    let write_res = (|| -> std::io::Result<()> {
        tmp_file.write_all(serialized.as_bytes())?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp_path, path)
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::Io(err));
    }
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }

    build_loaded(path, true, kind, normalized_exe)
}

/// Rejects removed per-invocation `--openvpn3-bin` / `OPENVPN3_BIN` overrides with migration help.
pub fn check_legacy_overrides(
    legacy_flag: Option<&OsStr>,
    env_value: Option<&OsStr>,
    config_path_hint: &Path,
) -> Result<()> {
    let mut sources = Vec::new();
    if legacy_flag.is_some() {
        sources.push("`--openvpn3-bin`");
    }
    if env_value.is_some() {
        sources.push("`OPENVPN3_BIN`");
    }
    if sources.is_empty() {
        return Ok(());
    }
    Err(Error::LegacyOverride(format!(
        "{} {} no longer supported and has no effect on the active backend. \
         Persist the executable instead with `operettui backend use openvpn3-linux --executable <PATH>` \
         or edit `{}`.",
        sources.join(" and "),
        if sources.len() == 1 { "is" } else { "are" },
        config_path_hint.display()
    )))
}

#[must_use]
pub fn selection_identity_for(binary: &Path, bus_address: Option<&str>) -> String {
    let sanitized_bus = bus_address
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s[..s.find([',', ';']).unwrap_or(s.len())].trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("default-system-bus");

    let mut hasher = Sha256::new();
    hasher.update(b"operettui-selection-v1\0openvpn3-linux\0");
    hasher.update(binary.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
    hasher.update(sanitized_bus.as_bytes());
    let digest = hasher.finalize();

    let mut out = String::with_capacity(3 + digest.len() * 2);
    out.push_str("v1:");
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn validate_executable_value(raw: &Path, label: &str) -> Result<String> {
    let s = raw
        .to_str()
        .ok_or_else(|| Error::InvalidConfig(format!("`{label}` must be valid UTF-8")))?;
    if s.trim().is_empty() {
        return Err(Error::InvalidConfig(format!("`{label}` must not be empty")));
    }
    if s.chars().any(char::is_control) {
        return Err(Error::InvalidConfig(format!(
            "`{label}` must not contain control characters"
        )));
    }
    Ok(s.to_string())
}

#[must_use]
pub fn is_bare_command_name(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    !raw.contains('/')
        && !raw.contains('\\')
        && matches!(
            (path.components().next(), path.components().nth(1)),
            (Some(Component::Normal(_)), None)
        )
}

#[must_use]
pub fn resolve_executable_path(raw: &Path, config_dir: &Path) -> PathBuf {
    let expanded = expand_tilde_path(raw);
    if expanded.is_absolute() {
        normalize_lexical_path(&expanded)
    } else if is_bare_command_name(&expanded) {
        expanded
    } else {
        normalize_lexical_path(&config_dir.join(&expanded))
    }
}

pub fn normalize_cli_executable_for_storage(raw: &Path, cwd: &Path) -> Result<PathBuf> {
    validate_executable_value(raw, "executable")?;
    if raw.starts_with("~") || raw.is_absolute() || is_bare_command_name(raw) {
        Ok(raw.to_path_buf())
    } else {
        Ok(normalize_lexical_path(&cwd.join(raw)))
    }
}

#[must_use]
pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(p) => out.push(p),
        }
    }
    out
}

fn validate_non_empty(raw: &str, label: &str, path: &Path) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidConfig(format!(
            "{label} in `{}` must not be empty",
            path.display()
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidConfig(format!(
            "{label} in `{}` must not contain control characters",
            path.display()
        )));
    }
    Ok(trimmed.to_string())
}

fn create_unique_temp_file(parent: &Path, file_name: &str) -> Result<(PathBuf, fs::File)> {
    loop {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        match opts.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(Error::Io(err)),
        }
    }
}

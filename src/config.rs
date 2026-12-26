//! Persistent TOML configuration loading, validation, path resolution, and atomic updates.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use operettui_backend_openvpn3::cli_backend::expand_tilde_path;
use operettui_cli::error::{Error, Result};

/// Current persistent configuration schema version.
pub const SCHEMA_VERSION: u32 = 1;
/// Default backend kind used when no persistent config file exists.
pub const DEFAULT_BACKEND_KIND: &str = "openvpn3-linux";
/// Default executable name for the `openvpn3-linux` backend.
pub const DEFAULT_OPENVPN3_EXECUTABLE: &str = "openvpn3";
/// Persistent config filename inside the platform config directory.
pub const CONFIG_FILE_NAME: &str = "config.toml";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Persisted `[backend]` section.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendSelectionConfig {
    pub kind: String,
    pub executable: Option<PathBuf>,
    /// Extra adapter-specific settings kept inside `[backend]` so switching clears them.
    pub extra: BTreeMap<String, toml::Value>,
}

impl BackendSelectionConfig {
    /// Returns the default backend selection when no config file exists.
    #[must_use]
    pub fn default_for_platform() -> Self {
        Self {
            kind: DEFAULT_BACKEND_KIND.to_string(),
            executable: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Result of reading the persistent config file (or synthesizing defaults when absent).
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub path: PathBuf,
    pub exists: bool,
    pub schema_version: u32,
    pub backend: BackendSelectionConfig,
}

/// Resolves the default platform config path using process environment variables.
pub fn default_config_path() -> Result<PathBuf> {
    config_path_from_env(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("APPDATA").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

/// Resolves the platform config path from explicit environment values.
pub fn config_path_from_env(
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
    appdata: Option<&OsStr>,
    userprofile: Option<&OsStr>,
) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_config_home, appdata, userprofile);
        let Some(home) = home.filter(|v| !v.is_empty()) else {
            return Err(Error::InvalidConfig(
                "HOME is not set; cannot determine configuration path".to_string(),
            ));
        };
        Ok(PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("operettui")
            .join(CONFIG_FILE_NAME))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (appdata, userprofile);
        if let Some(xdg) = xdg_config_home.filter(|v| !v.is_empty()) {
            let xdg_path = Path::new(xdg);
            if xdg_path.is_absolute() {
                return Ok(xdg_path.join("operettui").join(CONFIG_FILE_NAME));
            }
        }
        let Some(home) = home.filter(|v| !v.is_empty()) else {
            return Err(Error::InvalidConfig(
                "neither absolute XDG_CONFIG_HOME nor HOME is set; cannot determine configuration path"
                    .to_string(),
            ));
        };
        Ok(PathBuf::from(home)
            .join(".config")
            .join("operettui")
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
        let Some(userprofile) = userprofile.filter(|v| !v.is_empty()) else {
            return Err(Error::InvalidConfig(
                "neither APPDATA nor USERPROFILE is set; cannot determine configuration path"
                    .to_string(),
            ));
        };
        Ok(PathBuf::from(userprofile)
            .join("AppData")
            .join("Roaming")
            .join("operettui")
            .join(CONFIG_FILE_NAME))
    }
}

/// Loads `config.toml` from `path`, returning defaults if the file does not exist.
pub fn load_config(path: &Path) -> Result<LoadedConfig> {
    match fs::read_to_string(path) {
        Ok(contents) => parse_config_str(path, &contents),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(LoadedConfig {
            path: path.to_path_buf(),
            exists: false,
            schema_version: SCHEMA_VERSION,
            backend: BackendSelectionConfig::default_for_platform(),
        }),
        Err(err) => Err(Error::InvalidConfig(format!(
            "failed to read config `{}`: {err}",
            path.display()
        ))),
    }
}

/// Parses and validates a `config.toml` document string.
pub fn parse_config_str(path: &Path, contents: &str) -> Result<LoadedConfig> {
    let table: toml::Table = toml::from_str(contents).map_err(|err| {
        Error::InvalidConfig(format!(
            "failed to parse config `{}`: {err}",
            path.display()
        ))
    })?;

    let schema_version = match table.get("schema_version") {
        Some(toml::Value::Integer(value)) if *value == i64::from(SCHEMA_VERSION) => SCHEMA_VERSION,
        Some(toml::Value::Integer(value)) => {
            return Err(Error::InvalidConfig(format!(
                "unsupported schema_version `{value}` in `{}` (expected {SCHEMA_VERSION})",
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
    };

    let backend = match table.get("backend") {
        None => BackendSelectionConfig::default_for_platform(),
        Some(toml::Value::Table(backend_table)) => {
            let kind = match backend_table.get("kind") {
                Some(toml::Value::String(raw)) => validate_kind_value(raw, path)?,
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

            let executable = match backend_table.get("executable") {
                None => None,
                Some(toml::Value::String(raw)) => {
                    let validated =
                        validate_executable_value(Path::new(raw), "backend.executable")?;
                    Some(PathBuf::from(validated))
                }
                Some(_) => {
                    return Err(Error::InvalidConfig(format!(
                        "`backend.executable` in `{}` must be a string",
                        path.display()
                    )));
                }
            };

            let mut extra = BTreeMap::new();
            for (key, value) in backend_table {
                if key != "kind" && key != "executable" {
                    extra.insert(key.clone(), value.clone());
                }
            }

            BackendSelectionConfig {
                kind,
                executable,
                extra,
            }
        }
        Some(_) => {
            return Err(Error::InvalidConfig(format!(
                "`[backend]` in `{}` must be a table",
                path.display()
            )));
        }
    };

    Ok(LoadedConfig {
        path: path.to_path_buf(),
        exists: true,
        schema_version,
        backend,
    })
}

fn validate_kind_value(raw: &str, path: &Path) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidConfig(format!(
            "`backend.kind` in `{}` must not be empty",
            path.display()
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidConfig(format!(
            "`backend.kind` in `{}` must not contain control characters",
            path.display()
        )));
    }
    Ok(trimmed.to_string())
}

/// Validates that an executable path or command name is UTF-8, non-empty, and free of control chars.
pub fn validate_executable_value(raw: &Path, label: &str) -> Result<String> {
    let Some(s) = raw.to_str() else {
        return Err(Error::InvalidConfig(format!(
            "`{label}` must be valid UTF-8"
        )));
    };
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

/// Returns `true` when `path` is a bare command name with no directory separators.
#[must_use]
pub fn is_bare_command_name(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.contains('/') || raw.contains('\\') {
        return false;
    }
    let mut components = path.components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

/// Resolves a configured executable path against `config_dir` (leaving bare command names intact).
#[must_use]
pub fn resolve_executable_path(raw: &Path, config_dir: &Path) -> PathBuf {
    let expanded = expand_tilde_path(raw);
    if expanded.is_absolute() {
        return normalize_lexical_path(&expanded);
    }
    if is_bare_command_name(&expanded) {
        return expanded;
    }
    normalize_lexical_path(&config_dir.join(&expanded))
}

/// Normalizes a CLI-provided `--executable` value before persisting it to `config.toml`.
pub fn normalize_cli_executable_for_storage(raw: &Path, cwd: &Path) -> Result<PathBuf> {
    validate_executable_value(raw, "executable")?;
    if raw.starts_with("~") || raw.is_absolute() || is_bare_command_name(raw) {
        return Ok(raw.to_path_buf());
    }
    Ok(normalize_lexical_path(&cwd.join(raw)))
}

/// Lexically normalizes `.` and `..` components without touching the filesystem.
#[must_use]
pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Atomically updates the `[backend]` table in `path` while preserving unrelated top-level keys.
pub fn write_backend_selection(
    path: &Path,
    backend: &BackendSelectionConfig,
) -> Result<LoadedConfig> {
    let kind = validate_kind_value(&backend.kind, path)?;
    let executable = match &backend.executable {
        Some(exe) => Some(validate_executable_value(exe, "backend.executable")?),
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
        Ok(existing) => {
            // Refuse to overwrite corrupt or unsupported config files.
            let _ = parse_config_str(path, &existing)?;
            toml::from_str::<toml::Table>(&existing).map_err(|err| {
                Error::InvalidConfig(format!(
                    "failed to parse config `{}`: {err}",
                    path.display()
                ))
            })?
        }
        Err(err) if err.kind() == ErrorKind::NotFound => toml::Table::new(),
        Err(err) => {
            return Err(Error::InvalidConfig(format!(
                "failed to read config `{}`: {err}",
                path.display()
            )));
        }
    };

    table.insert(
        "schema_version".to_string(),
        toml::Value::Integer(i64::from(SCHEMA_VERSION)),
    );

    let mut backend_table = toml::Table::new();
    backend_table.insert("kind".to_string(), toml::Value::String(kind));
    if let Some(exe) = executable {
        backend_table.insert("executable".to_string(), toml::Value::String(exe));
    }
    for (key, value) in &backend.extra {
        backend_table.insert(key.clone(), value.clone());
    }
    table.insert("backend".to_string(), toml::Value::Table(backend_table));

    let serialized = toml::to_string_pretty(&table).map_err(|err| {
        Error::InvalidConfig(format!(
            "failed to serialize config `{}`: {err}",
            path.display()
        ))
    })?;
    let loaded = parse_config_str(path, &serialized)?;

    let (tmp_path, mut tmp_file) = create_unique_temp_file(parent, file_name)?;
    let write_result = (|| -> std::io::Result<()> {
        tmp_file.write_all(serialized.as_bytes())?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::Io(err));
    }

    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(loaded)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "operettui-config-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn missing_file_returns_defaults_with_exists_false() {
        let dir = temp_dir("missing");
        let path = dir.join("config.toml");
        let loaded = load_config(&path).expect("missing file defaults");
        assert!(!loaded.exists);
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        assert_eq!(loaded.backend.kind, DEFAULT_BACKEND_KIND);
        assert_eq!(loaded.backend.executable, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_malformed_and_wrong_schema_version() {
        let path = Path::new("/tmp/config.toml");
        assert!(parse_config_str(path, "not valid = [toml").is_err());
        assert!(parse_config_str(path, "schema_version = 99\n").is_err());
        assert!(parse_config_str(path, "[backend]\nkind = \"openvpn3-linux\"\n").is_err());
        assert!(parse_config_str(path, "schema_version = 1\n[backend]\nkind = \"\"\n").is_err());
    }

    #[test]
    fn write_preserves_unrelated_keys_and_clears_backend_extras() {
        let dir = temp_dir("write");
        let path = dir.join("config.toml");
        fs::write(
            &path,
            "schema_version = 1\n\n[ui]\ntheme = \"dark\"\n\n[backend]\nkind = \"old\"\nold_opt = true\n",
        )
        .expect("seed config");

        let selection = BackendSelectionConfig {
            kind: DEFAULT_BACKEND_KIND.to_string(),
            executable: Some(PathBuf::from("/usr/bin/openvpn3")),
            extra: BTreeMap::new(),
        };
        let loaded = write_backend_selection(&path, &selection).expect("write selection");
        assert!(loaded.exists);
        assert_eq!(loaded.backend.kind, DEFAULT_BACKEND_KIND);
        assert_eq!(
            loaded.backend.executable,
            Some(PathBuf::from("/usr/bin/openvpn3"))
        );
        assert_eq!(loaded.backend.extra, BTreeMap::new());

        let raw = fs::read_to_string(&path).expect("read back");
        assert!(raw.contains("[ui]"));
        assert!(raw.contains("theme = \"dark\""));
        assert!(!raw.contains("old_opt"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_relative_and_bare_executables() {
        let config_dir = Path::new("/home/alice/.config/operettui");
        assert_eq!(
            resolve_executable_path(Path::new("openvpn3"), config_dir),
            PathBuf::from("openvpn3")
        );
        assert_eq!(
            resolve_executable_path(Path::new("./bin/openvpn3"), config_dir),
            PathBuf::from("/home/alice/.config/operettui/bin/openvpn3")
        );
        assert_eq!(
            resolve_executable_path(Path::new("bin/openvpn3"), config_dir),
            PathBuf::from("/home/alice/.config/operettui/bin/openvpn3")
        );
        assert_eq!(
            normalize_cli_executable_for_storage(Path::new("openvpn3"), Path::new("/work"))
                .expect("bare"),
            PathBuf::from("openvpn3")
        );
        assert_eq!(
            normalize_cli_executable_for_storage(Path::new("./bin/vpn"), Path::new("/work"))
                .expect("relative"),
            PathBuf::from("/work/bin/vpn")
        );
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn config_path_from_env_prefers_absolute_xdg() {
        assert_eq!(
            config_path_from_env(
                Some(OsStr::new("/custom/xdg")),
                Some(OsStr::new("/home/alice")),
                None,
                None
            )
            .expect("xdg path"),
            PathBuf::from("/custom/xdg/operettui/config.toml")
        );
        assert_eq!(
            config_path_from_env(
                Some(OsStr::new("relative/xdg")),
                Some(OsStr::new("/home/alice")),
                None,
                None
            )
            .expect("home fallback"),
            PathBuf::from("/home/alice/.config/operettui/config.toml")
        );
    }
}

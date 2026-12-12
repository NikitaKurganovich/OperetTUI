//! Core ports for host filesystem operations used by application logic.
//!
//! Import-modal path expansion/completion/validation goes through this port
//! so core never touches the filesystem or process environment directly.
//! The terminal adapter provides the real implementation; tests use fakes.

use std::fmt::Debug;
use std::path::{Path, PathBuf};

/// One directory entry returned by [`ImportPathPort::list_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDirEntry {
    pub name: String,
    pub is_dir: bool,
    pub extension: Option<String>,
}

/// Filesystem operations required by the import flow.
pub trait ImportPathPort: Send + Sync + Debug {
    /// Returns the user's home directory, if discoverable.
    fn home_dir(&self) -> Option<PathBuf>;

    /// Expands a leading `~` / `~/...` component using [`Self::home_dir`].
    fn expand_tilde(&self, path: &Path) -> PathBuf {
        if let Ok(rest) = path.strip_prefix("~")
            && let Some(home) = self.home_dir().filter(|h| !h.as_os_str().is_empty())
        {
            if rest.as_os_str().is_empty() {
                return home;
            }
            return home.join(rest);
        }
        path.to_path_buf()
    }

    /// Lists a directory's entries (names only; filtering is core logic).
    ///
    /// # Errors
    /// Returns a display-ready message when the directory cannot be read.
    fn list_dir(&self, dir: &Path) -> Result<Vec<PortDirEntry>, String>;

    /// Returns true when `path` is an existing directory.
    fn path_is_dir(&self, path: &Path) -> bool;

    /// Validates that `path` is an existing, readable regular file.
    ///
    /// # Errors
    /// Returns a display-ready message describing the failure.
    fn validate_import_file(&self, path: &Path) -> Result<(), String>;
}

/// No-op port used by `App::new()`: no home, no listings, nothing validates.
///
/// Production wiring uses the terminal adapter's real implementation via
/// `App::with_import_paths`.
#[derive(Debug, Default)]
pub struct NullImportPaths;

impl ImportPathPort for NullImportPaths {
    fn home_dir(&self) -> Option<PathBuf> {
        None
    }

    fn list_dir(&self, _dir: &Path) -> Result<Vec<PortDirEntry>, String> {
        Ok(Vec::new())
    }

    fn path_is_dir(&self, _path: &Path) -> bool {
        false
    }

    fn validate_import_file(&self, path: &Path) -> Result<(), String> {
        Err(format!("File not found: {}", path.display()))
    }
}

//! Filesystem interface for the TUI import flow.
//!
//! Import-modal path resolution/completion/validation goes through this port
//! so the TUI state machine stays independent of native path handling.

use std::fmt::Debug;
use std::path::{Path, PathBuf};

use operettui_core::domain::SelectionIdentity;

/// Filesystem operations required by the import flow.
pub trait ImportPathPort: Send + Sync + Debug {
    /// Returns the user's home directory, if discoverable.
    fn home_dir(&self) -> Option<PathBuf>;

    /// Resolves user input such as a leading `~` using host path rules.
    fn resolve_path(&self, path: &Path) -> PathBuf {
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

    /// Completes native path input into full display paths.
    ///
    /// Returned candidates are sorted and filtered by the application. The
    /// implementation owns separator, drive, UNC, and home-directory rules.
    ///
    /// # Errors
    /// Returns a display-ready message when the directory cannot be read.
    fn complete_path(&self, input: &str) -> Result<Vec<String>, String>;

    /// Returns true when `path` is an existing directory.
    fn path_is_dir(&self, path: &Path) -> bool;

    /// Validates that `path` is an existing, readable regular file.
    ///
    /// # Errors
    /// Returns a display-ready message describing the failure.
    fn validate_import_file(&self, path: &Path) -> Result<(), String>;
}

/// No-op port used by `App::new()`: no home, no completions, nothing validates.
///
/// Production wiring uses the terminal adapter's real implementation via
/// `App::with_import_paths`.
#[derive(Debug, Default)]
pub struct NullImportPaths;

impl ImportPathPort for NullImportPaths {
    fn home_dir(&self) -> Option<PathBuf> {
        None
    }

    fn complete_path(&self, _input: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn path_is_dir(&self, _path: &Path) -> bool {
        false
    }

    fn validate_import_file(&self, path: &Path) -> Result<(), String> {
        Err(format!("File not found: {}", path.display()))
    }
}

/// Result of checking whether the persistent active backend selection matches startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionStatus {
    Unchanged,
    Changed {
        expected: SelectionIdentity,
        actual: SelectionIdentity,
        backend_kind: String,
    },
    Invalid {
        message: String,
    },
}

/// Port allowing the TUI runner to detect external backend configuration changes.
pub trait SelectionWatcherPort: Send + Sync {
    fn check_selection(&self, startup_identity: &SelectionIdentity) -> SelectionStatus;
}

/// Default watcher that assumes the selection never changes externally.
#[derive(Debug, Default)]
pub struct StaticSelectionWatcher;

impl SelectionWatcherPort for StaticSelectionWatcher {
    fn check_selection(&self, _startup_identity: &SelectionIdentity) -> SelectionStatus {
        SelectionStatus::Unchanged
    }
}

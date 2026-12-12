//! Real filesystem implementation of core's [`ImportPathPort`].

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use operettui_core::ports::{ImportPathPort, PortDirEntry};

/// `ImportPathPort` backed by the local filesystem and the user's home directory.
#[derive(Debug, Default)]
pub struct LocalImportPaths;

impl ImportPathPort for LocalImportPaths {
    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
    }

    fn list_dir(&self, dir: &Path) -> Result<Vec<PortDirEntry>, String> {
        let read_dir = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
        let mut entries = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
            entries.push(PortDirEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: path.is_dir(),
                extension: path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(str::to_string),
            });
        }
        Ok(entries)
    }

    fn path_is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn validate_import_file(&self, path: &Path) -> Result<(), String> {
        let meta = std::fs::metadata(path).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                format!("File not found: {}", path.display())
            } else {
                format!("Cannot access file: {err}")
            }
        })?;
        if !meta.is_file() {
            return Err(format!("Path is not a regular file: {}", path.display()));
        }
        std::fs::File::open(path).map_err(|err| format!("File is not readable: {err}"))?;
        Ok(())
    }
}

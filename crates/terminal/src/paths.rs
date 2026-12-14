//! Real filesystem implementation of core's [`ImportPathPort`].

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use operettui_core::ports::ImportPathPort;

/// `ImportPathPort` backed by the local filesystem and the user's home directory.
#[derive(Debug, Default)]
pub struct LocalImportPaths;

#[derive(Debug, PartialEq, Eq)]
struct CompletionLocation {
    search_dir: PathBuf,
    file_prefix: String,
    display_dir_prefix: String,
}

fn is_separator(ch: char, windows: bool) -> bool {
    ch == '/' || (windows && ch == '\\')
}

fn split_completion_location(raw: &str, windows: bool) -> CompletionLocation {
    if raw.is_empty() {
        return CompletionLocation {
            search_dir: PathBuf::from("."),
            file_prefix: String::new(),
            display_dir_prefix: String::new(),
        };
    }
    if raw.ends_with(|ch| is_separator(ch, windows)) {
        return CompletionLocation {
            search_dir: PathBuf::from(raw),
            file_prefix: String::new(),
            display_dir_prefix: raw.to_string(),
        };
    }
    if let Some(index) = raw.rfind(|ch| is_separator(ch, windows)) {
        let dir_part = &raw[..index];
        let separator = &raw[index..=index];
        let name_part = &raw[index + separator.len()..];
        if dir_part.is_empty() {
            return CompletionLocation {
                search_dir: PathBuf::from(separator),
                file_prefix: name_part.to_string(),
                display_dir_prefix: separator.to_string(),
            };
        }
        // `C:/foo` and `C:\foo` are drive-rooted, not drive-relative `C:foo`.
        let search_dir = if windows && dir_part.ends_with(':') {
            PathBuf::from(format!("{dir_part}{separator}"))
        } else {
            PathBuf::from(dir_part)
        };
        return CompletionLocation {
            search_dir,
            file_prefix: name_part.to_string(),
            display_dir_prefix: format!("{dir_part}{separator}"),
        };
    }
    CompletionLocation {
        search_dir: PathBuf::from("."),
        file_prefix: raw.to_string(),
        display_dir_prefix: String::new(),
    }
}

fn completion_location(
    raw: &str,
    home_dir: Option<PathBuf>,
    windows: bool,
) -> Result<CompletionLocation, String> {
    let tilde_separator = raw.chars().nth(1).filter(|_| {
        raw.starts_with('~')
            && raw
                .chars()
                .nth(1)
                .is_some_and(|ch| is_separator(ch, windows))
    });
    if let Some(separator) = tilde_separator {
        let Some(home_dir) = home_dir.filter(|home| !home.as_os_str().is_empty()) else {
            return Err("HOME is not set".to_string());
        };
        let after_tilde = &raw[2..];
        if after_tilde.is_empty() {
            return Ok(CompletionLocation {
                search_dir: home_dir,
                file_prefix: String::new(),
                display_dir_prefix: format!("~{separator}"),
            });
        }
        let location = split_completion_location(after_tilde, windows);
        return Ok(CompletionLocation {
            search_dir: home_dir.join(location.search_dir),
            file_prefix: location.file_prefix,
            display_dir_prefix: format!("~{separator}{}", location.display_dir_prefix),
        });
    }
    Ok(split_completion_location(raw, windows))
}

impl ImportPathPort for LocalImportPaths {
    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
    }

    fn complete_path(&self, input: &str) -> Result<Vec<String>, String> {
        if input == "~" {
            return Ok(vec!["~/".to_string()]);
        }
        let windows = cfg!(windows);
        let location = completion_location(input, self.home_dir(), windows)?;
        let read_dir = std::fs::read_dir(&location.search_dir)
            .map_err(|err| format!("Cannot read {}: {err}", location.search_dir.display()))?;
        let mut matches = Vec::new();
        for entry in read_dir.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                // Non-Unicode names cannot be represented faithfully by the text input.
                continue;
            };
            if name.starts_with('.') && !location.file_prefix.starts_with('.') {
                continue;
            }
            if !name.starts_with(&location.file_prefix) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                let separator = location
                    .display_dir_prefix
                    .chars()
                    .last()
                    .filter(|&ch| is_separator(ch, windows))
                    .unwrap_or(if windows { '\\' } else { '/' });
                matches.push(format!("{}{name}{separator}", location.display_dir_prefix));
            } else if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("ovpn") || ext.eq_ignore_ascii_case("conf")
                })
            {
                matches.push(format!("{}{name}", location.display_dir_prefix));
            }
        }
        Ok(matches)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_backslash_completion_uses_its_parent_directory() {
        assert_eq!(
            completion_location(r"C:\VPN\off", None, true).expect("location"),
            CompletionLocation {
                search_dir: PathBuf::from(r"C:\VPN"),
                file_prefix: "off".to_string(),
                display_dir_prefix: r"C:\VPN\".to_string(),
            }
        );
    }

    #[test]
    fn windows_drive_root_is_not_drive_relative() {
        for (input, root, prefix) in [("C:/off", "C:/", "C:/"), (r"C:\off", r"C:\", r"C:\")] {
            assert_eq!(
                completion_location(input, None, true).expect("location"),
                CompletionLocation {
                    search_dir: PathBuf::from(root),
                    file_prefix: "off".to_string(),
                    display_dir_prefix: prefix.to_string(),
                }
            );
        }
    }

    #[test]
    fn windows_unc_completion_preserves_share_and_separator() {
        assert_eq!(
            completion_location(r"\\server\share\VPN\off", None, true).expect("location"),
            CompletionLocation {
                search_dir: PathBuf::from(r"\\server\share\VPN"),
                file_prefix: "off".to_string(),
                display_dir_prefix: r"\\server\share\VPN\".to_string(),
            }
        );
        assert_eq!(
            completion_location(r"\\server\share\VPN\", None, true).expect("location"),
            CompletionLocation {
                search_dir: PathBuf::from(r"\\server\share\VPN\"),
                file_prefix: String::new(),
                display_dir_prefix: r"\\server\share\VPN\".to_string(),
            }
        );
    }
}

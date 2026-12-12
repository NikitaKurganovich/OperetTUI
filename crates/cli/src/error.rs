//! CLI, update, and output-presentation errors.

use thiserror::Error;

/// Errors produced by CLI argument resolution, updates, and output encoding.
#[derive(Debug, Error)]
pub enum Error {
    /// Neutral backend/application error propagated from core.
    #[error(transparent)]
    Core(#[from] operettui_core::error::Error),

    /// An executable required by a CLI operation could not be found.
    /// The legacy wording is retained for output compatibility.
    #[error("openvpn3 binary not found: `{binary}`")]
    BinaryNotFound { binary: String },

    /// A Git or installer subprocess exited unsuccessfully.
    #[error("command `{command}` failed (exit {}): {message}", code.map_or_else(|| "signal".to_string(), |c| c.to_string()))]
    CommandFailed {
        command: String,
        code: Option<i32>,
        message: String,
    },

    /// A Git or installer subprocess exceeded its timeout.
    #[error("command `{command}` timed out after {timeout_secs}s")]
    CommandTimeout { command: String, timeout_secs: u64 },

    /// Requested configuration, session, or update target was not found.
    #[error("{kind} not found: `{target}`")]
    TargetNotFound { kind: String, target: String },

    /// A configuration or session target matched multiple items.
    #[error("ambiguous {kind} `{target}` matched {matches} items; pass the full D-Bus path")]
    AmbiguousTarget {
        kind: String,
        target: String,
        matches: usize,
    },

    /// User-provided CLI input failed validation.
    #[error("{0}")]
    InvalidInput(String),

    /// Public JSON output could not be serialized.
    #[error("failed to serialize {context}: {message}")]
    OutputSerialization { context: String, message: String },

    /// Underlying CLI/update I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for CLI operations.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn preserves_legacy_target_and_binary_error_messages() {
        assert_eq!(
            Error::BinaryNotFound {
                binary: "/missing/git".to_string(),
            }
            .to_string(),
            "openvpn3 binary not found: `/missing/git`"
        );
        assert_eq!(
            Error::AmbiguousTarget {
                kind: "config".to_string(),
                target: "Office".to_string(),
                matches: 2,
            }
            .to_string(),
            "ambiguous config `Office` matched 2 items; pass the full D-Bus path"
        );
    }
}

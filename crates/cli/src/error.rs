//! CLI, update, and output-presentation errors.

use thiserror::Error;

/// Errors produced by CLI argument resolution, updates, and output encoding.
#[derive(Debug, Error)]
pub enum Error {
    /// Neutral backend/application error propagated from core.
    #[error(transparent)]
    Core(#[from] operettui_core::error::Error),

    /// An executable required by an update could not be found.
    #[error("required executable not found: `{binary}`")]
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

    /// A remote ref or installer script needed by an update was not found.
    #[error("{kind} not found: `{target}`")]
    UpdateTargetNotFound { kind: &'static str, target: String },

    /// User-provided CLI input failed validation.
    #[error("{0}")]
    InvalidInput(String),

    /// Persistent configuration file is unreadable, malformed, or unsupported.
    #[error("{0}")]
    InvalidConfig(String),

    /// A removed legacy per-invocation override flag or environment variable was provided.
    #[error("{0}")]
    LegacyOverride(String),

    /// Public JSON output could not be serialized.
    #[error("failed to serialize {context}: {message}")]
    OutputSerialization { context: String, message: String },

    /// Underlying CLI/update I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Returns a stable machine-readable error code for JSON envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Core(operettui_core::error::Error::StaleSelection { .. }) => "stale_selection",
            Self::Core(operettui_core::error::Error::BackendUnavailable { .. }) => {
                "backend_unavailable"
            }
            Self::Core(operettui_core::error::Error::UnsupportedOperation { .. }) => {
                "unsupported_operation"
            }
            Self::Core(operettui_core::error::Error::BackendFailure { .. }) => "backend_failure",
            Self::Core(operettui_core::error::Error::Parse { .. }) => "parse_error",
            Self::Core(operettui_core::error::Error::TargetNotFound { .. }) => "target_not_found",
            Self::Core(operettui_core::error::Error::AmbiguousTarget { .. }) => "ambiguous_target",
            Self::Core(operettui_core::error::Error::InvalidInput(_)) | Self::InvalidInput(_) => {
                "invalid_input"
            }
            Self::InvalidConfig(_) => "invalid_config",
            Self::LegacyOverride(_) => "legacy_override",
            Self::BinaryNotFound { .. } => "binary_not_found",
            Self::CommandFailed { .. } => "command_failed",
            Self::CommandTimeout { .. } => "command_timeout",
            Self::UpdateTargetNotFound { .. } => "update_target_not_found",
            Self::OutputSerialization { .. } => "output_serialization",
            Self::Io(_) => "io_error",
        }
    }
}

/// Convenience result alias for CLI operations.
pub type Result<T> = std::result::Result<T, Error>;

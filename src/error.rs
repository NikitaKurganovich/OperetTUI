use thiserror::Error;

/// Unified error type for backend, config, CLI, update, and TUI operations.
#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    BackendUnavailable(String),

    #[error("operation `{0}` is not supported by this backend")]
    UnsupportedOperation(String),

    #[error("{0}")]
    BackendFailure(String),

    #[error("failed to parse {context}: {message}")]
    Parse { context: String, message: String },

    #[error("{kind} not found: `{target}`")]
    TargetNotFound { kind: &'static str, target: String },

    #[error("ambiguous {kind} `{target}` matched {matches} items; pass the full ID")]
    AmbiguousTarget {
        kind: &'static str,
        target: String,
        matches: usize,
    },

    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    InvalidConfig(String),

    #[error("{0}")]
    LegacyOverride(String),

    #[error(
        "active backend selection changed (expected `{expected}`, actual `{actual}`); refresh status and retry"
    )]
    StaleSelection { expected: String, actual: String },

    #[error("required executable not found: `{binary}`")]
    BinaryNotFound { binary: String },

    #[error("command `{command}` failed (exit {}): {message}", code.map_or_else(|| "signal".to_string(), |c| c.to_string()))]
    CommandFailed {
        command: String,
        code: Option<i32>,
        message: String,
    },

    #[error("command `{command}` timed out after {timeout_secs}s")]
    CommandTimeout { command: String, timeout_secs: u64 },

    #[error("{kind} not found: `{target}`")]
    UpdateTargetNotFound { kind: &'static str, target: String },

    #[error("failed to serialize {context}: {message}")]
    OutputSerialization { context: String, message: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Stable machine-readable error code for JSON envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::StaleSelection { .. } => "stale_selection",
            Self::BackendUnavailable(_) => "backend_unavailable",
            Self::UnsupportedOperation(_) => "unsupported_operation",
            Self::BackendFailure(_) => "backend_failure",
            Self::Parse { .. } => "parse_error",
            Self::TargetNotFound { .. } => "target_not_found",
            Self::AmbiguousTarget { .. } => "ambiguous_target",
            Self::InvalidInput(_) => "invalid_input",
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

pub type Result<T> = std::result::Result<T, Error>;

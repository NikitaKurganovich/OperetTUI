use thiserror::Error;

/// Platform-neutral errors crossing core application and backend-port boundaries.
///
/// Process exit codes, executable lookup, and transport details stay in
/// adapters; they map into these categories at the port seam.
#[derive(Debug, Error)]
pub enum Error {
    /// The selected backend cannot currently be used.
    #[error("{message}")]
    BackendUnavailable { message: String },

    /// The selected backend does not support the requested operation.
    #[error("operation `{operation}` is not supported by this backend")]
    UnsupportedOperation { operation: String },

    /// The backend failed to complete an operation.
    #[error("{message}")]
    BackendFailure { message: String },

    /// Failed to parse structured or text output returned by a backend.
    #[error("failed to parse {context}: {message}")]
    Parse { context: String, message: String },

    /// No configuration or session matched the requested target.
    #[error("{kind} not found: `{target}`")]
    TargetNotFound { kind: &'static str, target: String },

    /// A configuration or session alias matched more than one candidate.
    #[error("ambiguous {kind} `{target}` matched {matches} items; pass the full ID")]
    AmbiguousTarget {
        kind: &'static str,
        target: String,
        matches: usize,
    },

    /// User-provided input, path, or argument failed validation.
    #[error("{0}")]
    InvalidInput(String),

    /// The active backend selection changed since the caller's status snapshot.
    #[error(
        "active backend selection changed (expected `{expected}`, actual `{actual}`); refresh status and retry"
    )]
    StaleSelection { expected: String, actual: String },
}

/// Convenience result alias using [`enum@Error`].
pub type Result<T> = std::result::Result<T, Error>;

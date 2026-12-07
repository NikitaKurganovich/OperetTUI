use thiserror::Error;

/// Application and backend error type for `OperetTUI`.
#[derive(Debug, Error)]
pub enum Error {
    /// The configured `openvpn3` executable could not be found on `PATH` or at the given path.
    #[error("openvpn3 binary not found: `{binary}`")]
    BinaryNotFound { binary: String },

    /// An `openvpn3` subprocess exited with a non-zero status code.
    #[error("command `{command}` failed (exit {}): {message}", code.map_or_else(|| "signal".to_string(), |c| c.to_string()))]
    CommandFailed {
        command: String,
        code: Option<i32>,
        message: String,
    },

    /// An `openvpn3` subprocess did not complete within the configured timeout.
    #[error("command `{command}` timed out after {timeout_secs}s")]
    CommandTimeout { command: String, timeout_secs: u64 },

    /// Failed to parse structured or text output returned by `openvpn3`.
    #[error("failed to parse {context}: {message}")]
    Parse { context: String, message: String },

    /// Requested configuration or session target was not found.
    #[error("{kind} not found: `{target}`")]
    TargetNotFound { kind: String, target: String },

    /// Requested configuration or session target matched multiple items.
    #[error("ambiguous {kind} `{target}` matched {matches} items; pass the full D-Bus path")]
    AmbiguousTarget {
        kind: String,
        target: String,
        matches: usize,
    },

    /// User-provided input, path, or argument failed validation.
    #[error("{0}")]
    InvalidInput(String),

    /// Underlying I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

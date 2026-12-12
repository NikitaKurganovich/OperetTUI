//! Linux process errors, mapped to neutral core errors at the backend seam.

use thiserror::Error;

/// Errors specific to invoking the `openvpn3` executable.
#[derive(Debug, Error)]
pub enum Error {
    /// The configured `openvpn3` executable could not be found.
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

    /// Process or task I/O failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Result alias for Linux process operations.
pub type Result<T> = std::result::Result<T, Error>;

impl From<Error> for operettui_core::error::Error {
    fn from(err: Error) -> Self {
        let message = err.to_string();
        match err {
            Error::BinaryNotFound { .. } => Self::BackendUnavailable { message },
            Error::CommandFailed { .. } | Error::CommandTimeout { .. } | Error::Io(_) => {
                Self::BackendFailure { message }
            }
        }
    }
}

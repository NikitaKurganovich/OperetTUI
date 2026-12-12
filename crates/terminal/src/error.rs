//! Terminal runner errors.

use thiserror::Error;

/// Errors produced while running the interactive terminal adapter.
#[derive(Debug, Error)]
pub enum Error {
    /// Core application/backend error.
    #[error(transparent)]
    Core(#[from] operettui_core::error::Error),

    /// Terminal, signal, or event-stream I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for terminal operations.
pub type Result<T> = std::result::Result<T, Error>;

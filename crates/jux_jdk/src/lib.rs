//! Local JDK discovery, resolution and verified installation.

use std::{io, path::Path};

mod index;
mod install;
mod manager;
mod spec;

pub use index::{FixedRegionDetector, JdkRelease, RegionDetector, SystemRegionDetector};
pub use manager::{GlobalConfig, InstalledJdk, JdkManager};
pub use spec::ToolchainRequest;

/// Errors encountered while managing JDKs.
#[derive(Debug, thiserror::Error)]
pub enum JdkError {
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// An HTTP operation failed.
    #[error("{0}")]
    Http(#[from] reqwest::Error),
    /// JSON was invalid.
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    /// TOML was invalid.
    #[error("{0}")]
    Toml(#[from] toml::de::Error),
    /// TOML serialization failed.
    #[error("{0}")]
    TomlWrite(#[from] toml::ser::Error),
    /// ZIP archive was invalid.
    #[error("{0}")]
    Zip(#[from] zip::result::ZipError),
    /// The supplied request or data was invalid.
    #[error("{0}")]
    Invalid(String),
    /// No matching JDK is available.
    #[error("no matching JDK: {0}")]
    NotFound(String),
    /// Downloaded data did not match its trusted digest.
    #[error("JDK archive checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// Expected SHA-256 digest.
        expected: String,
        /// Actual SHA-256 digest.
        actual: String,
    },
}

/// Result of a JDK operation.
pub type Result<T, E = JdkError> = std::result::Result<T, E>;

/// Attaches the failing path to an I/O error while retaining the OS error as its source.
pub(crate) fn io_error(action: &'static str, path: &Path, source: io::Error) -> JdkError {
    JdkError::Io(jux_cache::io_error_with_path(action, path, source))
}

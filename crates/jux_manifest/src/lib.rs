//! Declarative project manifests, workspace graphs, lockfiles and script metadata.

mod lockfile;
mod manifest;
mod script;
mod workspace;

pub use lockfile::{LockArtifact, LockModule, LockPackage, Lockfile};
pub use manifest::{
    Compile, Dependency, Manifest, Package, Repository, RepositoryUrlError, ResolutionProfile,
    Sources, Task, Test, Toolchain, Workspace, has_project_or_workspace_manifest,
    repository_transport_allowed, validate_repository_url,
};
pub use script::ScriptHeader;
pub use workspace::{LoadedWorkspace, WorkspaceModule};

use std::path::PathBuf;

/// A manifest, workspace, script, or lockfile could not be loaded.
#[derive(Debug, thiserror::Error)]
#[error("{path}: {message}")]
pub struct ManifestError {
    /// Path of the input, or a descriptive synthetic path for in-memory input.
    pub path: PathBuf,
    /// Diagnostic including the offending key when available.
    pub message: String,
}

impl ManifestError {
    pub(crate) fn new(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

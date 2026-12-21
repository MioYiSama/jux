//! Maven dependency resolution and deterministic, offline lock restoration.

mod graph;
mod pubgrub_solver;
mod solver;
mod sources;
mod tree;

pub use graph::{
    ResolvedEntry, ResolvedGraph, RestoreSession, restore_locked_module,
    restore_locked_module_for_target,
};
pub use jux_manifest::ResolutionProfile;
pub use solver::{
    Dependency, ModuleRequest, Resolution, configured_repositories, ensure_locked_artifacts,
    resolve_execution, resolve_module, resolve_workspace, resolve_workspace_offline,
};
pub use sources::cached_sources;
pub use tree::{DependencyTreeNode, TreeScope, locked_dependency_tree};

/// A dependency resolution or locked-artifact failure.
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    /// Repository metadata or artifact retrieval failed.
    #[error(transparent)]
    Maven(#[from] jux_maven::MavenError),
    /// A locked artifact is missing, corrupt, or cannot be read.
    #[error("cannot access locked artifact: {0}")]
    Io(#[from] std::io::Error),
    /// The input or lockfile cannot be resolved.
    #[error("{0}")]
    Invalid(String),
}

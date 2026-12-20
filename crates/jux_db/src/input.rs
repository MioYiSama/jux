//! Value inputs shared by CLI and editor adapters.

use std::{path::PathBuf, sync::Arc};

use jux_base::{Digest, FileId};

pub use jux_base::{CompilationView, SourceVisibility};

/// A source input. Changing text does not invalidate readers of its path or view.
#[salsa::input(debug)]
pub struct SourceFile {
    /// Stable VFS identity.
    #[returns(copy)]
    pub file_id: FileId,
    /// Compiler view for this source root.
    #[returns(copy)]
    pub view: CompilationViewInput,
    /// Real or overlay path.
    pub path: PathBuf,
    /// UTF-8 text shared with the VFS.
    pub text: Arc<str>,
    /// Content address calculated by the VFS.
    #[returns(copy)]
    pub content_digest: Digest,
    /// Hierarchical configuration in parent-to-child order.
    #[returns(deref)]
    pub lombok_config: String,
}

/// Dependency edges and sources can change independently of compiler settings.
#[salsa::input(debug)]
pub struct CompilationViewInput {
    /// Immutable compiler settings for this revision.
    pub config: CompilationView,
    /// Sources in this view.
    pub files: Vec<SourceFile>,
    /// Visible sibling compilation views, in search order.
    pub dependencies: Vec<CompilationViewInput>,
}

/// The complete ordered module graph of a workspace.
#[salsa::input(debug)]
pub struct WorkspaceGraphInput {
    /// Compilation views in project discovery order.
    pub modules: Vec<CompilationViewInput>,
}

/// Physical format independent of the chosen API or multi-release view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhysicalArchiveKind {
    /// Class-path or module-path archive.
    Jar,
    /// Host platform image.
    Jimage,
    /// Signature ZIP for past releases.
    CtSym,
    /// Exploded class directory.
    Directory,
}

/// Content identity of a physical container, independent of its consumers.
#[salsa::input(debug)]
pub struct PhysicalArchiveInput {
    /// Hash of the indexed snapshot.
    #[returns(copy)]
    pub archive_id: Digest,
    /// Container format.
    #[returns(copy)]
    pub kind: PhysicalArchiveKind,
    /// Local storage path.
    pub path: PathBuf,
    /// Original filename used to derive automatic module names.
    #[returns(deref)]
    pub logical_filename: String,
}

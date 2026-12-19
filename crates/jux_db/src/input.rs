//! Value inputs shared by CLI and editor adapters.

use std::{path::PathBuf, sync::Arc};

use jux_base::{Digest, FileId, PlatformApiMode, ReleaseTarget, SpecChannel};

/// Source dependency traversal used for name lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SourceVisibility {
    /// Follow dependency edges transitively.
    #[default]
    Transitive,
    /// Use only the explicitly listed dependency views.
    Direct,
}

/// Ordered, local-only compiler inputs for one build module. Search paths are
/// deliberately not sets: an earlier class shadows later classes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompilationView {
    /// Build-system module identifier.
    pub module_id: String,
    /// Effective classfile release (also selects multi-release JAR entries).
    pub release: ReleaseTarget,
    /// Java language feature level.
    pub source_level: ReleaseTarget,
    /// Explicit compiler switches (for example lint selection and preview features).
    pub compiler_options: Vec<String>,
    /// Stable or isolated experimental specification channel.
    pub spec_channel: SpecChannel,
    /// Resolved local toolchain, if present.
    pub jdk_home: Option<PathBuf>,
    /// Feature version of the local toolchain.
    pub host_release: Option<ReleaseTarget>,
    /// Historical, current, or source/target-only API surface.
    pub mode: PlatformApiMode,
    /// Explicit roots in addition to the default system modules.
    pub extra_add_modules: Vec<String>,
    /// Classpath directories and archives.
    pub classpath: Vec<PathBuf>,
    /// Named modules and automatic modules.
    pub modulepath: Vec<PathBuf>,
    /// Upgrade modules shadow the host platform.
    pub upgrade_modulepath: Vec<PathBuf>,
    /// Annotation processor lookup paths, never executable by analysis.
    pub processor_path: Vec<PathBuf>,
    /// Lombok is available on a compilation or processor path.
    pub lombok: bool,
    /// Unknown external names are hard errors in a complete compilation view.
    pub complete: bool,
    /// Ordered source dependencies identified by build module name.
    pub dependencies: Vec<String>,
    /// How source dependencies are traversed during name lookup.
    pub source_visibility: SourceVisibility,
    /// Module-wide default for unannotated reference types.
    pub null_marked: bool,
}

impl Default for CompilationView {
    fn default() -> Self {
        Self {
            module_id: String::new(),
            release: ReleaseTarget::JAVA_25,
            source_level: ReleaseTarget::JAVA_25,
            compiler_options: Vec::new(),
            spec_channel: SpecChannel::Stable,
            jdk_home: None,
            host_release: None,
            mode: PlatformApiMode::CurrentRelease(ReleaseTarget::JAVA_25),
            extra_add_modules: Vec::new(),
            classpath: Vec::new(),
            modulepath: Vec::new(),
            upgrade_modulepath: Vec::new(),
            processor_path: Vec::new(),
            lombok: false,
            complete: false,
            dependencies: Vec::new(),
            source_visibility: SourceVisibility::Transitive,
            null_marked: false,
        }
    }
}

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

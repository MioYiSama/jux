//! Plain compiler-view value inputs shared across toolchain layers.

use std::path::PathBuf;

use crate::{PlatformApiMode, ReleaseTarget, SpecChannel};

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

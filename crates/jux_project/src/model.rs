//! Serializable project model and validation for schema versions zero and one.

use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use jux_base::{ReleaseTarget, Sha256Digest};
use serde::{Deserialize, Serialize};

/// The legacy project model schema version.
pub const SCHEMA_VERSION_V0: u32 = 0;

/// The frozen v1 project model schema version.
pub const SCHEMA_VERSION_V1: u32 = 1;

/// Reserved `module_id` for class directories with no workspace module owner.
///
/// Exporters emit this sentinel for class directories that cannot be mapped to a workspace
/// module and record a completeness gap alongside it; standalone `--classpath` explanations
/// use the same value. It is not a real module and must match exactly (`#test` suffixes are
/// not allowed).
pub const UNOWNED_CLASS_DIRECTORY_MODULE_ID: &str = "standalone";

/// Errors reading or discovering a project model.
#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// Project JSON could not be decoded.
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    /// The model has an invalid reference or version.
    #[error("invalid project model: {0}")]
    InvalidModel(String),
    /// A build descriptor is malformed.
    #[error("invalid build descriptor: {0}")]
    Xml(String),
    /// A selected JDK could not be resolved.
    #[error("{0}")]
    Jdk(#[from] jux_jdk::JdkError),
}

/// A workspace's ordered compilation view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectModel {
    /// Schema version, currently zero.
    pub schema_version: u32,
    /// Workspace directory.
    pub workspace_root: PathBuf,
    /// Source build system.
    pub build_system: BuildSystemKind,
    /// Known omissions from this view.
    pub completeness: ModelCompleteness,
    /// Named toolchains referenced by modules.
    pub jdks: IndexMap<String, JdkDescriptor>,
    /// Workspace modules in discovery order.
    pub modules: Vec<ModuleModel>,
}

impl ProjectModel {
    /// Decodes and validates a version-zero or version-one JSON model.
    ///
    /// # Errors
    /// Returns an error for malformed JSON, an unsupported version, or an invalid JDK reference.
    pub fn from_json_str(json: &str) -> Result<Self, ProjectError> {
        #[derive(Deserialize)]
        struct Version {
            schema_version: u32,
        }
        let version: Version = serde_json::from_str(json)?;
        if !matches!(
            version.schema_version,
            SCHEMA_VERSION_V0 | SCHEMA_VERSION_V1
        ) {
            return Err(ProjectError::InvalidModel(format!(
                "unsupported schema_version {} (expected {SCHEMA_VERSION_V0} or {SCHEMA_VERSION_V1})",
                version.schema_version
            )));
        }
        let model: Self = serde_json::from_str(json)?;
        model.validate()?;
        Ok(model)
    }

    /// Serializes this model as a pretty-printed v0 JSON projection.
    ///
    /// # Errors
    /// Returns an error if the projection cannot be serialized.
    pub fn to_json_v0_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.v0_projection())
    }

    /// Writes this model as pretty-printed JSON in the requested protocol version.
    ///
    /// # Errors
    /// Returns an error for an unsupported version, projection failure, or I/O failure.
    pub fn write_json_versioned<W: std::io::Write>(
        &self,
        mut writer: W,
        version: u32,
    ) -> Result<(), ProjectError> {
        match version {
            SCHEMA_VERSION_V0 => {
                serde_json::to_writer_pretty(&mut writer, &self.v0_projection())?;
            }
            SCHEMA_VERSION_V1 => {
                if self.schema_version == SCHEMA_VERSION_V1 {
                    serde_json::to_writer_pretty(&mut writer, self)?;
                } else {
                    let mut projected = self.clone();
                    projected.schema_version = SCHEMA_VERSION_V1;
                    serde_json::to_writer_pretty(&mut writer, &projected)?;
                }
            }
            other => {
                return Err(ProjectError::InvalidModel(format!(
                    "unsupported format version {other}; expected {SCHEMA_VERSION_V0} or {SCHEMA_VERSION_V1}"
                )));
            }
        }
        writer.write_all(b"\n")?;
        Ok(())
    }

    fn v0_projection(&self) -> V0ProjectModel<'_> {
        let native = self.build_system == BuildSystemKind::Jux;
        let modules = self
            .modules
            .iter()
            .map(|module| V0ModuleModel {
                id: &module.id,
                name: &module.name,
                root: &module.root,
                jdk: &module.jdk,
                language_level: V0LanguageLevel {
                    release: module.language_level.release,
                    source: module.language_level.source,
                    target: module.language_level.target,
                    extra_add_modules: &module.language_level.extra_add_modules,
                    boot_classpath: &module.language_level.boot_classpath,
                },
                source_roots: &module.source_roots,
                output_dirs: &module.output_dirs,
                ordered_classpath: &module.ordered_classpath,
                ordered_modulepath: &module.ordered_modulepath,
                ordered_upgrade_modulepath: &module.ordered_upgrade_modulepath,
                ordered_processor_path: &module.ordered_processor_path,
                test_compilation: native
                    .then_some(module.test_compilation.as_ref())
                    .flatten()
                    .map(|test| V0TestCompilation {
                        generated_roots: &test.generated_roots,
                        ordered_classpath: test.ordered_classpath.as_ref(),
                    }),
            })
            .collect();
        V0ProjectModel {
            schema_version: SCHEMA_VERSION_V0,
            workspace_root: &self.workspace_root,
            build_system: self.build_system,
            completeness: &self.completeness,
            jdks: &self.jdks,
            modules,
        }
    }

    fn resolve_path(&self, path: &Path) -> Result<PathBuf, ProjectError> {
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.workspace_root.join(path)
        };
        crate::workspace_layout::normalize_path(&joined).map_err(|error| {
            ProjectError::Io(jux_cache::io_error_with_path(
                "cannot resolve",
                &joined,
                error,
            ))
        })
    }

    fn validate_module_outputs(
        &self,
        entries: &[SearchPathEntry],
        label: &str,
        normalized: bool,
        owner: Option<&str>,
    ) -> Result<(), ProjectError> {
        for entry in entries {
            let SearchPathEntry::ModuleOutput {
                module_id,
                classes_dir,
                ..
            } = entry
            else {
                continue;
            };
            if module_id == UNOWNED_CLASS_DIRECTORY_MODULE_ID {
                continue;
            }
            let (id, is_test) = module_id
                .strip_suffix("#test")
                .map_or((module_id.as_str(), false), |id| (id, true));
            if is_test && owner.is_some_and(|owner| owner == id) {
                return Err(ProjectError::InvalidModel(format!(
                    "self reference in {label}: {module_id:?}"
                )));
            }
            let target = self
                .modules
                .iter()
                .find(|target| target.id == id)
                .ok_or_else(|| {
                    ProjectError::InvalidModel(format!("unknown {label} module {module_id:?}"))
                })?;
            let expected = if is_test {
                &target.output_dirs.test
            } else {
                &target.output_dirs.main
            };
            let matches = if normalized {
                self.resolve_path(classes_dir)? == self.resolve_path(expected)?
            } else {
                classes_dir == expected
            };
            if !matches {
                return Err(ProjectError::InvalidModel(format!(
                    "invalid output directory for {label} module {module_id:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_language_level(level: &LanguageLevel) -> Result<(), ProjectError> {
        for target in [level.release, level.source, level.target]
            .into_iter()
            .flatten()
        {
            if target.feature() < ReleaseTarget::MIN_SUPPORTED.feature() {
                return Err(ProjectError::InvalidModel(format!(
                    "invalid Java release {target}"
                )));
            }
        }
        Ok(())
    }

    /// Reads a model from disk and validates it.
    ///
    /// # Errors
    /// Returns an error if reading or validation fails.
    pub fn read(path: &Path) -> Result<Self, ProjectError> {
        let text = fs::read_to_string(path).map_err(|error| {
            ProjectError::Io(jux_cache::io_error_with_path("cannot read", path, error))
        })?;
        Self::from_json_str(&text)
    }

    /// Checks the schema version and module toolchain references.
    ///
    /// # Errors
    /// Returns an error if the schema or a module reference is invalid.
    #[expect(
        clippy::too_many_lines,
        reason = "v0 and v1 validation stay together so every version difference is visible"
    )]
    pub fn validate(&self) -> Result<(), ProjectError> {
        if !matches!(self.schema_version, SCHEMA_VERSION_V0 | SCHEMA_VERSION_V1) {
            return Err(ProjectError::InvalidModel(format!(
                "unsupported schema_version {} (expected {SCHEMA_VERSION_V0} or {SCHEMA_VERSION_V1})",
                self.schema_version
            )));
        }
        let v1 = self.schema_version == SCHEMA_VERSION_V1;
        for (name, jdk) in &self.jdks {
            if jdk
                .feature
                .is_some_and(|target| target.feature() < ReleaseTarget::MIN_SUPPORTED.feature())
            {
                return Err(ProjectError::InvalidModel(format!(
                    "invalid Java feature for JDK {name:?}"
                )));
            }
        }
        for module in &self.modules {
            validate_module_paths(self, module)?;
            if module.id.ends_with("#test") {
                return Err(ProjectError::InvalidModel(format!(
                    "module id {:?} uses the reserved #test suffix",
                    module.id
                )));
            }
            if let Some(test) = &module.test_compilation {
                for root in &test.generated_roots {
                    let normalized = self.resolve_path(root)?;
                    let mut matched = false;
                    for source in &module.source_roots {
                        if source.kind == SourceRootKind::Generated
                            && self.resolve_path(&source.path)? == normalized
                        {
                            matched = true;
                            break;
                        }
                    }
                    if !matched {
                        return Err(ProjectError::InvalidModel(format!(
                            "module {:?} references unknown generated test root {}",
                            module.id,
                            root.display()
                        )));
                    }
                }
                if let Some(level) = &test.language_level {
                    Self::validate_language_level(level)?;
                }
                if v1 {
                    let owner = Some(module.id.as_str());
                    self.validate_module_outputs(
                        test.ordered_classpath.as_deref().unwrap_or_default(),
                        "test classpath",
                        true,
                        owner,
                    )?;
                    self.validate_module_outputs(
                        test.ordered_modulepath.as_deref().unwrap_or_default(),
                        "test module path",
                        true,
                        owner,
                    )?;
                    self.validate_module_outputs(
                        test.ordered_upgrade_modulepath
                            .as_deref()
                            .unwrap_or_default(),
                        "test upgrade module path",
                        true,
                        owner,
                    )?;
                    self.validate_module_outputs(
                        test.ordered_processor_path.as_deref().unwrap_or_default(),
                        "test processor path",
                        true,
                        owner,
                    )?;
                    if let Some(level) = &test.language_level {
                        self.validate_module_outputs(
                            &level.boot_classpath,
                            "test boot classpath",
                            true,
                            None,
                        )?;
                    }
                } else {
                    self.validate_module_outputs(
                        test.ordered_classpath.as_deref().unwrap_or_default(),
                        "test classpath",
                        false,
                        None,
                    )?;
                }
            }
            if !self.jdks.contains_key(&module.jdk) {
                return Err(ProjectError::InvalidModel(format!(
                    "module {:?} references unknown JDK {:?}",
                    module.id, module.jdk
                )));
            }
            Self::validate_language_level(&module.language_level)?;
            if v1 {
                self.validate_module_outputs(&module.ordered_classpath, "classpath", true, None)?;
                self.validate_module_outputs(
                    &module.ordered_modulepath,
                    "module path",
                    true,
                    None,
                )?;
                self.validate_module_outputs(
                    &module.ordered_upgrade_modulepath,
                    "upgrade module path",
                    true,
                    None,
                )?;
                self.validate_module_outputs(
                    &module.ordered_processor_path,
                    "processor path",
                    true,
                    None,
                )?;
                self.validate_module_outputs(
                    &module.language_level.boot_classpath,
                    "boot classpath",
                    true,
                    None,
                )?;
            }
        }
        Ok(())
    }
}

/// Checks that a module's filesystem roots and output directories stay inside the workspace.
///
/// # Errors
/// Returns an error when normalization fails or a path escapes the workspace root.
pub(crate) fn validate_module_paths(
    model: &ProjectModel,
    module: &ModuleModel,
) -> Result<(), ProjectError> {
    let root = jux_vfs::normalize_path(&model.workspace_root).map_err(|error| {
        ProjectError::Io(jux_cache::io_error_with_path(
            "cannot resolve",
            &model.workspace_root,
            error,
        ))
    })?;
    let check = |label: &str, path: &Path| -> Result<(), ProjectError> {
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        let resolved = jux_vfs::normalize_path(&joined).map_err(|error| {
            ProjectError::Io(jux_cache::io_error_with_path(
                "cannot resolve",
                &joined,
                error,
            ))
        })?;
        if !resolved.starts_with(&root) {
            return Err(ProjectError::InvalidModel(format!(
                "module {:?} {label} {} escapes workspace root {}",
                module.id,
                resolved.display(),
                root.display()
            )));
        }
        Ok(())
    };
    check("root", &module.root)?;
    for source in &module.source_roots {
        check("source root", &source.path)?;
    }
    check("main output directory", &module.output_dirs.main)?;
    check("test output directory", &module.output_dirs.test)?;
    if let Some(test) = &module.test_compilation {
        for generated in &test.generated_roots {
            check("generated test root", generated)?;
        }
    }
    Ok(())
}

/// Build system that supplied the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BuildSystemKind {
    /// Native Jux project.
    Jux,
    /// Maven project.
    Maven,
    /// Gradle project.
    Gradle,
    /// Unconfigured source directory.
    #[default]
    Detached,
}

/// A locally selected JDK, if one can be determined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct JdkDescriptor {
    /// Java home, absent if no local JDK is selected.
    pub home: Option<PathBuf>,
    /// Feature version from the JDK release file.
    pub feature: Option<ReleaseTarget>,
}

impl JdkDescriptor {
    /// Reads a JDK's release metadata without starting Java.
    ///
    /// # Errors
    /// Returns an error if the home or release metadata cannot be read.
    pub fn from_home(home: &Path) -> Result<Self, ProjectError> {
        let home = if home.join("Contents/Home/release").is_file() {
            home.join("Contents/Home")
        } else {
            home.to_path_buf()
        };
        // Maven and Gradle batch launchers use JAVA_HOME in cmd.exe.
        let resolved = dunce::canonicalize(&home).map_err(|error| {
            ProjectError::Io(jux_cache::io_error_with_path(
                "cannot resolve",
                &home,
                error,
            ))
        })?;
        let release_path = resolved.join("release");
        let release = fs::read_to_string(&release_path).map_err(|error| {
            ProjectError::Io(jux_cache::io_error_with_path(
                "cannot read",
                &release_path,
                error,
            ))
        })?;
        let home = resolved;
        let version = release
            .lines()
            .find_map(|line| line.strip_prefix("JAVA_VERSION="))
            .map(|s| s.trim().trim_matches('"'));
        let feature = version.and_then(|s| {
            let s = s.strip_prefix("1.").unwrap_or(s);
            s.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u16>()
                .ok()
                .and_then(|n| ReleaseTarget::try_new(n).ok())
        });
        Ok(Self {
            home: Some(home),
            feature,
        })
    }
}

/// A build module and its compilation paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModuleModel {
    /// Stable module identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Module directory.
    pub root: PathBuf,
    /// Key in the project's JDK map.
    pub jdk: String,
    /// Compiler language settings.
    pub language_level: LanguageLevel,
    /// Source directories.
    pub source_roots: Vec<SourceRoot>,
    /// Compiler output directories.
    pub output_dirs: ModuleOutputs,
    /// Classpath entries, in compiler order.
    pub ordered_classpath: Vec<SearchPathEntry>,
    /// Module-path entries, in compiler order.
    pub ordered_modulepath: Vec<SearchPathEntry>,
    /// Upgrade-module-path entries, in compiler order.
    pub ordered_upgrade_modulepath: Vec<SearchPathEntry>,
    /// Annotation processor path, in compiler order.
    pub ordered_processor_path: Vec<SearchPathEntry>,
    /// Native test compilation, absent from legacy and non-native models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_compilation: Option<TestCompilation>,
}

/// Test source associations and, when restored, its ordered compilation paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TestCompilation {
    /// Generated source roots belonging to the test compilation.
    pub generated_roots: Vec<PathBuf>,
    /// Test-specific compiler language settings; `None` inherits the module settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_level: Option<LanguageLevel>,
    /// Ordered test classpath, absent when the lock graph is unavailable.
    #[serde(default)]
    pub ordered_classpath: Option<Vec<SearchPathEntry>>,
    /// Ordered test module path; `Some([])` is an authoritative empty path.
    #[serde(default)]
    pub ordered_modulepath: Option<Vec<SearchPathEntry>>,
    /// Ordered test upgrade-module path; `Some([])` is an authoritative empty path.
    #[serde(default)]
    pub ordered_upgrade_modulepath: Option<Vec<SearchPathEntry>>,
    /// Ordered test annotation processor path; `None` inherits the module path.
    #[serde(default)]
    pub ordered_processor_path: Option<Vec<SearchPathEntry>>,
}

/// Compiler source, target, and platform settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LanguageLevel {
    /// `--release` selection.
    pub release: Option<ReleaseTarget>,
    /// `-source` selection.
    pub source: Option<ReleaseTarget>,
    /// `-target` selection.
    pub target: Option<ReleaseTarget>,
    /// Non-structural javac options in original order.
    pub compiler_options: Vec<String>,
    /// Additional resolved platform modules.
    pub extra_add_modules: Vec<String>,
    /// Explicit boot classpath, in order.
    pub boot_classpath: Vec<SearchPathEntry>,
}

/// A source root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRoot {
    /// Directory containing source files.
    pub path: PathBuf,
    /// Source set role.
    pub kind: SourceRootKind,
}

/// Role of a source root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRootKind {
    /// Production source.
    Main,
    /// Test source.
    Test,
    /// Generated source.
    Generated,
}

/// Output directories of a module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModuleOutputs {
    /// Production classes.
    pub main: PathBuf,
    /// Test classes.
    pub test: PathBuf,
}

/// A single ordered compiler search path entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SearchPathEntry {
    /// An external archive.
    ExternalJar {
        /// Physical archive path.
        jar: PathBuf,
        /// Original filename, even if the physical archive is in a CAS.
        logical_filename: String,
        /// Optional content checksum.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<Sha256Digest>,
        /// Optional source archive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sources_jar: Option<PathBuf>,
        /// Dependency scope.
        scope: DependencyScope,
        /// Build system coordinates, if known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coordinates: Option<String>,
    },
    /// A workspace module's output.
    ModuleOutput {
        /// Referenced workspace module.
        module_id: String,
        /// Directory containing class files.
        classes_dir: PathBuf,
        /// Dependency scope.
        scope: DependencyScope,
    },
}

/// Dependency scope reported by the build system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DependencyScope {
    /// Compile dependency.
    #[default]
    Compile,
    /// Test dependency.
    Test,
    /// Runtime dependency.
    Runtime,
    /// Provided by the runtime environment.
    Provided,
    /// System dependency.
    System,
}

/// Completeness of a discovered or exported compilation view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelCompleteness {
    /// Whether known omissions exist.
    pub status: CompletenessStatus,
    /// Known omissions and their origins.
    pub gaps: Vec<ModelGap>,
}

impl ModelCompleteness {
    /// Adds an omission, retaining each distinct diagnostic once.
    pub fn add_gap(&mut self, gap: ModelGap) {
        self.status = CompletenessStatus::Partial;
        if !self.gaps.contains(&gap) {
            self.gaps.push(gap);
        }
    }
}

/// Whether the model contains known omissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CompletenessStatus {
    /// No known omissions.
    #[default]
    Complete,
    /// At least one known omission.
    Partial,
}

#[derive(Serialize)]
struct V0ProjectModel<'a> {
    schema_version: u32,
    workspace_root: &'a PathBuf,
    build_system: BuildSystemKind,
    completeness: &'a ModelCompleteness,
    jdks: &'a IndexMap<String, JdkDescriptor>,
    modules: Vec<V0ModuleModel<'a>>,
}

#[derive(Serialize)]
struct V0ModuleModel<'a> {
    id: &'a str,
    name: &'a str,
    root: &'a PathBuf,
    jdk: &'a str,
    language_level: V0LanguageLevel<'a>,
    source_roots: &'a [SourceRoot],
    output_dirs: &'a ModuleOutputs,
    ordered_classpath: &'a [SearchPathEntry],
    ordered_modulepath: &'a [SearchPathEntry],
    ordered_upgrade_modulepath: &'a [SearchPathEntry],
    ordered_processor_path: &'a [SearchPathEntry],
    #[serde(skip_serializing_if = "Option::is_none")]
    test_compilation: Option<V0TestCompilation<'a>>,
}

#[derive(Serialize)]
struct V0LanguageLevel<'a> {
    release: Option<ReleaseTarget>,
    source: Option<ReleaseTarget>,
    target: Option<ReleaseTarget>,
    extra_add_modules: &'a [String],
    boot_classpath: &'a [SearchPathEntry],
}

#[derive(Serialize)]
struct V0TestCompilation<'a> {
    generated_roots: &'a [PathBuf],
    ordered_classpath: Option<&'a Vec<SearchPathEntry>>,
}

/// A known limitation of the compilation view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelGap {
    /// Category of omission.
    pub kind: ModelGapKind,
    /// Affected module, if known.
    pub module_id: Option<String>,
    /// Build file or other source of the omission.
    pub source: Option<PathBuf>,
    /// Actionable explanation.
    pub detail: String,
}

/// Category of model omission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelGapKind {
    /// Dependency paths require a build-system export.
    ExternalDependencies,
    /// A build expression or parent configuration could not be evaluated.
    UnresolvedBuildConfiguration,
    /// Generated or dynamically configured sources may be missing.
    DynamicSources,
    /// No usable JDK was selected.
    MissingJdk,
}

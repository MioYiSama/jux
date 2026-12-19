//! Serializable project model and validation for schema version zero.

use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use jux_base::{ReleaseTarget, Sha256Digest};
use serde::{Deserialize, Serialize};

/// The experimental project model schema version.
pub const SCHEMA_VERSION_V0: u32 = 0;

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
    /// Decodes and validates a version-zero JSON model.
    ///
    /// # Errors
    /// Returns an error for malformed JSON, an unsupported version, or an invalid JDK reference.
    pub fn from_json_str(json: &str) -> Result<Self, ProjectError> {
        #[derive(Deserialize)]
        struct Version {
            schema_version: u32,
        }
        let version: Version = serde_json::from_str(json)?;
        if version.schema_version != SCHEMA_VERSION_V0 {
            return Err(ProjectError::InvalidModel(format!(
                "unsupported schema_version {} (expected {SCHEMA_VERSION_V0})",
                version.schema_version
            )));
        }
        let model: Self = serde_json::from_str(json)?;
        model.validate()?;
        Ok(model)
    }

    /// Reads a model from disk and validates it.
    ///
    /// # Errors
    /// Returns an error if reading or validation fails.
    pub fn read(path: &Path) -> Result<Self, ProjectError> {
        Self::from_json_str(&fs::read_to_string(path)?)
    }

    /// Checks the schema version and module toolchain references.
    ///
    /// # Errors
    /// Returns an error if the schema or a module reference is invalid.
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != SCHEMA_VERSION_V0 {
            return Err(ProjectError::InvalidModel(format!(
                "unsupported schema_version {} (expected {SCHEMA_VERSION_V0})",
                self.schema_version
            )));
        }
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
            if let Some(test) = &module.test_compilation {
                for root in &test.generated_roots {
                    if !module.source_roots.iter().any(|source| {
                        source.kind == SourceRootKind::Generated && source.path == *root
                    }) {
                        return Err(ProjectError::InvalidModel(format!(
                            "module {:?} references unknown generated test root {}",
                            module.id,
                            root.display()
                        )));
                    }
                }
                for entry in test.ordered_classpath.iter().flatten() {
                    if let SearchPathEntry::ModuleOutput {
                        module_id,
                        classes_dir,
                        ..
                    } = entry
                    {
                        let (id, is_test) = module_id
                            .strip_suffix("#test")
                            .map_or((module_id.as_str(), false), |id| (id, true));
                        let target = self
                            .modules
                            .iter()
                            .find(|target| target.id == id)
                            .ok_or_else(|| {
                                ProjectError::InvalidModel(format!(
                                    "unknown test classpath module {module_id:?}"
                                ))
                            })?;
                        let expected = if is_test {
                            &target.output_dirs.test
                        } else {
                            &target.output_dirs.main
                        };
                        if classes_dir != expected {
                            return Err(ProjectError::InvalidModel(format!(
                                "invalid output directory for test classpath module {module_id:?}"
                            )));
                        }
                    }
                }
            }
            if !self.jdks.contains_key(&module.jdk) {
                return Err(ProjectError::InvalidModel(format!(
                    "module {:?} references unknown JDK {:?}",
                    module.id, module.jdk
                )));
            }
            for target in [
                module.language_level.release,
                module.language_level.source,
                module.language_level.target,
            ]
            .into_iter()
            .flatten()
            {
                if target.feature() < ReleaseTarget::MIN_SUPPORTED.feature() {
                    return Err(ProjectError::InvalidModel(format!(
                        "invalid Java release {target}"
                    )));
                }
            }
        }
        Ok(())
    }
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
        let home = dunce::canonicalize(home)?;
        let release = fs::read_to_string(home.join("release"))?;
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

/// Native test source associations and, when restored, its ordered classpath.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TestCompilation {
    /// Generated source roots belonging to the test compilation.
    pub generated_roots: Vec<PathBuf>,
    /// Ordered test classpath, absent when the lock graph is unavailable.
    pub ordered_classpath: Option<Vec<SearchPathEntry>>,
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

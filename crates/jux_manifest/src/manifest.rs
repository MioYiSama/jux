use crate::ManifestError;
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use std::{fs, path::Path};

/// Dependency resolution policy.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum ResolutionProfile {
    /// Constraint solving with Gradle metadata.
    #[default]
    #[serde(rename = "pubgrub")]
    PubGrub,
    /// Maven nearest-definition dependency mediation.
    MavenCompat,
}

impl std::str::FromStr for ResolutionProfile {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pubgrub" => Ok(Self::PubGrub),
            "maven-compat" => Ok(Self::MavenCompat),
            _ => Err("expected pubgrub or maven-compat"),
        }
    }
}

/// Project package metadata.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// Maven group identifier.
    pub group: Option<String>,
    /// Module name.
    pub name: Option<String>,
    /// Package version.
    pub version: Option<String>,
    /// Human-readable description.
    pub description: Option<String>,
    /// SPDX license expression.
    pub license: Option<String>,
    /// Main class.
    pub main: Option<String>,
}

/// JDK and jux toolchain selection.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toolchain {
    /// JDK selection, accepting `jdk` and `version` aliases.
    #[serde(alias = "jdk", alias = "version")]
    pub java: Option<String>,
    /// Preferred JDK vendor.
    pub vendor: Option<String>,
    /// Enable Java preview features.
    #[serde(default)]
    pub preview: bool,
    /// Required jux version.
    pub jux: Option<String>,
    /// Inherit the workspace toolchain.
    #[serde(default)]
    pub workspace: bool,
}

fn toolchain_option<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Toolchain>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        Text(String),
        Table(Toolchain),
    }
    Ok(Option::<Input>::deserialize(d)?.map(|v| match v {
        Input::Text(java) => Toolchain {
            java: Some(java),
            ..Toolchain::default()
        },
        Input::Table(table) => table,
    }))
}

/// Java compiler options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compile {
    /// Java release target.
    pub release: Option<String>,
    /// Java source version.
    pub source: Option<String>,
    /// Java classfile target.
    pub target: Option<String>,
    /// Source encoding.
    pub encoding: String,
    /// Emit method parameter names.
    pub parameters: bool,
    /// Additional javac arguments.
    pub args: Vec<String>,
}
impl Default for Compile {
    fn default() -> Self {
        Self {
            release: None,
            source: None,
            target: None,
            encoding: "UTF-8".into(),
            parameters: false,
            args: Vec::new(),
        }
    }
}

/// Dependency declaration, preserving its position in the manifest.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Dependency {
    /// Version requirement.
    pub version: Option<String>,
    /// Artifact classifier.
    pub classifier: Option<String>,
    /// Artifact extension.
    pub ext: Option<String>,
    /// Excluded group:artifact patterns.
    pub exclusions: Vec<String>,
    /// Whether this dependency is optional.
    pub optional: bool,
    /// Inherit the corresponding workspace declaration.
    pub workspace: bool,
    /// Path to another workspace module.
    pub path: Option<String>,
    /// Annotation processor cache policy.
    pub cache: Option<String>,
    /// Declared additional processor inputs.
    pub extra_inputs: Vec<String>,
}
fn dependencies<'de, D: Deserializer<'de>>(d: D) -> Result<IndexMap<String, Dependency>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        Version(String),
        Detail(Dependency),
    }
    Ok(IndexMap::<String, Input>::deserialize(d)?
        .into_iter()
        .map(|(key, value)| {
            (
                key,
                match value {
                    Input::Version(version) => Dependency {
                        version: Some(version),
                        ..Dependency::default()
                    },
                    Input::Detail(dep) => dep,
                },
            )
        })
        .collect())
}

/// Source and resource directories, relative to the module root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Sources {
    /// Production Java source roots.
    pub main: Vec<String>,
    /// Production resource roots.
    pub resources: Vec<String>,
    /// Test Java source roots.
    pub test: Vec<String>,
    /// Test resource roots.
    pub test_resources: Vec<String>,
}
impl Default for Sources {
    fn default() -> Self {
        Self {
            main: vec!["src/main/java".into()],
            resources: vec!["src/main/resources".into()],
            test: vec!["src/test/java".into()],
            test_resources: vec!["src/test/resources".into()],
        }
    }
}

/// Test execution options.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Test {
    /// Permit caching tests under the purity contract.
    pub pure: bool,
    /// Environment variables allowed into a pure test.
    pub env_allowlist: Vec<String>,
    /// Arguments passed to the test JVM.
    pub jvm_args: Vec<String>,
}

/// Declarative task definition.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    /// Tasks that run first.
    pub depends: Vec<String>,
    /// Input patterns.
    pub inputs: Vec<String>,
    /// Output patterns.
    pub outputs: Vec<String>,
    /// Shell command.
    pub run: Option<String>,
    /// Working directory.
    pub cwd: Option<String>,
    /// Environment overrides.
    pub env: IndexMap<String, String>,
}

/// Maven repository configuration; credentials must be stored separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// Repository identifier.
    pub id: String,
    /// Repository URL.
    pub url: String,
    /// Whether releases are enabled.
    #[serde(default = "yes")]
    pub releases: bool,
    /// Whether snapshots are enabled.
    #[serde(default = "yes")]
    pub snapshots: bool,
}
fn yes() -> bool {
    true
}

/// Workspace membership and shared declarations.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    /// Member directory patterns.
    pub members: Vec<String>,
    /// Excluded directory patterns.
    pub exclude: Vec<String>,
    /// Version-resolution policy.
    pub resolver: ResolutionProfile,
    /// Shared toolchain.
    #[serde(default, deserialize_with = "toolchain_option")]
    pub toolchain: Option<Toolchain>,
    /// Shared dependency declarations.
    #[serde(default, deserialize_with = "dependencies")]
    pub dependencies: IndexMap<String, Dependency>,
    /// Shared BOM declarations.
    #[serde(default, deserialize_with = "dependencies")]
    pub boms: IndexMap<String, Dependency>,
}

/// A parsed `jux.toml`. Formatting and lint settings remain available to their own parsers.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Manifest {
    /// Optional project package.
    pub package: Option<Package>,
    /// Optional workspace declaration.
    pub workspace: Option<Workspace>,
    /// Project JDK selection.
    #[serde(default, deserialize_with = "toolchain_option")]
    pub toolchain: Option<Toolchain>,
    /// Compiler configuration.
    pub compile: Compile,
    /// Source layout.
    pub sources: Sources,
    /// Compile dependencies.
    #[serde(default, deserialize_with = "dependencies")]
    pub dependencies: IndexMap<String, Dependency>,
    /// Provided dependencies.
    #[serde(default, deserialize_with = "dependencies")]
    pub provided_dependencies: IndexMap<String, Dependency>,
    /// Runtime-only dependencies.
    #[serde(default, deserialize_with = "dependencies")]
    pub runtime_dependencies: IndexMap<String, Dependency>,
    /// Test dependencies.
    #[serde(default, deserialize_with = "dependencies")]
    pub test_dependencies: IndexMap<String, Dependency>,
    /// Imported BOMs.
    #[serde(default, deserialize_with = "dependencies")]
    pub boms: IndexMap<String, Dependency>,
    /// Isolated annotation processors.
    #[serde(default, deserialize_with = "dependencies")]
    pub annotation_processors: IndexMap<String, Dependency>,
    /// Test execution options.
    pub test: Test,
    /// Named task declarations.
    pub tasks: IndexMap<String, Task>,
    /// Artifact repositories.
    pub repositories: Vec<Repository>,
}

impl Manifest {
    /// Parse a manifest from text.
    ///
    /// # Errors
    /// Returns a diagnostic for invalid TOML, fields, or repository credentials.
    pub fn from_toml(text: &str) -> Result<Self, ManifestError> {
        parse_manifest(text, Path::new("<manifest>"))
    }
    /// Load a manifest from a file.
    ///
    /// # Errors
    /// Returns a diagnostic for I/O, invalid TOML, or repository credentials.
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let text = fs::read_to_string(path).map_err(|e| ManifestError::new(path, e.to_string()))?;
        parse_manifest(&text, path)
    }
}

fn parse_manifest(text: &str, path: &Path) -> Result<Manifest, ManifestError> {
    validate_repositories(text, path)?;
    toml::from_str(text).map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))
}

pub(crate) fn validate_repositories(text: &str, path: &Path) -> Result<(), ManifestError> {
    let document: toml::Value = toml::from_str(text)
        .map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))?;
    if let Some(repositories) = document.get("repositories").and_then(toml::Value::as_array) {
        for (index, repo) in repositories.iter().enumerate() {
            for key in ["username", "password", "token"] {
                if repo.get(key).is_some() {
                    return Err(ManifestError::new(
                        path,
                        format!("repositories[{index}].{key}: credentials are not permitted"),
                    ));
                }
            }
            if let Some(url) = repo.get("url").and_then(toml::Value::as_str) {
                let authority = url.split_once("://").map_or("", |(_, rest)| {
                    rest.split(['/', '?', '#']).next().unwrap_or("")
                });
                if authority.contains('@') {
                    return Err(ManifestError::new(
                        path,
                        format!("repositories[{index}].url: credentials are not permitted"),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Determine whether TOML defines a native project or a workspace with members.
///
/// # Errors
/// Returns a diagnostic when the input is not valid TOML.
pub fn has_project_or_workspace_manifest(text: &str) -> Result<bool, ManifestError> {
    let doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ManifestError::new("<manifest>", e.to_string()))?;
    Ok(doc
        .get("package")
        .and_then(toml_edit::Item::as_table)
        .is_some()
        || doc
            .get("workspace")
            .and_then(toml_edit::Item::as_table)
            .is_some_and(|w| w.contains_key("members")))
}

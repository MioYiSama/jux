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

/// Transport policy violation for a Maven repository URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RepositoryUrlError {
    /// The URL is malformed.
    Invalid,
    /// The URL embeds credentials; credentials must be stored separately.
    Credentials,
    /// The URL must use HTTPS, `file://`, or loopback HTTP (`127.0.0.1` or `::1`).
    InsecureTransport,
}

impl std::fmt::Display for RepositoryUrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid repository URL",
            Self::Credentials => "credentials are not permitted",
            Self::InsecureTransport => {
                "must use HTTPS or loopback HTTP (127.0.0.1 or ::1), or file://"
            }
        })
    }
}

impl std::error::Error for RepositoryUrlError {}

/// Returns whether a repository URL scheme and host satisfy the transport policy.
///
/// Allowed transports are `https://`, `file://`, and `http://` on the loopback
/// addresses `127.0.0.1` and `::1` (with or without brackets). Other plain HTTP
/// hosts, including `localhost`, are rejected.
#[must_use]
pub fn repository_transport_allowed(scheme: &str, host: Option<&str>) -> bool {
    if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("file") {
        return true;
    }
    scheme.eq_ignore_ascii_case("http")
        && host.is_some_and(|host| {
            let host = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host);
            matches!(host, "127.0.0.1" | "::1")
        })
}

/// Validates a Maven repository URL against the transport and credential policy.
///
/// Repository credentials must be stored separately from manifests and settings.
///
/// # Errors
/// Returns [`RepositoryUrlError`] when the URL embeds credentials, cannot be
/// parsed, or uses a transport other than `https://`, `file://`, or loopback
/// `http://` (`127.0.0.1` or `::1`).
pub fn validate_repository_url(raw: &str) -> Result<(), RepositoryUrlError> {
    let authority = raw.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    });
    if authority.contains('@') {
        return Err(RepositoryUrlError::Credentials);
    }
    let url = url::Url::parse(raw).map_err(|_| RepositoryUrlError::Invalid)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RepositoryUrlError::Credentials);
    }
    if !repository_transport_allowed(url.scheme(), url.host_str()) {
        return Err(RepositoryUrlError::InsecureTransport);
    }
    Ok(())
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
    let document: toml::Value = toml::from_str(text)
        .map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))?;
    validate_document(&document, path)?;
    let manifest: Manifest = toml::from_str(text)
        .map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))?;
    if let Some(toolchain) = manifest.toolchain.as_ref() {
        check_toolchain_jux(toolchain, "toolchain.jux", path)?;
    }
    if let Some(toolchain) = manifest
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.toolchain.as_ref())
    {
        check_toolchain_jux(toolchain, "workspace.toolchain.jux", path)?;
    }
    Ok(manifest)
}

pub(crate) fn validate_repositories(text: &str, path: &Path) -> Result<(), ManifestError> {
    let document: toml::Value = toml::from_str(text)
        .map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))?;
    validate_repository_entries(&document, path)
}

fn validate_repository_entries(document: &toml::Value, path: &Path) -> Result<(), ManifestError> {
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
            let Some(url) = repo.get("url").and_then(toml::Value::as_str) else {
                continue;
            };
            let Err(error) = validate_repository_url(url) else {
                continue;
            };
            if error == RepositoryUrlError::Credentials {
                return Err(ManifestError::new(
                    path,
                    format!("repositories[{index}].url: credentials are not permitted"),
                ));
            }
            let location = format!("repositories[{index}].url");
            let message = repo.get("id").and_then(toml::Value::as_str).map_or_else(
                || format!("{location}: {error}"),
                |id| format!("{location}: repository {id:?}: {error}"),
            );
            return Err(ManifestError::new(path, message));
        }
    }
    Ok(())
}

const MANIFEST_KEYS: &[&str] = &[
    "package",
    "workspace",
    "toolchain",
    "compile",
    "sources",
    "dependencies",
    "provided-dependencies",
    "runtime-dependencies",
    "test-dependencies",
    "boms",
    "annotation-processors",
    "test",
    "tasks",
    "repositories",
    "fmt",
    "lint",
];
const PACKAGE_KEYS: &[&str] = &["group", "name", "version", "description", "license", "main"];
const TOOLCHAIN_KEYS: &[&str] = &[
    "java",
    "jdk",
    "version",
    "vendor",
    "preview",
    "jux",
    "workspace",
];
const COMPILE_KEYS: &[&str] = &[
    "release",
    "source",
    "target",
    "encoding",
    "parameters",
    "args",
];
const SOURCES_KEYS: &[&str] = &["main", "resources", "test", "test-resources"];
const TEST_KEYS: &[&str] = &["pure", "env-allowlist", "jvm-args"];
const TASK_KEYS: &[&str] = &["depends", "inputs", "outputs", "run", "cwd", "env"];
const REPOSITORY_KEYS: &[&str] = &["id", "url", "releases", "snapshots"];
const WORKSPACE_KEYS: &[&str] = &[
    "members",
    "exclude",
    "resolver",
    "toolchain",
    "dependencies",
    "boms",
    "lint",
];
const DEPENDENCY_KEYS: &[&str] = &[
    "version",
    "classifier",
    "ext",
    "exclusions",
    "optional",
    "workspace",
    "path",
    "cache",
    "extra-inputs",
];

fn validate_source_paths(path: &Path, sources: Option<&toml::Value>) -> Result<(), ManifestError> {
    let Some(table) = sources.and_then(toml::Value::as_table) else {
        return Ok(());
    };
    for field in SOURCES_KEYS {
        let Some(values) = table.get(*field).and_then(toml::Value::as_array) else {
            continue;
        };
        for value in values.iter().filter_map(toml::Value::as_str) {
            if value.is_empty()
                || value.starts_with('/')
                || value.contains(['\\', ':'])
                || std::path::Path::new(value).is_absolute()
            {
                return Err(ManifestError::new(
                    path,
                    format!("sources.{field}: expected a relative portable path, got {value:?}"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_document(document: &toml::Value, path: &Path) -> Result<(), ManifestError> {
    let Some(root) = document.as_table() else {
        return Err(ManifestError::new(path, "manifest must be a TOML table"));
    };
    validate_repository_entries(document, path)?;
    reject_unknown_keys(path, "", root, MANIFEST_KEYS)?;

    for key in ["fmt", "lint"] {
        if let Some(value) = root.get(key).filter(|value| !value.is_table()) {
            return Err(ManifestError::new(
                path,
                format!("{key}: must be a table, found {}", value.type_str()),
            ));
        }
    }

    validate_table_keys(path, "package", root.get("package"), PACKAGE_KEYS)?;
    validate_table_keys(path, "toolchain", root.get("toolchain"), TOOLCHAIN_KEYS)?;
    validate_table_keys(path, "compile", root.get("compile"), COMPILE_KEYS)?;
    validate_table_keys(path, "sources", root.get("sources"), SOURCES_KEYS)?;
    validate_source_paths(path, root.get("sources"))?;
    validate_table_keys(path, "test", root.get("test"), TEST_KEYS)?;
    if let Some(tasks) = root.get("tasks").and_then(toml::Value::as_table) {
        for (name, task) in tasks {
            validate_table_keys(path, &format!("tasks.{name}"), Some(task), TASK_KEYS)?;
        }
    }
    if let Some(repositories) = root.get("repositories").and_then(toml::Value::as_array) {
        for (index, repository) in repositories.iter().enumerate() {
            validate_table_keys(
                path,
                &format!("repositories[{index}]"),
                Some(repository),
                REPOSITORY_KEYS,
            )?;
        }
    }
    for section in [
        "dependencies",
        "provided-dependencies",
        "runtime-dependencies",
        "test-dependencies",
        "boms",
        "annotation-processors",
    ] {
        validate_dependency_map(path, section, root.get(section))?;
    }
    validate_table_keys(path, "workspace", root.get("workspace"), WORKSPACE_KEYS)?;
    if let Some(workspace) = root.get("workspace").and_then(toml::Value::as_table) {
        if let Some(value) = workspace.get("lint").filter(|value| !value.is_table()) {
            return Err(ManifestError::new(
                path,
                format!(
                    "workspace.lint: must be a table, found {}",
                    value.type_str()
                ),
            ));
        }
        validate_table_keys(
            path,
            "workspace.toolchain",
            workspace.get("toolchain"),
            TOOLCHAIN_KEYS,
        )?;
        validate_dependency_map(
            path,
            "workspace.dependencies",
            workspace.get("dependencies"),
        )?;
        validate_dependency_map(path, "workspace.boms", workspace.get("boms"))?;
    }
    Ok(())
}

fn validate_table_keys(
    path: &Path,
    location: &str,
    value: Option<&toml::Value>,
    allowed: &[&str],
) -> Result<(), ManifestError> {
    let Some(table) = value.and_then(toml::Value::as_table) else {
        return Ok(());
    };
    reject_unknown_keys(path, location, table, allowed)
}

fn validate_dependency_map(
    path: &Path,
    location: &str,
    value: Option<&toml::Value>,
) -> Result<(), ManifestError> {
    let Some(table) = value.and_then(toml::Value::as_table) else {
        return Ok(());
    };
    for (coordinate, dependency) in table {
        validate_table_keys(
            path,
            &format!("{location}[\"{coordinate}\"]"),
            Some(dependency),
            DEPENDENCY_KEYS,
        )?;
    }
    Ok(())
}

fn reject_unknown_keys(
    path: &Path,
    location: &str,
    table: &toml::Table,
    allowed: &[&str],
) -> Result<(), ManifestError> {
    for key in table.keys() {
        if !allowed.contains(&key.as_str()) {
            let full_key = if location.is_empty() {
                key.clone()
            } else {
                format!("{location}.{key}")
            };
            let mut message = format!("{full_key}: unknown manifest key");
            if location == "workspace" && key.as_str() == "fmt" {
                message.push_str("\nhint: use top-level [fmt] or .editorconfig");
            }
            return Err(ManifestError::new(path, message));
        }
    }
    Ok(())
}

fn check_toolchain_jux(
    toolchain: &Toolchain,
    location: &str,
    path: &Path,
) -> Result<(), ManifestError> {
    let Some(req) = toolchain.jux.as_deref() else {
        return Ok(());
    };
    check_jux_version_req(req, env!("CARGO_PKG_VERSION"))
        .map_err(|message| ManifestError::new(path, format!("{location}: {message}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

const JUX_VERSION_SYNTAX: &str = "expected a version like `1.0` or comma-separated constraints like `>=1.0, <2.0`, `^1.0`, `~1.0.0`, or `=1.0.0`";

fn check_jux_version_req(req: &str, current: &str) -> Result<(), String> {
    let (current_version, _) = parse_version(current)
        .map_err(|detail| format!("invalid running jux version {current:?}: {detail}"))?;
    let mut satisfied = true;
    for clause in req.split(',') {
        let clause = clause.trim();
        if clause.is_empty() {
            return Err(format!(
                "invalid version requirement {req:?}: {JUX_VERSION_SYNTAX}"
            ));
        }
        let matches = clause_matches(clause, current_version).map_err(|detail| {
            format!("invalid version requirement {req:?}: {detail}; {JUX_VERSION_SYNTAX}")
        })?;
        satisfied &= matches;
    }
    if satisfied {
        Ok(())
    } else {
        Err(format!("requires jux {req}, but running jux {current}"))
    }
}

fn clause_matches(clause: &str, current: Version) -> Result<bool, String> {
    let (operator, rest) = if let Some(rest) = clause.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = clause.strip_prefix("<=") {
        ("<=", rest)
    } else if let Some(rest) = clause.strip_prefix('>') {
        (">", rest)
    } else if let Some(rest) = clause.strip_prefix('<') {
        ("<", rest)
    } else if let Some(rest) = clause.strip_prefix('=') {
        ("=", rest)
    } else if let Some(rest) = clause.strip_prefix('^') {
        ("^", rest)
    } else if let Some(rest) = clause.strip_prefix('~') {
        ("~", rest)
    } else {
        ("", clause)
    };
    let (version, components) = parse_version(rest.trim())?;
    Ok(match operator {
        ">=" => current >= version,
        ">" => current > version,
        "<=" => current <= version,
        "<" => current < version,
        "=" => match components {
            3 => current == version,
            2 => current.major == version.major && current.minor == version.minor,
            _ => current.major == version.major,
        },
        "^" | "" => current >= version && current < caret_upper(version, components)?,
        "~" => current >= version && current < tilde_upper(version, components)?,
        _ => return Err(format!("unsupported operator {operator:?}")),
    })
}

fn parse_version(value: &str) -> Result<(Version, usize), String> {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() > 3 {
        return Err(format!("invalid version {value:?}"));
    }
    let mut numbers = [0_u64; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("invalid version {value:?}"));
        }
        numbers[index] = part
            .parse::<u64>()
            .map_err(|_| format!("invalid version {value:?}"))?;
    }
    Ok((
        Version {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
        },
        parts.len(),
    ))
}

fn increment(value: u64, component: &str) -> Result<u64, String> {
    value
        .checked_add(1)
        .ok_or_else(|| format!("version {component} component is too large"))
}

fn caret_upper(version: Version, components: usize) -> Result<Version, String> {
    if version.major > 0 {
        Ok(Version {
            major: increment(version.major, "major")?,
            minor: 0,
            patch: 0,
        })
    } else if components == 1 {
        Ok(Version {
            major: 1,
            minor: 0,
            patch: 0,
        })
    } else if version.minor > 0 || components == 2 {
        Ok(Version {
            major: 0,
            minor: increment(version.minor, "minor")?,
            patch: 0,
        })
    } else {
        Ok(Version {
            major: 0,
            minor: 0,
            patch: increment(version.patch, "patch")?,
        })
    }
}

fn tilde_upper(version: Version, components: usize) -> Result<Version, String> {
    if components == 1 {
        Ok(Version {
            major: increment(version.major, "major")?,
            minor: 0,
            patch: 0,
        })
    } else {
        Ok(Version {
            major: version.major,
            minor: increment(version.minor, "minor")?,
            patch: 0,
        })
    }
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
        .and_then(toml_edit::Item::as_table_like)
        .is_some()
        || doc
            .get("workspace")
            .and_then(toml_edit::Item::as_table_like)
            .is_some_and(|w| w.contains_key("members")))
}

#[cfg(test)]
mod tests {
    use super::check_jux_version_req;

    #[test]
    fn jux_version_requirements_support_caret_tilde_exact_and_comparators() {
        for (req, current) in [
            ("0.9", "0.9.0"),
            ("0.9.0", "0.9.0"),
            ("0.9", "0.9.9"),
            ("^0.9", "0.9.0"),
            ("^0.9", "0.9.9"),
            ("^0.9.0", "0.9.5"),
            ("~0.9.0", "0.9.9"),
            ("~0.9", "0.9.9"),
            ("=0.9.0", "0.9.0"),
            ("=0.9", "0.9.5"),
            (">=0.9, <1.0", "0.9.0"),
            (">=0.9, <1.0", "0.9.9"),
            (">0.9, <=0.9.5", "0.9.1"),
            ("^1.2", "1.9.0"),
            ("~1.2.3", "1.2.9"),
            ("<1.0", "0.9.0"),
        ] {
            assert!(
                check_jux_version_req(req, current).is_ok(),
                "{req} should accept {current}"
            );
        }
        for (req, current) in [
            ("0.9", "0.10.0"),
            ("0.9", "0.8.9"),
            ("^0.9", "0.10.0"),
            ("~0.9.0", "0.10.0"),
            ("=0.9.0", "0.9.1"),
            ("=0.9", "0.10.0"),
            (">=0.9, <1.0", "1.0.0"),
            (">=0.9, <1.0", "0.8.9"),
            (">0.9, <=0.9.5", "0.9.0"),
            (">0.9, <=0.9.5", "0.9.6"),
            ("^1.2", "2.0.0"),
            ("~1.2.3", "1.3.0"),
        ] {
            let error = check_jux_version_req(req, current)
                .expect_err("out-of-range version should be rejected");
            assert!(error.contains("requires jux"), "{req} {current}: {error}");
        }
    }

    #[test]
    fn malformed_jux_version_requirements_are_syntax_errors() {
        for req in [
            "",
            "invalid",
            ">=0.9,",
            "1.2.3.4",
            "0.9.x",
            "^",
            ">= 18446744073709551616",
        ] {
            let error = check_jux_version_req(req, "0.9.0")
                .expect_err("malformed requirement should be rejected");
            assert!(error.contains("expected"), "req {req:?}: {error}");
        }
    }
}

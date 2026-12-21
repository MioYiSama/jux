use crate::{ManifestError, ResolutionProfile};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// Deterministic dependency lockfile, including ordered module search paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Lockfile {
    /// Lockfile format version, currently 1.
    pub version: u32,
    /// Resolver used to produce the graph.
    pub resolver: ResolutionProfile,
    /// SHA-256 of normalized manifest inputs, prefixed with `sha256:`.
    pub manifest_hash: String,
    /// External package records.
    #[serde(default)]
    pub package: Vec<LockPackage>,
    /// Per-module search paths.
    #[serde(default)]
    pub module: Vec<LockModule>,
    /// Alternate ordered paths keyed by `os-arch` when they differ from the baseline.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub platform: std::collections::BTreeMap<String, Vec<LockModule>>,
}
impl Default for Lockfile {
    fn default() -> Self {
        Self {
            version: 1,
            resolver: ResolutionProfile::default(),
            manifest_hash: String::new(),
            package: Vec::new(),
            module: Vec::new(),
            platform: std::collections::BTreeMap::new(),
        }
    }
}
/// An external package and its dependency edges.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockPackage {
    /// Stable package identifier.
    pub id: String,
    /// Maven group.
    pub group: String,
    /// Maven artifact name.
    pub artifact: String,
    /// Selected version.
    pub version: String,
    /// Repository source.
    pub source: String,
    /// Repository identifier used to select credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    /// Files for supported platforms.
    #[serde(default)]
    pub artifacts: Vec<LockArtifact>,
    /// Ordered direct dependency identifiers.
    #[serde(default)]
    pub dependencies: Vec<String>,
}
/// A concrete downloadable artifact.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockArtifact {
    /// File extension.
    pub ext: String,
    /// Maven classifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classifier: Option<String>,
    /// Original filename when it differs from the Maven artifact filename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_filename: Option<String>,
    /// Repository source override for this artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Credential repository identifier for the artifact source override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    /// Variant file URL, relative to its artifact coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Redirect target coordinate, when different from the package coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate: Option<String>,
    /// Target operating system, if restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// Target architecture, if restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// Lowercase SHA-256 digest.
    pub sha256: String,
    /// Artifact size in bytes.
    pub size: u64,
    /// Whether downloading this file is optional.
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
}
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip predicate takes a reference"
)]
fn is_false(value: &bool) -> bool {
    !value
}
/// Ordered dependency search paths for one module.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockModule {
    /// Workspace module identifier.
    pub id: String,
    /// Compilation path entries.
    #[serde(default)]
    pub compile: Vec<String>,
    /// Runtime path entries.
    #[serde(default)]
    pub runtime: Vec<String>,
    /// Test compilation path entries.
    #[serde(default)]
    pub test_compile: Vec<String>,
    /// Test runtime path entries.
    #[serde(default)]
    pub test_runtime: Vec<String>,
    /// Annotation processor path entries.
    #[serde(default)]
    pub processor: Vec<String>,
}
impl Lockfile {
    /// Returns the ordered module paths for the given target.
    pub fn target_modules(&self, os: &str, arch: &str) -> &[LockModule] {
        if self.platform.is_empty() {
            return &self.module;
        }
        self.platform
            .get(&format!("{os}-{arch}"))
            .map_or(&self.module, Vec::as_slice)
    }

    /// Parse a version 1 lockfile.
    ///
    /// # Errors
    /// Returns an error on invalid TOML or unsupported format version.
    pub fn from_toml(text: &str) -> Result<Self, ManifestError> {
        Self::parse(text, Path::new("<lockfile>"))
    }
    fn parse(text: &str, path: &Path) -> Result<Self, ManifestError> {
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let header: Version = toml::from_str(text)
            .map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))?;
        if header.version != 1 {
            return Err(ManifestError::new(
                path,
                format!("version: unsupported lockfile version {}", header.version),
            ));
        }
        let mut lock: Self = toml::from_str(text)
            .map_err(|e: toml::de::Error| ManifestError::new(path, e.to_string()))?;
        let Some(hex) = lock.manifest_hash.strip_prefix("sha256:") else {
            return Err(ManifestError::new(
                path,
                "manifest-hash: expected sha256:<64 lowercase hex>",
            ));
        };
        if !is_sha256_hex(hex) {
            return Err(ManifestError::new(
                path,
                "manifest-hash: expected sha256:<64 lowercase hex>",
            ));
        }
        for package in &mut lock.package {
            for artifact in &mut package.artifacts {
                let digest = artifact
                    .sha256
                    .strip_prefix("sha256:")
                    .unwrap_or(&artifact.sha256);
                if !is_sha256_hex(digest) {
                    return Err(ManifestError::new(
                        path,
                        format!(
                            "package {:?}: invalid artifact sha256 (expected 64 lowercase hex)",
                            package.id
                        ),
                    ));
                }
                if digest.len() != artifact.sha256.len() {
                    artifact.sha256 = digest.to_owned();
                }
            }
        }
        Ok(lock)
    }
    /// Serialize with sorted package and module records, leaving all search paths untouched.
    ///
    /// # Errors
    /// Returns an error if the lockfile cannot be serialized as TOML.
    pub fn to_toml(&self) -> Result<String, ManifestError> {
        let mut sorted = self.clone();
        sorted.package.sort_by(|a, b| {
            (&a.group, &a.artifact, &a.version, &a.id).cmp(&(
                &b.group,
                &b.artifact,
                &b.version,
                &b.id,
            ))
        });
        sorted.module.sort_by(|a, b| a.id.cmp(&b.id));
        for modules in sorted.platform.values_mut() {
            modules.sort_by(|a, b| a.id.cmp(&b.id));
        }
        toml::to_string_pretty(&sorted).map_err(|e| ManifestError::new("<lockfile>", e.to_string()))
    }
    /// Read a lockfile.
    ///
    /// # Errors
    /// Returns an error on I/O, invalid TOML, or an unsupported version.
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let text = fs::read_to_string(path).map_err(|e| ManifestError::new(path, e.to_string()))?;
        Self::parse(&text, path)
    }
    /// Atomically replace the lockfile without following a symlink.
    ///
    /// # Errors
    /// Returns an error on serialization or I/O failure.
    pub fn save(&self, path: &Path) -> Result<(), ManifestError> {
        let text = self.to_toml()?;
        publish(path, text.as_bytes()).map_err(|e| ManifestError::new(path, e.to_string()))
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let permissions = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !metadata.permissions().readonly() => {
            Some(metadata.permissions())
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "lockfile is not a writable regular file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    let creation_permissions = if permissions.is_none() {
        Some(default_creation_permissions(parent)?)
    } else {
        None
    };
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    if let Some(permissions) = permissions {
        temporary.as_file().set_permissions(permissions)?;
        temporary.persist(path).map_err(|error| error.error)?;
    } else {
        #[cfg(unix)]
        if let Some(permissions) = creation_permissions {
            temporary.as_file().set_permissions(permissions)?;
        }
        temporary
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
    }
    Ok(())
}

// Derive the process umask without changing it by reading a throwaway file
// created with the standard 0o666 mode.
#[cfg(unix)]
fn default_creation_permissions(parent: &Path) -> io::Result<fs::Permissions> {
    use std::os::unix::fs::PermissionsExt;

    let probe = tempfile::Builder::new()
        .prefix(".jux-mode-")
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(parent)?;
    let mode = probe.as_file().metadata()?.permissions().mode() & 0o777;
    Ok(fs::Permissions::from_mode(mode))
}

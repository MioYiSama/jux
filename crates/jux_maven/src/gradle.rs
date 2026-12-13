use crate::ExclusionPattern;
use std::collections::BTreeMap;
/// Gradle module metadata, requested explicitly by compatible resolvers.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradleModule {
    /// Metadata format version.
    pub format_version: String,
    /// Published variants.
    #[serde(default)]
    pub variants: Vec<GradleVariant>,
}
impl GradleModule {
    /// Parses Gradle module metadata in format 1.0 or 1.1.
    ///
    /// # Errors
    /// Returns malformed JSON or an unsupported format version.
    pub fn parse(bytes: &[u8]) -> Result<Self, crate::MavenError> {
        let module: Self = serde_json::from_slice(bytes)?;
        if module.format_version != "1.0" && module.format_version != "1.1" {
            return Err(crate::MavenError::Invalid(format!(
                "unsupported Gradle metadata version {}",
                module.format_version
            )));
        }
        Ok(module)
    }
}
/// One Gradle variant and its requirements.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradleVariant {
    /// Variant name.
    pub name: String,
    /// Arbitrary Gradle attributes.
    #[serde(default)]
    pub attributes: BTreeMap<String, serde_json::Value>,
    /// Artifacts included in the variant.
    #[serde(default)]
    pub files: Vec<GradleFile>,
    /// Variant dependencies.
    #[serde(default)]
    pub dependencies: Vec<GradleDependency>,
    /// Variant version constraints.
    #[serde(default)]
    pub dependency_constraints: Vec<GradleDependency>,
    /// Advertised capabilities.
    #[serde(default)]
    pub capabilities: Vec<GradleCapability>,
    /// Redirect to another component.
    #[serde(rename = "available-at")]
    pub available_at: Option<GradleAvailableAt>,
}
/// Gradle dependency or constraint.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct GradleDependency {
    /// Dependency group.
    pub group: String,
    /// Dependency module.
    pub module: String,
    /// Rich version declaration.
    pub version: Option<GradleVersion>,
    /// Excluded components.
    #[serde(default)]
    pub excludes: Vec<ExclusionPattern>,
}
/// Gradle rich version declaration.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct GradleVersion {
    /// Required range or version.
    pub requires: Option<String>,
    /// Strict range or version.
    pub strictly: Option<String>,
    /// Preferred version.
    pub prefers: Option<String>,
}
/// Published Gradle artifact.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct GradleFile {
    /// Logical filename.
    pub name: String,
    /// URL relative to metadata.
    pub url: String,
    /// Publisher-provided SHA-256.
    pub sha256: Option<String>,
    /// Published byte length.
    pub size: Option<u64>,
}
/// Variant capability.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct GradleCapability {
    /// Capability group.
    pub group: String,
    /// Capability name.
    pub name: String,
    /// Capability version.
    pub version: Option<String>,
}
/// A redirected variant location.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct GradleAvailableAt {
    /// Metadata URL.
    pub url: String,
    /// Component group.
    pub group: String,
    /// Component module.
    pub module: String,
    /// Component version.
    pub version: String,
}

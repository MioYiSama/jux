//! Maven repository metadata, artifact retrieval, and dependency model.
mod client;
mod gradle;
mod pom;
mod settings;
mod version;
pub use client::{Artifact, ArtifactFileSpec, Repository, RepositoryClient};
pub use gradle::{
    GradleAvailableAt, GradleCapability, GradleDependency, GradleFile, GradleModule, GradleVariant,
    GradleVersion,
};
pub use pom::{
    Build, Dependency, EffectivePom, EffectivePomResolver, Parent, Plugin, Profile, RawPom,
    Resource,
};
pub use settings::{Credentials, Mirror, Settings};
use std::fmt;
use std::str::FromStr;
pub use version::{MavenVersion, VersionConstraint};

/// Errors encountered while reading Maven metadata or artifacts.
#[derive(Debug, thiserror::Error)]
pub enum MavenError {
    /// Invalid metadata or coordinate.
    #[error("{0}")]
    Invalid(String),
    /// Filesystem operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Network request failed.
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    /// JSON metadata is malformed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Maven group and artifact identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupArtifact {
    /// Group identifier.
    pub group: String,
    /// Artifact identifier.
    pub artifact: String,
}
impl fmt::Display for GroupArtifact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.group, self.artifact)
    }
}
impl FromStr for GroupArtifact {
    type Err = MavenError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (group, artifact) = s
            .split_once(':')
            .ok_or_else(|| MavenError::Invalid(format!("invalid coordinate {s}")))?;
        if group.is_empty() || artifact.is_empty() || artifact.contains(':') {
            return Err(MavenError::Invalid(format!("invalid coordinate {s}")));
        }
        Ok(Self {
            group: group.into(),
            artifact: artifact.into(),
        })
    }
}
/// Maven group, artifact and version identity.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    rkyv::Archive,
    rkyv::Serialize,
    rkyv::Deserialize,
)]
pub struct ArtifactCoord {
    /// Group identifier.
    pub group: String,
    /// Artifact identifier.
    pub artifact: String,
    /// Version string.
    pub version: String,
}
impl fmt::Display for ArtifactCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.group, self.artifact, self.version)
    }
}
impl FromStr for ArtifactCoord {
    type Err = MavenError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (ga, version) = s
            .rsplit_once(':')
            .ok_or_else(|| MavenError::Invalid(format!("invalid coordinate {s}")))?;
        let ga: GroupArtifact = ga.parse()?;
        if version.is_empty() {
            return Err(MavenError::Invalid(format!("invalid coordinate {s}")));
        }
        Ok(Self {
            group: ga.group,
            artifact: ga.artifact,
            version: version.into(),
        })
    }
}
/// Group and artifact wildcard exclusion.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Deserialize,
    serde::Serialize,
    rkyv::Archive,
    rkyv::Serialize,
    rkyv::Deserialize,
)]
pub struct ExclusionPattern {
    /// Group identifier or `*`.
    #[serde(default = "wildcard")]
    pub group: String,
    /// Artifact identifier or `*`.
    #[serde(alias = "module", default = "wildcard")]
    pub artifact: String,
}
fn wildcard() -> String {
    "*".into()
}
impl ExclusionPattern {
    /// Returns whether this pattern excludes an identity.
    pub fn matches(&self, group: &str, artifact: &str) -> bool {
        (self.group == "*" || self.group == group)
            && (self.artifact == "*" || self.artifact == artifact)
    }
}

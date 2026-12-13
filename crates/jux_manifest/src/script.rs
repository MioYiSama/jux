use crate::{ManifestError, Repository, manifest::validate_repositories};
use serde::Deserialize;

/// Metadata from a leading `/// jux` Java comment block.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ScriptHeader {
    /// JDK selection.
    pub java: Option<String>,
    /// JDK vendor.
    pub vendor: Option<String>,
    /// Enable preview features.
    pub preview: bool,
    /// Java release target.
    pub release: Option<String>,
    /// Maven dependency coordinates.
    pub dependencies: Vec<String>,
    /// Maven BOM coordinates.
    pub boms: Vec<String>,
    /// Additional repositories.
    pub repositories: Vec<Repository>,
    /// JVM arguments.
    pub args: Vec<String>,
}
impl ScriptHeader {
    /// Parse the optional header at the beginning of Java source.
    ///
    /// A missing header returns `None`; a malformed or unterminated header is an error.
    ///
    /// # Errors
    /// Returns an error for invalid TOML, credentials, or a missing closing marker.
    pub fn parse(source: &str) -> Result<Option<Self>, ManifestError> {
        let mut lines = source.trim_start_matches('\u{feff}').lines();
        let Some(first) = lines.by_ref().find(|line| !line.trim().is_empty()) else {
            return Ok(None);
        };
        if first.trim() != "/// jux" {
            return Ok(None);
        }
        let mut text = String::new();
        let mut closed = false;
        for line in lines {
            let line = line.trim_start();
            let Some(rest) = line.strip_prefix("///") else {
                return Err(ManifestError::new("<script>", "unterminated jux header"));
            };
            if rest.trim().is_empty() {
                closed = true;
                break;
            }
            text.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            text.push('\n');
        }
        if !closed {
            return Err(ManifestError::new("<script>", "unterminated jux header"));
        }
        // Reuse repository credential checks while leaving script-specific fields untouched.
        validate_repositories(&text, std::path::Path::new("<script>"))?;
        toml::from_str(&text)
            .map(Some)
            .map_err(|e: toml::de::Error| ManifestError::new("<script>", e.to_string()))
    }
}

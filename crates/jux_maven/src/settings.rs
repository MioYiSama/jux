use crate::{MavenError, pom::parse_xml};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
/// Repository credentials. Debug output never includes secrets.
#[derive(Clone, Default, serde::Deserialize)]
pub struct Credentials {
    /// User name for HTTP basic authentication.
    pub username: Option<String>,
    /// Password for HTTP basic authentication.
    pub password: Option<String>,
    /// Bearer token.
    pub token: Option<String>,
}
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(<redacted>)")
    }
}
/// A Maven repository mirror rule.
#[derive(Debug, Clone)]
pub struct Mirror {
    /// Mirror server identifier.
    pub id: String,
    /// Mirror base URL.
    pub url: String,
    /// Maven mirrorOf expression.
    pub mirror_of: String,
}
impl Mirror {
    /// Returns whether this rule matches a repository.
    pub fn matches(&self, id: &str, url: &str) -> bool {
        let mut matched = false;
        for rule in self.mirror_of.split(',').map(str::trim) {
            if rule == format!("!{id}") {
                return false;
            }
            if rule == id
                || rule == "*"
                || (rule == "external:*"
                    && !url.starts_with("file:")
                    && !url.contains("localhost")
                    && !url.contains("127.0.0.1")
                    && !url.contains("[::1]"))
            {
                matched = true;
            }
        }
        matched
    }
}
/// Read-only Maven settings and credentials.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// Configured mirror rules.
    pub mirrors: Vec<Mirror>,
    /// Repository credentials by server identifier.
    pub servers: BTreeMap<String, Credentials>,
    /// Optional Maven local repository override.
    pub local_repository: Option<PathBuf>,
}
impl Settings {
    /// Reads settings from an XML file.
    ///
    /// # Errors
    /// Returns I/O or malformed XML errors.
    pub fn load(path: &Path) -> Result<Self, MavenError> {
        let xml = parse_xml(&fs::read_to_string(path)?)?;
        let root = xml
            .child("settings")
            .ok_or_else(|| MavenError::Invalid("missing settings element".into()))?;
        let mirrors = root
            .list("mirrors", "mirror")
            .filter_map(|n| {
                Some(Mirror {
                    id: n.value("id")?.into(),
                    url: n.value("url")?.into(),
                    mirror_of: n.value("mirrorOf")?.into(),
                })
            })
            .collect();
        let servers = root
            .list("servers", "server")
            .filter_map(|n| {
                Some((
                    n.value("id")?.into(),
                    Credentials {
                        username: n.value("username").map(str::to_owned),
                        password: n.value("password").map(str::to_owned),
                        token: None,
                    },
                ))
            })
            .collect();
        Ok(Self {
            mirrors,
            servers,
            local_repository: root.value("localRepository").map(PathBuf::from),
        })
    }
    /// Loads a private TOML credentials file, rejecting permissive Unix modes.
    ///
    /// # Errors
    /// Returns an error for unsafe permissions, malformed TOML, or I/O failures.
    pub fn load_credentials(&mut self, path: &Path) -> Result<(), MavenError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
                return Err(MavenError::Invalid(format!(
                    "credentials {} have unsafe permissions; chmod 600",
                    path.display()
                )));
            }
        }
        let text = fs::read_to_string(path)?;
        let entries: BTreeMap<String, Credentials> = toml::from_str(&text)
            .map_err(|_| MavenError::Invalid(format!("invalid credentials: {}", path.display())))?;
        self.servers.extend(entries);
        Ok(())
    }
    pub(crate) fn credentials(&self, id: &str) -> Option<Credentials> {
        let prefix = format!(
            "JUX_REPO_{}",
            id.chars()
                .map(|c| if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                })
                .collect::<String>()
        );
        let token = std::env::var(format!("{prefix}_TOKEN")).ok();
        let username = std::env::var(format!("{prefix}_USERNAME")).ok();
        let password = std::env::var(format!("{prefix}_PASSWORD")).ok();
        if token.is_some() || (username.is_some() && password.is_some()) {
            Some(Credentials {
                username,
                password,
                token,
            })
        } else {
            self.servers.get(id).cloned()
        }
    }
}

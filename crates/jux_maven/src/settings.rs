use crate::{MavenError, pom::parse_xml};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
fn normalized_repository_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}
fn ambiguous_credentials(first: &str, second: &str) -> MavenError {
    let (first, second) = if first <= second {
        (first, second)
    } else {
        (second, first)
    };
    MavenError::Invalid(format!(
        "ambiguous repository credentials: repository ids {first:?} and {second:?} share environment prefix JUX_REPO_{}",
        normalized_repository_id(first)
    ))
}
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
    /// Rejects repository IDs that normalize to one credential environment prefix.
    ///
    /// # Errors
    /// Returns an error naming the two conflicting IDs.
    pub(crate) fn validate_repository_ids<'a>(
        &self,
        repository_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), MavenError> {
        let mut ids: Vec<&str> = repository_ids.into_iter().collect();
        ids.extend(self.servers.keys().map(String::as_str));
        ids.sort_unstable();
        ids.dedup();
        let mut seen: BTreeMap<String, &str> = BTreeMap::new();
        for id in ids {
            let normalized = normalized_repository_id(id);
            if let Some(previous) = seen.insert(normalized, id)
                && previous != id
            {
                return Err(ambiguous_credentials(previous, id));
            }
        }
        Ok(())
    }
    /// Resolves credentials for a repository ID.
    ///
    /// Environment variables (`JUX_REPO_<ID>_TOKEN`, or both `_USERNAME` and
    /// `_PASSWORD`) take precedence over the `servers` table. When both are
    /// present, token authentication takes precedence over basic authentication.
    ///
    /// # Errors
    /// Returns an error when a server entry folds to the same environment prefix
    /// as `id`.
    pub(crate) fn try_credentials(&self, id: &str) -> Result<Option<Credentials>, MavenError> {
        let normalized = normalized_repository_id(id);
        if let Some(other) = self
            .servers
            .keys()
            .find(|other| other.as_str() != id && normalized_repository_id(other) == normalized)
        {
            return Err(ambiguous_credentials(other, id));
        }
        let prefix = format!("JUX_REPO_{normalized}");
        let token = std::env::var(format!("{prefix}_TOKEN")).ok();
        let username = std::env::var(format!("{prefix}_USERNAME")).ok();
        let password = std::env::var(format!("{prefix}_PASSWORD")).ok();
        if token.is_some() || (username.is_some() && password.is_some()) {
            Ok(Some(Credentials {
                username,
                password,
                token,
            }))
        } else {
            Ok(self.servers.get(id).cloned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, sync::Mutex};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        key: &'static str,
        previous: Option<OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: credential tests serialize environment mutation with ENV_LOCK and only
            // mutate JUX_REPO_MY_REPO_* keys that no other test reads concurrently.
            unsafe { std::env::set_var(key, value) };
            Self { key, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            // SAFETY: the guard is dropped while ENV_LOCK is still held by the test.
            unsafe {
                match &self.previous {
                    Some(value) => std::env::set_var(self.key, value),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    #[test]
    fn documented_env_token_resolves_and_overrides_server_table() {
        let _lock = ENV_LOCK.lock().expect("environment lock");
        let marker = format!("env_token_{}", std::process::id());
        let _token = EnvGuard::set("JUX_REPO_MY_REPO_TOKEN", &marker);
        let _username = EnvGuard::set("JUX_REPO_MY_REPO_USERNAME", "env-user");
        let _password = EnvGuard::set("JUX_REPO_MY_REPO_PASSWORD", "env-password");
        let mut settings = Settings::default();
        settings.servers.insert(
            "my-repo".into(),
            Credentials {
                username: Some("table-user".into()),
                password: Some("table-password".into()),
                token: Some("table-token".into()),
            },
        );
        let resolved = settings
            .try_credentials("my-repo")
            .expect("unique repository id")
            .expect("environment credentials");
        assert_eq!(
            resolved.token.as_deref(),
            Some(marker.as_str()),
            "documented JUX_REPO_MY_REPO_TOKEN must override the server table"
        );
        assert_eq!(resolved.username.as_deref(), Some("env-user"));
        assert_eq!(resolved.password.as_deref(), Some("env-password"));
        let rendered = format!("{resolved:?} {settings:?}");
        for secret in [
            marker.as_str(),
            "env-user",
            "env-password",
            "table-token",
            "table-password",
        ] {
            assert!(!rendered.contains(secret), "secret leaked in debug output");
        }
    }

    #[test]
    fn colliding_repository_ids_fail_without_leaking_secrets() {
        let _lock = ENV_LOCK.lock().expect("environment lock");
        let marker = format!("collision_token_{}", std::process::id());
        let _token = EnvGuard::set("JUX_REPO_MY_REPO_TOKEN", &marker);
        let mut settings = Settings::default();
        settings.servers.insert(
            "my-repo".into(),
            Credentials {
                username: Some("table-user".into()),
                password: Some("table-password".into()),
                token: Some("table-token".into()),
            },
        );
        assert!(
            settings
                .try_credentials("my-repo")
                .expect("unique id")
                .is_some()
        );
        let error = settings
            .validate_repository_ids(["my-repo", "my_repo"])
            .expect_err("normalized collision must fail");
        let rendered = format!("{error} {error:?}");
        assert!(
            rendered.contains("\"my-repo\"") && rendered.contains("\"my_repo\""),
            "error must name both ids: {rendered}"
        );
        for secret in [marker.as_str(), "table-token", "table-password"] {
            assert!(!rendered.contains(secret), "secret leaked in error");
        }
        settings.servers.insert(
            "my_repo".into(),
            Credentials {
                username: Some("other-user".into()),
                password: Some("other-password".into()),
                token: None,
            },
        );
        for id in ["my-repo", "my_repo"] {
            let error = settings
                .try_credentials(id)
                .expect_err("ambiguous server ids must fail");
            let rendered = format!("{error} {error:?}");
            assert!(
                rendered.contains("\"my-repo\"") && rendered.contains("\"my_repo\""),
                "error must name both ids: {rendered}"
            );
            for secret in [
                marker.as_str(),
                "table-token",
                "table-password",
                "other-password",
            ] {
                assert!(!rendered.contains(secret), "secret leaked in error");
            }
        }
        let mut unique = Settings::default();
        unique
            .servers
            .insert("my-repo".into(), Credentials::default());
        unique
            .validate_repository_ids(["my-repo", "other_repo"])
            .expect("unique normalized ids remain valid");
    }
}

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use jux_base::{ReleaseTarget, Sha256Digest};
use jux_cache::{FileLockGuard, JuxDirs};
use serde::{Deserialize, Serialize};
use toml::Table;

use crate::{JdkError, JdkRelease, Result, ToolchainRequest, index, install, spec::version_key};

/// Persistent user-level JDK settings.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct GlobalConfig {
    /// Default toolchain specification.
    pub default_jdk: Option<String>,
    /// Mirror preference (`cernet`, `upstream`, or a mirror base URL).
    pub jdk_mirror: Option<String>,
    /// Optional remote sparse index URL.
    pub jdk_index_url: Option<String>,
    /// Whether commands may install missing toolchains.
    pub auto_install: Option<bool>,
}

/// A completed managed installation or an adopted JDK.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InstalledJdk {
    /// Stable installation identifier.
    pub id: String,
    /// Distribution name.
    pub vendor: String,
    /// Full version.
    pub version: String,
    /// Release channel, `ga` or `ea`.
    pub channel: String,
    /// Normalized Java home.
    pub home: PathBuf,
    /// Whether the home belongs to the user rather than jux.
    #[serde(default)]
    pub adopted: bool,
}

impl InstalledJdk {
    /// Returns the feature number from a modern Java or legacy Java 8 version.
    ///
    /// # Errors
    /// Returns an error if the version has no supported feature release.
    pub fn feature_release(&self) -> Result<ReleaseTarget> {
        self.version
            .strip_prefix("1.")
            .unwrap_or(&self.version)
            .split(['.', '_', '-', '+'])
            .next()
            .unwrap_or_default()
            .parse()
            .map_err(|_| {
                JdkError::Invalid(format!("invalid Java feature release: {}", self.version))
            })
    }
}

/// Access to the local installation store and configured index.
#[derive(Debug)]
pub struct JdkManager {
    pub(crate) dirs: JuxDirs,
}

impl JdkManager {
    /// Discovers the configured Jux directories.
    ///
    /// # Errors
    /// Returns an error if the home directory cannot be determined.
    pub fn discover() -> Result<Self> {
        Ok(Self {
            dirs: JuxDirs::discover()?,
        })
    }

    /// Loads global configuration without contacting the network.
    ///
    /// # Errors
    /// Returns an error if the configuration cannot be read or parsed.
    pub fn config(&self) -> Result<GlobalConfig> {
        let path = self.dirs.config_file();
        match fs::read_to_string(&path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GlobalConfig::default()),
            Err(e) => Err(crate::io_error("cannot read", &path, e)),
        }
    }

    /// Lists completed installations without accessing the network.
    ///
    /// # Errors
    /// Returns an error if the installation directory cannot be read.
    pub fn list(&self) -> Result<Vec<InstalledJdk>> {
        let jdks_dir = self.dirs.jdks_dir();
        let entries = match fs::read_dir(&jdks_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(crate::io_error("cannot read", &jdks_dir, e)),
        };
        let mut result = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| crate::io_error("cannot read", &jdks_dir, e))?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|e| crate::io_error("cannot inspect", &path, e))?;
            if !file_type.is_dir() {
                continue;
            }
            let meta = path.join(".jux-jdk-meta.json");
            let data = match fs::read(&meta) {
                Ok(data) => data,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(crate::io_error("cannot read", &meta, e)),
            };
            let Ok(jdk) = serde_json::from_slice::<InstalledJdk>(&data) else {
                continue;
            };
            if entry.file_name() != std::ffi::OsStr::new(&jdk.id) {
                continue;
            }
            let java = java_path(&jdk.home);
            match fs::metadata(&java) {
                Ok(metadata) if metadata.is_file() => result.push(jdk),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(crate::io_error("cannot inspect", &java, e)),
            }
        }
        result.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(result)
    }

    /// Loads the embedded and configured sparse index.
    ///
    /// # Errors
    /// Returns an error if the configured index cannot be loaded or validated.
    pub fn available(&self) -> Result<Vec<JdkRelease>> {
        self.available_with(&self.config()?)
    }

    fn available_with(&self, config: &GlobalConfig) -> Result<Vec<JdkRelease>> {
        let environment = env_setting("JUX_JDK_INDEX_URL")?;
        index::load(
            &self.dirs,
            environment.as_deref().or(config.jdk_index_url.as_deref()),
        )
    }

    /// Installs the newest matching indexed release.
    ///
    /// # Errors
    /// Returns an error for an invalid request, failed download or unsafe archive.
    pub fn install(&self, spec: &str) -> Result<InstalledJdk> {
        let detector = index::SystemRegionDetector::from_env()?;
        self.install_with_detector(spec, &detector)
    }

    /// Installs a release using the supplied region detector.
    ///
    /// # Errors
    /// Returns an error for an invalid request, failed download or unsafe archive.
    pub fn install_with_detector(
        &self,
        spec: &str,
        detector: &dyn index::RegionDetector,
    ) -> Result<InstalledJdk> {
        let request: ToolchainRequest = spec.parse()?;
        let config = self.config()?;
        let release = self
            .available_with(&config)?
            .into_iter()
            .filter(|r| request.matches(&r.vendor, &r.version, &r.channel))
            .max_by(|a, b| release_order(&a.vendor, &a.version, &b.vendor, &b.version))
            .ok_or_else(|| JdkError::NotFound(spec.into()))?;
        install::install(self, &release, &config, detector)
    }

    /// Adopts an existing Java home without changing it.
    ///
    /// # Errors
    /// Returns an error if the directory is not a JDK or metadata cannot be written.
    pub fn adopt(&self, path: &Path) -> Result<InstalledJdk> {
        let home = normalize_home(path)?.canonicalize()?;
        let mut jdk = inspect(&home)?;
        jdk.adopted = true;
        // Distinct homes with identical release versions must remain independently removable.
        let hash = Sha256Digest::hash(home.as_os_str().as_encoded_bytes()).to_hex();
        jdk.id = format!(
            "{}-{}-adopted-{}",
            safe(&jdk.vendor),
            safe(&jdk.version),
            &hash[..12]
        );
        let parent = self.dirs.jdks_dir();
        let target = parent.join(&jdk.id);
        let _guard =
            FileLockGuard::acquire(self.dirs.jdk_locks_dir().join(format!("{}.lock", jdk.id)))?;
        if target.exists() {
            let existing: InstalledJdk =
                serde_json::from_slice(&fs::read(target.join(".jux-jdk-meta.json"))?)?;
            if existing.adopted && existing.home == jdk.home {
                return Ok(existing);
            }
            return Err(JdkError::Invalid(format!(
                "installation already exists: {}",
                target.display()
            )));
        }
        let prefix = format!(".tmp-{}~", jdk.id);
        jux_cache::StagingDir::cleanup_stale(&parent, &prefix)?;
        let stage = jux_cache::StagingDir::new_in(&parent, &prefix)?;
        index::atomic_write(
            &stage.path().join(".jux-jdk-meta.json"),
            &serde_json::to_vec(&jdk)?,
        )?;
        stage.publish_atomic(&target)?;
        Ok(jdk)
    }

    /// Discovers existing JDKs in conventional system locations.
    ///
    /// # Errors
    /// Returns an error when an accessible system directory cannot be enumerated.
    pub fn discover_system(&self) -> Result<Vec<InstalledJdk>> {
        let mut roots = vec![
            PathBuf::from("/Library/Java/JavaVirtualMachines"),
            PathBuf::from("/usr/lib/jvm"),
        ];
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            roots.push(PathBuf::from(home).join(".sdkman/candidates/java"));
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            let p = PathBuf::from(program_files);
            roots.push(p.join("Java"));
            roots.push(p.join("Eclipse Adoptium"));
        }
        let mut found = Vec::new();
        for root in roots {
            let entries = match fs::read_dir(root) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let path = entry?.path();
                if let Ok(home) =
                    normalize_home(&path).and_then(|p| p.canonicalize().map_err(Into::into))
                    && !found.iter().any(|jdk: &InstalledJdk| jdk.home == home)
                    && let Ok(jdk) = inspect(&home)
                {
                    found.push(jdk);
                }
            }
        }
        found.sort_by(|a, b| a.home.cmp(&b.home));
        Ok(found)
    }

    /// Removes a managed installation or unregisters an adopted JDK.
    ///
    /// # Errors
    /// Returns an error when the request is ambiguous, absent, or removal fails.
    pub fn uninstall(&self, spec: &str) -> Result<()> {
        let entries = self.list()?;
        let mut matches: Vec<_> = entries.iter().filter(|j| j.id == spec).collect();
        if matches.is_empty() {
            let request: ToolchainRequest = spec.parse()?;
            matches = entries
                .iter()
                .filter(|j| request.matches(&j.vendor, &j.version, &j.channel))
                .collect();
        }
        if matches.len() != 1 {
            return Err(JdkError::Invalid(format!(
                "expected one installed JDK for {spec}, found {}",
                matches.len()
            )));
        }
        let jdk = matches[0];
        let _guard =
            FileLockGuard::acquire(self.dirs.jdk_locks_dir().join(format!("{}.lock", jdk.id)))?;
        fs::remove_dir_all(self.dirs.jdks_dir().join(&jdk.id))?;
        Ok(())
    }

    /// Sets the user default while preserving other configuration fields.
    ///
    /// # Errors
    /// Returns an error if the specification or configuration is invalid.
    pub fn set_default(&self, spec: &str) -> Result<()> {
        let _: ToolchainRequest = spec.parse()?;
        let path = self.dirs.config_file();
        let _guard = FileLockGuard::acquire(path.with_extension("lock"))?;
        let permissions = config_permissions(&path)?;
        let mut value: toml::Value = match fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::Value::Table(Table::new()),
            Err(e) => return Err(e.into()),
        };
        value
            .as_table_mut()
            .ok_or_else(|| JdkError::Invalid("configuration is not a table".into()))?
            .insert("default_jdk".into(), toml::Value::String(spec.into()));
        publish_config(
            &path,
            toml::to_string_pretty(&value)?.as_bytes(),
            permissions,
        )
    }

    /// Pins a toolchain in a project's `jux.toml`, preserving other settings.
    ///
    /// # Errors
    /// Returns an error if the specification or project configuration is invalid.
    pub fn pin(&self, project: &Path, spec: &str) -> Result<()> {
        let _: ToolchainRequest = spec.parse()?;
        let path = project.join("jux.toml");
        fs::create_dir_all(project)?;
        let _guard = FileLockGuard::acquire_project_config(&path)?;
        let permissions = config_permissions(&path)?;
        let original = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut document = original
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| JdkError::Invalid(e.to_string()))?;
        let toolchain_entry = document
            .as_table_mut()
            .entry("toolchain")
            .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
        if toolchain_entry
            .as_value()
            .and_then(toml_edit::Value::as_str)
            .is_some()
        {
            // Preserve shorthand formatting and decor; replace only the spec string.
            if let Some(value) = toolchain_entry.as_value_mut() {
                let mut replacement = toml_edit::Value::from(spec);
                *replacement.decor_mut() = value.decor().clone();
                *value = replacement;
            }
            let updated = document.to_string();
            if updated == original && path.exists() {
                return Ok(());
            }
            return publish_config(&path, updated.as_bytes(), permissions);
        }
        let toolchain = toolchain_entry
            .as_table_like_mut()
            .ok_or_else(|| JdkError::Invalid("toolchain is not a table".into()))?;
        let mut selectors = ["jdk", "java", "version"]
            .into_iter()
            .filter(|key| toolchain.contains_key(key));
        let key = selectors.next().unwrap_or("jdk");
        if selectors.next().is_some() {
            return Err(JdkError::Invalid("multiple toolchain selectors".into()));
        }
        // The new spec determines both vendor and channel independently of the old pin.
        toolchain.remove("vendor");
        toolchain.remove("preview");
        if toolchain
            .get("workspace")
            .and_then(toml_edit::Item::as_bool)
            == Some(true)
        {
            toolchain.remove("workspace");
        }
        let mut value = toml_edit::Value::from(spec);
        if let Some(old) = toolchain.get(key).and_then(toml_edit::Item::as_value) {
            *value.decor_mut() = old.decor().clone();
        }
        toolchain.insert(key, toml_edit::Item::Value(value));
        let updated = document.to_string();
        if updated == original && path.exists() {
            return Ok(());
        }
        publish_config(&path, updated.as_bytes(), permissions)
    }

    /// Resolves a toolchain locally, without network or async runtime initialization.
    ///
    /// # Errors
    /// Returns an error when the selected toolchain is invalid or not installed.
    pub fn resolve(&self, cwd: &Path, explicit: Option<&str>) -> Result<InstalledJdk> {
        let spec = self.selected_spec(cwd, explicit)?;
        self.resolve_spec(&spec)
    }

    /// Resolves a configured toolchain locally, or returns `None` when none is selected.
    ///
    /// # Errors
    /// Returns an error when configuration is invalid or the selected toolchain is not installed.
    pub fn resolve_if_configured(
        &self,
        cwd: &Path,
        explicit: Option<&str>,
    ) -> Result<Option<InstalledJdk>> {
        self.selected_spec_if_configured(cwd, explicit)?
            .map(|spec| self.resolve_spec(&spec))
            .transpose()
    }

    /// Resolves a toolchain, installing it only if global `auto_install` is enabled.
    /// Unlike [`Self::resolve`], this is intended for interactive management commands.
    ///
    /// # Errors
    /// Returns configuration, resolution, or installation errors.
    pub fn resolve_or_install(&self, cwd: &Path, explicit: Option<&str>) -> Result<InstalledJdk> {
        let spec = self.selected_spec(cwd, explicit)?;
        self.resolve_or_install_spec(&spec)
    }

    fn resolve_or_install_spec(&self, spec: &str) -> Result<InstalledJdk> {
        match self.resolve_spec(spec) {
            Err(JdkError::NotFound(_)) if self.config()?.auto_install == Some(true) => {
                self.install(spec)
            }
            result => result,
        }
    }

    /// Resolves a configured JDK, or a host JDK if there is no toolchain configuration.
    ///
    /// A missing pin is an error, not permission to use an unrelated host version.
    /// Explicit filesystem paths resolve directly to an installed JDK home.
    ///
    /// # Errors
    /// Returns invalid configuration, missing toolchain, or installation errors.
    pub fn resolve_execution_jdk(
        &self,
        cwd: &Path,
        explicit: Option<&str>,
    ) -> Result<InstalledJdk> {
        self.execution_jdk(cwd, explicit, Self::resolve_or_install_spec)
    }

    /// Resolves an execution JDK without downloading or installing it.
    ///
    /// # Errors
    /// Returns invalid configuration or missing toolchain errors.
    pub fn resolve_execution_jdk_offline(
        &self,
        cwd: &Path,
        explicit: Option<&str>,
    ) -> Result<InstalledJdk> {
        self.execution_jdk(cwd, explicit, Self::resolve_spec)
    }

    fn execution_jdk(
        &self,
        cwd: &Path,
        explicit: Option<&str>,
        resolve: impl FnOnce(&Self, &str) -> Result<InstalledJdk>,
    ) -> Result<InstalledJdk> {
        if let Some(path) = explicit.filter(|s| s.contains(['/', '\\'])) {
            return inspect_compiler_home(&cwd.join(path));
        }
        if let Some(spec) = self.selected_spec_if_configured(cwd, explicit)? {
            return resolve(self, &spec);
        }
        if let Some(jdk) = host_jdks().next() {
            return Ok(jdk);
        }
        self.discover_system()?
            .into_iter()
            .filter(|jdk| compiler_path(&jdk.home).is_file())
            .max_by(compare_installed)
            .ok_or_else(|| {
                JdkError::NotFound("set JAVA_HOME, add a JDK to PATH, or pin a toolchain".into())
            })
    }

    /// Finds a local Java 17+ compiler host, preferring the target JDK if eligible.
    ///
    /// Callers using explicit legacy `-source`/`-target` should use the target's compiler directly.
    ///
    /// # Errors
    /// Returns errors reading local JDK locations or the target release.
    pub fn resolve_daemon_host_jdk(
        &self,
        _cwd: &Path,
        target_jdk: &InstalledJdk,
    ) -> Result<Option<InstalledJdk>> {
        let modern = |jdk: &InstalledJdk| {
            jdk.feature_release()
                .is_ok_and(|release| release >= ReleaseTarget::JAVA_17)
                && compiler_path(&jdk.home).is_file()
        };
        if modern(target_jdk) {
            return Ok(Some(target_jdk.clone()));
        }
        if let Some(jdk) = host_jdks().find(modern) {
            return Ok(Some(jdk));
        }
        Ok(self
            .list()?
            .into_iter()
            .chain(self.discover_system()?)
            .filter(modern)
            .max_by(compare_installed))
    }

    fn selected_spec<'spec>(
        &self,
        cwd: &Path,
        explicit: Option<&'spec str>,
    ) -> Result<std::borrow::Cow<'spec, str>> {
        self.selected_spec_if_configured(cwd, explicit)?
            .ok_or_else(|| JdkError::NotFound("no default toolchain configured".into()))
    }

    fn selected_spec_if_configured<'spec>(
        &self,
        cwd: &Path,
        explicit: Option<&'spec str>,
    ) -> Result<Option<std::borrow::Cow<'spec, str>>> {
        if let Some(spec) = explicit {
            return Ok(Some(spec.into()));
        }
        let selected = match env_setting("JUX_JDK")? {
            Some(spec) => Some(spec),
            None => match project_spec(cwd)? {
                Some(spec) => Some(spec),
                None => self.config()?.default_jdk,
            },
        };
        Ok(selected.map(Into::into))
    }

    fn resolve_spec(&self, spec: &str) -> Result<InstalledJdk> {
        let request: ToolchainRequest = spec.parse()?;
        self.list()?
            .into_iter()
            .filter(|j| request.matches(&j.vendor, &j.version, &j.channel))
            .max_by(|a, b| {
                release_order(&a.vendor, &a.version, &b.vendor, &b.version)
                    .then_with(|| b.id.cmp(&a.id))
            })
            .ok_or_else(|| JdkError::NotFound(spec.to_owned()))
    }

    /// Resolves an installed tool to its executable path, locally only.
    ///
    /// # Errors
    /// Returns an error if no JDK or executable matches.
    pub fn resolve_tool(&self, cwd: &Path, explicit: Option<&str>, tool: &str) -> Result<PathBuf> {
        if tool.is_empty() || !tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(JdkError::Invalid("invalid tool name".into()));
        }
        let jdk = self.resolve(cwd, explicit)?;
        let name = if cfg!(windows) {
            format!("{tool}.exe")
        } else {
            tool.to_owned()
        };
        let path = jdk.home.join("bin").join(name);
        if !path.is_file() {
            return Err(JdkError::NotFound(path.display().to_string()));
        }
        Ok(path)
    }
}

fn config_permissions(path: &Path) -> Result<Option<fs::Permissions>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let permissions = metadata.permissions();
    if !metadata.is_file() || permissions.readonly() {
        return Err(JdkError::Invalid(format!(
            "{} is not a writable regular file",
            path.display()
        )));
    }
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    Ok(Some(permissions))
}

fn publish_config(path: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| JdkError::Invalid("invalid path".into()))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    if let Some(permissions) = permissions {
        file.as_file().set_permissions(permissions)?;
        file.as_file().sync_all()?;
        if config_permissions(path)?.is_none() {
            return Err(JdkError::Invalid(format!(
                "{} no longer exists",
                path.display()
            )));
        }
        file.persist(path).map_err(|error| error.error)?;
    } else {
        file.as_file().sync_all()?;
        file.persist_noclobber(path).map_err(|error| error.error)?;
    }
    Ok(())
}

fn compiler_path(home: &Path) -> PathBuf {
    home.join("bin")
        .join(if cfg!(windows) { "javac.exe" } else { "javac" })
}

fn inspect_compiler_home(home: &Path) -> Result<InstalledJdk> {
    let home = normalize_home(home)?.canonicalize()?;
    if !compiler_path(&home).is_file() {
        return Err(JdkError::NotFound(
            compiler_path(&home).display().to_string(),
        ));
    }
    inspect(&home)
}

fn host_jdks() -> impl Iterator<Item = InstalledJdk> {
    let java_home = std::env::var_os("JAVA_HOME");
    let path = std::env::var_os("PATH");
    let path_homes: Vec<_> = path
        .as_ref()
        .map_or_else(Vec::new, |path| std::env::split_paths(path).collect());
    java_home
        .into_iter()
        .filter_map(|home| inspect_compiler_home(Path::new(&home)).ok())
        .chain(path_homes.into_iter().filter_map(|dir| {
            let javac = dir
                .join(if cfg!(windows) { "javac.exe" } else { "javac" })
                .canonicalize()
                .ok()?;
            inspect_compiler_home(javac.parent()?.parent()?).ok()
        }))
}

fn compare_installed(a: &InstalledJdk, b: &InstalledJdk) -> std::cmp::Ordering {
    release_order(&a.vendor, &a.version, &b.vendor, &b.version).then_with(|| b.home.cmp(&a.home))
}

fn env_setting(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(JdkError::Invalid(format!("{name} is not valid UTF-8")))
        }
    }
}

fn release_order(
    vendor: &str,
    version: &str,
    other_vendor: &str,
    other_version: &str,
) -> std::cmp::Ordering {
    version_key(version)
        .cmp(&version_key(other_version))
        .then_with(|| (vendor == "temurin").cmp(&(other_vendor == "temurin")))
        .then_with(|| other_vendor.cmp(vendor))
        .then_with(|| version.cmp(other_version))
}

pub(crate) fn safe(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect()
}
pub(crate) fn java_path(home: &Path) -> PathBuf {
    home.join("bin")
        .join(if cfg!(windows) { "java.exe" } else { "java" })
}
pub(crate) fn normalize_home(path: &Path) -> Result<PathBuf> {
    if java_path(path).is_file() {
        return Ok(path.to_owned());
    }
    let mac = path.join("Contents/Home");
    if java_path(&mac).is_file() {
        return Ok(mac);
    }
    Err(JdkError::Invalid(format!(
        "not a JDK home: {}",
        path.display()
    )))
}
fn inspect(home: &Path) -> Result<InstalledJdk> {
    let release = fs::read_to_string(home.join("release"))?;
    let field = |key: &str| {
        release.lines().find_map(|line| {
            line.strip_prefix(key)
                .and_then(|s| s.strip_prefix('='))
                .map(|s| s.trim().trim_matches('"').to_owned())
        })
    };
    let version = field("JAVA_VERSION")
        .ok_or_else(|| JdkError::Invalid("JDK release lacks JAVA_VERSION".into()))?;
    let implementor = field("IMPLEMENTOR")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let vendor = if implementor.contains("adoptium") || implementor.contains("temurin") {
        "temurin"
    } else if implementor.contains("amazon") || implementor.contains("corretto") {
        "corretto"
    } else if implementor.contains("azul") || implementor.contains("zulu") {
        "zulu"
    } else if implementor.contains("graal") {
        "graalvm"
    } else {
        "openjdk"
    }
    .to_owned();
    let channel = if version.contains("-ea") { "ea" } else { "ga" }.to_owned();
    Ok(InstalledJdk {
        id: format!("{}-{}", safe(&vendor), safe(&version)),
        vendor,
        version,
        channel,
        home: home.to_owned(),
        adopted: true,
    })
}
fn project_toolchain(section: &toml::Value) -> Result<Option<String>> {
    if let Some(spec) = section.as_str() {
        return Ok(Some(spec.to_owned()));
    }
    let table = section
        .as_table()
        .ok_or_else(|| JdkError::Invalid("toolchain must be a table".into()))?;
    let string = |key: &str| {
        table
            .get(key)
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| JdkError::Invalid(format!("toolchain.{key} must be a string")))
            })
            .transpose()
    };
    let spec = string("jdk")?.or(string("java")?).or(string("version")?);
    let preview = table
        .get("preview")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| JdkError::Invalid("toolchain.preview must be a boolean".into()))
        })
        .transpose()?
        .unwrap_or(false);
    let vendor = string("vendor")?;
    Ok(spec.map(|spec| {
        let mut request = String::new();
        if let Some(vendor) = vendor.filter(|vendor| *vendor != "any")
            && !spec.starts_with(vendor)
        {
            request.push_str(vendor);
            request.push('-');
        }
        request.push_str(spec);
        if preview && !spec.contains("-ea") {
            request.push_str("-ea");
        }
        request
    }))
}

fn project_spec(cwd: &Path) -> Result<Option<String>> {
    for dir in cwd.ancestors() {
        let path = dir.join("jux.toml");
        match fs::read_to_string(&path) {
            Ok(text) => {
                let value: toml::Value = toml::from_str(&text)?;
                let section = value
                    .get("toolchain")
                    .or_else(|| value.get("workspace").and_then(|w| w.get("toolchain")));
                if let Some(section) = section
                    && let Some(spec) = project_toolchain(section)?
                {
                    return Ok(Some(spec));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(crate::io_error("cannot read", &path, e)),
        }
        for name in [".java-version", ".sdkmanrc"] {
            let path = dir.join(name);
            match fs::read_to_string(&path) {
                Ok(text) => {
                    let s = if name == ".sdkmanrc" {
                        text.lines().find_map(|l| l.trim().strip_prefix("java="))
                    } else {
                        text.lines().next().map(str::trim)
                    };
                    if let Some(s) = s.filter(|s| !s.is_empty()) {
                        return Ok(Some(s.to_owned()));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(crate::io_error("cannot read", &path, e)),
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{InstalledJdk, PathBuf};

    #[cfg(unix)]
    #[test]
    fn list_and_config_permission_errors_include_path_and_os_source() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        use jux_cache::JuxDirs;

        use super::JdkManager;
        use crate::JdkError;

        fn assert_permission_error(error: JdkError, path: &Path) {
            let JdkError::Io(error) = error else {
                panic!("expected I/O error for {}, got {error:?}", path.display());
            };
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            let message = error.to_string();
            assert!(
                message.contains(&path.display().to_string()),
                "missing failing path in {message:?}"
            );
            assert!(
                message.contains("Permission denied") || message.contains("Access is denied"),
                "missing OS reason in {message:?}"
            );
            let source = std::error::Error::source(&error)
                .and_then(|source| source.downcast_ref::<std::io::Error>())
                .expect("underlying OS error");
            assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
        }

        let temp = tempfile::tempdir().expect("test directory");
        let dirs = JuxDirs::from_root(temp.path()).expect("isolated layout");
        let jdks = dirs.jdks_dir();
        fs::create_dir(&jdks).expect("jdks directory");
        let id = "temurin-21.0.1";
        let entry = jdks.join(id);
        fs::create_dir(&entry).expect("jdk entry");
        let meta = entry.join(".jux-jdk-meta.json");
        fs::write(&meta, b"{}").expect("metadata");
        let config = dirs.config_file();
        fs::write(&config, "").expect("config");

        let manager = JdkManager { dirs };
        fs::set_permissions(&meta, fs::Permissions::from_mode(0o000)).expect("restrict metadata");
        let meta_result = manager.list();
        fs::set_permissions(&meta, fs::Permissions::from_mode(0o600)).expect("restore metadata");
        assert_permission_error(
            meta_result.expect_err("unreadable metadata must fail"),
            &meta,
        );

        fs::set_permissions(&jdks, fs::Permissions::from_mode(0o000)).expect("restrict jdks");
        let list_result = manager.list();
        fs::set_permissions(&jdks, fs::Permissions::from_mode(0o755)).expect("restore jdks");
        assert_permission_error(
            list_result.expect_err("unreadable jdks directory must fail"),
            &jdks,
        );

        fs::set_permissions(&config, fs::Permissions::from_mode(0o000)).expect("restrict config");
        let config_result = manager.config();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("restore config");
        assert_permission_error(
            config_result.expect_err("unreadable config must fail"),
            &config,
        );
    }

    #[test]
    fn feature_release_handles_ga_ea_and_legacy_jdk_versions() {
        let mut jdk = InstalledJdk {
            id: "example".into(),
            vendor: "temurin".into(),
            version: String::new(),
            channel: "ga".into(),
            home: PathBuf::new(),
            adopted: false,
        };
        for (version, release) in [("21.0.5+11", 21), ("1.8.0_392", 8), ("25-ea+12", 25)] {
            version.clone_into(&mut jdk.version);
            assert_eq!(
                jdk.feature_release().expect("valid release").feature(),
                release,
                "{version}"
            );
        }
        "invalid".clone_into(&mut jdk.version);
        assert!(jdk.feature_release().is_err());
    }
}

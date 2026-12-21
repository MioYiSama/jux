use std::env;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Locations for installed JDKs, user configuration, and disposable cache data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JuxDirs {
    data: PathBuf,
    config: PathBuf,
    cache: PathBuf,
}

#[derive(Debug)]
struct PathIoError {
    action: String,
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for PathIoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {}: {}",
            self.action,
            self.path.display(),
            self.source
        )
    }
}

impl std::error::Error for PathIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Wraps an I/O error with the failing path while retaining the OS error as its source.
///
/// The returned error keeps the original [`io::ErrorKind`] and exposes the original
/// [`io::Error`] through [`std::error::Error::source`].
pub fn io_error_with_path(action: &str, path: &Path, source: io::Error) -> io::Error {
    io::Error::new(
        source.kind(),
        PathIoError {
            action: action.to_owned(),
            path: path.to_path_buf(),
            source,
        },
    )
}

#[derive(Clone, Copy)]
enum Layout {
    Xdg,
    AppData,
}

const NATIVE_LAYOUT: Layout = if cfg!(windows) {
    Layout::AppData
} else {
    Layout::Xdg
};

impl JuxDirs {
    /// Resolves XDG directories or Windows `AppData`, honoring explicit jux overrides.
    ///
    /// `JUX_HOME` selects a unified layout instead of the platform defaults.
    /// `JUX_CACHE_DIR`, then `JUX_CACHE`, can override either layout's cache.
    ///
    /// # Errors
    /// Returns an error if a required base directory cannot be resolved.
    pub fn discover() -> io::Result<Self> {
        Self::from_environment(NATIVE_LAYOUT, |key| env::var_os(key).map(PathBuf::from))
    }

    /// Locates all directories beneath an explicit root, without reading environment overrides.
    ///
    /// # Errors
    /// Returns an error if the root cannot be made absolute.
    pub fn from_root(root: impl AsRef<Path>) -> io::Result<Self> {
        let data = std::path::absolute(root)?;
        Ok(Self {
            config: data.join("config.toml"),
            cache: data.join("cache"),
            data,
        })
    }

    fn from_environment(
        layout: Layout,
        lookup: impl Fn(&str) -> Option<PathBuf>,
    ) -> io::Result<Self> {
        let nonempty = |key| lookup(key).filter(|path| !path.as_os_str().is_empty());
        let cache_override = nonempty("JUX_CACHE_DIR")
            .or_else(|| nonempty("JUX_CACHE"))
            .map(std::path::absolute)
            .transpose()?;
        if let Some(root) = nonempty("JUX_HOME") {
            let mut dirs = Self::from_root(root)?;
            if let Some(cache) = cache_override {
                dirs.cache = cache;
            }
            return Ok(dirs);
        }

        let absolute = |key| lookup(key).filter(|path| path.is_absolute());
        let home_key = match layout {
            Layout::Xdg => "HOME",
            Layout::AppData => "USERPROFILE",
        };
        let home = absolute(home_key);
        let platform_dir = |key, fallback: &str| {
            absolute(key)
                .or_else(|| home.as_ref().map(|home| home.join(fallback)))
                .map(|base| base.join("jux"))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("cannot resolve {key}: {home_key} is unset or not absolute"),
                    )
                })
        };
        let (data, config_dir, cache) = match layout {
            Layout::Xdg => (
                platform_dir("XDG_DATA_HOME", ".local/share")?,
                platform_dir("XDG_CONFIG_HOME", ".config")?,
                cache_override.map_or_else(|| platform_dir("XDG_CACHE_HOME", ".cache"), Ok)?,
            ),
            Layout::AppData => {
                let data = platform_dir("LOCALAPPDATA", "AppData/Local")?;
                let config = platform_dir("APPDATA", "AppData/Roaming")?;
                let cache = cache_override.unwrap_or_else(|| data.join("cache"));
                (data, config, cache)
            }
        };
        Ok(Self {
            data,
            config: config_dir.join("config.toml"),
            cache,
        })
    }

    /// Directory containing executable proxies.
    pub fn bin_dir(&self) -> PathBuf {
        self.data.join("bin")
    }
    /// Global configuration file.
    pub fn config_file(&self) -> PathBuf {
        self.config.clone()
    }
    /// Parent directory of installed JDKs.
    pub fn jdks_dir(&self) -> PathBuf {
        self.data.join("jdks")
    }
    /// Directory of per-installation locks.
    pub fn jdk_locks_dir(&self) -> PathBuf {
        self.jdks_dir().join(".locks")
    }
    /// Root of the content-addressed store.
    pub fn cas_dir(&self) -> PathBuf {
        self.cache.join("cas")
    }
    /// Directory containing `config.toml` and user-only credentials.
    pub fn config_home(&self) -> &Path {
        self.config.parent().unwrap_or_else(|| Path::new("."))
    }
    /// Root directory for disposable jux data.
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }
    /// Directory for persistent declaration stubs.
    pub fn stubs_cache_dir(&self) -> PathBuf {
        self.cache.join("stubs")
    }
    /// Directory for checked repository metadata.
    pub fn metadata_cache_dir(&self) -> PathBuf {
        self.cache.join("metadata")
    }
    /// Directory for build output snapshots.
    pub fn build_cache_dir(&self) -> PathBuf {
        self.cache.join("build")
    }
    /// Directory for generated runtime JARs and control files.
    pub fn runtime_dir(&self) -> PathBuf {
        self.cache.join("runtime")
    }
    /// Directory for logical archive names used by JPMS.
    pub fn modulepath_cache_dir(&self) -> PathBuf {
        self.cache.join("modulepath")
    }
    /// Directory containing cached JDK index shards.
    pub fn jdk_index_cache_dir(&self) -> PathBuf {
        self.cache.join("jdk-index")
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{JuxDirs, Layout};

    fn resolve(layout: Layout, variables: &[(&str, &Path)]) -> std::io::Result<JuxDirs> {
        JuxDirs::from_environment(layout, |key| {
            variables
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, path)| path.to_path_buf())
        })
    }

    #[test]
    fn xdg_defaults_ignore_empty_and_relative_values() {
        let temp = tempfile::tempdir().expect("temporary home");
        let home = temp.path();
        let dirs = resolve(
            Layout::Xdg,
            &[
                ("HOME", home),
                ("XDG_DATA_HOME", Path::new("relative/data")),
                ("XDG_CONFIG_HOME", Path::new("")),
            ],
        )
        .expect("XDG defaults");
        assert_eq!(dirs.jdks_dir(), home.join(".local/share/jux/jdks"));
        assert_eq!(dirs.bin_dir(), home.join(".local/share/jux/bin"));
        assert_eq!(dirs.config_file(), home.join(".config/jux/config.toml"));
        assert_eq!(dirs.cas_dir(), home.join(".cache/jux/cas"));
        assert_eq!(dirs.stubs_cache_dir(), home.join(".cache/jux/stubs"));
    }

    #[test]
    fn absolute_xdg_directories_do_not_require_home() {
        let temp = tempfile::tempdir().expect("directory roots");
        let (data, config, cache) = (
            temp.path().join("data"),
            temp.path().join("config"),
            temp.path().join("cache"),
        );
        let env = [
            ("XDG_DATA_HOME", data.as_path()),
            ("XDG_CONFIG_HOME", config.as_path()),
            ("XDG_CACHE_HOME", cache.as_path()),
        ];
        let dirs = resolve(Layout::Xdg, &env).expect("complete XDG layout without HOME");
        assert_eq!(dirs.jdks_dir(), data.join("jux/jdks"));
        assert_eq!(dirs.config_file(), config.join("jux/config.toml"));
        assert_eq!(dirs.jdk_index_cache_dir(), cache.join("jux/jdk-index"));
        assert_eq!(
            resolve(Layout::Xdg, &env[..2])
                .expect_err("no cache root")
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn appdata_separates_local_data_from_roaming_config() {
        let temp = tempfile::tempdir().expect("temporary profile");
        let profile = temp.path();
        let defaults =
            resolve(Layout::AppData, &[("USERPROFILE", profile)]).expect("profile defaults");
        assert_eq!(defaults.bin_dir(), profile.join("AppData/Local/jux/bin"));
        assert_eq!(defaults.jdks_dir(), profile.join("AppData/Local/jux/jdks"));
        assert_eq!(
            defaults.config_file(),
            profile.join("AppData/Roaming/jux/config.toml")
        );
        assert_eq!(
            defaults.cas_dir(),
            profile.join("AppData/Local/jux/cache/cas")
        );

        let (local, roaming) = (profile.join("local"), profile.join("roaming"));
        let redirected = resolve(
            Layout::AppData,
            &[("LOCALAPPDATA", &local), ("APPDATA", &roaming)],
        )
        .expect("redirected AppData without USERPROFILE");
        assert_eq!(redirected.jdks_dir(), local.join("jux/jdks"));
        assert_eq!(redirected.config_file(), roaming.join("jux/config.toml"));
        assert_eq!(redirected.cas_dir(), local.join("jux/cache/cas"));
    }

    #[test]
    fn explicit_jux_roots_override_the_platform_layout() {
        let temp = tempfile::tempdir().expect("directory roots");
        let (root, custom, alias) = (
            temp.path().join("legacy"),
            temp.path().join("primary"),
            temp.path().join("alias"),
        );
        let env = [
            ("JUX_HOME", root.as_path()),
            ("JUX_CACHE", alias.as_path()),
            ("JUX_CACHE_DIR", custom.as_path()),
        ];
        let expected = JuxDirs::from_root(&root).expect("isolated root");
        for layout in [Layout::Xdg, Layout::AppData] {
            assert_eq!(resolve(layout, &env[..1]).expect("explicit root"), expected);
            let dirs = resolve(layout, &env).expect("primary cache override");
            assert_eq!(dirs.config_file(), root.join("config.toml"));
            assert_eq!(dirs.bin_dir(), root.join("bin"));
            assert_eq!(dirs.jdks_dir(), root.join("jdks"));
            assert_eq!(dirs.cas_dir(), custom.join("cas"));
            assert_eq!(
                resolve(layout, &env[..2]).expect("cache alias").cas_dir(),
                alias.join("cas")
            );
        }
        let relative = resolve(Layout::Xdg, &[("JUX_HOME", Path::new("isolated"))])
            .expect("relative explicit root");
        assert_eq!(
            relative.bin_dir(),
            std::env::current_dir()
                .expect("current directory")
                .join(PathBuf::from("isolated/bin"))
        );
    }
}

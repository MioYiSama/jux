//! JEP 247 platform API views over a host image and historical signatures.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use jux_base::{PlatformApiMode, SpecChannel};
use thiserror::Error;

use crate::cache::PhysicalArchiveCache;
use crate::classfile::{ClassfileError, decode_class};
use crate::ct_sym::{CtSymArchive, CtSymError};
use crate::jimage::{JimageArchive, JimageError};

/// The physical source of a platform class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformBackend {
    /// Historical compiler signatures.
    CtSym,
    /// Host runtime image.
    Jimage,
}

/// A platform class and its owning module.
#[derive(Debug)]
pub struct PlatformClass<'a> {
    /// Module owning the class.
    pub module: String,
    /// Classfile or signature bytes, borrowed when stored uncompressed.
    pub bytes: Cow<'a, [u8]>,
    /// Physical source of the bytes.
    pub backend: PlatformBackend,
}

/// Why a platform class is not visible in the requested view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvisibilityReason {
    /// The historical view does not contain a class present in the host image.
    MissingInHistoricalRelease {
        /// Target Java feature release.
        target_release: u16,
        /// Owner in the host image, if present.
        present_in_host_module: Option<String>,
    },
    /// The package is not exported to unnamed modules.
    PackageNotExported {
        /// Owning module.
        module: String,
        /// Internal package name.
        package: String,
        /// Qualified export targets, if any.
        qualified_targets: Vec<String>,
    },
    /// The module is not a default root module.
    ModuleNotResolvedByDefault {
        /// Owning module.
        module: String,
    },
    /// The system module is absent from the selected platform list.
    ModuleNotObservable {
        /// Owning module in the host image.
        module: String,
    },
    /// No matching platform class exists.
    NotFound,
}

/// Result of resolving a class in a platform view.
#[derive(Debug)]
pub enum PlatformLookup<'a> {
    /// A visible class.
    Found(PlatformClass<'a>),
    /// A class was absent or inaccessible.
    Missing(InvisibilityReason),
}

/// Failure constructing or querying a platform view.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// JDK image error.
    #[error(transparent)]
    Jimage(#[from] JimageError),
    /// Historical signature archive error.
    #[error(transparent)]
    CtSym(#[from] CtSymError),
    /// Malformed module descriptor.
    #[error(transparent)]
    Classfile(#[from] ClassfileError),
    /// The host does not provide this historical release.
    #[error("JDK does not support historical release {0}")]
    UnsupportedRelease(u16),
    /// Mode is inconsistent with the host or requires a caller-owned boot classpath.
    #[error("platform mode is incompatible with the host JDK")]
    InvalidMode,
}

#[derive(Clone, Copy)]
enum HostPolicy {
    Unrestricted,
    RuntimeModules,
    LegacyRelease,
    ReleaseSignatures,
}

/// JDK platform catalog. Historical signatures are opened only when requested.
#[derive(Debug)]
pub struct PlatformCatalog<'a> {
    home: PathBuf,
    host_release: u16,
    cache: &'a PhysicalArchiveCache,
    image: Arc<JimageArchive>,
    signatures: OnceLock<Arc<CtSymArchive>>,
}

impl<'a> PlatformCatalog<'a> {
    /// Opens the host image using the shared physical archive cache.
    ///
    /// # Errors
    /// Returns an error if the image cannot be read.
    pub fn new(
        home: &Path,
        host_release: u16,
        cache: &'a PhysicalArchiveCache,
    ) -> Result<Self, PlatformError> {
        Ok(Self {
            home: home.to_owned(),
            host_release,
            cache,
            image: cache.jimage(&home.join("lib/modules"))?,
            signatures: OnceLock::new(),
        })
    }

    fn signatures(&self) -> Result<&CtSymArchive, PlatformError> {
        if let Some(archive) = self.signatures.get() {
            return Ok(archive);
        }
        let archive = self.cache.ct_sym(&self.home.join("lib/ct.sym"))?;
        let _ = self.signatures.set(archive);
        self.signatures
            .get()
            .map(Arc::as_ref)
            .ok_or(PlatformError::InvalidMode)
    }

    /// Probes the host image without imposing visibility restrictions.
    ///
    /// # Errors
    /// Returns an error if the image is malformed or compressed data cannot be read.
    pub fn host_class(
        &self,
        internal_name: &str,
    ) -> Result<Option<PlatformClass<'_>>, PlatformError> {
        let Some((package, _)) = internal_name.rsplit_once('/') else {
            return Ok(None);
        };
        for module in self.image.modules_for_package(&package.replace('/', "."))? {
            if let Some(bytes) = self.image.read_class(&module, internal_name)? {
                return Ok(Some(PlatformClass {
                    module,
                    bytes,
                    backend: PlatformBackend::Jimage,
                }));
            }
        }
        Ok(None)
    }

    /// Resolves a platform class under the requested compiler view.
    ///
    /// # Errors
    /// Returns an error for an invalid mode or unreadable archive or module descriptor.
    pub fn lookup_class(
        &self,
        mode: PlatformApiMode,
        internal_name: &str,
        extra_add_modules: &[&str],
    ) -> Result<PlatformLookup<'_>, PlatformError> {
        let package = internal_name.rsplit_once('/').map_or("", |(pkg, _)| pkg);
        match mode {
            PlatformApiMode::HistoricalRelease(release)
                if release.feature() < self.host_release =>
            {
                let number = release.feature();
                let archive = self.signatures()?;
                if !archive.supports_release(number) {
                    return Err(PlatformError::UnsupportedRelease(number));
                }
                for (module, bytes) in archive.lookup(number, internal_name)? {
                    if number >= 9 {
                        let Some(info) = archive.module_info(number, module)? else {
                            continue;
                        };
                        if let Some(reason) = module_visibility(
                            &info,
                            module,
                            package,
                            extra_add_modules,
                            HostPolicy::RuntimeModules,
                        )? {
                            return Ok(PlatformLookup::Missing(reason));
                        }
                    }
                    return Ok(PlatformLookup::Found(PlatformClass {
                        module: module.to_owned(),
                        bytes,
                        backend: PlatformBackend::CtSym,
                    }));
                }
                let host = self.host_class(internal_name)?;
                Ok(PlatformLookup::Missing(if host.is_some() {
                    InvisibilityReason::MissingInHistoricalRelease {
                        target_release: number,
                        present_in_host_module: host.map(|class| class.module),
                    }
                } else {
                    InvisibilityReason::NotFound
                }))
            }
            PlatformApiMode::CurrentRelease(release) if release.feature() == self.host_release => {
                // JDK 24+ javac uses a same-release signature view, whose module
                // descriptors omit the runtime ModuleResolution attribute. Reproduce
                // that policy using the host image, even with no ct.sym installed.
                let policy = if self.host_release >= 24 {
                    HostPolicy::ReleaseSignatures
                } else {
                    HostPolicy::LegacyRelease
                };
                self.host_lookup(internal_name, package, extra_add_modules, policy)
            }
            PlatformApiMode::SourceTargetOnly { source, target }
                if source <= target && target.feature() <= self.host_release =>
            {
                self.host_lookup(
                    internal_name,
                    package,
                    extra_add_modules,
                    if source.feature() >= 9 {
                        HostPolicy::RuntimeModules
                    } else {
                        HostPolicy::Unrestricted
                    },
                )
            }
            _ => Err(PlatformError::InvalidMode),
        }
    }

    fn host_lookup(
        &self,
        internal_name: &str,
        package: &str,
        extra: &[&str],
        policy: HostPolicy,
    ) -> Result<PlatformLookup<'_>, PlatformError> {
        let Some(class) = self.host_class(internal_name)? else {
            return Ok(PlatformLookup::Missing(InvisibilityReason::NotFound));
        };
        if matches!(policy, HostPolicy::LegacyRelease) {
            // Older ct.sym archives list host modules without providing host signatures.
            let modules = match self.signatures() {
                Ok(archive) => archive.system_modules(self.host_release)?,
                Err(PlatformError::CtSym(CtSymError::Io(error)))
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            if modules
                .is_some_and(|modules| modules.iter().all(|module| module.as_ref() != class.module))
            {
                return Ok(PlatformLookup::Missing(
                    InvisibilityReason::ModuleNotObservable {
                        module: class.module,
                    },
                ));
            }
        }
        if !matches!(policy, HostPolicy::Unrestricted) {
            let info = self
                .image
                .read_class(&class.module, "module-info")?
                .ok_or(ClassfileError::Malformed("missing module descriptor"))?;
            if let Some(reason) = module_visibility(&info, &class.module, package, extra, policy)? {
                return Ok(PlatformLookup::Missing(reason));
            }
        }
        Ok(PlatformLookup::Found(class))
    }
}

fn module_visibility(
    bytes: &[u8],
    name: &str,
    package: &str,
    extra: &[&str],
    policy: HostPolicy,
) -> Result<Option<InvisibilityReason>, PlatformError> {
    let class = decode_class(bytes, &SpecChannel::Stable)?;
    let module = class
        .attributes
        .module
        .ok_or(ClassfileError::Malformed("missing module attribute"))?;
    let resolved = matches!(policy, HostPolicy::ReleaseSignatures)
        || class.attributes.module_resolution.unwrap_or(0) & 1 == 0
        || extra.contains(&name)
        || extra.contains(&"ALL-SYSTEM");
    if !resolved {
        return Ok(Some(InvisibilityReason::ModuleNotResolvedByDefault {
            module: name.to_owned(),
        }));
    }
    let export = module
        .exports
        .iter()
        .find(|export| export.package == package);
    if export.is_some_and(|export| export.targets.is_empty()) {
        return Ok(None);
    }
    let targets = export.map_or_else(Vec::new, |export| {
        export.targets.iter().map(ToString::to_string).collect()
    });
    Ok(Some(InvisibilityReason::PackageNotExported {
        module: name.to_owned(),
        package: package.to_owned(),
        qualified_targets: targets,
    }))
}

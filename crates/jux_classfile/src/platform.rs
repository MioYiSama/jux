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

/// Returns whether an internal package path belongs to the `jdk.*` or `sun.*` namespace.
#[must_use]
pub fn is_jdk_or_sun_package(internal_package: &str) -> bool {
    internal_package == "jdk"
        || internal_package.starts_with("jdk/")
        || internal_package == "sun"
        || internal_package.starts_with("sun/")
}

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

/// A visible class directory entry in a platform package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformPackageEntry {
    /// Owning module.
    pub module: String,
    /// JVM internal class name, without the extension.
    pub internal_name: String,
    /// Source archive.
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

    /// Resolves a platform class in the selected view without module-export filtering.
    ///
    /// # Errors
    /// Returns an error for an invalid mode or unreadable archive or module descriptor.
    pub fn lookup_class_unrestricted(
        &self,
        mode: PlatformApiMode,
        internal_name: &str,
    ) -> Result<Option<PlatformClass<'_>>, PlatformError> {
        match mode {
            PlatformApiMode::HistoricalRelease(release)
                if release.feature() < self.host_release =>
            {
                let number = release.feature();
                let archive = self.signatures()?;
                if !archive.supports_release(number) {
                    return Err(PlatformError::UnsupportedRelease(number));
                }
                Ok(archive
                    .lookup(number, internal_name)?
                    .into_iter()
                    .next()
                    .map(|(module, bytes)| PlatformClass {
                        module: module.to_owned(),
                        bytes,
                        backend: PlatformBackend::CtSym,
                    }))
            }
            PlatformApiMode::CurrentRelease(release) if release.feature() == self.host_release => {
                self.host_class(internal_name)
            }
            PlatformApiMode::SourceTargetOnly { source, target }
                if source <= target && target.feature() <= self.host_release =>
            {
                self.host_class(internal_name)
            }
            _ => Err(PlatformError::InvalidMode),
        }
    }

    /// Lists visible package classes without decompressing classfiles.
    ///
    /// # Errors
    /// Returns an error for an invalid mode or malformed directory or module descriptor.
    pub fn list_package_classes(
        &self,
        mode: PlatformApiMode,
        dotted_package: &str,
        extra_add_modules: &[&str],
    ) -> Result<Vec<PlatformPackageEntry>, PlatformError> {
        let package = dotted_package.replace('.', "/");
        let mut result = Vec::new();
        match mode {
            PlatformApiMode::HistoricalRelease(release)
                if release.feature() < self.host_release =>
            {
                let number = release.feature();
                let archive = self.signatures()?;
                if !archive.supports_release(number) {
                    return Err(PlatformError::UnsupportedRelease(number));
                }
                let mut visibility = std::collections::HashMap::new();
                for (module, name) in archive.classes_in_package(number, &package) {
                    let visible = if number < 9 {
                        true
                    } else if let Some(&visible) = visibility.get(module) {
                        visible
                    } else {
                        let visible = match archive.module_info(number, module)? {
                            Some(info) => module_visibility(
                                &info,
                                module,
                                &package,
                                extra_add_modules,
                                HostPolicy::RuntimeModules,
                            )?
                            .is_none(),
                            None => false,
                        };
                        visibility.insert(module, visible);
                        visible
                    };
                    if visible {
                        result.push(PlatformPackageEntry {
                            module: module.to_owned(),
                            internal_name: name.to_owned(),
                            backend: PlatformBackend::CtSym,
                        });
                    }
                }
            }
            PlatformApiMode::CurrentRelease(release) if release.feature() == self.host_release => {
                let policy = if self.host_release >= 24 {
                    HostPolicy::ReleaseSignatures
                } else {
                    HostPolicy::LegacyRelease
                };
                self.host_package(&package, extra_add_modules, policy, &mut result)?;
            }
            PlatformApiMode::SourceTargetOnly { source, target }
                if source <= target && target.feature() <= self.host_release =>
            {
                let policy = if source.feature() >= 9 {
                    HostPolicy::RuntimeModules
                } else {
                    HostPolicy::Unrestricted
                };
                self.host_package(&package, extra_add_modules, policy, &mut result)?;
            }
            _ => return Err(PlatformError::InvalidMode),
        }
        result.sort_unstable_by(|a, b| {
            (&a.module, &a.internal_name).cmp(&(&b.module, &b.internal_name))
        });
        Ok(result)
    }

    fn host_package(
        &self,
        package: &str,
        extra: &[&str],
        policy: HostPolicy,
        result: &mut Vec<PlatformPackageEntry>,
    ) -> Result<(), PlatformError> {
        let legacy_modules = if matches!(policy, HostPolicy::LegacyRelease) {
            match self.signatures() {
                Ok(archive) => archive.system_modules(self.host_release)?,
                Err(PlatformError::CtSym(CtSymError::Io(error)))
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    None
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let mut visibility = std::collections::HashMap::new();
        for (module, internal_name) in self.image.classes_in_package(package)? {
            let visible = if let Some(&visible) = visibility.get(&module) {
                visible
            } else {
                let present = !legacy_modules
                    .as_ref()
                    .is_some_and(|names| names.iter().all(|name| name.as_ref() != module));
                let visible = if !present {
                    false
                } else if matches!(policy, HostPolicy::Unrestricted) {
                    true
                } else {
                    let info = self
                        .image
                        .read_class(&module, "module-info")?
                        .ok_or(ClassfileError::Malformed("missing module descriptor"))?;
                    module_visibility(&info, &module, package, extra, policy)?.is_none()
                };
                visibility.insert(module.clone(), visible);
                visible
            };
            if visible {
                result.push(PlatformPackageEntry {
                    module,
                    internal_name,
                    backend: PlatformBackend::Jimage,
                });
            }
        }
        Ok(())
    }

    /// Reads a module descriptor for the selected platform view.
    ///
    /// # Errors
    /// Returns an error if the view or descriptor is invalid.
    pub fn read_module_descriptor(
        &self,
        mode: PlatformApiMode,
        module_name: &str,
    ) -> Result<Option<crate::attributes::Module<'static>>, PlatformError> {
        let bytes = match mode {
            PlatformApiMode::HistoricalRelease(release)
                if release.feature() < self.host_release =>
            {
                let archive = self.signatures()?;
                if !archive.supports_release(release.feature()) {
                    return Err(PlatformError::UnsupportedRelease(release.feature()));
                }
                archive.module_info(release.feature(), module_name)?
            }
            PlatformApiMode::CurrentRelease(release) if release.feature() == self.host_release => {
                self.image.read_class(module_name, "module-info")?
            }
            PlatformApiMode::SourceTargetOnly { source, target }
                if source <= target && target.feature() <= self.host_release =>
            {
                self.image.read_class(module_name, "module-info")?
            }
            _ => return Err(PlatformError::InvalidMode),
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        let class = decode_class(&bytes, &SpecChannel::Stable)?;
        Ok(class.attributes.module.map(owned_module))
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

fn owned_module(module: crate::attributes::Module<'_>) -> crate::attributes::Module<'static> {
    use crate::attributes::{Module, ModuleExport, ModuleProvide, ModuleRequire};
    fn exports(items: Vec<ModuleExport<'_>>) -> Vec<ModuleExport<'static>> {
        items
            .into_iter()
            .map(|item| ModuleExport {
                package: Cow::Owned(item.package.into_owned()),
                flags: item.flags,
                targets: item
                    .targets
                    .into_iter()
                    .map(|s| Cow::Owned(s.into_owned()))
                    .collect(),
            })
            .collect()
    }
    Module {
        name: Cow::Owned(module.name.into_owned()),
        flags: module.flags,
        version: module.version.map(|s| Cow::Owned(s.into_owned())),
        requires: module
            .requires
            .into_iter()
            .map(|item| ModuleRequire {
                name: Cow::Owned(item.name.into_owned()),
                flags: item.flags,
                version: item.version.map(|s| Cow::Owned(s.into_owned())),
            })
            .collect(),
        exports: exports(module.exports),
        opens: exports(module.opens),
        uses: module
            .uses
            .into_iter()
            .map(|s| Cow::Owned(s.into_owned()))
            .collect(),
        provides: module
            .provides
            .into_iter()
            .map(|item| ModuleProvide {
                service: Cow::Owned(item.service.into_owned()),
                implementations: item
                    .implementations
                    .into_iter()
                    .map(|s| Cow::Owned(s.into_owned()))
                    .collect(),
            })
            .collect(),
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

impl PlatformCatalog<'_> {
    /// Enumerates accessible top-level names in a single directory pass. Only module
    /// descriptors are decoded; attribution still resolves individual classes lazily.
    ///
    /// # Errors
    /// Returns an error for invalid platform directories, descriptors or modes.
    pub fn visible_class_names(
        &self,
        mode: PlatformApiMode,
        extra: &[&str],
    ) -> Result<Vec<String>, PlatformError> {
        self.visible_class_names_inner(mode, extra, false)
    }

    /// Enumerates accessible names plus non-exported `jdk.*` and `sun.*` classes for editors.
    ///
    /// # Errors
    /// Returns an error for invalid platform directories, descriptors or modes.
    pub fn visible_class_names_including_internal(
        &self,
        mode: PlatformApiMode,
        extra: &[&str],
    ) -> Result<Vec<String>, PlatformError> {
        self.visible_class_names_inner(mode, extra, true)
    }

    fn visible_class_names_inner(
        &self,
        mode: PlatformApiMode,
        extra: &[&str],
        include_jdk_internal: bool,
    ) -> Result<Vec<String>, PlatformError> {
        let (names, policy) = match mode {
            PlatformApiMode::HistoricalRelease(release)
                if release.feature() < self.host_release =>
            {
                let archive = self.signatures()?;
                let names = archive
                    .directory_classes(release.feature(), None)
                    .into_iter()
                    .map(|(m, n)| (m.to_owned(), n.to_owned()))
                    .collect();
                (
                    names,
                    if release.feature() < 9 {
                        HostPolicy::Unrestricted
                    } else {
                        HostPolicy::RuntimeModules
                    },
                )
            }
            PlatformApiMode::CurrentRelease(release) if release.feature() == self.host_release => (
                self.image.directory_classes(None)?,
                if self.host_release >= 24 {
                    HostPolicy::ReleaseSignatures
                } else {
                    HostPolicy::LegacyRelease
                },
            ),
            PlatformApiMode::SourceTargetOnly { source, target }
                if source <= target && target.feature() <= self.host_release =>
            {
                (
                    self.image.directory_classes(None)?,
                    if source.feature() < 9 {
                        HostPolicy::Unrestricted
                    } else {
                        HostPolicy::RuntimeModules
                    },
                )
            }
            _ => return Err(PlatformError::InvalidMode),
        };
        let legacy = if matches!(policy, HostPolicy::LegacyRelease) {
            self.signatures()
                .ok()
                .map(|a| a.system_modules(self.host_release))
                .transpose()?
                .flatten()
        } else {
            None
        };
        let mut result = Vec::new();
        let mut current = String::new();
        let mut exported = std::collections::HashSet::new();
        for (module, name) in names {
            let Some((package, base)) = name.rsplit_once('/') else {
                continue;
            };
            if base.contains('$') || base == "package-info" {
                continue;
            }
            if !matches!(policy, HostPolicy::Unrestricted) && current != module {
                current = module;
                exported.clear();
                if legacy
                    .as_ref()
                    .is_some_and(|modules| !modules.iter().any(|m| m.as_ref() == current))
                {
                    continue;
                }
                exported.extend(self.module_exported_packages(mode, policy, &current, extra)?);
            }
            if matches!(policy, HostPolicy::Unrestricted)
                || exported.contains(package)
                || (include_jdk_internal && is_jdk_or_sun_package(package))
            {
                result.push(name);
            }
        }
        Ok(result)
    }

    fn module_exported_packages(
        &self,
        mode: PlatformApiMode,
        policy: HostPolicy,
        module: &str,
        extra: &[&str],
    ) -> Result<Vec<String>, PlatformError> {
        let bytes = if let PlatformApiMode::HistoricalRelease(release) = mode {
            self.signatures()?.module_info(release.feature(), module)?
        } else {
            self.image.read_class(module, "module-info")?
        };
        let Some(bytes) = bytes else {
            return Ok(Vec::new());
        };
        let class = decode_class(&bytes, &SpecChannel::Stable)?;
        if !(matches!(policy, HostPolicy::ReleaseSignatures)
            || class.attributes.module_resolution.unwrap_or_default() & 1 == 0
            || extra.contains(&module)
            || extra.contains(&"ALL-SYSTEM"))
        {
            return Ok(Vec::new());
        }
        let Some(descriptor) = class.attributes.module else {
            return Ok(Vec::new());
        };
        Ok(descriptor
            .exports
            .into_iter()
            .filter(|export| export.targets.is_empty())
            .map(|export| export.package.into_owned())
            .collect())
    }
}

//! Ordered bytecode lookups with evidence for each selected or shadowed class.

use std::{
    borrow::Cow,
    fmt, fs, io,
    path::{Path, PathBuf},
};

use jux_base::{PlatformApiMode, ReleaseTarget, SpecChannel};
use jux_classfile::{
    attributes::ConstantValue as ClassConstant,
    cache::PhysicalArchiveCache,
    classfile::{BytecodeClassDef, ClassfileError, decode_class},
    dir::{ClassDirReader, is_internal_name},
    platform::{
        InvisibilityReason as PlatformReason, PlatformCatalog, PlatformError, PlatformLookup,
    },
    zip_index::ArchiveError,
};
use serde::Serialize;
use thiserror::Error;

use crate::model::{
    BuildSystemKind, DependencyScope, ModelCompleteness, ModelGap, ModelGapKind, ModuleModel,
    ProjectModel, SearchPathEntry,
};

/// Overrides for one symbol lookup; these never alter the imported project.
#[derive(Debug, Default)]
pub struct ExplainOptions<'a> {
    /// Compilation module ID, or the first matching project module.
    pub module: Option<&'a str>,
    /// Path used to choose a default module in a multi-module project.
    pub location: Option<&'a Path>,
    /// Override the module's `--release`.
    pub release: Option<ReleaseTarget>,
    /// Override the module's `-source` and `-target` together.
    pub source_target: Option<(ReleaseTarget, ReleaseTarget)>,
    /// Additional system modules for the platform view.
    pub add_modules: &'a [String],
}

/// Invalid input, unreadable binary data, or an inconsistent compilation view.
#[derive(Debug, Error)]
pub enum ExplainError {
    /// A class or member query was malformed.
    #[error("invalid class or member query: {0}")]
    Query(String),
    /// No matching compilation module.
    #[error("no compilation module matches {0}")]
    Module(String),
    /// Invalid platform selection.
    #[error(transparent)]
    Mode(#[from] jux_base::PlatformApiError),
    /// Stable Java support ends at Java 25.
    #[error("unsupported stable Java release {0}; expected 8 through 25")]
    UnsupportedRelease(ReleaseTarget),
    /// Platform binary could not be examined.
    #[error(transparent)]
    Platform(#[from] PlatformError),
    /// Search path archive could not be read.
    #[error("reading archive {path}: {error}")]
    Archive {
        /// Archive path.
        path: PathBuf,
        /// Underlying archive error.
        #[source]
        error: ArchiveError,
    },
    /// Local output could not be read.
    #[error("reading class from {path}: {error}")]
    Directory {
        /// Local output directory.
        path: PathBuf,
        /// Underlying filesystem error.
        #[source]
        error: io::Error,
    },
    /// A candidate's binary name does not match the requested class.
    #[error("class from {location} has binary name {actual}, expected {expected}")]
    BinaryNameMismatch {
        /// Candidate's search-path or platform location.
        location: Box<Origin>,
        /// Requested JVM internal name.
        expected: String,
        /// Decoded JVM internal name.
        actual: String,
    },
    /// A candidate's bytecode could not be decoded.
    #[error("decoding bytecode from {location}: {error}")]
    Bytecode {
        /// Candidate's search-path or platform location.
        location: Box<Origin>,
        /// Underlying parse error.
        #[source]
        error: ClassfileError,
    },
}

/// The compilation role that supplied a local binary candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchRole {
    /// Explicit boot classpath.
    BootClasspath,
    /// Compiler upgrade module path.
    UpgradeModulepath,
    /// Compiler module path.
    Modulepath,
    /// Compiler classpath.
    Classpath,
}

impl fmt::Display for SearchRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BootClasspath => "boot classpath",
            Self::UpgradeModulepath => "upgrade module path",
            Self::Modulepath => "module path",
            Self::Classpath => "classpath",
        })
    }
}

/// Physical origin and logical slot of a class definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// A system module in the runtime image or signature archive.
    Platform {
        /// System module name.
        module: String,
        /// Physical archive path.
        archive: PathBuf,
    },
    /// An external JAR slot.
    ExternalJar {
        /// Compiler search path role.
        role: SearchRole,
        /// Zero-based ordered position within the role.
        slot: usize,
        /// Physical JAR path.
        archive: PathBuf,
        /// Original filename before any content-addressed storage.
        logical_filename: String,
        /// Selected MR-JAR version (`None` means the base entry).
        version: Option<u16>,
        /// Versioned layers present for this class (the base is not listed).
        versions: Vec<u16>,
        /// Versioned entries were ignored because the manifest did not opt in.
        ignored_versioned_entries: bool,
    },
    /// A directory in a search-path role.
    ModuleOutput {
        /// Compiler search path role.
        role: SearchRole,
        /// Zero-based ordered position within the role.
        slot: usize,
        /// Originating module ID.
        module: String,
        /// Physical output directory.
        directory: PathBuf,
    },
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Platform { module, archive } => write!(f, "{module} ({})", archive.display()),
            Self::ExternalJar {
                role,
                slot,
                archive,
                logical_filename,
                version,
                versions,
                ignored_versioned_entries,
            } => {
                write!(
                    f,
                    "{role}[{slot}] {} ({logical_filename})",
                    archive.display()
                )?;
                if let Some(version) = version {
                    write!(f, " — MR-JAR layer {version}")?;
                } else if !versions.is_empty() {
                    f.write_str(" — base entry")?;
                }
                if !versions.is_empty() {
                    write!(f, " (layers: {versions:?})")?;
                }
                if *ignored_versioned_entries {
                    f.write_str(" — versioned entries ignored: no Multi-Release: true")?;
                }
                Ok(())
            }
            Self::ModuleOutput {
                role,
                slot,
                module,
                directory,
            } => write!(f, "{role}[{slot}] {} ({module})", directory.display()),
        }
    }
}

/// Candidate definition and matching declared members.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    /// Class name in JVM internal form.
    pub name: String,
    /// Classfile major version.
    pub major: u16,
    /// Classfile minor version.
    pub minor: u16,
    /// JVMS access flags.
    pub access_flags: u16,
    /// Raw JVMS generic signature, when present.
    pub signature: Option<String>,
    /// How the class was found.
    pub origin: Origin,
    /// Matching non-private member declarations.
    pub members: Vec<MemberMatch>,
}

/// A field or method matching the requested member name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemberMatch {
    /// JVM member name.
    pub name: String,
    /// JVMS member descriptor.
    pub descriptor: String,
    /// JVMS access flags.
    pub access_flags: u16,
    /// Raw JVMS generic signature, when present.
    pub signature: Option<String>,
    /// Constant available for compile-time inlining.
    pub constant_value: Option<ConstantValue>,
}

/// A JVM constant value with exact floating-point bits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ConstantValue {
    /// `CONSTANT_Integer`.
    Integer(i32),
    /// `CONSTANT_Long`.
    Long(i64),
    /// `CONSTANT_Float` raw bits.
    FloatBits(u32),
    /// `CONSTANT_Double` raw bits.
    DoubleBits(u64),
    /// `CONSTANT_String`.
    String(String),
    /// String containing unpaired UTF-16 surrogate units.
    StringUtf16(Vec<u16>),
}

/// Why the requested class or member could not be selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InvisibilityReason {
    /// The host defines the symbol, but the requested historical API does not.
    MissingInHistoricalRelease {
        /// Requested historic release.
        target_release: u16,
        /// Module containing the host class or member, if found.
        present_in_host_module: Option<String>,
    },
    /// The package is not exported to unnamed consumers.
    PackageNotExported {
        /// Defining module.
        module: String,
        /// Package name.
        package: String,
        /// Targets of a qualified export, if one exists.
        qualified_targets: Vec<String>,
    },
    /// The module is not part of the default root set.
    ModuleNotResolvedByDefault {
        /// Defining module.
        module: String,
    },
    /// The selected platform does not expose the containing system module.
    ModuleNotObservable {
        /// Defining module.
        module: String,
    },
    /// The JAR has the class only in layers above the target release.
    MrJarVersionAboveRelease {
        /// Physical JAR path.
        archive: PathBuf,
        /// Lowest version containing the class.
        min_version_present: u16,
        /// Release selected by the compilation view.
        target_release: u16,
    },
    /// A JAR contains this class only in ignored versioned entries.
    MrJarManifestDisabled {
        /// Physical JAR path.
        archive: PathBuf,
    },
    /// No visible class or member was found in the known view.
    NotFound,
}

impl fmt::Display for InvisibilityReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInHistoricalRelease {
                target_release,
                present_in_host_module,
            } => {
                write!(f, "not in the Java {target_release} API")?;
                if let Some(module) = present_in_host_module {
                    write!(f, "; present in host module {module}")?;
                }
                Ok(())
            }
            Self::PackageNotExported {
                module,
                package,
                qualified_targets,
            } => {
                write!(f, "{module} does not export {package} unconditionally")?;
                if !qualified_targets.is_empty() {
                    write!(f, "; exports only to {}", qualified_targets.join(", "))?;
                }
                Ok(())
            }
            Self::ModuleNotResolvedByDefault { module } => write!(
                f,
                "{module} is not resolved by default; add it with --add-modules"
            ),
            Self::ModuleNotObservable { module } => {
                write!(f, "{module} is not observable in this platform view")
            }
            Self::MrJarVersionAboveRelease {
                archive,
                min_version_present,
                target_release,
            } => write!(
                f,
                "{} first defines this class in layer {min_version_present}, above release {target_release}",
                archive.display()
            ),
            Self::MrJarManifestDisabled { archive } => write!(
                f,
                "{} has versioned classes but no Multi-Release: true",
                archive.display()
            ),
            Self::NotFound => f.write_str("not found in the known compilation view"),
        }
    }
}

/// Explanation for a single class or declared member query.
#[derive(Debug, Serialize)]
pub struct Explanation<'a> {
    /// Original query text.
    pub query: &'a str,
    /// Selected compilation module ID.
    pub module: &'a str,
    /// Effective target controlling MR-JAR selection.
    pub target_release: u16,
    /// Effective platform API mode (`None` means that no JDK is configured).
    pub platform_mode: Option<PlatformApiMode>,
    /// First matching class. A member can still be missing from this class.
    pub winner: Option<Candidate>,
    /// Subsequent class definitions that cannot replace the winner.
    pub shadowed: Vec<Candidate>,
    /// Set exactly when the queried class or member is not visible.
    pub invisibility: Option<InvisibilityReason>,
    /// Model accuracy and known omissions.
    pub completeness: Cow<'a, ModelCompleteness>,
}

/// Explains resolution without running a JVM or changing any project files.
///
/// # Errors
/// Returns errors for invalid queries and failures reading or decoding a candidate.
pub fn explain_symbol<'a>(
    model: &'a ProjectModel,
    query: &'a str,
    options: &ExplainOptions<'_>,
    cache: &PhysicalArchiveCache,
) -> Result<Explanation<'a>, ExplainError> {
    let (name, member) = parse_query(query)?;
    let module = select_module(model, options)?;
    let own_output = module_main_output(model, module)?;
    let jdk = model.jdks.get(&module.jdk);
    let host_release = jdk
        .filter(|jdk| jdk.home.is_some())
        .and_then(|jdk| jdk.feature);
    let (mode, target) = platform_mode(module, options, host_release)?;
    let jdk_home = jdk
        .and_then(|jdk| jdk.home.as_deref())
        .map(|path| model.workspace_root.join(path));
    let platform = if let (Some(mode), Some(home), Some(host)) = (mode, &jdk_home, host_release)
        && (mode.uses_host_jimage() || mode.uses_ct_sym())
    {
        Some(PlatformCatalog::new(home, host.feature(), cache)?)
    } else {
        None
    };
    let add_modules: Vec<&str> = module
        .language_level
        .extra_add_modules
        .iter()
        .chain(options.add_modules)
        .map(String::as_str)
        .collect();
    let search = Search {
        root: &model.workspace_root,
        cache,
        target,
        member,
    };
    let mut name = name.into_owned();
    let mut fallback = InvisibilityReason::NotFound;
    let result = loop {
        let mut result = Matches::default();
        search.scan(
            &name,
            SearchRole::UpgradeModulepath,
            &module.ordered_upgrade_modulepath,
            &mut result,
        )?;
        if mode == Some(PlatformApiMode::ExplicitBootClasspath) {
            search.scan(
                &name,
                SearchRole::BootClasspath,
                &module.language_level.boot_classpath,
                &mut result,
            )?;
        } else if let (Some(catalog), Some(mode), Some(home)) = (&platform, mode, &jdk_home) {
            search.platform(&name, catalog, mode, home, &add_modules, &mut result)?;
        }
        search.scan(
            &name,
            SearchRole::Modulepath,
            &module.ordered_modulepath,
            &mut result,
        )?;
        search.scan(
            &name,
            SearchRole::Classpath,
            classpath_with_own(model, module, own_output.as_ref()),
            &mut result,
        )?;
        if result.winner.is_some() {
            break result;
        }
        if matches!(fallback, InvisibilityReason::NotFound) {
            fallback = result.reason.take().unwrap_or(InvisibilityReason::NotFound);
        }
        let Some(separator) = name.rfind('/') else {
            break result;
        };
        // A source-level dotted suffix may instead be an enclosing class.
        name.replace_range(separator..=separator, "$");
    };
    let invisibility = match &result.winner {
        None => Some(fallback),
        Some(winner) if member.is_some() && winner.members.is_empty() => Some(
            explain_missing_member(winner, mode, platform.as_ref(), member)?,
        ),
        Some(_) => None,
    };
    Ok(Explanation {
        query,
        module: &module.id,
        target_release: target.feature(),
        platform_mode: mode,
        winner: result.winner,
        shadowed: result.shadowed,
        invisibility,
        completeness: explanation_completeness(&model.completeness, module),
    })
}

fn module_main_output(
    model: &ProjectModel,
    module: &ModuleModel,
) -> Result<Option<(SearchPathEntry, PathBuf)>, ExplainError> {
    if model.build_system == BuildSystemKind::Detached
        || module.output_dirs.main.as_os_str().is_empty()
    {
        return Ok(None);
    }
    let directory = model.workspace_root.join(&module.output_dirs.main);
    match fs::metadata(&directory) {
        Ok(metadata) if metadata.is_dir() => Ok(Some((
            SearchPathEntry::ModuleOutput {
                module_id: module.id.clone(),
                classes_dir: module.output_dirs.main.clone(),
                scope: DependencyScope::Compile,
            },
            directory,
        ))),
        Ok(_) => Ok(None),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(ExplainError::Directory {
            path: directory,
            error,
        }),
    }
}

fn classpath_with_own<'a>(
    model: &'a ProjectModel,
    module: &'a ModuleModel,
    own: Option<&'a (SearchPathEntry, PathBuf)>,
) -> impl Iterator<Item = &'a SearchPathEntry> + 'a {
    let own_entry = own.map(|(entry, _)| entry);
    let own_directory = own.map(|(_, directory)| directory.as_path());
    let classpath = module
        .ordered_classpath
        .iter()
        .filter(move |entry| own_directory.is_none_or(|dir| !is_own_output(model, entry, dir)));
    own_entry.into_iter().chain(classpath)
}

fn is_own_output(model: &ProjectModel, entry: &SearchPathEntry, own_directory: &Path) -> bool {
    match entry {
        SearchPathEntry::ModuleOutput { classes_dir, .. } => {
            model.workspace_root.join(classes_dir).as_path() == own_directory
        }
        _ => false,
    }
}

fn explanation_completeness<'a>(
    completeness: &'a ModelCompleteness,
    module: &ModuleModel,
) -> Cow<'a, ModelCompleteness> {
    let mut completeness = Cow::Borrowed(completeness);
    for (role, entries) in [
        (
            SearchRole::UpgradeModulepath,
            &module.ordered_upgrade_modulepath,
        ),
        (SearchRole::Modulepath, &module.ordered_modulepath),
    ] {
        if !entries.is_empty() {
            completeness.to_mut().add_gap(ModelGap {
                kind: ModelGapKind::UnresolvedBuildConfiguration,
                module_id: Some(module.id.clone()),
                source: None,
                detail: format!("module {}: {role} candidates have not been checked for module resolution, readability, or exports", module.id),
            });
        }
    }
    completeness
}

fn explain_missing_member(
    winner: &Candidate,
    mode: Option<PlatformApiMode>,
    platform: Option<&PlatformCatalog<'_>>,
    member: Option<&str>,
) -> Result<InvisibilityReason, ExplainError> {
    if let (
        Origin::Platform { archive, .. },
        Some(PlatformApiMode::HistoricalRelease(release)),
        Some(catalog),
    ) = (&winner.origin, mode, platform)
        && let Some(host) = catalog.host_class(&winner.name)?
    {
        let origin = Origin::Platform {
            module: host.module.clone(),
            archive: archive.with_file_name("modules"),
        };
        if !describe(&host.bytes, origin, &winner.name, member)?
            .members
            .is_empty()
        {
            return Ok(InvisibilityReason::MissingInHistoricalRelease {
                target_release: release.feature(),
                present_in_host_module: Some(host.module),
            });
        }
    }
    Ok(InvisibilityReason::NotFound)
}

fn parse_query(query: &str) -> Result<(Cow<'_, str>, Option<&str>), ExplainError> {
    let (name, member) = query
        .split_once('#')
        .map_or((query, None), |(name, member)| (name, Some(member)));
    let name = if name.contains('.') {
        Cow::Owned(name.replace('.', "/"))
    } else {
        Cow::Borrowed(name)
    };
    if !is_internal_name(&name)
        || name.contains(char::is_whitespace)
        || member.is_some_and(|member| {
            member.is_empty()
                || member.contains(['#', '.', '/', ';', '['])
                || member.contains(char::is_whitespace)
        })
    {
        return Err(ExplainError::Query(query.to_owned()));
    }
    Ok((name, member))
}

fn select_module<'a>(
    model: &'a ProjectModel,
    options: &ExplainOptions<'_>,
) -> Result<&'a ModuleModel, ExplainError> {
    let selected = if let Some(id) = options.module {
        model.modules.iter().find(|module| module.id == id)
    } else {
        options
            .location
            .and_then(|path| {
                let path = dunce::canonicalize(path).ok()?;
                model
                    .modules
                    .iter()
                    .filter_map(|module| {
                        let root = model.workspace_root.join(&module.root);
                        path.starts_with(&root)
                            .then_some((root.components().count(), module))
                    })
                    .max_by_key(|(depth, _)| *depth)
                    .map(|(_, module)| module)
            })
            .or_else(|| model.modules.first())
    };
    selected.ok_or_else(|| ExplainError::Module(options.module.unwrap_or("the project").to_owned()))
}

fn platform_mode(
    module: &ModuleModel,
    options: &ExplainOptions<'_>,
    host: Option<ReleaseTarget>,
) -> Result<(Option<PlatformApiMode>, ReleaseTarget), ExplainError> {
    let level = &module.language_level;
    let release = options.release.or_else(|| {
        options
            .source_target
            .is_none()
            .then_some(level.release)
            .flatten()
    });
    let (source, target) = options
        .source_target
        .map_or((level.source, level.target), |(source, target)| {
            (Some(source), Some(target))
        });
    let target = release
        .or(target)
        .or(source)
        .or(host)
        .unwrap_or(ReleaseTarget::MAX_STABLE);
    for level in [Some(target), source].into_iter().flatten() {
        if !level.is_stable() {
            return Err(ExplainError::UnsupportedRelease(level));
        }
    }
    let mode = if let Some(release) = release {
        host.map(|host| PlatformApiMode::for_release(host, release))
            .transpose()?
    } else if !level.boot_classpath.is_empty() && options.source_target.is_none() {
        Some(PlatformApiMode::ExplicitBootClasspath)
    } else {
        let mode = PlatformApiMode::for_source_target(source.unwrap_or(target), target)?;
        if let Some(host_jdk) = host.filter(|&host_jdk| target > host_jdk) {
            return Err(
                jux_base::PlatformApiError::ReleaseExceedsHostJdk { host_jdk, target }.into(),
            );
        }
        host.map(|_| mode)
    };
    Ok((mode, target))
}

#[derive(Default)]
struct Matches {
    winner: Option<Candidate>,
    shadowed: Vec<Candidate>,
    reason: Option<InvisibilityReason>,
}

impl Matches {
    fn found(&mut self, candidate: Candidate) {
        if self.winner.is_none() {
            self.winner = Some(candidate);
            self.reason = None;
        } else {
            self.shadowed.push(candidate);
        }
    }

    fn reject(&mut self, reason: InvisibilityReason) {
        if self.winner.is_none()
            && self.reason.is_none()
            && !matches!(reason, InvisibilityReason::NotFound)
        {
            self.reason = Some(reason);
        }
    }
}

struct Search<'a> {
    root: &'a Path,
    cache: &'a PhysicalArchiveCache,
    target: ReleaseTarget,
    member: Option<&'a str>,
}

impl Search<'_> {
    fn scan<'p>(
        &self,
        name: &str,
        role: SearchRole,
        paths: impl IntoIterator<Item = &'p SearchPathEntry>,
        result: &mut Matches,
    ) -> Result<(), ExplainError> {
        for (slot, entry) in paths.into_iter().enumerate() {
            match entry {
                SearchPathEntry::ExternalJar {
                    jar,
                    logical_filename,
                    ..
                } => {
                    let path = self.root.join(jar);
                    let archive = self
                        .cache
                        .jar(&path)
                        .map_err(|error| ExplainError::Archive {
                            path: path.clone(),
                            error,
                        })?;
                    let selected = archive.select(name, self.target);
                    let ignored = !archive.manifest().multi_release
                        && selected.versions.iter().any(|&version| version >= 9);
                    if let Some(index) = selected.entry {
                        let bytes =
                            archive
                                .read_entry(index)
                                .map_err(|error| ExplainError::Archive {
                                    path: path.clone(),
                                    error,
                                })?;
                        let origin = Origin::ExternalJar {
                            role,
                            slot,
                            archive: path,
                            logical_filename: logical_filename.clone(),
                            version: selected.version,
                            versions: selected.versions,
                            ignored_versioned_entries: ignored,
                        };
                        result.found(describe(&bytes, origin, name, self.member)?);
                    } else if ignored {
                        result.reject(InvisibilityReason::MrJarManifestDisabled { archive: path });
                    } else if let Some(above) = selected
                        .versions
                        .into_iter()
                        .filter(|&version| version > self.target.feature())
                        .min()
                    {
                        result.reject(InvisibilityReason::MrJarVersionAboveRelease {
                            archive: path,
                            min_version_present: above,
                            target_release: self.target.feature(),
                        });
                    }
                }
                SearchPathEntry::ModuleOutput {
                    module_id,
                    classes_dir,
                    ..
                } => {
                    let directory = self.root.join(classes_dir);
                    let reader = ClassDirReader::new(directory);
                    if let Some(bytes) =
                        reader
                            .read_class(name)
                            .map_err(|error| ExplainError::Directory {
                                path: reader.root().to_owned(),
                                error,
                            })?
                    {
                        result.found(describe(
                            &bytes,
                            Origin::ModuleOutput {
                                role,
                                slot,
                                module: module_id.clone(),
                                directory: reader.root().to_owned(),
                            },
                            name,
                            self.member,
                        )?);
                    }
                }
            }
        }
        Ok(())
    }

    fn platform(
        &self,
        name: &str,
        catalog: &PlatformCatalog<'_>,
        mode: PlatformApiMode,
        home: &Path,
        add_modules: &[&str],
        result: &mut Matches,
    ) -> Result<(), ExplainError> {
        match catalog.lookup_class(mode, name, add_modules)? {
            PlatformLookup::Found(class) => {
                let (module, bytes) = (class.module, class.bytes);
                let archive = home.join("lib").join(if mode.uses_ct_sym() {
                    "ct.sym"
                } else {
                    "modules"
                });
                result.found(describe(
                    &bytes,
                    Origin::Platform { module, archive },
                    name,
                    self.member,
                )?);
            }
            PlatformLookup::Missing(reason) => result.reject(match reason {
                PlatformReason::MissingInHistoricalRelease {
                    target_release,
                    present_in_host_module,
                } => InvisibilityReason::MissingInHistoricalRelease {
                    target_release,
                    present_in_host_module,
                },
                PlatformReason::PackageNotExported {
                    module,
                    package,
                    qualified_targets,
                } => InvisibilityReason::PackageNotExported {
                    module,
                    package,
                    qualified_targets,
                },
                PlatformReason::ModuleNotResolvedByDefault { module } => {
                    InvisibilityReason::ModuleNotResolvedByDefault { module }
                }
                PlatformReason::ModuleNotObservable { module } => {
                    InvisibilityReason::ModuleNotObservable { module }
                }
                PlatformReason::NotFound => InvisibilityReason::NotFound,
            }),
        }
        Ok(())
    }
}

fn describe(
    bytes: &[u8],
    origin: Origin,
    expected: &str,
    member: Option<&str>,
) -> Result<Candidate, ExplainError> {
    match decode_class(bytes, &SpecChannel::Stable) {
        Ok(class) if class.name != expected => Err(ExplainError::BinaryNameMismatch {
            location: Box::new(origin),
            expected: expected.to_owned(),
            actual: class.name.into_owned(),
        }),
        Ok(class) => Ok(candidate(class, origin, member)),
        Err(error) => Err(ExplainError::Bytecode {
            location: Box::new(origin),
            error,
        }),
    }
}

fn candidate(class: BytecodeClassDef<'_>, origin: Origin, member: Option<&str>) -> Candidate {
    let members = member.map_or_else(Vec::new, |name| {
        class
            .fields
            .into_iter()
            .chain(class.methods)
            .filter(|entry| entry.name == name && entry.access_flags & 0x0002 == 0)
            .map(|entry| MemberMatch {
                name: entry.name.into_owned(),
                descriptor: entry.descriptor.into_owned(),
                access_flags: entry.access_flags,
                signature: entry
                    .attributes
                    .signature
                    .map(|signature| signature.raw.into_owned()),
                constant_value: entry
                    .attributes
                    .constant_value
                    .map(|constant| match constant {
                        ClassConstant::Integer(value) => ConstantValue::Integer(value),
                        ClassConstant::Long(value) => ConstantValue::Long(value),
                        ClassConstant::FloatBits(value) => ConstantValue::FloatBits(value),
                        ClassConstant::DoubleBits(value) => ConstantValue::DoubleBits(value),
                        ClassConstant::String(value) => ConstantValue::String(value.into_owned()),
                        ClassConstant::StringUtf16(value) => ConstantValue::StringUtf16(value),
                    }),
            })
            .collect()
    });
    Candidate {
        name: class.name.into_owned(),
        major: class.major,
        minor: class.minor,
        access_flags: class.access_flags,
        signature: class
            .attributes
            .signature
            .map(|signature| signature.raw.into_owned()),
        origin,
        members,
    }
}

//! Shared conversion of project models into semantic workspace views.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jux_base::{CompilationView, PlatformApiMode, ReleaseTarget, SourceVisibility};

use crate::model::{
    BuildSystemKind, CompletenessStatus, JdkDescriptor, LanguageLevel, ModuleModel, ProjectError,
    ProjectModel, SearchPathEntry, SourceRootKind,
};

/// Whether a layout derives classpaths from the project model or from a CLI override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClasspathMode {
    /// Use the ordered paths recorded in the project model.
    FromModel,
    /// Preserve a caller-supplied classpath override while applying test settings.
    CliOverride,
}

struct LanguageView {
    source: ReleaseTarget,
    release: ReleaseTarget,
    mode: PlatformApiMode,
}

fn build_language_view(
    jdk: &JdkDescriptor,
    level: &LanguageLevel,
) -> Result<LanguageView, ProjectError> {
    let release = level.release;
    let target = release
        .or(level.target)
        .or(level.source)
        .or(jdk.feature)
        .unwrap_or(ReleaseTarget::MAX_STABLE);
    let source = release.or(level.source).unwrap_or(target);
    let mode = if let Some(release) = release {
        jdk.feature
            .map_or(Ok(PlatformApiMode::CurrentRelease(release)), |host| {
                PlatformApiMode::for_release(host, release)
            })
    } else {
        let mode = PlatformApiMode::for_source_target(source, target)
            .map_err(|error| ProjectError::InvalidModel(error.to_string()))?;
        if let Some(host_jdk) = jdk.feature.filter(|&host| target > host) {
            return Err(ProjectError::InvalidModel(
                jux_base::PlatformApiError::ReleaseExceedsHostJdk { host_jdk, target }.to_string(),
            ));
        }
        Ok(if level.boot_classpath.is_empty() {
            mode
        } else {
            PlatformApiMode::ExplicitBootClasspath
        })
    }
    .map_err(|error| ProjectError::InvalidModel(error.to_string()))?;
    Ok(LanguageView {
        source,
        release: target,
        mode,
    })
}

/// A module's main and optional isolated test compilation views and source roots.
#[derive(Debug, Clone)]
pub struct ModuleLayout {
    /// Production compilation view.
    pub main: CompilationView,
    /// Isolated test compilation view, when present.
    pub test: Option<CompilationView>,
    /// Absolute source roots and whether they belong to the test view.
    pub roots: Vec<(PathBuf, bool)>,
}

/// Filesystem paths in compiler order.
pub fn paths(entries: &[SearchPathEntry]) -> Vec<PathBuf> {
    entries
        .iter()
        .map(|entry| match entry {
            SearchPathEntry::ExternalJar { jar, .. } => jar.clone(),
            SearchPathEntry::ModuleOutput { classes_dir, .. } => classes_dir.clone(),
        })
        .collect()
}

/// Builds a compilation view from a project module.
///
/// # Errors
/// Returns an error for an invalid JDK reference or incompatible Java levels.
pub fn compilation_view(
    model: &ProjectModel,
    module: &ModuleModel,
) -> Result<CompilationView, ProjectError> {
    let jdk = model
        .jdks
        .get(&module.jdk)
        .ok_or_else(|| ProjectError::InvalidModel("module references an unknown JDK".into()))?;
    let language = build_language_view(jdk, &module.language_level)?;
    let mut classpath = paths(&module.ordered_classpath);
    if matches!(language.mode, PlatformApiMode::ExplicitBootClasspath) {
        let mut boot = paths(&module.language_level.boot_classpath);
        boot.append(&mut classpath);
        classpath = boot;
    }
    let processor_path = paths(&module.ordered_processor_path);
    let lombok = entries_have_lombok(&module.ordered_classpath)
        || (matches!(language.mode, PlatformApiMode::ExplicitBootClasspath)
            && entries_have_lombok(&module.language_level.boot_classpath))
        || entries_have_lombok(&module.ordered_processor_path);
    Ok(CompilationView {
        module_id: module.id.clone(),
        jdk_home: jdk.home.clone(),
        host_release: jdk.feature,
        source_level: language.source,
        release: language.release,
        mode: language.mode,
        compiler_options: module.language_level.compiler_options.clone(),
        extra_add_modules: module.language_level.extra_add_modules.clone(),
        classpath,
        modulepath: paths(&module.ordered_modulepath),
        upgrade_modulepath: paths(&module.ordered_upgrade_modulepath),
        processor_path,
        lombok,
        complete: model.completeness.status == CompletenessStatus::Complete
            && model.build_system != BuildSystemKind::Detached,
        dependencies: module
            .ordered_classpath
            .iter()
            .chain(&module.ordered_modulepath)
            .filter_map(|entry| match entry {
                SearchPathEntry::ModuleOutput { module_id, .. } => Some(module_id.clone()),
                _ => None,
            })
            .collect(),
        ..CompilationView::default()
    })
}

/// Returns true when any archive entry carries a Lombok logical filename.
#[must_use]
pub fn entries_have_lombok(entries: &[SearchPathEntry]) -> bool {
    entries.iter().any(|entry| match entry {
        SearchPathEntry::ExternalJar {
            logical_filename, ..
        } => logical_filename.to_ascii_lowercase().contains("lombok"),
        SearchPathEntry::ModuleOutput { .. } => false,
    })
}

fn has_lombok_file_names(classpath: &[PathBuf], processor: &[PathBuf]) -> bool {
    classpath.iter().chain(processor).any(|path| {
        path.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .contains("lombok")
        })
    })
}

/// Splits a module's roots and compilation view into production and isolated test views.
///
/// # Errors
/// Returns an error for conflicting roots or test-view identifiers.
#[expect(
    clippy::too_many_lines,
    reason = "main and test view isolation share one ordered construction path"
)]
pub fn module_layout(
    model: &ProjectModel,
    module: &ModuleModel,
    mut main: CompilationView,
    classpath_mode: ClasspathMode,
) -> Result<ModuleLayout, ProjectError> {
    let native = model.build_system == BuildSystemKind::Jux;
    let has_test_sources = module
        .source_roots
        .iter()
        .any(|root| root.kind == SourceRootKind::Test);
    let has_test = has_test_sources || module.test_compilation.is_some();
    let generated_test: Vec<PathBuf> = match module.test_compilation.as_ref() {
        Some(test) => test
            .generated_roots
            .iter()
            .map(|root| normalize_path(&model.workspace_root.join(root)))
            .collect::<Result<_, _>>()?,
        None if native => vec![normalize_path(
            &module.root.join("target/jux/generated-sources/apt/test"),
        )?],
        None => Vec::new(),
    };
    let mut roots = Vec::new();
    for root in &module.source_roots {
        let path = normalize_path(&model.workspace_root.join(&root.path))?;
        let test = has_test
            && (root.kind == SourceRootKind::Test
                || (root.kind == SourceRootKind::Generated && generated_test.contains(&path)));
        if roots
            .iter()
            .any(|(other, role)| *other == path && *role != test)
        {
            return Err(ProjectError::InvalidModel(format!(
                "ambiguous overlapping main and test source root {}",
                path.display()
            )));
        }
        roots.push((path, test));
    }
    let test_data = module.test_compilation.as_ref();
    let graph = test_data.and_then(|test| test.ordered_classpath.as_ref());
    if graph.is_some() {
        main.source_visibility = SourceVisibility::Direct;
    }
    let test = if has_test {
        let id = format!("{}#test", module.id);
        if model.modules.iter().any(|other| other.id == id) {
            return Err(ProjectError::InvalidModel(format!(
                "internal test view id collision: {id}"
            )));
        }
        let mut test = main.clone();
        test.module_id = id;
        let test_level = test_data.and_then(|data| data.language_level.as_ref());
        if let Some(level) = test_level {
            let jdk = model.jdks.get(&module.jdk).ok_or_else(|| {
                ProjectError::InvalidModel("module references an unknown JDK".into())
            })?;
            let language = build_language_view(jdk, level)?;
            test.source_level = language.source;
            test.release = language.release;
            test.mode = language.mode;
            test.extra_add_modules.clone_from(&level.extra_add_modules);
            test.compiler_options.clone_from(&level.compiler_options);
        }
        match test_data.and_then(|data| data.ordered_modulepath.as_ref()) {
            Some(entries) => test.modulepath = paths(entries),
            None => test.modulepath.clear(),
        }
        match test_data.and_then(|data| data.ordered_upgrade_modulepath.as_ref()) {
            Some(entries) => test.upgrade_modulepath = paths(entries),
            None => test.upgrade_modulepath.clear(),
        }
        if let Some(entries) = test_data.and_then(|data| data.ordered_processor_path.as_ref()) {
            test.processor_path = paths(entries);
        }
        let test_boot_entries = test_level.map_or(&module.language_level.boot_classpath, |level| {
            &level.boot_classpath
        });
        if classpath_mode == ClasspathMode::FromModel {
            test.classpath = graph.map_or_else(Vec::new, |entries| paths(entries));
            if matches!(test.mode, PlatformApiMode::ExplicitBootClasspath) {
                let mut boot = paths(test_boot_entries);
                boot.append(&mut test.classpath);
                test.classpath = boot;
            }
        }
        if let Some(graph) = graph {
            test.dependencies = graph
                .iter()
                .filter_map(|entry| match entry {
                    SearchPathEntry::ModuleOutput { module_id, .. } => Some(module_id.clone()),
                    _ => None,
                })
                .collect();
            test.source_visibility = SourceVisibility::Direct;
        } else {
            test.dependencies = vec![module.id.clone()];
            test.source_visibility = SourceVisibility::Transitive;
            test.complete = false;
        }
        let test_processor_entries = test_data
            .and_then(|data| data.ordered_processor_path.as_deref())
            .unwrap_or(module.ordered_processor_path.as_slice());
        let test_boot_lombok = matches!(test.mode, PlatformApiMode::ExplicitBootClasspath)
            && entries_have_lombok(test_boot_entries);
        let main_boot_lombok = matches!(main.mode, PlatformApiMode::ExplicitBootClasspath)
            && entries_have_lombok(&module.language_level.boot_classpath);
        let test_lombok = match classpath_mode {
            ClasspathMode::FromModel => {
                entries_have_lombok(graph.map_or(&[][..], Vec::as_slice))
                    || test_boot_lombok
                    || entries_have_lombok(test_processor_entries)
            }
            ClasspathMode::CliOverride => {
                has_lombok_file_names(&test.classpath, &test.processor_path)
                    || main_boot_lombok
                    || entries_have_lombok(test_processor_entries)
            }
        };
        test.lombok = test_lombok;
        Some(test)
    } else {
        None
    };
    Ok(ModuleLayout { main, test, roots })
}

/// Maps binary archive and JDK home paths to their source archives.
pub fn source_archives(model: &ProjectModel) -> HashMap<PathBuf, PathBuf> {
    let mut archives = HashMap::new();
    for jdk in model.jdks.values() {
        if let Some(home) = &jdk.home {
            let source = home.join("lib/src.zip");
            if source.is_file() {
                archives.insert(home.clone(), source);
            }
        }
    }
    for module in &model.modules {
        let mut entries: Vec<&SearchPathEntry> = module
            .ordered_classpath
            .iter()
            .chain(&module.ordered_modulepath)
            .chain(&module.ordered_upgrade_modulepath)
            .chain(&module.ordered_processor_path)
            .chain(&module.language_level.boot_classpath)
            .collect();
        if let Some(test) = &module.test_compilation {
            for list in [
                test.ordered_classpath.as_ref(),
                test.ordered_modulepath.as_ref(),
                test.ordered_upgrade_modulepath.as_ref(),
                test.ordered_processor_path.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                entries.extend(list);
            }
            if let Some(level) = &test.language_level {
                entries.extend(&level.boot_classpath);
            }
        }
        for entry in entries {
            if let SearchPathEntry::ExternalJar {
                jar,
                sources_jar: Some(source),
                ..
            } = entry
            {
                archives.insert(jar.clone(), source.clone());
            }
        }
    }
    archives
}

/// Resolves existing ancestors while retaining missing path components.
///
/// # Errors
/// Returns a filesystem error when the path cannot be normalized.
pub fn normalize_path(path: &Path) -> std::io::Result<PathBuf> {
    jux_vfs::normalize_path(path)
}

/// Assigns paths to their most specific project source root or module.
#[derive(Debug)]
pub struct ModuleOwners {
    roots: Vec<(PathBuf, (u8, usize), usize)>,
}
impl ModuleOwners {
    /// Constructs the ownership index.
    ///
    /// # Errors
    /// Returns an error when a root cannot be normalized.
    pub fn new(model: &ProjectModel) -> Result<Self, ProjectError> {
        let mut roots = Vec::new();
        for (index, module) in model.modules.iter().enumerate() {
            for (kind, root) in module
                .source_roots
                .iter()
                .map(|root| (1, &root.path))
                .chain(std::iter::once((0, &module.root)))
            {
                let root = normalize_path(&model.workspace_root.join(root))?;
                let score = (kind, root.components().count());
                roots.push((root, score, index));
            }
        }
        Ok(Self { roots })
    }
    /// Finds the owning module, optionally enforcing a selected module id.
    ///
    /// # Errors
    /// Returns an error for ambiguous, unmatched, or mismatched ownership.
    pub fn owner(
        &self,
        model: &ProjectModel,
        path: &Path,
        selected: Option<&str>,
    ) -> Result<usize, ProjectError> {
        let mut best: Option<((u8, usize), usize)> = None;
        let mut ambiguous = false;
        for (root, score, index) in &self.roots {
            if path.starts_with(root) {
                match best {
                    Some((previous, other)) if previous == *score && other != *index => {
                        ambiguous = true;
                    }
                    Some((previous, _)) if previous >= *score => {}
                    _ => {
                        best = Some((*score, *index));
                        ambiguous = false;
                    }
                }
            }
        }
        if ambiguous {
            return Err(ProjectError::InvalidModel(format!(
                "{} belongs to multiple project modules",
                path.display()
            )));
        }
        let index = match best {
            Some((_, index)) => index,
            None if model.modules.len() == 1 => 0,
            None => {
                return Err(ProjectError::InvalidModel(format!(
                    "{} has no unambiguous project module",
                    path.display()
                )));
            }
        };
        if selected.is_some_and(|id| model.modules[index].id != id) {
            return Err(ProjectError::InvalidModel(format!(
                "{} does not belong to the selected module",
                path.display()
            )));
        }
        Ok(index)
    }
}

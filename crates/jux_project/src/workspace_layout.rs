//! Shared conversion of project models into semantic workspace views.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jux_base::{PlatformApiMode, ReleaseTarget};
use jux_sema::{CompilationView, SourceVisibility};

use crate::model::{
    BuildSystemKind, CompletenessStatus, ModuleModel, ProjectError, ProjectModel, SearchPathEntry,
    SourceRootKind,
};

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
    let release = module.language_level.release;
    let target = release
        .or(module.language_level.target)
        .or(module.language_level.source)
        .or(jdk.feature)
        .unwrap_or(ReleaseTarget::MAX_STABLE);
    let source = release.or(module.language_level.source).unwrap_or(target);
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
        Ok(if module.language_level.boot_classpath.is_empty() {
            mode
        } else {
            PlatformApiMode::ExplicitBootClasspath
        })
    }
    .map_err(|error| ProjectError::InvalidModel(error.to_string()))?;
    let mut classpath = paths(&module.ordered_classpath);
    if matches!(mode, PlatformApiMode::ExplicitBootClasspath) {
        let mut boot = paths(&module.language_level.boot_classpath);
        boot.append(&mut classpath);
        classpath = boot;
    }
    let processor_path = paths(&module.ordered_processor_path);
    let lombok = has_lombok(&classpath, &processor_path);
    Ok(CompilationView {
        module_id: module.id.clone(),
        jdk_home: jdk.home.clone(),
        host_release: jdk.feature,
        source_level: source,
        release: target,
        mode,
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

fn has_lombok(classpath: &[PathBuf], processor: &[PathBuf]) -> bool {
    classpath.iter().chain(processor).any(|path| {
        path.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .contains("lombok")
        })
    })
}

/// Splits a module's roots and compilation view into production and native test views.
///
/// # Errors
/// Returns an error for conflicting roots or test-view identifiers.
pub fn module_layout(
    model: &ProjectModel,
    module: &ModuleModel,
    mut main: CompilationView,
    classpath_override: bool,
) -> Result<ModuleLayout, ProjectError> {
    let native = model.build_system == BuildSystemKind::Jux;
    let has_test = native
        && (module.test_compilation.is_some()
            || module
                .source_roots
                .iter()
                .any(|root| root.kind == SourceRootKind::Test));
    let generated_test = module.test_compilation.as_ref().map_or_else(
        || vec![module.root.join("target/jux/generated-sources/apt/test")],
        |test| test.generated_roots.clone(),
    );
    let mut roots = Vec::new();
    for root in &module.source_roots {
        let test = has_test
            && (root.kind == SourceRootKind::Test
                || (root.kind == SourceRootKind::Generated && generated_test.contains(&root.path)));
        let path = normalize_path(&model.workspace_root.join(&root.path))?;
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
    let graph = module
        .test_compilation
        .as_ref()
        .and_then(|test| test.ordered_classpath.as_ref());
    if native && graph.is_some() {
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
        test.modulepath.clear();
        test.upgrade_modulepath.clear();
        if !classpath_override {
            test.classpath = graph.map_or_else(Vec::new, |entries| paths(entries));
            if matches!(test.mode, PlatformApiMode::ExplicitBootClasspath) {
                let mut boot = paths(&module.language_level.boot_classpath);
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
        test.lombok = has_lombok(&test.classpath, &test.processor_path);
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
        let test = module
            .test_compilation
            .as_ref()
            .and_then(|test| test.ordered_classpath.as_ref())
            .into_iter()
            .flatten();
        for entry in module
            .ordered_classpath
            .iter()
            .chain(&module.ordered_modulepath)
            .chain(&module.ordered_upgrade_modulepath)
            .chain(&module.ordered_processor_path)
            .chain(test)
        {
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
    let absolute = std::path::absolute(path)?;
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match dunce::canonicalize(ancestor) {
            Ok(mut existing) => {
                for component in missing.iter().rev() {
                    existing.push(component);
                }
                return Ok(existing);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = ancestor.file_name() else {
                    return Err(error);
                };
                missing.push(name.to_os_string());
                let Some(parent) = ancestor.parent() else {
                    return Err(error);
                };
                ancestor = parent;
            }
            Err(error) => return Err(error),
        }
    }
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

//! Native manifest adapter for the project compilation view.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jux_base::Sha256Digest;
use jux_cache::{CasStore, JuxDirs};
use jux_manifest::{LoadedWorkspace, Lockfile};
use jux_resolver::{ResolvedEntry, ResolvedGraph};

use crate::model::{
    BuildSystemKind, DependencyScope, LanguageLevel, ModelGap, ModelGapKind, ModuleModel,
    ModuleOutputs, ProjectError, ProjectModel, SearchPathEntry, SourceRoot, SourceRootKind,
    TestCompilation,
};
use crate::sync::SyncError;

fn workspace(path: &Path) -> Result<LoadedWorkspace, ProjectError> {
    LoadedWorkspace::load(path).map_err(|error| ProjectError::InvalidModel(error.to_string()))
}

pub(crate) fn discover(path: &Path, jdk: Option<&str>) -> Result<ProjectModel, ProjectError> {
    let workspace = workspace(path)?;
    model_from_workspace(&workspace, jdk)
}

fn normalize(path: &Path) -> Result<PathBuf, ProjectError> {
    crate::workspace_layout::normalize_path(path).map_err(|error| {
        ProjectError::Io(jux_cache::io_error_with_path("cannot resolve", path, error))
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "native manifest to project-model conversion documents each derived path inline"
)]
fn model_from_workspace(
    workspace: &LoadedWorkspace,
    jdk: Option<&str>,
) -> Result<ProjectModel, ProjectError> {
    let mut model = crate::discover::base_model(&workspace.root, BuildSystemKind::Jux, jdk)?;
    model.workspace_root = normalize(&workspace.root)?;
    for module in &workspace.modules {
        let manifest = &module.manifest;
        let compile = &manifest.compile;
        let module_root = normalize(&module.root)?;
        let parse = |value: &Option<String>| -> Result<_, ProjectError> {
            value
                .as_ref()
                .map(|value| {
                    value.parse().map_err(|error| {
                        ProjectError::InvalidModel(format!(
                            "invalid Java release {value:?}: {error}"
                        ))
                    })
                })
                .transpose()
        };
        let mut roots = Vec::new();
        for path in &manifest.sources.main {
            roots.push(SourceRoot {
                path: normalize(&module_root.join(path))?,
                kind: SourceRootKind::Main,
            });
        }
        for path in &manifest.sources.test {
            roots.push(SourceRoot {
                path: normalize(&module_root.join(path))?,
                kind: SourceRootKind::Test,
            });
        }
        let generated_main = normalize(&module_root.join("target/jux/generated-sources/apt/main"))?;
        let generated_test = normalize(&module_root.join("target/jux/generated-sources/apt/test"))?;
        roots.push(SourceRoot {
            path: generated_main,
            kind: SourceRootKind::Generated,
        });
        roots.push(SourceRoot {
            path: generated_test.clone(),
            kind: SourceRootKind::Generated,
        });
        let mut compiler_options = Vec::new();
        if manifest
            .toolchain
            .as_ref()
            .is_some_and(|toolchain| toolchain.preview)
        {
            compiler_options.push("--enable-preview".into());
        }
        compiler_options.extend(compile.args.iter().cloned());
        let jdk_key =
            if jdk.is_none() && manifest.toolchain.is_some() && module.root != workspace.root {
                let descriptor = crate::discover::resolve_jdk(&module.root, None)?;
                if descriptor.home.is_none() || descriptor.feature.is_none() {
                    model.completeness.add_gap(ModelGap {
                        kind: ModelGapKind::MissingJdk,
                        module_id: Some(module.id.clone()),
                        source: descriptor.home.clone(),
                        detail: "module JDK home or feature version is unknown".into(),
                    });
                }
                let key = format!("module:{}", module.id);
                model.jdks.insert(key.clone(), descriptor);
                key
            } else {
                "default".into()
            };
        model.modules.push(ModuleModel {
            id: module.id.clone(),
            name: manifest
                .package
                .as_ref()
                .and_then(|package| package.name.clone())
                .unwrap_or_else(|| module.id.clone()),
            root: module_root.clone(),
            jdk: jdk_key,
            language_level: LanguageLevel {
                release: parse(&compile.release)?,
                source: parse(&compile.source)?,
                target: parse(&compile.target)?,
                compiler_options,
                ..LanguageLevel::default()
            },
            source_roots: roots,
            output_dirs: ModuleOutputs {
                main: normalize(&module_root.join("target/classes"))?,
                test: normalize(&module_root.join("target/test-classes"))?,
            },
            test_compilation: Some(TestCompilation {
                generated_roots: vec![generated_test],
                language_level: None,
                ordered_classpath: None,
                ordered_modulepath: Some(Vec::new()),
                ordered_upgrade_modulepath: Some(Vec::new()),
                ordered_processor_path: None,
            }),
            ..ModuleModel::default()
        });
    }
    restore_workspace_dependencies(workspace, &mut model)?;
    model.validate()?;
    Ok(model)
}

fn restore_workspace_dependencies(
    workspace: &LoadedWorkspace,
    model: &mut ProjectModel,
) -> Result<(), ProjectError> {
    let lock_path = workspace.root.join("jux.lock");
    if matches!(lock_path.try_exists(), Ok(false))
        && workspace
            .modules
            .iter()
            .all(|module| module.dependencies().next().is_none())
    {
        for index in 0..model.modules.len() {
            apply_graph(model, index, ResolvedGraph::default(), &mut |_| None)?;
        }
        return Ok(());
    }
    match Lockfile::load(&lock_path) {
        Ok(lock) if lock.manifest_hash == format!("sha256:{}", workspace.manifest_hash()) => {
            let cas = CasStore::new(JuxDirs::discover()?.cas_dir());
            let mut session = jux_resolver::RestoreSession::new(&lock, &cas);
            // Main, test and other modules often share the same archives.
            let mut sources = HashMap::new();
            let mut lookup = |digest| {
                sources
                    .entry(digest)
                    .or_insert_with(|| jux_resolver::cached_sources(&cas, digest))
                    .clone()
            };
            for index in 0..model.modules.len() {
                let id = model.modules[index].id.clone();
                match session.restore(&id) {
                    Ok(graph) => {
                        if let Err(error) = apply_graph(model, index, graph, &mut lookup) {
                            dependency_gap(
                                model,
                                Some(id),
                                &lock_path,
                                format!("invalid locked dependencies: {error}"),
                            );
                        }
                    }
                    Err(error) => dependency_gap(
                        model,
                        Some(id),
                        &lock_path,
                        format!("locked dependencies are unavailable locally: {error}"),
                    ),
                }
            }
        }
        Ok(_) => dependency_gap(
            model,
            None,
            &lock_path,
            "lockfile is stale; run jux sync".into(),
        ),
        Err(error) => dependency_gap(
            model,
            None,
            &lock_path,
            format!("lockfile unavailable or invalid; run jux sync: {error}"),
        ),
    }
    Ok(())
}

fn apply_graph(
    model: &mut ProjectModel,
    index: usize,
    graph: ResolvedGraph,
    sources: &mut impl FnMut(Sha256Digest) -> Option<PathBuf>,
) -> Result<(), ProjectError> {
    let id = model.modules[index].id.clone();
    let classpath = convert_entries(model, graph.compile, false, sources)?;
    let mut test_classpath = vec![SearchPathEntry::ModuleOutput {
        module_id: id,
        classes_dir: model.modules[index].output_dirs.main.clone(),
        scope: DependencyScope::Compile,
    }];
    test_classpath.extend(convert_entries(model, graph.test_compile, true, sources)?);
    let processors = convert_entries(model, graph.processor, false, sources)?;
    let module = &mut model.modules[index];
    if let Some(test) = &mut module.test_compilation {
        test.ordered_classpath = Some(test_classpath);
        test.language_level = None;
        test.ordered_modulepath = Some(Vec::new());
        test.ordered_upgrade_modulepath = Some(Vec::new());
        test.ordered_processor_path = None;
    }
    if module.source_roots.iter().any(|source| {
        source.kind == SourceRootKind::Main && source.path.join("module-info.java").is_file()
    }) {
        module.ordered_modulepath = classpath;
    } else {
        module.ordered_classpath = classpath;
    }
    module.ordered_processor_path = processors;
    Ok(())
}

fn dependency_gap(
    model: &mut ProjectModel,
    module_id: Option<String>,
    lock: &Path,
    detail: String,
) {
    model.completeness.add_gap(ModelGap {
        kind: ModelGapKind::ExternalDependencies,
        module_id,
        source: Some(lock.to_path_buf()),
        detail,
    });
}

fn convert_entries(
    model: &ProjectModel,
    entries: Vec<ResolvedEntry>,
    retain_test_role: bool,
    sources: &mut impl FnMut(Sha256Digest) -> Option<PathBuf>,
) -> Result<Vec<SearchPathEntry>, ProjectError> {
    entries
        .into_iter()
        .map(|entry| match entry {
            ResolvedEntry::ModuleOutput { module_id } => {
                let test_target = module_id.strip_suffix("#test");
                let id = test_target.unwrap_or(&module_id);
                let target = model
                    .modules
                    .iter()
                    .find(|module| module.id == id)
                    .ok_or_else(|| {
                        ProjectError::InvalidModel(format!(
                            "lockfile references unknown module {module_id:?}"
                        ))
                    })?;
                Ok(SearchPathEntry::ModuleOutput {
                    module_id: if retain_test_role {
                        module_id.clone()
                    } else {
                        target.id.clone()
                    },
                    classes_dir: if test_target.is_some() {
                        &target.output_dirs.test
                    } else {
                        &target.output_dirs.main
                    }
                    .clone(),
                    scope: DependencyScope::Compile,
                })
            }
            ResolvedEntry::ExternalJar {
                path,
                digest,
                logical_filename,
            } => Ok(SearchPathEntry::ExternalJar {
                jar: path,
                logical_filename,
                sha256: Some(digest),
                sources_jar: sources(digest),
                scope: DependencyScope::Compile,
                coordinates: None,
            }),
        })
        .collect()
}

pub(crate) fn sync(path: &Path, jdk: Option<&str>) -> Result<ProjectModel, SyncError> {
    let workspace = workspace(path)?;
    let dirs = JuxDirs::discover()?;
    let lock = jux_resolver::resolve_workspace(&workspace, &dirs)
        .map_err(|error| SyncError::Tool(error.to_string()))?;
    let repositories = jux_resolver::configured_repositories(&workspace);
    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &repositories)
        .map_err(|error| SyncError::Tool(error.to_string()))?;
    let lock_path = workspace.root.join("jux.lock");
    let _guard = jux_cache::FileLockGuard::acquire_project_config(&lock_path)?;
    lock.save(&lock_path)
        .map_err(|error| SyncError::Tool(error.to_string()))?;
    model_from_workspace(&workspace, jdk).map_err(Into::into)
}

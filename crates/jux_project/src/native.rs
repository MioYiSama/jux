//! Native manifest adapter for the version-zero compilation view.

use std::path::Path;

use jux_cache::{CasStore, JuxDirs};
use jux_manifest::{LoadedWorkspace, Lockfile};
use jux_resolver::ResolvedEntry;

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

fn model_from_workspace(
    workspace: &LoadedWorkspace,
    jdk: Option<&str>,
) -> Result<ProjectModel, ProjectError> {
    let mut model = crate::discover::base_model(&workspace.root, BuildSystemKind::Jux, jdk)?;
    for module in &workspace.modules {
        let manifest = &module.manifest;
        let compile = &manifest.compile;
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
        roots.extend(manifest.sources.main.iter().map(|path| SourceRoot {
            path: module.root.join(path),
            kind: SourceRootKind::Main,
        }));
        roots.extend(manifest.sources.test.iter().map(|path| SourceRoot {
            path: module.root.join(path),
            kind: SourceRootKind::Test,
        }));
        roots.push(SourceRoot {
            path: module.root.join("target/jux/generated-sources/apt/main"),
            kind: SourceRootKind::Generated,
        });
        roots.push(SourceRoot {
            path: module.root.join("target/jux/generated-sources/apt/test"),
            kind: SourceRootKind::Generated,
        });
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
            root: module.root.clone(),
            jdk: jdk_key,
            language_level: LanguageLevel {
                release: parse(&compile.release)?,
                source: parse(&compile.source)?,
                target: parse(&compile.target)?,
                ..LanguageLevel::default()
            },
            source_roots: roots,
            output_dirs: ModuleOutputs {
                main: module.root.join("target/classes"),
                test: module.root.join("target/test-classes"),
            },
            test_compilation: Some(TestCompilation {
                generated_roots: vec![module.root.join("target/jux/generated-sources/apt/test")],
                ordered_classpath: None,
            }),
            ..ModuleModel::default()
        });
    }
    restore_workspace_dependencies(workspace, &mut model)?;
    Ok(model)
}

fn restore_workspace_dependencies(
    workspace: &LoadedWorkspace,
    model: &mut ProjectModel,
) -> Result<(), ProjectError> {
    let lock_path = workspace.root.join("jux.lock");
    match Lockfile::load(&lock_path) {
        Ok(lock) if lock.manifest_hash == format!("sha256:{}", workspace.manifest_hash()) => {
            let cas = CasStore::new(JuxDirs::discover()?.cas_dir());
            let mut session = jux_resolver::RestoreSession::new(&lock, &cas);
            for index in 0..model.modules.len() {
                let id = model.modules[index].id.clone();
                match session.restore(&id) {
                    Ok(graph) => {
                        let paths =
                            convert_entries(model, graph.compile, false).and_then(|classpath| {
                                let mut test_classpath = vec![SearchPathEntry::ModuleOutput {
                                    module_id: id.clone(),
                                    classes_dir: model.modules[index].output_dirs.main.clone(),
                                    scope: DependencyScope::Compile,
                                }];
                                test_classpath.extend(convert_entries(
                                    model,
                                    graph.test_compile,
                                    true,
                                )?);
                                convert_entries(model, graph.processor, false)
                                    .map(|processors| (classpath, test_classpath, processors))
                            });
                        match paths {
                            Ok((classpath, test_classpath, processors)) => {
                                let module = &mut model.modules[index];
                                if let Some(test) = &mut module.test_compilation {
                                    test.ordered_classpath = Some(test_classpath);
                                }
                                if module.source_roots.iter().any(|source| {
                                    source.kind == SourceRootKind::Main
                                        && source.path.join("module-info.java").is_file()
                                }) {
                                    module.ordered_modulepath = classpath;
                                } else {
                                    module.ordered_classpath = classpath;
                                }
                                module.ordered_processor_path = processors;
                            }
                            Err(error) => dependency_gap(
                                model,
                                Some(id),
                                &lock_path,
                                format!("invalid locked dependencies: {error}"),
                            ),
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
                sources_jar: None,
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
    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false)
        .map_err(|error| SyncError::Tool(error.to_string()))?;
    let lock_path = workspace.root.join("jux.lock");
    let _guard = jux_cache::FileLockGuard::acquire_project_config(&lock_path)?;
    lock.save(&lock_path)
        .map_err(|error| SyncError::Tool(error.to_string()))?;
    model_from_workspace(&workspace, jdk).map_err(Into::into)
}

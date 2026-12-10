//! Export the configured Gradle Java compilation model without running compile tasks.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::model::{
    DependencyScope, JdkDescriptor, ModuleModel, ProjectModel, SearchPathEntry, SourceRoot,
    SourceRootKind,
};
use crate::sync::{self, SyncError};

#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    project: Option<String>,
    #[serde(default)]
    module: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GradleModule {
    id: String,
    name: String,
    root: PathBuf,
    jdk_home: Option<PathBuf>,
    sources: Vec<PathBuf>,
    test_sources: Vec<PathBuf>,
    output: Vec<PathBuf>,
    test_output: Vec<PathBuf>,
    release: Option<String>,
    source: Option<String>,
    target: Option<String>,
    classpath: Vec<Entry>,
    processor: Vec<Entry>,
    args: Vec<String>,
    errors: Vec<String>,
}

pub(crate) fn export(model: &mut ProjectModel) -> Result<(), SyncError> {
    let temp = tempfile::tempdir()?;
    let script = temp.path().join("init.gradle");
    let output = temp.path().join("model.json");
    std::fs::write(&script, include_str!("gradle_init.gradle"))?;
    let mut command = Command::new(sync::executable(&model.workspace_root, "gradlew", "gradle"));
    command
        .current_dir(&model.workspace_root)
        .args(["--no-daemon", "--console=plain", "-q", "--init-script"])
        .arg(script)
        .arg("juxExportProjectModel")
        .arg(format!("-PjuxExportOut={}", output.display()));
    sync::java_home(&mut command, model);
    let status = command.output()?;
    if !status.status.success() {
        return Err(SyncError::Tool(format!(
            "Gradle export failed: {}",
            String::from_utf8_lossy(&status.stderr)
        )));
    }
    let exported: Vec<GradleModule> = serde_json::from_slice(&std::fs::read(output)?)?;
    if exported.is_empty() {
        return Err(SyncError::Tool(
            "Gradle did not expose a Java compilation".into(),
        ));
    }
    apply_export(model, exported)
}

fn apply_export(model: &mut ProjectModel, exported: Vec<GradleModule>) -> Result<(), SyncError> {
    sync::clear_static_resolution_gaps(model);
    let mut modules = Vec::with_capacity(exported.len());
    let default_jdk = model
        .modules
        .first()
        .map_or_else(String::new, |m| m.jdk.clone());
    for data in &exported {
        let mut module = model
            .modules
            .iter()
            .find(|m| m.root == data.root)
            .cloned()
            .unwrap_or_else(|| ModuleModel {
                jdk: default_jdk.clone(),
                ..ModuleModel::default()
            });
        module.id.clone_from(&data.id);
        module.name.clone_from(&data.name);
        module.root.clone_from(&data.root);
        if let Some(home) = &data.jdk_home {
            if let Some((key, _)) = model
                .jdks
                .iter()
                .find(|(_, jdk)| jdk.home.as_ref() == Some(home))
            {
                module.jdk.clone_from(key);
            } else {
                let jdk = JdkDescriptor::from_home(home)?;
                let key = format!("gradle:{}", model.jdks.len());
                module.jdk.clone_from(&key);
                model.jdks.insert(key, jdk);
            }
        }
        module.language_level.release = data.release.as_deref().and_then(|v| v.parse().ok());
        module.language_level.source = data.source.as_deref().and_then(|v| v.parse().ok());
        module.language_level.target = data.target.as_deref().and_then(|v| v.parse().ok());
        if let Some(path) = data.output.first() {
            module.output_dirs.main.clone_from(path);
        }
        if let Some(path) = data.test_output.first() {
            module.output_dirs.test.clone_from(path);
        }
        modules.push(module);
    }
    // Resolve project identities only after all modules and their output directories are known.
    for (module, data) in modules.iter_mut().zip(&exported) {
        module.source_roots.clear();
        for (paths, kind) in [
            (&data.sources, SourceRootKind::Main),
            (&data.test_sources, SourceRootKind::Test),
        ] {
            module
                .source_roots
                .extend(paths.iter().cloned().map(|path| SourceRoot { path, kind }));
        }
        module.ordered_classpath = data
            .classpath
            .iter()
            .filter(|e| !e.module)
            .map(|e| entry(e, &exported))
            .collect();
        module.ordered_processor_path =
            data.processor.iter().map(|e| entry(e, &exported)).collect();
        module.ordered_modulepath = data
            .classpath
            .iter()
            .filter(|e| e.module)
            .map(|e| entry(e, &exported))
            .collect();
        module.ordered_upgrade_modulepath.clear();
        apply_args(module, &data.args, &exported);
    }
    model.modules = modules;
    for data in exported {
        for error in data.errors {
            sync::gap(model, Some(data.id.clone()), error);
        }
        if data.output.len() > 1 {
            sync::gap(
                model,
                Some(data.id.clone()),
                "multiple Java output directories cannot be represented as one module output"
                    .into(),
            );
        }
    }
    Ok(())
}

fn entry(value: &Entry, modules: &[GradleModule]) -> SearchPathEntry {
    if let Some(module) = value
        .project
        .as_ref()
        .and_then(|id| modules.iter().find(|m| &m.id == id))
    {
        return SearchPathEntry::ModuleOutput {
            module_id: module.id.clone(),
            classes_dir: module
                .output
                .first()
                .cloned()
                .unwrap_or_else(|| value.path.clone()),
            scope: DependencyScope::Compile,
        };
    }
    external(&value.path)
}

fn external(path: &Path) -> SearchPathEntry {
    SearchPathEntry::ExternalJar {
        jar: path.to_path_buf(),
        logical_filename: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        sha256: None,
        sources_jar: None,
        scope: DependencyScope::Compile,
        coordinates: None,
    }
}

fn apply_args(module: &mut ModuleModel, args: &[String], modules: &[GradleModule]) {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (option, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(a, b)| (a, Some(b)));
        let destination = match option {
            "-classpath" | "-cp" | "--class-path" => &mut module.ordered_classpath,
            "-p" | "--module-path" => &mut module.ordered_modulepath,
            "--upgrade-module-path" => &mut module.ordered_upgrade_modulepath,
            "-bootclasspath" | "--boot-class-path" => &mut module.language_level.boot_classpath,
            "--add-modules" => {
                if let Some(value) = inline.or_else(|| iter.next().map(String::as_str)) {
                    module
                        .language_level
                        .extra_add_modules
                        .extend(value.split(',').map(str::to_owned));
                }
                continue;
            }
            "-processorpath" | "--processor-path" | "--processor-module-path" => {
                &mut module.ordered_processor_path
            }
            _ => continue,
        };
        if let Some(value) = inline.or_else(|| iter.next().map(String::as_str)) {
            *destination = std::env::split_paths(value)
                .map(|path| {
                    let path = if path.is_absolute() {
                        path
                    } else {
                        module.root.join(path)
                    };
                    let project = modules
                        .iter()
                        .find(|m| m.output.contains(&path))
                        .map(|m| m.id.clone());
                    entry(
                        &Entry {
                            path,
                            project,
                            module: false,
                        },
                        modules,
                    )
                })
                .collect();
        }
    }
}

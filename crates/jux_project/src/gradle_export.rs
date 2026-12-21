//! Export the configured Gradle Java compilation model without running compile tasks.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use jux_base::ReleaseTarget;
use serde::Deserialize;

use crate::model::{
    DependencyScope, JdkDescriptor, LanguageLevel, ModuleModel, ProjectModel, SearchPathEntry,
    SourceRoot, SourceRootKind, TestCompilation, UNOWNED_CLASS_DIRECTORY_MODULE_ID,
};
use crate::sync::{self, SyncError};
use crate::workspace_layout::normalize_path;

#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    project: Option<String>,
    #[serde(default)]
    module: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Gradle exports independent main and test modularity flags in its JSON protocol"
)]
struct GradleModule {
    id: String,
    name: String,
    root: PathBuf,
    jdk_home: Option<PathBuf>,
    #[serde(default)]
    sources: Vec<PathBuf>,
    #[serde(default)]
    test_sources: Vec<PathBuf>,
    #[serde(default)]
    output: Vec<PathBuf>,
    #[serde(default)]
    test_output: Vec<PathBuf>,
    #[serde(default)]
    release: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    classpath: Vec<Entry>,
    #[serde(default)]
    processor: Vec<Entry>,
    #[serde(default)]
    source_jars: HashMap<PathBuf, PathBuf>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default, rename = "modular")]
    #[expect(
        dead_code,
        reason = "exported Gradle metadata retained for protocol consumers"
    )]
    modular: bool,
    #[serde(default, rename = "inferModulePath")]
    #[expect(
        dead_code,
        reason = "exported Gradle metadata retained for protocol consumers"
    )]
    infer_module_path: bool,
    #[serde(default)]
    generated: Option<PathBuf>,
    #[serde(default)]
    resources_dir: Option<PathBuf>,
    #[serde(default)]
    test_classpath: Vec<Entry>,
    #[serde(default)]
    test_processor: Vec<Entry>,
    #[serde(default)]
    test_args: Vec<String>,
    #[serde(default)]
    test_release: Option<String>,
    #[serde(default)]
    test_source: Option<String>,
    #[serde(default)]
    test_target: Option<String>,
    #[serde(default)]
    test_generated: Option<PathBuf>,
    #[serde(default)]
    test_resources_dir: Option<PathBuf>,
    #[serde(default, rename = "testModular")]
    #[expect(
        dead_code,
        reason = "exported Gradle metadata retained for protocol consumers"
    )]
    test_modular: bool,
    #[serde(default, rename = "testInferModulePath")]
    #[expect(
        dead_code,
        reason = "exported Gradle metadata retained for protocol consumers"
    )]
    test_infer_module_path: bool,
    #[serde(default)]
    test_errors: Vec<String>,
}

fn normalized(path: &Path) -> PathBuf {
    normalize_path(path).unwrap_or_else(|_| path.to_path_buf())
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

#[expect(
    clippy::too_many_lines,
    reason = "Gradle module mapping applies main and test paths in one deterministic order"
)]
fn apply_export(model: &mut ProjectModel, exported: Vec<GradleModule>) -> Result<(), SyncError> {
    sync::clear_static_resolution_gaps(model);
    let mut modules = Vec::with_capacity(exported.len());
    let default_jdk = model
        .modules
        .first()
        .map_or_else(String::new, |m| m.jdk.clone());
    for data in &exported {
        let root = normalized(&data.root);
        let mut module = model
            .modules
            .iter()
            .find(|m| normalized(&m.root) == root)
            .cloned()
            .unwrap_or_else(|| ModuleModel {
                jdk: default_jdk.clone(),
                ..ModuleModel::default()
            });
        module.id.clone_from(&data.id);
        module.name.clone_from(&data.name);
        module.root = root;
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
        module.language_level.release = None;
        module.language_level.source = data.source.as_deref().and_then(|v| v.parse().ok());
        module.language_level.target = data.target.as_deref().and_then(|v| v.parse().ok());
        module.language_level.compiler_options.clear();
        module.language_level.extra_add_modules.clear();
        module.language_level.boot_classpath.clear();
        if let Some(path) = data.output.first() {
            module.output_dirs.main = normalized(path);
        }
        if let Some(path) = data.test_output.first() {
            module.output_dirs.test = normalized(path);
        }
        modules.push(module);
    }
    let resource_dirs: HashSet<PathBuf> = exported
        .iter()
        .flat_map(|data| {
            data.resources_dir
                .iter()
                .chain(&data.test_resources_dir)
                .map(|path| normalized(path))
        })
        .collect();
    // Resolve project identities only after all modules and their output directories are known.
    let mut argument_gaps = Vec::new();
    for (module, data) in modules.iter_mut().zip(&exported) {
        let mut gaps = Vec::new();
        module.source_roots.clear();
        for (paths, kind) in [
            (&data.sources, SourceRootKind::Main),
            (&data.test_sources, SourceRootKind::Test),
        ] {
            for path in paths {
                let path = normalized(path);
                if !module
                    .source_roots
                    .iter()
                    .any(|root| root.path == path && root.kind == kind)
                {
                    module.source_roots.push(SourceRoot { path, kind });
                }
            }
        }
        let main_generated = data.generated.as_ref().map(|path| normalized(path));
        let test_generated = data.test_generated.as_ref().map(|path| normalized(path));
        for generated in [main_generated.as_ref(), test_generated.as_ref()]
            .into_iter()
            .flatten()
        {
            if !module
                .source_roots
                .iter()
                .any(|root| root.kind == SourceRootKind::Generated && root.path == *generated)
            {
                module.source_roots.push(SourceRoot {
                    path: generated.clone(),
                    kind: SourceRootKind::Generated,
                });
            }
        }
        let mut classpath = Vec::new();
        let mut modulepath = Vec::new();
        for value in &data.classpath {
            if let Some(mapped) =
                entry(value, &exported, &data.id, false, &resource_dirs, &mut gaps)
            {
                if value.module {
                    modulepath.push(mapped);
                } else {
                    classpath.push(mapped);
                }
            }
        }
        module.ordered_classpath = classpath;
        module.ordered_modulepath = modulepath;
        module.ordered_upgrade_modulepath.clear();
        module.ordered_processor_path = data
            .processor
            .iter()
            .filter_map(|value| entry(value, &exported, &data.id, false, &resource_dirs, &mut gaps))
            .collect();
        let host = model.jdks.get(&module.jdk).and_then(|jdk| jdk.feature);
        {
            let mut slots = CompileSlots {
                root: &module.root,
                language_level: &mut module.language_level,
                classpath: &mut module.ordered_classpath,
                modulepath: &mut module.ordered_modulepath,
                upgrade_modulepath: &mut module.ordered_upgrade_modulepath,
                processor_path: &mut module.ordered_processor_path,
            };
            gaps.extend(apply_args(
                &mut slots,
                &data.args,
                &exported,
                data.release.as_deref(),
                host,
            ));
        }
        let main_paths: HashSet<PathBuf> = module
            .ordered_classpath
            .iter()
            .chain(&module.ordered_modulepath)
            .map(entry_path)
            .collect();
        let mut test_classpath_entries = Vec::new();
        let mut test_modulepath_entries = Vec::new();
        for value in &data.test_classpath {
            if let Some(mut mapped) =
                entry(value, &exported, &data.id, true, &resource_dirs, &mut gaps)
            {
                if let SearchPathEntry::ExternalJar { jar, scope, .. } = &mut mapped {
                    *scope = if main_paths.contains(jar) {
                        DependencyScope::Compile
                    } else {
                        DependencyScope::Test
                    };
                }
                if value.module {
                    test_modulepath_entries.push(mapped);
                } else {
                    test_classpath_entries.push(mapped);
                }
            }
        }
        let mut test_processor: Vec<SearchPathEntry> = data
            .test_processor
            .iter()
            .filter_map(|value| entry(value, &exported, &data.id, false, &resource_dirs, &mut gaps))
            .collect();
        let mut test_upgrade = Vec::new();
        let mut test_level = LanguageLevel {
            release: None,
            source: data.test_source.as_deref().and_then(|v| v.parse().ok()),
            target: data.test_target.as_deref().and_then(|v| v.parse().ok()),
            ..LanguageLevel::default()
        };
        {
            let mut slots = CompileSlots {
                root: &module.root,
                language_level: &mut test_level,
                classpath: &mut test_classpath_entries,
                modulepath: &mut test_modulepath_entries,
                upgrade_modulepath: &mut test_upgrade,
                processor_path: &mut test_processor,
            };
            gaps.extend(apply_args(
                &mut slots,
                &data.test_args,
                &exported,
                data.test_release.as_deref(),
                host,
            ));
        }
        module.test_compilation = Some(TestCompilation {
            generated_roots: test_generated.into_iter().collect(),
            language_level: Some(test_level),
            ordered_classpath: Some(test_classpath_entries),
            ordered_modulepath: Some(test_modulepath_entries),
            ordered_upgrade_modulepath: Some(test_upgrade),
            ordered_processor_path: Some(test_processor),
        });
        attach_sources(module, &data.source_jars);
        argument_gaps.extend(gaps.into_iter().map(|gap| (data.id.clone(), gap)));
    }
    model.modules = modules;
    model.validate()?;
    for (id, detail) in argument_gaps {
        sync::gap(model, Some(id), detail);
    }
    for data in exported {
        for error in data.errors {
            sync::gap(model, Some(data.id.clone()), error);
        }
        for error in data.test_errors {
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

fn entry_path(entry: &SearchPathEntry) -> PathBuf {
    match entry {
        SearchPathEntry::ExternalJar { jar, .. } => jar.clone(),
        SearchPathEntry::ModuleOutput { classes_dir, .. } => classes_dir.clone(),
    }
}

fn attach_sources(module: &mut ModuleModel, sources: &HashMap<PathBuf, PathBuf>) {
    if sources.is_empty() {
        return;
    }
    let resolved: HashMap<PathBuf, PathBuf> = sources
        .iter()
        .filter_map(|(binary, source)| {
            let source = normalized(source);
            if !source.is_file() {
                return None;
            }
            Some((normalized(binary), source))
        })
        .collect();
    if resolved.is_empty() {
        return;
    }
    for (jar, sources) in sync::external_jars(module) {
        if let Some(source) = resolved.get(jar) {
            *sources = Some(source.clone());
        }
    }
}

fn entry(
    value: &Entry,
    modules: &[GradleModule],
    self_id: &str,
    test_context: bool,
    resource_dirs: &HashSet<PathBuf>,
    gaps: &mut Vec<String>,
) -> Option<SearchPathEntry> {
    let path = normalized(&value.path);
    if test_context && resource_dirs.contains(&path) {
        return None;
    }
    for module in modules {
        if let Some(output) = module.test_output.first()
            && normalized(output) == path
        {
            if test_context && module.id == self_id {
                return None;
            }
            return Some(SearchPathEntry::ModuleOutput {
                module_id: format!("{}#test", module.id),
                classes_dir: path,
                scope: DependencyScope::Test,
            });
        }
        if let Some(output) = module.output.first()
            && normalized(output) == path
        {
            return Some(SearchPathEntry::ModuleOutput {
                module_id: module.id.clone(),
                classes_dir: path,
                scope: DependencyScope::Compile,
            });
        }
        if module
            .test_output
            .iter()
            .skip(1)
            .chain(module.output.iter().skip(1))
            .any(|output| normalized(output) == path)
        {
            let (mapped, gap) = sync::search_entry(&path, Path::new(""), None);
            if matches!(mapped, SearchPathEntry::ModuleOutput { .. }) {
                gaps.extend(gap);
                return Some(mapped);
            }
            // Gradle exports configured secondary output directories even before compilation
            // creates them; they remain unowned class directories, not external jars.
            gaps.push(format!(
                "directory {} has no representable project ownership",
                path.display()
            ));
            return Some(SearchPathEntry::ModuleOutput {
                module_id: UNOWNED_CLASS_DIRECTORY_MODULE_ID.into(),
                classes_dir: path,
                scope: if test_context {
                    DependencyScope::Test
                } else {
                    DependencyScope::Compile
                },
            });
        }
    }
    if let Some(project) = &value.project
        && let Some(module) = modules.iter().find(|module| &module.id == project)
        && let Some(output) = module.output.first()
    {
        return Some(SearchPathEntry::ModuleOutput {
            module_id: module.id.clone(),
            classes_dir: normalized(output),
            scope: DependencyScope::Compile,
        });
    }
    let (mut mapped, gap) = sync::search_entry(&path, Path::new(""), None);
    gaps.extend(gap);
    if test_context && let SearchPathEntry::ExternalJar { scope, .. } = &mut mapped {
        *scope = DependencyScope::Test;
    }
    Some(mapped)
}

struct CompileSlots<'a> {
    root: &'a Path,
    language_level: &'a mut LanguageLevel,
    classpath: &'a mut Vec<SearchPathEntry>,
    modulepath: &'a mut Vec<SearchPathEntry>,
    upgrade_modulepath: &'a mut Vec<SearchPathEntry>,
    processor_path: &'a mut Vec<SearchPathEntry>,
}

fn argument_value<'a>(
    inline: Option<&'a str>,
    iter: &mut std::iter::Peekable<std::slice::Iter<'a, String>>,
) -> Option<&'a str> {
    if inline.is_some() {
        return inline;
    }
    if iter.peek().is_some_and(|next| !next.starts_with('-')) {
        return iter.next().map(String::as_str);
    }
    None
}

fn parse_path_list(
    value: &str,
    slots: &CompileSlots<'_>,
    modules: &[GradleModule],
    gaps: &mut Vec<String>,
) -> Vec<SearchPathEntry> {
    std::env::split_paths(value)
        .filter_map(|path| {
            let path = if path.is_absolute() {
                path
            } else {
                slots.root.join(path)
            };
            let path = normalized(&path);
            let project = modules
                .iter()
                .find(|module| {
                    module
                        .output
                        .iter()
                        .chain(&module.test_output)
                        .any(|output| normalized(output) == path)
                })
                .map(|module| module.id.clone());
            entry(
                &Entry {
                    path,
                    project,
                    module: false,
                },
                modules,
                "",
                false,
                &HashSet::new(),
                gaps,
            )
        })
        .collect()
}

fn apply_args(
    slots: &mut CompileSlots<'_>,
    args: &[String],
    modules: &[GradleModule],
    structured_release: Option<&str>,
    host: Option<ReleaseTarget>,
) -> Vec<String> {
    let mut gaps = Vec::new();
    let mut releases = Vec::new();
    let mut explicit_source_target = false;
    if let Some(value) = structured_release {
        releases.push(("options.release", Some(value)));
    }
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let (option, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(a, b)| (a, Some(b)));
        if matches!(
            option,
            "--release" | "-source" | "--source" | "-target" | "--target"
        ) {
            let value = argument_value(inline, &mut iter);
            if option == "--release" {
                releases.push(("--release", value));
            } else {
                explicit_source_target = true;
            }
            continue;
        }
        match option {
            "-classpath"
            | "-cp"
            | "--class-path"
            | "-p"
            | "--module-path"
            | "--upgrade-module-path"
            | "-bootclasspath"
            | "--boot-class-path"
            | "-processorpath"
            | "--processor-path"
            | "--processor-module-path" => {
                if let Some(value) = argument_value(inline, &mut iter) {
                    let entries = parse_path_list(value, slots, modules, &mut gaps);
                    match option {
                        "-classpath" | "-cp" | "--class-path" => *slots.classpath = entries,
                        "-p" | "--module-path" => *slots.modulepath = entries,
                        "--upgrade-module-path" => *slots.upgrade_modulepath = entries,
                        "-bootclasspath" | "--boot-class-path" => {
                            slots.language_level.boot_classpath = entries;
                        }
                        _ => *slots.processor_path = entries,
                    }
                }
            }
            "--add-modules" => {
                if let Some(value) = argument_value(inline, &mut iter) {
                    slots
                        .language_level
                        .extra_add_modules
                        .extend(value.split(',').map(str::to_owned));
                }
            }
            "-d" | "-s" => {
                let _ = argument_value(inline, &mut iter);
            }
            _ => slots.language_level.compiler_options.push(arg.clone()),
        }
    }
    if releases.len() > 1 {
        gaps.push("duplicate or conflicting --release / options.release options".into());
    }
    if !releases.is_empty() && explicit_source_target {
        gaps.push("--release conflicts with explicit -source or -target".into());
    }
    for (option, value) in &releases {
        match value.and_then(|value| value.parse::<ReleaseTarget>().ok()) {
            Some(release) if release.is_stable() && host.is_none_or(|host| release <= host) => {
                if releases.len() == 1 && !explicit_source_target {
                    slots.language_level.release = Some(release);
                }
            }
            _ => gaps.push(format!("{option} has a missing or invalid release target")),
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_argument_errors_and_other_options() {
        for (structured, args) in [
            (Some("7"), vec![]),
            (Some("22"), vec![]),
            (Some("17"), vec!["--release", "17"]),
            (None, vec!["--release", "8", "--release=17"]),
            (None, vec!["--release", "--add-modules", "java.sql"]),
            (None, vec!["--release="]),
            (None, vec!["--release", "7"]),
            (None, vec!["--release", "22"]),
            (None, vec!["--release", "17", "-source", "17"]),
            (None, vec!["--target=17", "--release=17"]),
        ] {
            let mut module = ModuleModel::default();
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            let mut slots = CompileSlots {
                root: &module.root,
                language_level: &mut module.language_level,
                classpath: &mut module.ordered_classpath,
                modulepath: &mut module.ordered_modulepath,
                upgrade_modulepath: &mut module.ordered_upgrade_modulepath,
                processor_path: &mut module.ordered_processor_path,
            };
            let gaps = apply_args(
                &mut slots,
                &args,
                &[],
                structured,
                Some(ReleaseTarget::JAVA_21),
            );
            assert!(!gaps.is_empty(), "structured={structured:?}, args={args:?}");
            assert_eq!(module.language_level.release, None);
            if args.iter().any(|arg| arg == "--add-modules") {
                assert_eq!(module.language_level.extra_add_modules, ["java.sql"]);
            }
        }
        let mut module = ModuleModel::default();
        let args = [
            "--release=17",
            "--add-modules",
            "java.sql",
            "--class-path",
            "lib.jar",
        ]
        .map(str::to_owned);
        let mut slots = CompileSlots {
            root: &module.root,
            language_level: &mut module.language_level,
            classpath: &mut module.ordered_classpath,
            modulepath: &mut module.ordered_modulepath,
            upgrade_modulepath: &mut module.ordered_upgrade_modulepath,
            processor_path: &mut module.ordered_processor_path,
        };
        let gaps = apply_args(&mut slots, &args, &[], None, Some(ReleaseTarget::JAVA_21));
        assert_eq!(gaps, Vec::<String>::new());
        assert_eq!(module.language_level.release, Some(ReleaseTarget::JAVA_17));
        assert_eq!(module.language_level.extra_add_modules, ["java.sql"]);
        assert_eq!(module.ordered_classpath.len(), 1);
    }

    #[test]
    fn non_structural_compiler_options_are_preserved_in_order() {
        let mut module = ModuleModel::default();
        let args = [
            "--patch-module",
            "demo.main=target/classes",
            "--add-reads",
            "demo.main=ALL-UNNAMED",
            "--enable-preview",
            "-encoding",
            "UTF-8",
            "-parameters",
        ]
        .map(str::to_owned);
        let mut slots = CompileSlots {
            root: &module.root,
            language_level: &mut module.language_level,
            classpath: &mut module.ordered_classpath,
            modulepath: &mut module.ordered_modulepath,
            upgrade_modulepath: &mut module.ordered_upgrade_modulepath,
            processor_path: &mut module.ordered_processor_path,
        };
        let gaps = apply_args(&mut slots, &args, &[], None, None);
        assert!(gaps.is_empty(), "{gaps:?}");
        assert_eq!(
            module.language_level.compiler_options,
            [
                "--patch-module",
                "demo.main=target/classes",
                "--add-reads",
                "demo.main=ALL-UNNAMED",
                "--enable-preview",
                "-encoding",
                "UTF-8",
                "-parameters",
            ]
        );
    }
}

//! Maven export using effective POMs and the compiler plugin's own debug view.

use std::path::{Path, PathBuf};
use std::process::Command;

use jux_base::ReleaseTarget;

use crate::discover::{XmlNode, parse_xml};
use crate::model::{ModuleModel, ProjectModel, SearchPathEntry, SourceRoot, SourceRootKind};
use crate::sync::{self, SyncError};

#[derive(Default)]
struct CompilerConfig {
    processors: bool,
    other_args: bool,
    pom_only: bool,
}

pub(crate) fn export(model: &mut ProjectModel) -> Result<(), SyncError> {
    let temp = tempfile::tempdir()?;
    let executable = sync::executable(&model.workspace_root, "mvnw", "mvn");
    let mut failures = Vec::new();
    let configs = load_effective(model, &executable, temp.path(), &mut failures)?;
    // The compiler plugin emits its actual ordered classpath and modulepath at DEBUG.
    // dependency:list is deliberately not used: its output order is not javac's order.
    let mut command = Command::new(executable);
    command.current_dir(&model.workspace_root).args([
        "-B",
        "-X",
        "-fn",
        "-Dmaven.compiler.useIncrementalCompilation=false",
        "compile",
    ]);
    sync::java_home(&mut command, model);
    let result = command.output()?;
    let log = String::from_utf8_lossy(&result.stdout);
    let views = compiler_views(&log);
    sync::clear_static_resolution_gaps(model);
    for (index, config) in configs.into_iter().enumerate() {
        let id = model.modules[index].id.clone();
        if let Some(view) = views.iter().find(|v| v.id == id) {
            let cp = view
                .classpath
                .iter()
                .map(|p| map_entry(p, model, &model.modules[index].root, &mut failures, &id))
                .collect();
            let mp = view
                .modulepath
                .iter()
                .map(|p| map_entry(p, model, &model.modules[index].root, &mut failures, &id))
                .collect();
            let processor = view
                .processor
                .iter()
                .map(|p| map_entry(p, model, &model.modules[index].root, &mut failures, &id))
                .collect();
            let upgrade = view
                .upgrade
                .iter()
                .map(|p| map_entry(p, model, &model.modules[index].root, &mut failures, &id))
                .collect();
            let boot = view
                .boot
                .iter()
                .map(|p| map_entry(p, model, &model.modules[index].root, &mut failures, &id))
                .collect();
            let module = &mut model.modules[index];
            module.ordered_classpath = cp;
            module.ordered_modulepath = mp;
            module.ordered_processor_path = processor;
            module.ordered_upgrade_modulepath = upgrade;
            module.language_level.boot_classpath = boot;
            module.language_level.release = view.release.or(module.language_level.release);
            module.language_level.source = view.source.or(module.language_level.source);
            module.language_level.target = view.target.or(module.language_level.target);
            module
                .language_level
                .extra_add_modules
                .clone_from(&view.add_modules);
            if !view.sources.is_empty() {
                module
                    .source_roots
                    .retain(|root| root.kind != SourceRootKind::Main);
                module
                    .source_roots
                    .extend(view.sources.iter().cloned().map(|path| SourceRoot {
                        path,
                        kind: SourceRootKind::Main,
                    }));
            }
            if config.other_args || (config.processors && !view.processor_seen) {
                failures.push((id, "Maven compiler configuration includes options not fully represented in the compiler view".into()));
            }
        } else if !config.pom_only {
            failures.push((id, "Maven did not emit a compiler path (for example, no sources, an up-to-date compilation, or a failed prerequisite)".into()));
        }
    }
    if !result.status.success() {
        failures.push((
            String::new(),
            format!(
                "Maven compile did not finish successfully: {}",
                String::from_utf8_lossy(&result.stderr)
            ),
        ));
    }
    for (id, detail) in failures {
        sync::gap(model, (!id.is_empty()).then_some(id), detail);
    }
    Ok(())
}

fn load_effective(
    model: &mut ProjectModel,
    executable: &Path,
    temp: &Path,
    failures: &mut Vec<(String, String)>,
) -> Result<Vec<CompilerConfig>, SyncError> {
    let output = temp.join("effective-pom.xml");
    let mut command = Command::new(executable);
    command
        .current_dir(&model.workspace_root)
        .args(["-B", "help:effective-pom"])
        .arg(format!("-Doutput={}", output.display()));
    sync::java_home(&mut command, model);
    let result = command.output()?;
    if !result.status.success() || !output.is_file() {
        failures.push((
            String::new(),
            format!(
                "Maven effective POM unavailable: {}",
                String::from_utf8_lossy(&result.stderr)
            ),
        ));
        return Ok(model
            .modules
            .iter()
            .map(|_| CompilerConfig::default())
            .collect());
    }
    let xml = parse_xml(&std::fs::read_to_string(output)?)?;
    let effective = xml.child("projects").unwrap_or(&xml);
    let mut configs = Vec::with_capacity(model.modules.len());
    for module in &mut model.modules {
        let mut candidates = effective.children.iter().filter(|project| {
            project.name == "project" && project.value("artifactId") == Some(&module.name)
        });
        let config = if let (Some(project), None) = (candidates.next(), candidates.next()) {
            apply_effective(module, project)
        } else {
            failures.push((
                module.id.clone(),
                "Maven effective POM does not uniquely identify this module".into(),
            ));
            CompilerConfig::default()
        };
        configs.push(config);
    }
    for project in effective
        .children
        .iter()
        .filter(|project| project.name == "project")
    {
        if let Some(id) = project.value("artifactId")
            && !model.modules.iter().any(|module| module.name == id)
        {
            failures.push((
                id.to_owned(),
                "Maven effective POM includes a module not found by static discovery".into(),
            ));
        }
    }
    Ok(configs)
}

fn apply_effective(module: &mut ModuleModel, project: &XmlNode) -> CompilerConfig {
    let build = project.child("build");
    let output = |name| {
        build
            .and_then(|build| build.value(name))
            .map(|value| module.root.join(value))
    };
    for (name, kind) in [
        ("sourceDirectory", SourceRootKind::Main),
        ("testSourceDirectory", SourceRootKind::Test),
    ] {
        if let Some(path) = output(name) {
            module.source_roots.retain(|source| source.kind != kind);
            module.source_roots.push(SourceRoot { path, kind });
        }
    }
    if let Some(path) = output("outputDirectory") {
        module.output_dirs.main = path;
    }
    if let Some(path) = output("testOutputDirectory") {
        module.output_dirs.test = path;
    }
    let compiler = build
        .and_then(|build| build.child("plugins"))
        .and_then(|plugins| {
            plugins
                .children
                .iter()
                .find(|plugin| plugin.value("artifactId") == Some("maven-compiler-plugin"))
        });
    let configuration = compiler.and_then(|plugin| plugin.child("configuration"));
    let execution = compiler
        .and_then(|plugin| plugin.child("executions"))
        .and_then(|executions| {
            executions
                .children
                .iter()
                .find(|execution| execution.value("id") == Some("default-compile"))
        })
        .and_then(|execution| execution.child("configuration"));
    let properties = project.child("properties");
    let language = |name, property| {
        execution
            .and_then(|config| config.value(name))
            .or_else(|| configuration.and_then(|config| config.value(name)))
            .or_else(|| properties.and_then(|properties| properties.value(property)))
            .and_then(|value| value.parse().ok())
    };
    module.language_level.release = language("release", "maven.compiler.release");
    module.language_level.source = language("source", "maven.compiler.source");
    module.language_level.target = language("target", "maven.compiler.target");
    let has = |name| {
        [execution, configuration]
            .into_iter()
            .flatten()
            .any(|config| config.child(name).is_some())
    };
    CompilerConfig {
        processors: has("annotationProcessorPaths"),
        other_args: has("compilerArgs") || has("compilerArgument"),
        pom_only: project.value("packaging") == Some("pom"),
    }
}

#[derive(Default)]
struct View {
    id: String,
    classpath: Vec<PathBuf>,
    modulepath: Vec<PathBuf>,
    processor: Vec<PathBuf>,
    processor_seen: bool,
    upgrade: Vec<PathBuf>,
    boot: Vec<PathBuf>,
    add_modules: Vec<String>,
    release: Option<ReleaseTarget>,
    source: Option<ReleaseTarget>,
    target: Option<ReleaseTarget>,
    sources: Vec<PathBuf>,
}
fn compiler_views(log: &str) -> Vec<View> {
    let mut views: Vec<View> = Vec::new();
    let mut id = String::new();
    let mut section = 0;
    for line in log.lines() {
        if (line.contains("maven-compiler-plugin:") || line.contains("--- compiler:"))
            && line.contains(":compile")
            && let Some((_, tail)) = line.split_once(" @ ")
        {
            id.clear();
            id.push_str(tail.split_whitespace().next().unwrap_or_default());
        }
        let Some(value) = line.strip_prefix("[DEBUG] ") else {
            continue;
        };
        match value.trim() {
            "Classpath:" if !id.is_empty() => {
                views.push(View {
                    id: id.clone(),
                    ..View::default()
                });
                section = 1;
            }
            "Modulepath:" if section != 0 => section = 2,
            "Source roots:" => section = 3,
            "Command line options:" => section = 4,
            _ if section == 4 => {
                if let Some(view) = views.last_mut() {
                    parse_compiler_options(value, view);
                }
                section = 0;
            }
            _ if section != 0 && value.starts_with(' ') => {
                if let Some(view) = views.last_mut() {
                    let path = PathBuf::from(value.trim());
                    match section {
                        1 => view.classpath.push(path),
                        2 => view.modulepath.push(path),
                        3 => view.sources.push(path),
                        _ => {}
                    }
                }
            }
            _ => section = 0,
        }
    }
    views
}

fn parse_compiler_options(line: &str, view: &mut View) {
    // Plexus logs a command-line rendering, with quoted path arguments where necessary.
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for ch in line.chars() {
        if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
        } else if quote.is_none() && ch.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(ch);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let mut args = words.iter();
    while let Some(arg) = args.next() {
        let (option, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(a, b)| (a, Some(b)));
        if !matches!(
            option,
            "-processorpath"
                | "--processor-path"
                | "--processor-module-path"
                | "--upgrade-module-path"
                | "-bootclasspath"
                | "--boot-class-path"
                | "--add-modules"
                | "--release"
                | "-source"
                | "--source"
                | "-target"
                | "--target"
        ) {
            continue;
        }
        if let Some(value) = inline.or_else(|| args.next().map(String::as_str)) {
            match option {
                "-processorpath" | "--processor-path" | "--processor-module-path" => {
                    view.processor = std::env::split_paths(value).collect();
                    view.processor_seen = true;
                }
                "--upgrade-module-path" => view.upgrade = std::env::split_paths(value).collect(),
                "-bootclasspath" | "--boot-class-path" => {
                    view.boot = std::env::split_paths(value).collect();
                }
                "--add-modules" => view.add_modules.extend(value.split(',').map(str::to_owned)),
                "--release" => view.release = value.parse().ok(),
                "-source" | "--source" => view.source = value.parse().ok(),
                "-target" | "--target" => view.target = value.parse().ok(),
                _ => {}
            }
        }
    }
}

fn map_entry(
    path: &Path,
    model: &ProjectModel,
    root: &Path,
    failures: &mut Vec<(String, String)>,
    id: &str,
) -> SearchPathEntry {
    let key = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let owner = model.modules.iter().find(|module| {
        [&module.output_dirs.main, &module.output_dirs.test]
            .iter()
            .any(|output| {
                let output = if output.is_absolute() {
                    (*output).clone()
                } else {
                    module.root.join(output)
                };
                key == output
            })
    });
    let (entry, gap) = sync::search_entry(path, root, owner.map(|module| module.id.as_str()));
    if let Some(gap) = gap {
        failures.push((id.to_owned(), gap));
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::map_entry;
    use crate::model::SearchPathEntry;
    use std::fs;

    #[test]
    fn compiler_slots_preserve_output_and_archive_paths() {
        let temp = tempfile::tempdir().expect("temporary project");
        let root = temp.path();
        let mut model = crate::discover::detached(root, None).expect("detached project");
        let module = &mut model.modules[0];
        module.id = "library".into();
        module.name = "library".into();
        module.root = root.to_path_buf();
        module.output_dirs.main = root.join("target/classes");
        module.output_dirs.test = root.join("target/test-classes");
        fs::create_dir_all(root.join("target/classes")).expect("main output");
        fs::create_dir_all(root.join("target/test-classes")).expect("test output");
        let archive = root.join("target/library-third-party.jar");
        fs::write(&archive, []).expect("archive fixture");
        let mut failures = Vec::new();
        for path in [
            root.join("target/classes"),
            root.join("target/test-classes"),
        ] {
            assert!(
                matches!(map_entry(&path, &model, root, &mut failures, "library"), SearchPathEntry::ModuleOutput { module_id, classes_dir, .. } if module_id == "library" && classes_dir == path)
            );
        }
        assert!(
            matches!(map_entry(&archive, &model, root, &mut failures, "library"), SearchPathEntry::ExternalJar { jar, logical_filename, .. } if jar == archive && logical_filename == "library-third-party.jar")
        );
        assert!(failures.is_empty(), "unexpected gaps: {failures:?}");
    }
}

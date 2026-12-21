//! Maven export using effective POMs and the compiler plugin's own debug view.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use jux_base::ReleaseTarget;

use crate::discover::{XmlNode, parse_xml};
use crate::model::{
    DependencyScope, LanguageLevel, ModuleModel, ProjectModel, SearchPathEntry, SourceRoot,
    SourceRootKind, TestCompilation,
};
use crate::sync::{self, SyncError};
use crate::workspace_layout::normalize_path;

#[derive(Default)]
struct CompilerConfig {
    processors: bool,
    pom_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CompilerGoal {
    #[default]
    Compile,
    TestCompile,
}

struct MappedView {
    classpath: Vec<SearchPathEntry>,
    modulepath: Vec<SearchPathEntry>,
    processor: Vec<SearchPathEntry>,
    upgrade: Vec<SearchPathEntry>,
    boot: Vec<SearchPathEntry>,
    compiler_options: Vec<String>,
    extra_add_modules: Vec<String>,
    release: Option<ReleaseTarget>,
    source: Option<ReleaseTarget>,
    target: Option<ReleaseTarget>,
    sources: Vec<PathBuf>,
}

#[expect(
    clippy::too_many_lines,
    reason = "Maven main/test compiler-view mapping stays in one pass for ordering clarity"
)]
pub(crate) fn export(model: &mut ProjectModel) -> Result<(), SyncError> {
    let temp = tempfile::tempdir()?;
    let executable = sync::executable(&model.workspace_root, "mvnw", "mvn");
    let mut failures = Vec::new();
    let configs = load_effective(model, &executable, temp.path(), &mut failures)?;
    // The compiler plugin emits its actual ordered classpath and modulepath at DEBUG.
    // dependency:list is deliberately not used: its output order is not javac's order.
    let mut command = Command::new(&executable);
    command.current_dir(&model.workspace_root).args([
        "-B",
        "-X",
        "-fn",
        "-Dmaven.compiler.useIncrementalCompilation=false",
        "test-compile",
    ]);
    sync::java_home(&mut command, model);
    let result = command.output()?;
    let log = String::from_utf8_lossy(&result.stdout);
    let views = compiler_views(&log);
    sync::clear_static_resolution_gaps(model);
    for (index, config) in configs.into_iter().enumerate() {
        let id = model.modules[index].id.clone();
        let main_view = views
            .iter()
            .find(|view| view.id == id && view.goal == CompilerGoal::Compile);
        let test_view = views
            .iter()
            .find(|view| view.id == id && view.goal == CompilerGoal::TestCompile);
        let test_sources_present = module_has_test_sources(model, index);
        let module_root = model.modules[index].root.clone();
        let workspace_root = model.workspace_root.clone();
        let main_source_dir = model.modules[index]
            .source_roots
            .iter()
            .find(|root| root.kind == SourceRootKind::Main)
            .map(|root| resolved_path(&model.workspace_root, &root.path));
        let test_source_dir = model.modules[index]
            .source_roots
            .iter()
            .find(|root| root.kind == SourceRootKind::Test)
            .map(|root| resolved_path(&model.workspace_root, &root.path));

        let mut main_generated = Vec::new();
        if let Some(view) = main_view {
            let mapped = map_view(view, model, index, &mut failures);
            let mut sources = Vec::new();
            for path in &mapped.sources {
                let path = resolved_path(&module_root, path);
                if main_source_dir.as_ref().is_some_and(|main| main == &path) {
                    sources.push(SourceRoot {
                        path,
                        kind: SourceRootKind::Main,
                    });
                } else if test_source_dir.as_ref().is_none_or(|test| test != &path) {
                    if !main_generated.contains(&path) {
                        main_generated.push(path.clone());
                    }
                    sources.push(SourceRoot {
                        path,
                        kind: SourceRootKind::Generated,
                    });
                }
            }
            let module = &mut model.modules[index];
            module.ordered_classpath = mapped.classpath;
            module.ordered_modulepath = mapped.modulepath;
            module.ordered_processor_path = mapped.processor;
            module.ordered_upgrade_modulepath = mapped.upgrade;
            module.language_level.boot_classpath = mapped.boot;
            module.language_level.release = mapped.release.or(module.language_level.release);
            module.language_level.source = mapped.source.or(module.language_level.source);
            module.language_level.target = mapped.target.or(module.language_level.target);
            module
                .language_level
                .extra_add_modules
                .clone_from(&mapped.extra_add_modules);
            module.language_level.compiler_options = mapped.compiler_options;
            if !sources.iter().any(|root| root.kind == SourceRootKind::Main)
                && let Some(main) = main_source_dir.clone()
            {
                module
                    .source_roots
                    .retain(|root| root.kind != SourceRootKind::Main);
                module.source_roots.push(SourceRoot {
                    path: main,
                    kind: SourceRootKind::Main,
                });
            } else {
                module
                    .source_roots
                    .retain(|root| root.kind != SourceRootKind::Main);
                module.source_roots.extend(
                    sources
                        .iter()
                        .filter(|r| r.kind == SourceRootKind::Main)
                        .cloned(),
                );
            }
            module
                .source_roots
                .retain(|root| root.kind != SourceRootKind::Generated);
            module.source_roots.extend(
                sources
                    .into_iter()
                    .filter(|root| root.kind == SourceRootKind::Generated),
            );
            if config.processors && !view.processor_seen {
                failures.push((
                    id.clone(),
                    "Maven compiler configuration includes annotation processors not fully represented in the compiler view".into(),
                ));
            }
        } else if !config.pom_only {
            failures.push((id.clone(), "Maven did not emit a compiler path (for example, no sources, an up-to-date compilation, or a failed prerequisite)".into()));
        }

        let mut test_generated = Vec::new();
        if let Some(view) = test_view {
            let mapped = map_view(view, model, index, &mut failures);
            let mut extra_sources = Vec::new();
            for path in &mapped.sources {
                let path = resolved_path(&module_root, path);
                if test_source_dir.as_ref().is_some_and(|test| test == &path) {
                    continue;
                }
                if !test_generated.contains(&path) {
                    test_generated.push(path.clone());
                    extra_sources.push(SourceRoot {
                        path,
                        kind: SourceRootKind::Generated,
                    });
                }
            }
            let module = &mut model.modules[index];
            for root in extra_sources {
                if !module.source_roots.iter().any(|existing| {
                    existing.kind == SourceRootKind::Generated
                        && resolved_path(&workspace_root, &existing.path) == root.path
                }) {
                    module.source_roots.push(root);
                }
            }
            if !test_sources_present
                && let Some(test) = test_source_dir.clone()
                && !module
                    .source_roots
                    .iter()
                    .any(|root| root.kind == SourceRootKind::Test)
            {
                module.source_roots.push(SourceRoot {
                    path: test,
                    kind: SourceRootKind::Test,
                });
            }
            let mut level = LanguageLevel {
                release: mapped.release,
                source: mapped.source,
                target: mapped.target,
                compiler_options: mapped.compiler_options.clone(),
                extra_add_modules: mapped.extra_add_modules.clone(),
                boot_classpath: mapped.boot.clone(),
            };
            if level.release.is_none() && level.source.is_none() && level.target.is_none() {
                level.release = module.language_level.release;
                level.source = module.language_level.source;
                level.target = module.language_level.target;
            }
            module.test_compilation = Some(TestCompilation {
                generated_roots: test_generated,
                language_level: Some(level),
                ordered_classpath: Some(mapped.classpath),
                ordered_modulepath: Some(mapped.modulepath),
                ordered_upgrade_modulepath: Some(mapped.upgrade),
                ordered_processor_path: view.processor_seen.then_some(mapped.processor),
            });
            if config.processors && !view.processor_seen {
                failures.push((
                    id.clone(),
                    "Maven test compiler configuration includes annotation processors not fully represented in the compiler view".into(),
                ));
            }
        } else {
            let module = &mut model.modules[index];
            let mut test = TestCompilation {
                generated_roots: test_generated,
                language_level: None,
                ordered_classpath: Some(Vec::new()),
                ordered_modulepath: Some(Vec::new()),
                ordered_upgrade_modulepath: Some(Vec::new()),
                ordered_processor_path: None,
            };
            if test_sources_present {
                test.ordered_classpath = None;
                if !config.pom_only {
                    failures.push((
                        id.clone(),
                        "Maven did not emit a test compiler path (for example, test compilation failed or was skipped)".into(),
                    ));
                }
            }
            module.test_compilation = Some(test);
        }
    }
    if attach_sources_to_model(model) {
        fetch_sources(model, &executable);
        attach_sources_to_model(model);
    }
    if !result.status.success() {
        failures.push((
            String::new(),
            format!(
                "Maven test-compile did not finish successfully: {}",
                String::from_utf8_lossy(&result.stderr)
            ),
        ));
    }
    for (id, detail) in failures {
        sync::gap(model, (!id.is_empty()).then_some(id), detail);
    }
    model.validate()?;
    Ok(())
}

fn resolved_path(workspace_root: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_root.join(path)
    };
    normalize_path(&joined).unwrap_or(joined)
}

fn module_has_test_sources(model: &ProjectModel, index: usize) -> bool {
    let module = &model.modules[index];
    module
        .source_roots
        .iter()
        .filter(|root| root.kind == SourceRootKind::Test)
        .any(|root| {
            let path = resolved_path(&model.workspace_root, &root.path);
            has_java_sources(&path)
        })
}

fn has_java_sources(path: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if has_java_sources(&path) {
                return true;
            }
        } else if path.extension().is_some_and(|ext| ext == "java") {
            return true;
        }
    }
    false
}

fn map_view(
    view: &View,
    model: &ProjectModel,
    index: usize,
    failures: &mut Vec<(String, String)>,
) -> MappedView {
    let mut map = |paths: &[PathBuf]| -> Vec<SearchPathEntry> {
        paths
            .iter()
            .filter_map(|path| map_entry(path, model, index, view.goal, failures))
            .collect()
    };
    let mut classpath = map(&view.classpath);
    let mut modulepath = map(&view.modulepath);
    let processor = map(&view.processor);
    let mut upgrade = map(&view.upgrade);
    let boot = map(&view.boot);
    if view.goal == CompilerGoal::TestCompile {
        let module = &model.modules[index];
        let main_paths: HashSet<PathBuf> = module
            .ordered_classpath
            .iter()
            .chain(&module.ordered_modulepath)
            .map(entry_path)
            .collect();
        for entry in classpath
            .iter_mut()
            .chain(&mut modulepath)
            .chain(&mut upgrade)
        {
            tag_test_scope(entry, &main_paths);
        }
    }
    MappedView {
        classpath,
        modulepath,
        processor,
        upgrade,
        boot,
        compiler_options: view.compiler_options.clone(),
        extra_add_modules: view.add_modules.clone(),
        release: view.release,
        source: view.source,
        target: view.target,
        sources: view.sources.clone(),
    }
}

fn entry_path(entry: &SearchPathEntry) -> PathBuf {
    match entry {
        SearchPathEntry::ExternalJar { jar, .. } => jar.clone(),
        SearchPathEntry::ModuleOutput { classes_dir, .. } => classes_dir.clone(),
    }
}

fn tag_test_scope(entry: &mut SearchPathEntry, main_paths: &HashSet<PathBuf>) {
    match entry {
        SearchPathEntry::ExternalJar { jar, scope, .. } => {
            if !main_paths.contains(jar) {
                *scope = DependencyScope::Test;
            }
        }
        SearchPathEntry::ModuleOutput {
            module_id, scope, ..
        } => {
            if module_id.ends_with("#test") {
                *scope = DependencyScope::Test;
            }
        }
    }
}

fn sibling_sources_jar(jar: &Path) -> Option<PathBuf> {
    let stem = jar.file_stem()?;
    let mut name = stem.to_os_string();
    name.push("-sources.jar");
    Some(jar.with_file_name(name))
}

// Returns whether any dependency still needs a source download.
fn attach_sources_to_model(model: &mut ProjectModel) -> bool {
    let mut missing = false;
    for (jar, sources) in model.modules.iter_mut().flat_map(sync::external_jars) {
        if sources.is_none() {
            *sources = sibling_sources_jar(jar).filter(|path| path.is_file());
            missing |= sources.is_none();
        }
    }
    missing
}

fn fetch_sources(model: &ProjectModel, executable: &Path) {
    let mut command = Command::new(executable);
    command.current_dir(&model.workspace_root).args([
        "-B",
        "-fn",
        "-DincludeScope=test",
        "-DexcludeTransitive=false",
        "dependency:sources",
    ]);
    sync::java_home(&mut command, model);
    // Sources are optional: missing artifacts or plugin failures never block sync.
    let _ = command.output();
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
    for index in 0..model.modules.len() {
        let config = {
            let module = &mut model.modules[index];
            let mut candidates = effective.children.iter().filter(|project| {
                project.name == "project" && project.value("artifactId") == Some(&module.name)
            });
            if let (Some(project), None) = (candidates.next(), candidates.next()) {
                apply_effective(module, project)
            } else {
                failures.push((
                    module.id.clone(),
                    "Maven effective POM does not uniquely identify this module".into(),
                ));
                CompilerConfig::default()
            }
        };
        crate::model::validate_module_paths(model, &model.modules[index])?;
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
            .map(|value| resolved_path(&module.root, Path::new(value)))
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
        pom_only: project.value("packaging") == Some("pom"),
    }
}

#[derive(Default, Clone)]
struct View {
    id: String,
    goal: CompilerGoal,
    classpath: Vec<PathBuf>,
    modulepath: Vec<PathBuf>,
    processor: Vec<PathBuf>,
    processor_seen: bool,
    upgrade: Vec<PathBuf>,
    boot: Vec<PathBuf>,
    add_modules: Vec<String>,
    compiler_options: Vec<String>,
    release: Option<ReleaseTarget>,
    source: Option<ReleaseTarget>,
    target: Option<ReleaseTarget>,
    sources: Vec<PathBuf>,
}

fn compiler_header(line: &str) -> Option<(CompilerGoal, String)> {
    let after = line
        .find("--- compiler:")
        .map(|pos| &line[pos + "--- compiler:".len()..])
        .or_else(|| {
            line.find("maven-compiler-plugin:")
                .map(|pos| &line[pos + "maven-compiler-plugin:".len()..])
        })?;
    let token = after.split_whitespace().next()?;
    let goal = match token.rsplit(':').next()? {
        "compile" => CompilerGoal::Compile,
        "testCompile" => CompilerGoal::TestCompile,
        _ => return None,
    };
    let (_, tail) = line.split_once(" @ ")?;
    let id = tail.split_whitespace().next()?.to_owned();
    Some((goal, id))
}

fn compiler_views(log: &str) -> Vec<View> {
    let mut views: Vec<View> = Vec::new();
    let mut id = String::new();
    let mut goal = CompilerGoal::Compile;
    let mut section = 0;
    for line in log.lines() {
        if let Some((parsed_goal, parsed_id)) = compiler_header(line) {
            goal = parsed_goal;
            id = parsed_id;
        }
        let Some(value) = line.strip_prefix("[DEBUG] ") else {
            continue;
        };
        match value.trim() {
            "Classpath:" if !id.is_empty() => {
                views.push(View {
                    id: id.clone(),
                    goal,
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

fn split_command_line(line: &str) -> Vec<String> {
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
    words
}

fn parse_compiler_options(line: &str, view: &mut View) {
    let mut words = split_command_line(line).into_iter();
    while let Some(arg) = words.next() {
        let (option, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(a, b)| (a, Some(b)));
        let known = matches!(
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
                | "-d"
                | "-s"
                | "-classpath"
                | "-cp"
                | "--class-path"
                | "-p"
                | "--module-path"
        );
        if !known {
            view.compiler_options.push(arg);
            continue;
        }
        let value = inline.map(str::to_owned).or_else(|| words.next());
        let Some(value) = value else {
            continue;
        };
        match option {
            "-processorpath" | "--processor-path" | "--processor-module-path" => {
                view.processor = std::env::split_paths(&value).collect();
                view.processor_seen = true;
            }
            "--upgrade-module-path" => {
                view.upgrade = std::env::split_paths(&value).collect();
            }
            "-bootclasspath" | "--boot-class-path" => {
                view.boot = std::env::split_paths(&value).collect();
            }
            "--add-modules" => view.add_modules.extend(value.split(',').map(str::to_owned)),
            "--release" => view.release = value.parse().ok(),
            "-source" | "--source" => view.source = value.parse().ok(),
            "-target" | "--target" => view.target = value.parse().ok(),
            // Path flags are read from dedicated Classpath/Modulepath sections.
            _ => {}
        }
    }
}

fn map_entry(
    path: &Path,
    model: &ProjectModel,
    module_index: usize,
    goal: CompilerGoal,
    failures: &mut Vec<(String, String)>,
) -> Option<SearchPathEntry> {
    let module = &model.modules[module_index];
    let id = module.id.clone();
    let root = &module.root;
    let key = resolved_path(root, path);
    let mut owner = None;
    for (target_index, target) in model.modules.iter().enumerate() {
        let main = resolved_path(&model.workspace_root, &target.output_dirs.main);
        let test = resolved_path(&model.workspace_root, &target.output_dirs.test);
        if key == test {
            owner = Some((
                target_index,
                format!("{}#test", target.id),
                test,
                DependencyScope::Test,
            ));
            break;
        }
        if key == main {
            owner = Some((
                target_index,
                target.id.clone(),
                main,
                DependencyScope::Compile,
            ));
            break;
        }
    }
    if let Some((target_index, module_id, classes_dir, scope)) = owner {
        if goal == CompilerGoal::TestCompile
            && target_index == module_index
            && module_id.ends_with("#test")
        {
            return None;
        }
        return Some(SearchPathEntry::ModuleOutput {
            module_id,
            classes_dir,
            scope,
        });
    }
    let (mut entry, gap) = sync::search_entry(&key, Path::new(""), None);
    if let Some(gap) = gap {
        failures.push((id, gap));
    }
    if goal == CompilerGoal::TestCompile {
        match &mut entry {
            SearchPathEntry::ExternalJar { scope, .. }
            | SearchPathEntry::ModuleOutput { scope, .. } => *scope = DependencyScope::Test,
        }
    }
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::{
        CompilerGoal, attach_sources_to_model, compiler_views, map_entry, parse_compiler_options,
        sibling_sources_jar, split_command_line,
    };
    use crate::model::{DependencyScope, SearchPathEntry, TestCompilation};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn external(jar: &Path, scope: DependencyScope) -> SearchPathEntry {
        SearchPathEntry::ExternalJar {
            jar: jar.to_path_buf(),
            logical_filename: jar
                .file_name()
                .expect("archive fixture filename")
                .to_string_lossy()
                .into_owned(),
            sha256: None,
            sources_jar: None,
            scope,
            coordinates: None,
        }
    }

    #[test]
    fn compiler_slots_preserve_output_and_archive_paths() {
        let temp = tempfile::tempdir().expect("temporary project");
        let root = &crate::workspace_layout::normalize_path(temp.path()).expect("normalized root");
        let mut model = crate::discover::detached(root, None).expect("detached project");
        let module = &mut model.modules[0];
        module.id = "library".into();
        module.name = "library".into();
        module.root = root.clone();
        module.output_dirs.main = root.join("target/classes");
        module.output_dirs.test = root.join("target/test-classes");
        fs::create_dir_all(root.join("target/classes")).expect("main output");
        fs::create_dir_all(root.join("target/test-classes")).expect("test output");
        let archive = root.join("target/library-third-party.jar");
        fs::write(&archive, []).expect("archive fixture");
        let mut failures = Vec::new();
        for (path, expected_id) in [
            (root.join("target/classes"), "library"),
            (root.join("target/test-classes"), "library#test"),
        ] {
            assert!(
                matches!(map_entry(&path, &model, 0, CompilerGoal::Compile, &mut failures), Some(SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }) if module_id == expected_id && classes_dir == path)
            );
        }
        assert!(
            matches!(map_entry(&archive, &model, 0, CompilerGoal::Compile, &mut failures), Some(SearchPathEntry::ExternalJar { jar, logical_filename, .. }) if jar == archive && logical_filename == "library-third-party.jar")
        );
        assert!(
            map_entry(
                &root.join("target/test-classes"),
                &model,
                0,
                CompilerGoal::TestCompile,
                &mut failures
            )
            .is_none(),
            "own test output is not a test dependency"
        );
        assert!(failures.is_empty(), "unexpected gaps: {failures:?}");
    }

    #[test]
    fn compiler_headers_are_goal_aware_and_options_are_preserved() {
        let log = "\
[INFO] --- compiler:3.13.0:compile (default-compile) @ app ---
[DEBUG] Classpath:
[DEBUG]  target/classes
[DEBUG] Command line options:
[DEBUG] -d target/classes -encoding UTF-8 --release 17 --add-modules java.sql --patch-module demo=src/main/java
[INFO] --- compiler:3.13.0:testCompile (default-testCompile) @ app ---
[DEBUG] Classpath:
[DEBUG]  target/test-classes
[DEBUG] Modulepath:
[DEBUG]  target/classes
[DEBUG] Source roots:
[DEBUG]  src/test/java
[DEBUG]  target/generated-test-sources/test-annotations
[DEBUG] Command line options:
[DEBUG] --release 21 --add-reads demo.main=ALL-UNNAMED -parameters
";
        let views = compiler_views(log);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].goal, CompilerGoal::Compile);
        assert_eq!(views[1].goal, CompilerGoal::TestCompile);
        assert_eq!(
            views[0].compiler_options,
            ["-encoding", "UTF-8", "--patch-module", "demo=src/main/java"]
        );
        assert_eq!(views[0].release, Some(jux_base::ReleaseTarget::JAVA_17));
        assert_eq!(
            views[1].compiler_options,
            ["--add-reads", "demo.main=ALL-UNNAMED", "-parameters"]
        );
        assert_eq!(views[1].release, Some(jux_base::ReleaseTarget::JAVA_21));
        assert_eq!(views[1].sources.len(), 2);
        let mut extra = views[0].clone();
        extra.compiler_options.clear();
        parse_compiler_options(
            "--enable-preview -classpath target/classes -processorpath a.jar",
            &mut extra,
        );
        assert_eq!(extra.compiler_options, ["--enable-preview"]);
        assert_eq!(extra.processor.len(), 1);
        assert!(extra.processor_seen);
        assert_eq!(
            split_command_line("--patch-module 'demo.main=a b'"),
            ["--patch-module", "demo.main=a b"]
        );
    }

    #[test]
    fn sibling_sources_jars_replace_jar_extensions() {
        assert_eq!(
            sibling_sources_jar(Path::new("/repo/app-1.0.jar")),
            Some(PathBuf::from("/repo/app-1.0-sources.jar"))
        );
        assert_eq!(
            sibling_sources_jar(Path::new("app-1.0-jdk17.jar")),
            Some(PathBuf::from("app-1.0-jdk17-sources.jar"))
        );
        assert_eq!(sibling_sources_jar(Path::new("/")), None);
    }

    #[test]
    fn attaches_present_sibling_sources_across_compiler_paths() {
        let temp = tempfile::tempdir().expect("temporary project");
        let root = &crate::workspace_layout::normalize_path(temp.path()).expect("normalized root");
        let mut model = crate::discover::detached(root, None).expect("detached project");
        assert!(!attach_sources_to_model(&mut model));
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repository directory");
        let available_jar = repo.join("library-1.2.jar");
        let unpublished_jar = repo.join("missing-1.0.jar");
        let fixture_jar = repo.join("test-fixture-2.0.jar");
        for archive in [&available_jar, &unpublished_jar, &fixture_jar] {
            fs::write(archive, []).expect("binary archive");
        }
        let library_sources = repo.join("library-1.2-sources.jar");
        let fixture_sources = repo.join("test-fixture-2.0-sources.jar");
        fs::write(&library_sources, []).expect("library sources");
        fs::write(&fixture_sources, []).expect("fixture sources");
        model.modules[0].test_compilation = Some(TestCompilation {
            ordered_processor_path: Some(vec![external(&fixture_jar, DependencyScope::Test)]),
            ..TestCompilation::default()
        });
        assert!(
            !attach_sources_to_model(&mut model),
            "cached test sources need no download"
        );
        let module = &mut model.modules[0];
        module.ordered_classpath = vec![
            external(&available_jar, DependencyScope::Compile),
            external(&unpublished_jar, DependencyScope::Compile),
            SearchPathEntry::ModuleOutput {
                module_id: "library".into(),
                classes_dir: root.join("target/classes"),
                scope: DependencyScope::Compile,
            },
        ];
        module.language_level.boot_classpath =
            vec![external(&available_jar, DependencyScope::Compile)];
        module.test_compilation = Some(TestCompilation {
            ordered_classpath: Some(vec![external(&fixture_jar, DependencyScope::Test)]),
            ordered_modulepath: Some(vec![external(&fixture_jar, DependencyScope::Test)]),
            ..TestCompilation::default()
        });
        assert!(attach_sources_to_model(&mut model));
        let source_of = |entry: &SearchPathEntry| match entry {
            SearchPathEntry::ExternalJar { sources_jar, .. } => sources_jar.clone(),
            other => panic!("unexpected search entry: {other:?}"),
        };
        let module = &model.modules[0];
        assert_eq!(
            source_of(&module.ordered_classpath[0]),
            Some(library_sources.clone())
        );
        assert_eq!(source_of(&module.ordered_classpath[1]), None);
        assert!(matches!(
            &module.ordered_classpath[2],
            SearchPathEntry::ModuleOutput { .. }
        ));
        assert_eq!(
            source_of(&module.language_level.boot_classpath[0]),
            Some(library_sources)
        );
        let test = module.test_compilation.as_ref().expect("test compilation");
        assert_eq!(
            source_of(&test.ordered_classpath.as_ref().expect("test classpath")[0]),
            Some(fixture_sources.clone())
        );
        assert_eq!(
            source_of(&test.ordered_modulepath.as_ref().expect("test modulepath")[0]),
            Some(fixture_sources)
        );
    }
}

//! Local, static project discovery without starting a build tool or JVM.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use jux_base::ReleaseTarget;
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::completeness::audit_static_gaps;
use crate::model::{
    BuildSystemKind, JdkDescriptor, LanguageLevel, ModelCompleteness, ModelGap, ModelGapKind,
    ModuleModel, ModuleOutputs, ProjectError, ProjectModel, SCHEMA_VERSION_V1, SourceRoot,
    SourceRootKind,
};

/// Finds a model or statically discovers the nearest build workspace.
///
/// # Errors
/// Returns an error for invalid models, unreadable descriptors, or an invalid explicit JDK.
pub fn discover(
    path: &Path,
    explicit_project: Option<&Path>,
    jdk: Option<&str>,
) -> Result<ProjectModel, ProjectError> {
    if let Some(project) = explicit_project {
        let mut model = ProjectModel::read(project)?;
        if let Some(spec) = jdk {
            override_jdk(&mut model, spec)?;
        }
        return Ok(model);
    }
    let path = dunce::canonicalize(path)?;
    let start = if path.is_dir() {
        path.as_path()
    } else {
        path.parent().unwrap_or(path.as_path())
    };
    for root in start.ancestors() {
        let model = root.join("jux-project.json");
        if model.is_file() {
            let mut model = ProjectModel::read(&model)?;
            if let Some(spec) = jdk {
                override_jdk(&mut model, spec)?;
            }
            return Ok(model);
        }
    }
    from_build_files(start, jdk)
}

pub(crate) fn discover_build(path: &Path, jdk: Option<&str>) -> Result<ProjectModel, ProjectError> {
    let path = dunce::canonicalize(path)?;
    let start = if path.is_dir() {
        path.as_path()
    } else {
        path.parent().unwrap_or(&path)
    };
    from_build_files(start, jdk)
}

fn read_text(path: &Path) -> Result<String, ProjectError> {
    fs::read_to_string(path).map_err(|error| {
        ProjectError::Io(jux_cache::io_error_with_path("cannot read", path, error))
    })
}

fn from_build_files(start: &Path, jdk: Option<&str>) -> Result<ProjectModel, ProjectError> {
    for root in start.ancestors() {
        let manifest = root.join("jux.toml");
        if manifest.is_file() {
            let text = read_text(&manifest)?;
            if jux_manifest::has_project_or_workspace_manifest(&text).map_err(|error| {
                ProjectError::InvalidModel(format!("{}: {error}", manifest.display()))
            })? {
                return crate::native::discover(root, jdk);
            }
        }
    }
    let root = start.ancestors().find(|p| {
        p.join("pom.xml").is_file()
            || p.join("settings.gradle").is_file()
            || p.join("settings.gradle.kts").is_file()
            || p.join("build.gradle").is_file()
            || p.join("build.gradle.kts").is_file()
    });
    let Some(root) = root else {
        return detached(start, jdk);
    };
    let kind = if root.join("pom.xml").is_file() {
        BuildSystemKind::Maven
    } else {
        BuildSystemKind::Gradle
    };
    let root = if kind == BuildSystemKind::Maven {
        maven_reactor_root(root)?
    } else {
        root.to_path_buf()
    };
    let mut model = base_model(&root, kind, jdk)?;
    match kind {
        BuildSystemKind::Maven => discover_maven(&mut model, &root, &mut Vec::new())?,
        BuildSystemKind::Gradle => discover_gradle(&mut model, &root)?,
        BuildSystemKind::Jux | BuildSystemKind::Detached => unreachable!(),
    }
    model.validate()?;
    audit_static_gaps(&mut model)?;
    Ok(model)
}

/// Creates a detached view without attempting project-file discovery.
///
/// # Errors
/// Returns an error when the root or an explicitly selected JDK cannot be read.
pub fn detached(root: &Path, jdk: Option<&str>) -> Result<ProjectModel, ProjectError> {
    let root = dunce::canonicalize(root)?;
    let root = if root.is_dir() {
        root
    } else {
        root.parent().unwrap_or(root.as_path()).to_path_buf()
    };
    let mut model = base_model(&root, BuildSystemKind::Detached, jdk)?;
    let mut module = module(&root, "detached".into(), BuildSystemKind::Detached);
    module.source_roots = vec![SourceRoot {
        path: root.clone(),
        kind: SourceRootKind::Main,
    }];
    model.modules.push(module);
    model.validate()?;
    Ok(model)
}

pub(crate) fn base_model(
    root: &Path,
    build_system: BuildSystemKind,
    jdk: Option<&str>,
) -> Result<ProjectModel, ProjectError> {
    let descriptor = resolve_jdk(root, jdk)?;
    let mut completeness = ModelCompleteness::default();
    if descriptor.home.is_none() || descriptor.feature.is_none() {
        completeness.add_gap(ModelGap {
            kind: ModelGapKind::MissingJdk,
            module_id: None,
            source: descriptor.home.clone(),
            detail: "JDK home or feature version is unknown; select a local JDK with --jdk".into(),
        });
    }
    let mut jdks = IndexMap::new();
    jdks.insert("default".into(), descriptor);
    let workspace_root =
        crate::workspace_layout::normalize_path(root).unwrap_or_else(|_| root.to_path_buf());
    Ok(ProjectModel {
        schema_version: SCHEMA_VERSION_V1,
        workspace_root,
        build_system,
        completeness,
        jdks,
        modules: Vec::new(),
    })
}

/// Replaces the toolchain used by every module with a local explicit selection.
///
/// # Errors
/// Returns an error if the requested JDK cannot be resolved or inspected.
pub fn override_jdk(model: &mut ProjectModel, spec: &str) -> Result<(), ProjectError> {
    let descriptor = resolve_jdk(&model.workspace_root, Some(spec))?;
    for jdk in model.jdks.values_mut() {
        *jdk = descriptor.clone();
    }
    let had_missing_jdk = model
        .completeness
        .gaps
        .iter()
        .any(|gap| gap.kind == ModelGapKind::MissingJdk);
    model
        .completeness
        .gaps
        .retain(|gap| gap.kind != ModelGapKind::MissingJdk);
    if descriptor.home.is_none() || descriptor.feature.is_none() {
        model.completeness.add_gap(ModelGap {
            kind: ModelGapKind::MissingJdk,
            module_id: None,
            source: descriptor.home,
            detail: "JDK feature version is unknown".into(),
        });
    } else if had_missing_jdk && model.completeness.gaps.is_empty() {
        model.completeness.status = crate::model::CompletenessStatus::Complete;
    }
    Ok(())
}

/// Resolves a local JDK without executing Java or downloading an installation.
///
/// # Errors
/// Returns an error for an invalid explicitly selected toolchain.
pub fn resolve_jdk(root: &Path, explicit: Option<&str>) -> Result<JdkDescriptor, ProjectError> {
    if let Some(spec) = explicit {
        let candidate = Path::new(spec);
        if candidate.exists()
            || candidate.is_absolute()
            || spec.contains('/')
            || spec.contains('\\')
        {
            return JdkDescriptor::from_home(candidate);
        }
        let installed = jux_jdk::JdkManager::discover()?.resolve(root, Some(spec))?;
        return JdkDescriptor::from_home(&installed.home);
    }
    if let Some(installed) = jux_jdk::JdkManager::discover()?.resolve_if_configured(root, None)? {
        return JdkDescriptor::from_home(&installed.home);
    }
    if let Some(home) = env::var_os("JAVA_HOME")
        && let Ok(descriptor) = JdkDescriptor::from_home(Path::new(&home))
    {
        return Ok(descriptor);
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let java = dir.join(if cfg!(windows) { "java.exe" } else { "java" });
            if let Ok(java) = java.canonicalize()
                && let Some(home) = java.parent().and_then(Path::parent)
                && home.join("release").is_file()
            {
                return JdkDescriptor::from_home(home);
            }
        }
    }
    Ok(JdkDescriptor::default())
}

fn module(root: &Path, id: String, kind: BuildSystemKind) -> ModuleModel {
    let root = crate::workspace_layout::normalize_path(root).unwrap_or_else(|_| root.to_path_buf());
    let (main, test) = if kind == BuildSystemKind::Gradle {
        ("build/classes/java/main", "build/classes/java/test")
    } else {
        ("target/classes", "target/test-classes")
    };
    let path = |relative: &str| {
        crate::workspace_layout::normalize_path(&root.join(relative))
            .unwrap_or_else(|_| root.join(relative))
    };
    ModuleModel {
        name: id.clone(),
        id,
        root: root.clone(),
        jdk: "default".into(),
        language_level: LanguageLevel::default(),
        source_roots: vec![
            SourceRoot {
                path: path("src/main/java"),
                kind: SourceRootKind::Main,
            },
            SourceRoot {
                path: path("src/test/java"),
                kind: SourceRootKind::Test,
            },
        ],
        output_dirs: ModuleOutputs {
            main: path(main),
            test: path(test),
        },
        ..ModuleModel::default()
    }
}

#[derive(Default)]
pub(crate) struct XmlNode {
    pub(crate) name: String,
    pub(crate) text: String,
    pub(crate) children: Vec<XmlNode>,
}
impl XmlNode {
    pub(crate) fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|node| node.name == name)
    }
    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        self.child(name)
            .map(|node| node.text.trim())
            .filter(|value| !value.is_empty())
    }
}
pub(crate) fn parse_xml(text: &str) -> Result<XmlNode, ProjectError> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut stack = vec![XmlNode::default()];
    loop {
        match reader
            .read_event()
            .map_err(|e| ProjectError::Xml(e.to_string()))?
        {
            Event::Start(e) => stack.push(XmlNode {
                name: e.local_name().as_ref().to_owned(),
                ..XmlNode::default()
            }),
            Event::Empty(e) => {
                let node = XmlNode {
                    name: e.local_name().as_ref().to_owned(),
                    ..XmlNode::default()
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::Text(e) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(e.as_ref());
                }
            }
            Event::CData(e) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(e.as_ref());
                }
            }
            Event::GeneralRef(e) => {
                let escaped = format!("&{};", e.as_ref());
                let value = quick_xml::escape::unescape(&escaped)
                    .map_err(|error| ProjectError::Xml(error.to_string()))?;
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&value);
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err(ProjectError::Xml("unexpected closing tag".into()));
                }
                let node = stack
                    .pop()
                    .ok_or_else(|| ProjectError::Xml("unexpected closing tag".into()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(ProjectError::Xml("unclosed element".into()));
    }
    stack
        .pop()
        .ok_or_else(|| ProjectError::Xml("empty descriptor".into()))
}

fn maven_reactor_root(root: &Path) -> Result<PathBuf, ProjectError> {
    let mut current = root.to_path_buf();
    for ancestor in root.ancestors().skip(1) {
        let pom = ancestor.join("pom.xml");
        if !pom.is_file() {
            continue;
        }
        let xml = parse_xml(&read_text(&pom)?)?;
        let matches = xml
            .child("project")
            .and_then(|p| p.child("modules"))
            .is_some_and(|modules| {
                modules
                    .children
                    .iter()
                    .filter(|child| child.name == "module" && !child.text.contains("${"))
                    .filter_map(|child| dunce::canonicalize(ancestor.join(child.text.trim())).ok())
                    .any(|child| child == current)
            });
        if matches {
            current = ancestor.to_path_buf();
        }
    }
    Ok(current)
}

fn discover_maven(
    model: &mut ProjectModel,
    root: &Path,
    visited: &mut Vec<PathBuf>,
) -> Result<(), ProjectError> {
    let root = dunce::canonicalize(root)?;
    if visited.contains(&root) {
        return Err(ProjectError::InvalidModel(format!(
            "cyclic Maven module at {}",
            root.display()
        )));
    }
    visited.push(root.clone());
    let pom = root.join("pom.xml");
    let text = read_text(&pom)?;
    let xml = parse_xml(&text)?;
    let project = xml
        .child("project")
        .ok_or_else(|| ProjectError::Xml(format!("{} has no project element", pom.display())))?;
    let id = project.value("artifactId").map_or_else(
        || {
            root.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        },
        str::to_owned,
    );
    let mut module = module(&root, id, BuildSystemKind::Maven);
    configure_maven_module(&mut module, project, &root);
    if project
        .child("dependencies")
        .is_some_and(|node| node.children.iter().any(|child| child.name == "dependency"))
        || project.child("dependencyManagement").is_some()
    {
        model.completeness.add_gap(ModelGap {
            kind: ModelGapKind::ExternalDependencies,
            module_id: Some(module.id.clone()),
            source: Some(pom.clone()),
            detail: "Maven dependencies require resolution; run jux metadata --sync".into(),
        });
    }
    if project.child("parent").is_some() || text.contains("${") {
        model.completeness.add_gap(ModelGap {
            kind: ModelGapKind::UnresolvedBuildConfiguration,
            module_id: Some(module.id.clone()),
            source: Some(pom.clone()),
            detail:
                "Maven parent or property interpolation was not evaluated; run jux metadata --sync"
                    .into(),
        });
    }
    model.modules.push(module);
    if let Some(modules) = project.child("modules") {
        for child in &modules.children {
            if child.name == "module" && !child.text.trim().is_empty() && !child.text.contains("${")
            {
                let workspace_root =
                    crate::workspace_layout::normalize_path(&model.workspace_root)?;
                let child_root =
                    crate::workspace_layout::normalize_path(&root.join(child.text.trim()))?;
                if !child_root.starts_with(&workspace_root) {
                    return Err(ProjectError::InvalidModel(format!(
                        "Maven module {} escapes workspace root {}",
                        child.text.trim(),
                        workspace_root.display()
                    )));
                }
                if child_root.join("pom.xml").is_file() {
                    discover_maven(model, &child_root, visited)?;
                } else {
                    model.completeness.add_gap(ModelGap {
                        kind: ModelGapKind::UnresolvedBuildConfiguration,
                        module_id: None,
                        source: Some(pom.clone()),
                        detail: format!(
                            "Maven module {} has no readable pom.xml",
                            child_root.display()
                        ),
                    });
                }
            }
        }
    }
    model.validate()?;
    Ok(())
}

fn configure_maven_module(module: &mut ModuleModel, project: &XmlNode, root: &Path) {
    if let Some(build) = project.child("build") {
        for (tag, index) in [("sourceDirectory", 0), ("testSourceDirectory", 1)] {
            if let Some(value) = build.value(tag).filter(|s| !s.contains("${")) {
                module.source_roots[index].path = root.join(value);
            }
        }
        if let Some(value) = build.value("outputDirectory").filter(|s| !s.contains("${")) {
            module.output_dirs.main = root.join(value);
        }
        if let Some(value) = build
            .value("testOutputDirectory")
            .filter(|s| !s.contains("${"))
        {
            module.output_dirs.test = root.join(value);
        }
    }
    if let Some(properties) = project.child("properties") {
        module.language_level.release = properties
            .value("maven.compiler.release")
            .and_then(parse_release);
        module.language_level.source = properties
            .value("maven.compiler.source")
            .and_then(parse_release);
        module.language_level.target = properties
            .value("maven.compiler.target")
            .and_then(parse_release);
    }
    if let Some(plugins) = project.child("build").and_then(|n| n.child("plugins")) {
        for plugin in &plugins.children {
            if plugin.value("artifactId") == Some("maven-compiler-plugin")
                && let Some(config) = plugin.child("configuration")
            {
                module.language_level.release = config
                    .value("release")
                    .and_then(parse_release)
                    .or(module.language_level.release);
                module.language_level.source = config
                    .value("source")
                    .and_then(parse_release)
                    .or(module.language_level.source);
                module.language_level.target = config
                    .value("target")
                    .and_then(parse_release)
                    .or(module.language_level.target);
                let mut args: Vec<String> = config
                    .child("compilerArgs")
                    .into_iter()
                    .flat_map(|compiler_args| &compiler_args.children)
                    .filter(|arg| arg.name == "arg")
                    .map(|arg| arg.text.trim().to_owned())
                    .filter(|arg| !arg.is_empty())
                    .collect();
                if let Some(argument) = config.value("compilerArgument") {
                    args.push(argument.to_owned());
                }
                apply_compiler_args(&mut module.language_level, args);
            }
        }
    }
}

fn next_option_value(
    inline: Option<&str>,
    iter: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
) -> Option<String> {
    inline.map(str::to_owned).or_else(|| iter.next())
}

fn apply_compiler_args(level: &mut LanguageLevel, args: Vec<String>) {
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        let (option, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(option, value)| {
                (option, Some(value))
            });
        match option {
            "--release" | "-source" | "--source" | "-target" | "--target" => {
                if let Some(value) = next_option_value(inline, &mut iter)
                    && let Ok(release) = value.parse()
                {
                    match option {
                        "--release" => level.release = Some(release),
                        "-source" | "--source" => level.source = Some(release),
                        _ => level.target = Some(release),
                    }
                }
            }
            "--add-modules" => {
                if let Some(value) = next_option_value(inline, &mut iter) {
                    level.extra_add_modules.extend(
                        value
                            .split(',')
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned),
                    );
                }
            }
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
            | "--processor-module-path"
            | "-d"
            | "-s" => {
                let _ = next_option_value(inline, &mut iter);
            }
            _ => level.compiler_options.push(arg),
        }
    }
}

fn parse_release(value: &str) -> Option<ReleaseTarget> {
    value.trim().trim_matches(['\'', '"']).parse().ok()
}

fn gradle_compiler_args(line: &str) -> Vec<String> {
    let Some(start) = line
        .find("compilerArgs")
        .or_else(|| line.find("compilerArgument"))
    else {
        return Vec::new();
    };
    let mut args = Vec::new();
    let mut chars = line[start..].chars();
    while let Some(quote) = chars.next() {
        if !matches!(quote, '\'' | '"') {
            continue;
        }
        let mut value = String::new();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    value.push(escaped);
                }
            } else if ch == quote {
                break;
            } else {
                value.push(ch);
            }
        }
        if !value.is_empty() {
            args.push(value);
        }
    }
    args
}

fn gradle_includes(
    root: &Path,
    workspace_root: &Path,
    settings: &str,
) -> Result<Vec<(String, PathBuf)>, ProjectError> {
    let mut modules = Vec::new();
    for line in settings
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("include ") || line.starts_with("include("))
    {
        for (i, part) in line.split(['\'', '"']).enumerate() {
            if i % 2 == 1 && !part.is_empty() {
                let id = format!(":{}", part.trim_start_matches(':'));
                let dir = crate::workspace_layout::normalize_path(
                    &root.join(id.trim_start_matches(':').replace(':', "/")),
                )?;
                if !dir.starts_with(workspace_root) {
                    return Err(ProjectError::InvalidModel(format!(
                        "Gradle include {part:?} escapes workspace root {}",
                        workspace_root.display()
                    )));
                }
                if !modules.iter().any(|(existing, _)| existing == &id) {
                    modules.push((id, dir));
                }
            }
        }
    }
    Ok(modules)
}

fn discover_gradle(model: &mut ProjectModel, root: &Path) -> Result<(), ProjectError> {
    let settings = [
        root.join("settings.gradle"),
        root.join("settings.gradle.kts"),
    ]
    .into_iter()
    .find(|p| p.is_file());
    let mut modules = vec![(":".to_owned(), root.to_path_buf())];
    if let Some(settings) = settings {
        let text = read_text(&settings)?;
        if text.contains("projectDir")
            || text.contains("includeBuild")
            || text
                .lines()
                .any(|line| line.trim_start().starts_with("include") && !line.contains(['\'', '"']))
        {
            model.completeness.add_gap(ModelGap { kind: ModelGapKind::UnresolvedBuildConfiguration, module_id: None, source: Some(settings.clone()), detail: "Gradle settings contain dynamic includes or project directory mappings; run jux metadata --sync".into() });
        }
        let workspace_root = crate::workspace_layout::normalize_path(&model.workspace_root)?;
        modules.extend(gradle_includes(root, &workspace_root, &text)?);
    }
    for (id, dir) in modules {
        let mut module = module(&dir, id, BuildSystemKind::Gradle);
        if let Some(file) = [dir.join("build.gradle"), dir.join("build.gradle.kts")]
            .into_iter()
            .find(|p| p.is_file())
        {
            let text = read_text(&file)?;
            if text.contains("dependencies") {
                model.completeness.add_gap(ModelGap {
                    kind: ModelGapKind::ExternalDependencies,
                    module_id: Some(module.id.clone()),
                    source: Some(file.clone()),
                    detail: "Gradle dependencies require resolution; run jux metadata --sync"
                        .into(),
                });
            }
            if text.contains("sourceSets")
                || text.contains("toolchain")
                || text.contains("apply from")
                || text.contains("apply(from")
            {
                model.completeness.add_gap(ModelGap {
                    kind: ModelGapKind::UnresolvedBuildConfiguration,
                    module_id: Some(module.id.clone()),
                    source: Some(file.clone()),
                    detail: "Gradle configuration requires evaluation; run jux metadata --sync"
                        .into(),
                });
            }
            let mut compiler_args = Vec::new();
            for line in text.lines().map(str::trim) {
                let literal = |key: &str| -> Option<ReleaseTarget> {
                    let rest = line
                        .strip_prefix(key)?
                        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '=' | '('))
                        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ')' | ';'));
                    parse_release(
                        rest.strip_prefix("JavaVersion.VERSION_")
                            .unwrap_or(rest)
                            .replace('_', ".")
                            .as_str(),
                    )
                };
                if let Some(value) = literal("sourceCompatibility") {
                    module.language_level.source = Some(value);
                }
                if let Some(value) = literal("targetCompatibility") {
                    module.language_level.target = Some(value);
                }
                if let Some(value) = literal("options.release") {
                    module.language_level.release = Some(value);
                }
                if let Some(value) = literal("options.release.set") {
                    module.language_level.release = Some(value);
                }
                if !line.starts_with("//") && !line.starts_with('*') && !line.starts_with("/*") {
                    compiler_args.extend(gradle_compiler_args(line));
                }
            }
            apply_compiler_args(&mut module.language_level, compiler_args);
        }
        model.modules.push(module);
    }
    model.validate()?;
    Ok(())
}

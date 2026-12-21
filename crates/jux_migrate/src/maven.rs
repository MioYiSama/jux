use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use jux_cache::JuxDirs;
use jux_maven::{
    Dependency, EffectivePom, EffectivePomResolver, RawPom, Repository, RepositoryClient,
};
use quick_xml::Reader;
use quick_xml::events::Event;
use toml::Value;
use toml::map::Map;
use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::{MigrationError, edit_value};

/// A prospective manifest and the exact existing content used to produce it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MavenMigrationFile {
    /// Destination manifest path.
    pub path: PathBuf,
    /// Manifest content after merging existing settings.
    pub content: String,
    /// Existing manifest snapshot, or `None` if it did not exist.
    pub original: Option<String>,
}

/// A non-destructive migration plan, suitable for preview or guarded publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MavenMigrationPlan {
    /// Manifests to publish, beginning with the root manifest.
    pub files: Vec<MavenMigrationFile>,
    /// Maven configuration and host-specific selections that require manual review.
    pub unmapped_plugins: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Node {
    name: String,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|child| child.name == name)
    }
    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.child(name)
            .map(|node| node.text.trim())
            .filter(|v| !v.is_empty())
    }
    fn at<'a>(&'a self, path: &[&str]) -> Option<&'a Self> {
        path.iter().try_fold(self, |node, name| node.child(name))
    }
}

fn parse_xml(input: &str) -> Result<Node, MigrationError> {
    let mut reader = Reader::from_str(input);
    let mut stack = vec![Node::default()];
    loop {
        match reader
            .read_event()
            .map_err(|e| MigrationError::Xml(e.to_string()))?
        {
            Event::Start(e) => stack.push(Node {
                name: e.local_name().as_ref().to_owned(),
                ..Node::default()
            }),
            Event::Empty(e) => {
                let node = Node {
                    name: e.local_name().as_ref().to_owned(),
                    ..Node::default()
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
                let decoded = quick_xml::escape::unescape(&escaped)
                    .map_err(|e| MigrationError::Xml(e.to_string()))?;
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&decoded);
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err(MigrationError::Xml("unexpected closing element".into()));
                }
                let Some(node) = stack.pop() else {
                    return Err(MigrationError::Xml("unexpected closing element".into()));
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(MigrationError::Xml("unclosed element".into()));
    }
    stack
        .pop()
        .and_then(|root| root.children.into_iter().find(|n| n.name == "project"))
        .ok_or_else(|| MigrationError::Xml("missing project element".into()))
}

fn read_file(path: &Path) -> Result<String, MigrationError> {
    fs::read_to_string(path).map_err(|source| MigrationError::Io {
        path: path.to_owned(),
        source,
    })
}

fn canonical(path: &Path) -> Result<PathBuf, MigrationError> {
    fs::canonicalize(path).map_err(|source| MigrationError::Io {
        path: path.to_owned(),
        source,
    })
}

#[derive(Clone)]
struct Project {
    path: PathBuf,
    node: Node,
    chain: Vec<Node>,
    props: BTreeMap<String, String>,
    group: String,
    artifact: String,
    version: String,
    effective: EffectivePom,
}

fn interpolate(value: &str, props: &BTreeMap<String, String>) -> Result<String, MigrationError> {
    let mut current = value.to_owned();
    let mut seen = BTreeSet::new();
    while current.contains("${") {
        if !seen.insert(current.clone()) {
            return Err(MigrationError::Maven(format!(
                "cyclic property interpolation: {value}"
            )));
        }
        let mut result = String::new();
        let mut rest = current.as_str();
        while let Some(start) = rest.find("${") {
            result.push_str(&rest[..start]);
            let tail = &rest[start + 2..];
            let Some(end) = tail.find('}') else {
                return Err(MigrationError::Maven(format!(
                    "unterminated property: {value}"
                )));
            };
            let key = &tail[..end];
            let replacement = props.get(key).ok_or_else(|| {
                MigrationError::Maven(format!("unresolved Maven property {key} in {value}"))
            })?;
            result.push_str(replacement);
            rest = &tail[end + 1..];
        }
        result.push_str(rest);
        current = result;
    }
    Ok(current)
}

fn load_chain(path: &Path, active: &mut BTreeSet<PathBuf>) -> Result<Vec<Node>, MigrationError> {
    let path = canonical(path)?;
    if !active.insert(path.clone()) {
        return Err(MigrationError::Maven(format!(
            "parent cycle at {}",
            path.display()
        )));
    }
    let text = read_file(&path)?;
    RawPom::parse(&text).map_err(|e| MigrationError::Maven(format!("{}: {e}", path.display())))?;
    let node = parse_xml(&text)?;
    let mut chain = Vec::new();
    if let Some(parent) = node.child("parent") {
        let relative = parent
            .child("relativePath")
            .map_or("../pom.xml", |n| n.text.trim());
        if !relative.is_empty() {
            let candidate = path.parent().unwrap_or(Path::new(".")).join(relative);
            let candidate = if candidate.is_dir() {
                candidate.join("pom.xml")
            } else {
                candidate
            };
            if candidate.is_file() {
                let parent_chain = load_chain(&candidate, active)?;
                if let Some(last) = parent_chain.last() {
                    let candidate_parent = last.child("parent");
                    let candidate_group = last
                        .value("groupId")
                        .or_else(|| candidate_parent.and_then(|p| p.value("groupId")));
                    let candidate_version = last
                        .value("version")
                        .or_else(|| candidate_parent.and_then(|p| p.value("version")));
                    if parent.value("artifactId") == last.value("artifactId")
                        && parent.value("groupId") == candidate_group
                        && parent.value("version") == candidate_version
                    {
                        chain = parent_chain;
                    }
                }
            }
        }
    }
    chain.push(node);
    active.remove(&path);
    Ok(chain)
}

fn project(path: &Path, resolver: &EffectivePomResolver<'_>) -> Result<Project, MigrationError> {
    let path = canonical(path)?;
    let effective = resolver
        .resolve_file(&path)
        .map_err(|e| MigrationError::Maven(format!("{}: {e}", path.display())))?;
    let chain = load_chain(&path, &mut BTreeSet::new())?;
    let node = chain
        .last()
        .cloned()
        .ok_or_else(|| MigrationError::Maven("empty parent chain".into()))?;
    let mut props = BTreeMap::new();
    let basedir = path
        .parent()
        .unwrap_or(Path::new("."))
        .to_string_lossy()
        .into_owned();
    props.insert("basedir".into(), basedir.clone());
    props.insert("project.basedir".into(), basedir.clone());
    props.insert("pom.basedir".into(), basedir);
    props.extend(effective.properties.clone());
    let parent = node.child("parent");
    let raw_group = node
        .value("groupId")
        .or_else(|| parent.and_then(|p| p.value("groupId")))
        .ok_or_else(|| MigrationError::Maven(format!("{}: missing groupId", path.display())))?;
    let raw_version = node
        .value("version")
        .or_else(|| parent.and_then(|p| p.value("version")))
        .ok_or_else(|| MigrationError::Maven(format!("{}: missing version", path.display())))?;
    let raw_artifact = node
        .value("artifactId")
        .ok_or_else(|| MigrationError::Maven(format!("{}: missing artifactId", path.display())))?;
    if let Some(parent) = parent {
        for (name, tag) in [
            ("groupId", "groupId"),
            ("artifactId", "artifactId"),
            ("version", "version"),
        ] {
            if let Some(value) = parent.value(tag) {
                props.insert(format!("project.parent.{name}"), value.to_owned());
                props.insert(format!("pom.parent.{name}"), value.to_owned());
            }
        }
    }
    for (name, value) in [
        ("groupId", raw_group),
        ("artifactId", raw_artifact),
        ("version", raw_version),
    ] {
        props.insert(format!("project.{name}"), value.to_owned());
        props.insert(format!("pom.{name}"), value.to_owned());
    }
    let group = interpolate(raw_group, &props)?;
    let artifact = interpolate(raw_artifact, &props)?;
    let version = interpolate(raw_version, &props)?;
    for (name, value) in [
        ("groupId", &group),
        ("artifactId", &artifact),
        ("version", &version),
    ] {
        props.insert(format!("project.{name}"), value.clone());
        props.insert(format!("pom.{name}"), value.clone());
    }
    Ok(Project {
        path,
        node,
        chain,
        props,
        group,
        artifact,
        version,
        effective,
    })
}

fn discover(
    root: &Path,
    path: &Path,
    resolver: &EffectivePomResolver<'_>,
    projects: &mut Vec<Project>,
    seen: &mut BTreeSet<PathBuf>,
) -> Result<(), MigrationError> {
    let project = project(path, resolver)?;
    if !seen.insert(project.path.clone()) {
        return Err(MigrationError::Maven(format!(
            "duplicate or cyclic reactor module: {}",
            project.path.display()
        )));
    }
    let base = project.path.parent().unwrap_or(Path::new("."));
    let modules = project
        .node
        .child("modules")
        .map(|n| {
            n.children("module")
                .map(|n| interpolate(n.text.trim(), &project.props))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let base = base.to_owned();
    projects.push(project);
    for module in modules {
        let joined = base.join(&module);
        let module_path = jux_vfs::resolve_within(root, &joined)
            .map_err(|source| MigrationError::Io {
                path: joined.clone(),
                source,
            })?
            .ok_or_else(|| {
                MigrationError::Maven(format!(
                    "Maven module {module:?} escapes the migration root"
                ))
            })?;
        let pom = if module_path.is_dir() {
            module_path.join("pom.xml")
        } else {
            module_path
        };
        discover(root, &pom, resolver, projects, seen)?;
    }
    Ok(())
}

fn relative(from: &Path, to: &Path) -> Result<String, MigrationError> {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    if shared == 0 || (shared == 1 && matches!(from.first(), Some(Component::Prefix(_)))) {
        return Err(MigrationError::Maven(
            "reactor modules on different filesystem roots".into(),
        ));
    }
    let mut path = PathBuf::new();
    for _ in shared..from.len() {
        path.push("..");
    }
    for part in &to[shared..] {
        path.push(part.as_os_str());
    }
    Ok(if path.as_os_str().is_empty() {
        ".".into()
    } else {
        path.to_string_lossy().replace('\\', "/")
    })
}

fn text(
    node: &Node,
    name: &str,
    props: &BTreeMap<String, String>,
) -> Result<Option<String>, MigrationError> {
    node.value(name).map(|v| interpolate(v, props)).transpose()
}

fn dependency_node(dep: &Dependency) -> Node {
    let mut node = Node::default();
    for (name, value) in [
        ("groupId", Some(dep.group.as_str())),
        ("artifactId", Some(dep.artifact.as_str())),
        ("version", dep.version.as_deref()),
        ("scope", dep.scope.as_deref()),
        ("type", dep.kind.as_deref()),
        ("classifier", dep.classifier.as_deref()),
    ] {
        if let Some(value) = value {
            node.children.push(Node {
                name: name.into(),
                text: value.into(),
                children: Vec::new(),
            });
        }
    }
    if dep.optional {
        node.children.push(Node {
            name: "optional".into(),
            text: "true".into(),
            children: Vec::new(),
        });
    }
    if !dep.exclusions.is_empty() {
        let children = dep
            .exclusions
            .iter()
            .map(|e| Node {
                name: "exclusion".into(),
                text: String::new(),
                children: vec![
                    Node {
                        name: "groupId".into(),
                        text: e.group.clone(),
                        children: Vec::new(),
                    },
                    Node {
                        name: "artifactId".into(),
                        text: e.artifact.clone(),
                        children: Vec::new(),
                    },
                ],
            })
            .collect();
        node.children.push(Node {
            name: "exclusions".into(),
            text: String::new(),
            children,
        });
    }
    node
}

type ManagedDependencies = BTreeMap<(String, String, String), Node>;

fn dependency(
    node: &Node,
    props: &BTreeMap<String, String>,
    managed: &ManagedDependencies,
    modules: &BTreeMap<String, (String, PathBuf)>,
    base: &Path,
) -> Result<(String, String, Value), MigrationError> {
    let group = text(node, "groupId", props)?
        .ok_or_else(|| MigrationError::Maven("dependency missing groupId".into()))?;
    let artifact = text(node, "artifactId", props)?
        .ok_or_else(|| MigrationError::Maven("dependency missing artifactId".into()))?;
    let key = format!("{group}:{artifact}");
    let kind = text(node, "type", props)?.unwrap_or_else(|| "jar".into());
    let classifier = text(node, "classifier", props)?.unwrap_or_default();
    let fallback = managed.get(&(key.clone(), kind.clone(), classifier.clone()));
    let version = text(node, "version", props)?
        .or_else(|| fallback.and_then(|n| n.value("version")).map(str::to_owned));
    let version = version.map(|s| interpolate(&s, props)).transpose()?;
    let scope = text(node, "scope", props)?
        .or_else(|| fallback.and_then(|n| n.value("scope")).map(str::to_owned))
        .unwrap_or_else(|| "compile".into());
    let mut fields = Map::new();
    if let Some((module_version, path)) = modules.get(&key) {
        if version.as_ref().is_none_or(|v| v == module_version) {
            fields.insert("path".into(), Value::String(relative(base, path)?));
        } else if let Some(version) = &version {
            fields.insert("version".into(), Value::String(version.clone()));
        }
    } else if let Some(version) = &version {
        fields.insert("version".into(), Value::String(version.clone()));
    }
    if !classifier.is_empty() {
        fields.insert("classifier".into(), Value::String(classifier));
    }
    if kind != "jar" {
        fields.insert("ext".into(), Value::String(kind));
    }
    if node.value("optional") == Some("true") {
        fields.insert("optional".into(), Value::Boolean(true));
    }
    if let Some(exclusions) = node
        .child("exclusions")
        .or_else(|| fallback.and_then(|n| n.child("exclusions")))
    {
        let mut list = Vec::new();
        for exclusion in exclusions.children("exclusion") {
            let group = text(exclusion, "groupId", props)?.unwrap_or_else(|| "*".into());
            let artifact = text(exclusion, "artifactId", props)?.unwrap_or_else(|| "*".into());
            list.push(Value::String(format!("{group}:{artifact}")));
        }
        if !list.is_empty() {
            fields.insert("exclusions".into(), Value::Array(list));
        }
    }
    let value = if fields.len() == 1 && fields.contains_key("version") {
        fields.remove("version").expect("version key was checked")
    } else {
        Value::Table(fields)
    };
    Ok((key, scope, value))
}

fn table<'a>(
    parent: &'a mut dyn TableLike,
    key: &str,
) -> Result<&'a mut dyn TableLike, MigrationError> {
    if !parent.contains_key(key) {
        parent.insert(key, Item::Table(Table::new()));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| MigrationError::Config(format!("{key} must be a table")))
}

fn defaults(target: &mut dyn TableLike, values: Map<String, Value>) {
    for (key, value) in values {
        if !target.contains_key(&key) {
            target.insert(&key, Item::Value(edit_value(value)));
        }
    }
}

fn section(
    doc: &mut DocumentMut,
    name: &str,
    values: Map<String, Value>,
) -> Result<(), MigrationError> {
    if !values.is_empty() {
        defaults(table(doc.as_table_mut(), name)?, values);
    }
    Ok(())
}

fn value(s: impl Into<String>) -> Value {
    Value::String(s.into())
}
fn strings(values: Vec<String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

fn selected_toolchain(project: &Project) -> Result<Map<String, Value>, MigrationError> {
    let mut selected = Map::new();
    for ancestor in &project.chain {
        let Some(plugins) = ancestor.at(&["build", "plugins"]) else {
            continue;
        };
        for plugin in plugins.children("plugin") {
            if plugin.value("artifactId") != Some("maven-toolchains-plugin")
                || plugin
                    .value("groupId")
                    .is_some_and(|group| group != "org.apache.maven.plugins")
            {
                continue;
            }
            let configurations = plugin.child("configuration").into_iter().chain(
                plugin
                    .at(&["executions"])
                    .into_iter()
                    .flat_map(|executions| executions.children("execution"))
                    .filter_map(|execution| execution.child("configuration")),
            );
            for configuration in configurations {
                let Some(jdk) = configuration
                    .at(&["toolchains", "jdk"])
                    .or_else(|| configuration.child("jdk"))
                else {
                    continue;
                };
                if let Some(version) = text(jdk, "version", &project.props)? {
                    // Maven ranges and matching expressions are not concrete JDK selections.
                    if version.chars().all(|c| c.is_ascii_digit() || c == '.')
                        && version.chars().any(|c| c.is_ascii_digit())
                    {
                        selected.insert("java".into(), value(version));
                    }
                }
                if let Some(vendor) = text(jdk, "vendor", &project.props)?
                    && vendor
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    selected.insert("vendor".into(), value(vendor));
                }
            }
        }
    }
    Ok(selected)
}

/// Inspect a Maven reactor and plan comment-preserving manifest updates without writing files.
///
/// Local relative parents are followed; dependencies that cannot be represented are errors.
/// # Errors
/// Returns an error on invalid projects, unresolved properties, or filesystem failures.
#[expect(
    clippy::too_many_lines,
    reason = "the migration phases share reactor and per-project state throughout the plan"
)]
pub fn migrate_maven_workspace(pom_path: &Path) -> Result<MavenMigrationPlan, MigrationError> {
    let pom_absolute = jux_vfs::normalize_path(pom_path).map_err(|source| MigrationError::Io {
        path: pom_path.to_owned(),
        source,
    })?;
    let migration_root = pom_absolute
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let raw =
        RawPom::parse(&read_file(pom_path)?).map_err(|e| MigrationError::Maven(e.to_string()))?;
    let mut repositories = raw.repositories;
    if !repositories.iter().any(|r| r.id == "central") {
        repositories.push(Repository {
            id: "central".into(),
            url: "https://repo.maven.apache.org/maven2".into(),
            releases: true,
            snapshots: false,
        });
    }
    let dirs = JuxDirs::discover().map_err(|source| MigrationError::Io {
        path: pom_path.to_owned(),
        source,
    })?;
    let client = RepositoryClient::new(repositories, dirs.cache_dir().to_owned())
        .map_err(|e| MigrationError::Maven(e.to_string()))?;
    let resolver = EffectivePomResolver::new(&client);
    let mut projects = Vec::new();
    discover(
        &migration_root,
        pom_path,
        &resolver,
        &mut projects,
        &mut BTreeSet::new(),
    )?;
    let root = &projects[0];
    let root_dir = root.path.parent().unwrap_or(Path::new("."));
    let reactor = projects.len() > 1 || root.node.child("modules").is_some();
    let mut modules = BTreeMap::new();
    let mut coordinates = BTreeSet::new();
    for p in &projects {
        let key = format!("{}:{}", p.group, p.artifact);
        if !coordinates.insert(key.clone()) {
            return Err(MigrationError::Maven(format!(
                "duplicate reactor coordinates {key}"
            )));
        }
        if p.node.value("packaging") != Some("pom") {
            modules.insert(
                key,
                (
                    p.version.clone(),
                    p.path.parent().unwrap_or(Path::new(".")).to_owned(),
                ),
            );
        }
    }
    let mut files = Vec::new();
    let mut unmapped = BTreeSet::new();
    for (index, p) in projects.iter().enumerate() {
        if index != 0 && p.node.value("packaging") == Some("pom") {
            continue;
        }
        for (owner, profile) in p.effective.conditional_dependency_profiles() {
            unmapped.insert(format!(
                "module {}:{}: profile {profile} in {owner}: host-specific dependency selection; review selections on other targets",
                p.group, p.artifact
            ));
        }
        let base = p.path.parent().unwrap_or(Path::new("."));
        let path = base.join("jux.toml");
        let original = match fs::read_to_string(&path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => return Err(MigrationError::Io { path, source }),
        };
        let mut doc: DocumentMut = original.as_deref().unwrap_or_default().parse()?;
        if index == 0 {
            let workspace = table(doc.as_table_mut(), "workspace")?;
            let mut values = Map::new();
            let members = projects
                .iter()
                .skip(1)
                .filter(|m| m.node.value("packaging") != Some("pom"))
                .map(|m| relative(root_dir, m.path.parent().unwrap_or(Path::new("."))))
                .collect::<Result<Vec<_>, _>>()?;
            if reactor || !members.is_empty() {
                values.insert("members".into(), strings(members));
            }
            values.insert("resolver".into(), value("maven-compat"));
            defaults(workspace, values);
        }
        let toolchain = selected_toolchain(p)?;
        if index == 0 && reactor && !toolchain.is_empty() {
            let workspace = table(doc.as_table_mut(), "workspace")?;
            defaults(table(workspace, "toolchain")?, toolchain.clone());
        }
        if p.node.value("packaging") != Some("pom") || !reactor {
            section(&mut doc, "toolchain", toolchain)?;
            let mut package = Map::new();
            package.insert("group".into(), value(&p.group));
            package.insert("name".into(), value(&p.artifact));
            package.insert("version".into(), value(&p.version));
            if let Some(description) = text(&p.node, "description", &p.props)? {
                package.insert("description".into(), value(description));
            }
            if let Some(license) = p
                .node
                .at(&["licenses", "license"])
                .and_then(|n| n.value("name"))
            {
                package.insert("license".into(), value(interpolate(license, &p.props)?));
            }
            section(&mut doc, "package", package)?;
        }
        let mut managed = BTreeMap::new();
        for ancestor in &p.chain {
            if let Some(deps) = ancestor.at(&["dependencyManagement", "dependencies"]) {
                for dep in deps.children("dependency") {
                    let group = text(dep, "groupId", &p.props)?.unwrap_or_default();
                    let artifact = text(dep, "artifactId", &p.props)?.unwrap_or_default();
                    let kind = text(dep, "type", &p.props)?.unwrap_or_else(|| "jar".into());
                    let classifier = text(dep, "classifier", &p.props)?.unwrap_or_default();
                    managed.insert(
                        (format!("{group}:{artifact}"), kind, classifier),
                        dep.clone(),
                    );
                }
            }
        }
        let mut boms = Map::new();
        for dep in managed.values() {
            if dep.value("scope") == Some("import") && dep.value("type") == Some("pom") {
                let (key, _, val) = dependency(
                    dep,
                    &p.props,
                    &ManagedDependencies::new(),
                    &BTreeMap::new(),
                    base,
                )?;
                let version = match val {
                    Value::String(s) => s,
                    Value::Table(mut t) => t
                        .remove("version")
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .ok_or_else(|| {
                            MigrationError::Maven(format!("BOM {key} missing version"))
                        })?,
                    _ => unreachable!(),
                };
                boms.insert(key, value(version));
            }
        }
        for dep in &p.effective.dependency_management {
            managed.insert(
                (
                    format!("{}:{}", dep.group, dep.artifact),
                    dep.kind.clone().unwrap_or_else(|| "jar".into()),
                    dep.classifier.clone().unwrap_or_default(),
                ),
                dependency_node(dep),
            );
        }
        if index == 0 && reactor {
            if !boms.is_empty() {
                let workspace = table(doc.as_table_mut(), "workspace")?;
                defaults(table(workspace, "boms")?, boms.clone());
            }
            let mut shared = Map::new();
            for ((key, kind, classifier), dep) in &managed {
                if kind != "jar" || !classifier.is_empty() {
                    continue;
                }
                let (_, _, val) = dependency(dep, &p.props, &BTreeMap::new(), &modules, root_dir)?;
                shared.insert(key.clone(), val);
            }
            if !shared.is_empty() {
                let workspace = table(doc.as_table_mut(), "workspace")?;
                defaults(table(workspace, "dependencies")?, shared);
            }
        } else {
            section(&mut doc, "boms", boms)?;
        }
        let mut sections: BTreeMap<&str, Vec<(String, Value)>> = BTreeMap::new();
        for dep in &p.effective.dependencies {
            let (key, scope, val) =
                dependency(&dependency_node(dep), &p.props, &managed, &modules, base)?;
            let name = match scope.as_str() {
                "compile" => "dependencies",
                "provided" => "provided-dependencies",
                "runtime" => "runtime-dependencies",
                "test" => "test-dependencies",
                other => {
                    return Err(MigrationError::Maven(format!(
                        "unsupported dependency scope {other} for {key}"
                    )));
                }
            };
            let entries = sections.entry(name).or_default();
            if entries.iter().any(|(existing, _)| existing == &key) {
                return Err(MigrationError::Maven(format!(
                    "multiple {scope} artifacts for {key} cannot share one manifest key"
                )));
            }
            entries.push((key.clone(), val.clone()));
            if key == "org.projectlombok:lombok" && (scope == "compile" || scope == "provided") {
                sections
                    .entry("annotation-processors")
                    .or_default()
                    .push((key, val));
            }
        }
        let mut compile = Map::new();
        for (property, field) in [
            ("maven.compiler.release", "release"),
            ("maven.compiler.source", "source"),
            ("maven.compiler.target", "target"),
            ("project.build.sourceEncoding", "encoding"),
        ] {
            if let Some(v) = p.props.get(property) {
                compile.insert(field.into(), value(interpolate(v, &p.props)?));
            }
        }
        let mut sources = Map::new();
        for (field, directory) in [
            ("main", &p.effective.build.source_directory),
            ("test", &p.effective.build.test_source_directory),
        ] {
            if let Some(directory) = directory {
                sources.insert(
                    field.into(),
                    strings(vec![interpolate(directory, &p.props)?]),
                );
            }
        }
        for (field, directories) in [
            ("resources", &p.effective.build.resources),
            ("test-resources", &p.effective.build.test_resources),
        ] {
            if !directories.is_empty() {
                let mut paths = Vec::new();
                for resource in directories {
                    if resource.plain_copy {
                        paths.push(resource.directory.clone());
                    } else {
                        unmapped.insert(format!(
                            "configured {field} directory {} ({})",
                            resource.directory,
                            p.path.display()
                        ));
                    }
                }
                sources.insert(field.into(), strings(paths));
            }
        }
        for plugin in &p.effective.build.plugins {
            if plugin.group == "org.apache.maven.plugins"
                && plugin.artifact == "maven-compiler-plugin"
            {
                for field in ["release", "source", "target", "encoding"] {
                    if let Some(configured) = plugin
                        .configuration
                        .get(field)
                        .filter(|value| !value.is_empty())
                    {
                        compile.insert(field.into(), value(interpolate(configured, &p.props)?));
                    }
                }
                if let Some(parameters) = plugin.configuration.get("parameters") {
                    compile.insert(
                        "parameters".into(),
                        Value::Boolean(interpolate(parameters, &p.props)? == "true"),
                    );
                }
            } else {
                unmapped.insert(format!(
                    "{}:{} ({})",
                    plugin.group,
                    plugin.artifact,
                    p.path.display()
                ));
            }
        }
        for ancestor in &p.chain {
            if let Some(build) = ancestor.child("build") {
                for (tag, field) in [("sourceDirectory", "main"), ("testSourceDirectory", "test")] {
                    if let Some(v) = text(build, tag, &p.props)? {
                        sources.insert(field.into(), strings(vec![v]));
                    }
                }
                let managed_plugins = build
                    .at(&["pluginManagement", "plugins"])
                    .into_iter()
                    .flat_map(|plugins| plugins.children("plugin"))
                    .filter(|plugin| {
                        plugin.value("artifactId") == Some("maven-compiler-plugin")
                            && plugin
                                .value("groupId")
                                .is_none_or(|group| group == "org.apache.maven.plugins")
                    });
                let active_plugins = build
                    .child("plugins")
                    .into_iter()
                    .flat_map(|plugins| plugins.children("plugin"));
                {
                    for plugin in managed_plugins.chain(active_plugins) {
                        let artifact = text(plugin, "artifactId", &p.props)?.unwrap_or_default();
                        let group = text(plugin, "groupId", &p.props)?
                            .unwrap_or_else(|| "org.apache.maven.plugins".into());
                        if group == "org.apache.maven.plugins"
                            && artifact == "maven-compiler-plugin"
                        {
                            if let Some(config) = plugin.child("configuration") {
                                for field in ["release", "source", "target", "encoding"] {
                                    if let Some(v) = text(config, field, &p.props)? {
                                        compile.insert(field.into(), value(v));
                                    }
                                }
                                if let Some(v) = text(config, "parameters", &p.props)? {
                                    compile
                                        .insert("parameters".into(), Value::Boolean(v == "true"));
                                }
                                if let Some(args) = config.child("compilerArgs") {
                                    compile.insert(
                                        "args".into(),
                                        strings(
                                            args.children
                                                .iter()
                                                .map(|a| interpolate(a.text.trim(), &p.props))
                                                .collect::<Result<Vec<_>, _>>()?,
                                        ),
                                    );
                                }
                                if let Some(paths) = config.child("annotationProcessorPaths") {
                                    for processor in paths.children("path") {
                                        let (key, _, val) = dependency(
                                            processor, &p.props, &managed, &modules, base,
                                        )?;
                                        let entries =
                                            sections.entry("annotation-processors").or_default();
                                        entries.retain(|(existing, _)| existing != &key);
                                        entries.push((key, val));
                                    }
                                }
                                if config.children.iter().any(|c| {
                                    ![
                                        "release",
                                        "source",
                                        "target",
                                        "encoding",
                                        "parameters",
                                        "compilerArgs",
                                        "annotationProcessorPaths",
                                    ]
                                    .contains(&c.name.as_str())
                                }) {
                                    unmapped.insert(format!(
                                        "{}:{} ({})",
                                        group,
                                        artifact,
                                        p.path.display()
                                    ));
                                }
                            }
                            if plugin.child("executions").is_some() {
                                unmapped.insert(format!(
                                    "{}:{} ({})",
                                    group,
                                    artifact,
                                    p.path.display()
                                ));
                            }
                        } else {
                            unmapped.insert(format!(
                                "{}:{} ({})",
                                group,
                                artifact,
                                p.path.display()
                            ));
                        }
                    }
                }
            }
        }
        let existing = doc.get("compile").and_then(Item::as_table_like);
        if existing
            .is_some_and(|table| table.contains_key("source") || table.contains_key("target"))
        {
            compile.remove("release");
        } else if compile.contains_key("release")
            || existing.is_some_and(|table| table.contains_key("release"))
        {
            // Maven's compiler plugin uses release instead of source and target when both are set.
            compile.remove("source");
            compile.remove("target");
        }
        for (field, values) in &sources {
            if let Some(paths) = values.as_array() {
                for path in paths.iter().filter_map(Value::as_str) {
                    let candidate = base.join(path);
                    if jux_vfs::resolve_within(&migration_root, &candidate)
                        .map_err(|source| MigrationError::Io {
                            path: candidate.clone(),
                            source,
                        })?
                        .is_none()
                    {
                        return Err(MigrationError::Maven(format!(
                            "Maven sources.{field} directory {path:?} escapes the migration root"
                        )));
                    }
                }
            }
        }
        section(&mut doc, "compile", compile)?;
        section(&mut doc, "sources", sources)?;
        for (name, entries) in sections {
            if !entries.is_empty() {
                let target = table(doc.as_table_mut(), name)?;
                for (key, value) in entries {
                    if !target.contains_key(&key) {
                        target.insert(&key, Item::Value(edit_value(value)));
                    }
                }
            }
        }
        let mut repositories = Vec::new();
        for ancestor in &p.chain {
            if let Some(repos) = ancestor.child("repositories") {
                for repo in repos.children("repository") {
                    let mut entry = Map::new();
                    if let Some(id) = text(repo, "id", &p.props)? {
                        entry.insert("id".into(), value(id));
                    }
                    if let Some(url) = text(repo, "url", &p.props)? {
                        let authority = url
                            .split_once("://")
                            .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
                            .unwrap_or_default();
                        if authority.contains('@') {
                            return Err(MigrationError::Maven(
                                "repository URL contains credentials".into(),
                            ));
                        }
                        entry.insert("url".into(), value(url));
                    }
                    for (tag, field) in [("releases", "releases"), ("snapshots", "snapshots")] {
                        if let Some(enabled) = repo.child(tag).and_then(|n| n.value("enabled")) {
                            entry.insert(field.into(), Value::Boolean(enabled == "true"));
                        }
                    }
                    repositories.push(Value::Table(entry));
                }
            }
        }
        if !repositories.is_empty() && !doc.contains_key("repositories") {
            let mut array = toml_edit::ArrayOfTables::new();
            for repository in repositories {
                if let Value::Table(entries) = repository {
                    let mut t = Table::new();
                    defaults(&mut t, entries);
                    array.push(t);
                }
            }
            doc.insert("repositories", Item::ArrayOfTables(array));
        }
        files.push(MavenMigrationFile {
            path,
            original,
            content: doc.to_string(),
        });
    }
    for file in &files {
        if jux_vfs::resolve_within(&migration_root, &file.path)
            .map_err(|source| MigrationError::Io {
                path: file.path.clone(),
                source,
            })?
            .is_none()
        {
            return Err(MigrationError::Maven(format!(
                "planned manifest {} escapes the migration root",
                file.path.display()
            )));
        }
    }
    Ok(MavenMigrationPlan {
        files,
        unmapped_plugins: unmapped.into_iter().collect(),
    })
}

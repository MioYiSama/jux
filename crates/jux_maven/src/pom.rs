use crate::{ArtifactCoord, ExclusionPattern, MavenError, RepositoryClient};
use quick_xml::{Reader, events::Event};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    path::Path,
};

#[derive(Default, Debug)]
pub(crate) struct Node {
    pub name: String,
    pub text: String,
    pub children: Vec<Node>,
}
impl Node {
    pub(crate) fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|n| n.name == name)
    }
    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        self.child(name).map(|n| n.text.trim())
    }
    pub(crate) fn list<'a>(
        &'a self,
        parent: &str,
        item: &'a str,
    ) -> impl Iterator<Item = &'a Self> {
        self.child(parent)
            .into_iter()
            .flat_map(move |n| n.children.iter().filter(move |n| n.name == item))
    }
}
/// Maximum element nesting accepted from repository XML metadata.
const MAX_XML_DEPTH: usize = 128;
/// Maximum element count accepted from repository XML metadata.
const MAX_XML_NODES: usize = 100_000;
fn check_xml_limits(stack_len: usize, nodes: &mut usize) -> Result<(), MavenError> {
    if stack_len > MAX_XML_DEPTH {
        return Err(MavenError::Invalid("XML nesting limit exceeded".into()));
    }
    *nodes = nodes
        .checked_add(1)
        .ok_or_else(|| MavenError::Invalid("XML node limit exceeded".into()))?;
    if *nodes > MAX_XML_NODES {
        return Err(MavenError::Invalid("XML node limit exceeded".into()));
    }
    Ok(())
}
pub(crate) fn parse_xml(xml: &str) -> Result<Node, MavenError> {
    let mut reader = Reader::from_str(xml);
    let mut stack = vec![Node::default()];
    let mut nodes = 0_usize;
    loop {
        match reader
            .read_event()
            .map_err(|e| MavenError::Invalid(format!("invalid XML: {e}")))?
        {
            Event::Start(e) => {
                check_xml_limits(stack.len(), &mut nodes)?;
                let name = e.local_name().as_ref().to_owned();
                stack.push(Node {
                    name,
                    ..Node::default()
                });
            }
            Event::Empty(e) => {
                check_xml_limits(stack.len(), &mut nodes)?;
                let name = e.local_name().as_ref().to_owned();
                if let Some(p) = stack.last_mut() {
                    p.children.push(Node {
                        name,
                        ..Node::default()
                    });
                }
            }
            Event::Text(e) => {
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(e.as_ref());
                }
            }
            Event::CData(e) => {
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(e.as_ref());
                }
            }
            Event::GeneralRef(e) => {
                let escaped = format!("&{};", e.as_ref());
                let t = quick_xml::escape::unescape(&escaped)
                    .map_err(|e| MavenError::Invalid(e.to_string()))?;
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(&t);
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err(MavenError::Invalid("unexpected XML closing tag".into()));
                }
                let n = stack
                    .pop()
                    .ok_or_else(|| MavenError::Invalid("invalid XML".into()))?;
                if let Some(p) = stack.last_mut() {
                    p.children.push(n);
                }
            }
            Event::Eof => break,
            _ => (),
        }
    }
    if stack.len() != 1 {
        return Err(MavenError::Invalid("unclosed XML element".into()));
    }
    stack
        .pop()
        .ok_or_else(|| MavenError::Invalid("empty XML".into()))
}
fn opt(n: &Node, k: &str) -> Option<String> {
    n.value(k).map(str::to_owned)
}
fn required(n: &Node, k: &str) -> Result<String, MavenError> {
    opt(n, k)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| MavenError::Invalid(format!("missing {k} in {}", n.name)))
}
/// A declared Maven parent.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Parent {
    /// Parent group.
    pub group: String,
    /// Parent artifact.
    pub artifact: String,
    /// Parent version.
    pub version: String,
    /// Relative POM path; an empty value disables local lookup.
    pub relative_path: Option<String>,
}
/// A Maven dependency declaration.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Dependency {
    /// Dependency group.
    pub group: String,
    /// Dependency artifact.
    pub artifact: String,
    /// Version, if declared.
    pub version: Option<String>,
    /// Maven scope, if declared.
    pub scope: Option<String>,
    /// Maven artifact type.
    pub kind: Option<String>,
    /// Artifact classifier.
    pub classifier: Option<String>,
    /// Filesystem path for system-scoped dependencies.
    pub system_path: Option<String>,
    /// Whether transitive consumers should omit this dependency.
    pub optional: bool,
    /// Path-specific exclusions.
    pub exclusions: Vec<ExclusionPattern>,
}
fn dependencies(n: &Node) -> Result<Vec<Dependency>, MavenError> {
    n.list("dependencies", "dependency")
        .map(|d| {
            Ok(Dependency {
                group: required(d, "groupId")?,
                artifact: required(d, "artifactId")?,
                version: opt(d, "version"),
                scope: opt(d, "scope"),
                kind: opt(d, "type"),
                classifier: opt(d, "classifier"),
                system_path: opt(d, "systemPath"),
                optional: d.value("optional") == Some("true"),
                exclusions: d
                    .list("exclusions", "exclusion")
                    .map(|e| {
                        Ok(ExclusionPattern {
                            group: required(e, "groupId")?,
                            artifact: required(e, "artifactId")?,
                        })
                    })
                    .collect::<Result<_, MavenError>>()?,
            })
        })
        .collect()
}
/// A configured Maven plugin.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Plugin {
    /// Plugin group.
    pub group: String,
    /// Plugin artifact.
    pub artifact: String,
    /// Plugin version.
    pub version: Option<String>,
    /// Direct configuration values.
    pub configuration: BTreeMap<String, String>,
}
/// Maven resource declaration.
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Resource {
    /// Input directory.
    pub directory: String,
    /// Whether a plain directory copy preserves the declaration's behavior.
    pub plain_copy: bool,
}

fn resource(node: &Node) -> Option<Resource> {
    Some(Resource {
        directory: opt(node, "directory")?,
        plain_copy: opt(node, "filtering").as_deref() != Some("true")
            && ["targetPath", "includes", "excludes"]
                .iter()
                .all(|key| node.child(key).is_none()),
    })
}

/// Build locations and plugin declarations.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Build {
    /// Main source directory.
    pub source_directory: Option<String>,
    /// Test source directory.
    pub test_source_directory: Option<String>,
    /// Resource directories.
    pub resources: Vec<Resource>,
    /// Test resource directories.
    pub test_resources: Vec<Resource>,
    /// Build plugins.
    pub plugins: Vec<Plugin>,
}
/// A profile and its activation conditions.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Profile {
    /// Profile identifier.
    pub id: String,
    /// Activate when no other profile in this POM is active.
    pub active_by_default: bool,
    /// Operating system family activation predicate.
    pub os_family: Option<String>,
    /// Operating system name activation predicate.
    pub os_name: Option<String>,
    /// Architecture condition.
    pub arch: Option<String>,
    /// JDK version condition.
    pub jdk: Option<String>,
    /// Profile properties.
    pub properties: BTreeMap<String, String>,
    /// Profile dependencies.
    pub dependencies: Vec<Dependency>,
    /// Profile managed dependencies.
    pub dependency_management: Vec<Dependency>,
}
fn properties(n: &Node) -> BTreeMap<String, String> {
    n.child("properties")
        .map(|p| {
            p.children
                .iter()
                .map(|c| (c.name.clone(), c.text.trim().to_owned()))
                .collect()
        })
        .unwrap_or_default()
}
fn managed(n: &Node) -> Result<Vec<Dependency>, MavenError> {
    n.child("dependencyManagement")
        .map(dependencies)
        .transpose()
        .map(Option::unwrap_or_default)
}
/// Parsed POM, preserving unresolved expressions and declaration order.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct RawPom {
    /// Group, potentially inherited.
    pub group: Option<String>,
    /// Artifact identifier.
    pub artifact: String,
    /// Version, potentially inherited.
    pub version: Option<String>,
    /// Packaging type.
    pub packaging: Option<String>,
    /// Parent declaration.
    pub parent: Option<Parent>,
    /// Project properties.
    pub properties: BTreeMap<String, String>,
    /// Declared dependencies.
    pub dependencies: Vec<Dependency>,
    /// Managed dependencies.
    pub dependency_management: Vec<Dependency>,
    /// Profile declarations.
    pub profiles: Vec<Profile>,
    /// Reactor module paths.
    pub modules: Vec<String>,
    /// Build configuration.
    pub build: Build,
    /// Declared repositories.
    pub repositories: Vec<crate::Repository>,
    /// Relocated coordinates, if specified.
    pub relocation: Option<ArtifactCoord>,
    platform_sensitive: bool,
}
fn profiles(p: &Node) -> Result<Vec<Profile>, MavenError> {
    p.list("profiles", "profile")
        .map(|x| {
            let a = x.child("activation");
            let os = a.and_then(|a| a.child("os"));
            Ok(Profile {
                id: opt(x, "id").unwrap_or_default(),
                active_by_default: a.and_then(|a| a.value("activeByDefault")) == Some("true"),
                os_family: os.and_then(|o| opt(o, "family")),
                os_name: os.and_then(|o| opt(o, "name")),
                arch: os.and_then(|o| opt(o, "arch")),
                jdk: a.and_then(|a| opt(a, "jdk")),
                properties: properties(x),
                dependencies: dependencies(x)?,
                dependency_management: managed(x)?,
            })
        })
        .collect()
}
impl RawPom {
    /// Parses a Maven POM XML document.
    ///
    /// # Errors
    /// Returns an error for malformed XML or missing required fields.
    pub fn parse(xml: &str) -> Result<Self, MavenError> {
        let root = parse_xml(xml)?;
        let p = root
            .child("project")
            .ok_or_else(|| MavenError::Invalid("missing project element".into()))?;
        let parent = p
            .child("parent")
            .map(|x| -> Result<Parent, MavenError> {
                Ok(Parent {
                    group: required(x, "groupId")?,
                    artifact: required(x, "artifactId")?,
                    version: required(x, "version")?,
                    relative_path: opt(x, "relativePath"),
                })
            })
            .transpose()?;
        let profiles = profiles(p)?;
        let platform_sensitive = xml.contains("${os.detected.")
            || profiles.iter().any(|profile| {
                profile.os_family.is_some() || profile.os_name.is_some() || profile.arch.is_some()
            });
        let build = p
            .child("build")
            .map(|b| Build {
                source_directory: opt(b, "sourceDirectory"),
                test_source_directory: opt(b, "testSourceDirectory"),
                resources: b
                    .list("resources", "resource")
                    .filter_map(resource)
                    .collect(),
                test_resources: b
                    .list("testResources", "testResource")
                    .filter_map(resource)
                    .collect(),
                plugins: b
                    .list("plugins", "plugin")
                    .map(|x| Plugin {
                        group: opt(x, "groupId")
                            .unwrap_or_else(|| "org.apache.maven.plugins".into()),
                        artifact: opt(x, "artifactId").unwrap_or_default(),
                        version: opt(x, "version"),
                        configuration: x
                            .child("configuration")
                            .map(|c| {
                                c.children
                                    .iter()
                                    .map(|n| (n.name.clone(), n.text.trim().to_owned()))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect(),
            })
            .unwrap_or_default();
        let repositories = p
            .list("repositories", "repository")
            .filter_map(|r| {
                Some(crate::Repository {
                    id: opt(r, "id")?,
                    url: opt(r, "url")?,
                    releases: r.child("releases").and_then(|n| n.value("enabled")) != Some("false"),
                    snapshots: r.child("snapshots").and_then(|n| n.value("enabled"))
                        == Some("true"),
                })
            })
            .collect();
        let relocation = p
            .child("distributionManagement")
            .and_then(|d| d.child("relocation"))
            .map(|r| ArtifactCoord {
                group: opt(r, "groupId").unwrap_or_default(),
                artifact: opt(r, "artifactId").unwrap_or_default(),
                version: opt(r, "version").unwrap_or_default(),
            });
        Ok(Self {
            group: opt(p, "groupId"),
            artifact: required(p, "artifactId")?,
            version: opt(p, "version"),
            packaging: opt(p, "packaging"),
            parent,
            properties: properties(p),
            dependencies: dependencies(p)?,
            dependency_management: managed(p)?,
            profiles,
            modules: p
                .list("modules", "module")
                .map(|m| m.text.trim().to_owned())
                .collect(),
            build,
            repositories,
            relocation,
            platform_sensitive,
        })
    }
}
/// Effective POM after parent inheritance and dependency management.
#[derive(Debug, Clone, Default)]
pub struct EffectivePom {
    /// Effective group.
    pub group: String,
    /// Effective artifact.
    pub artifact: String,
    /// Effective version.
    pub version: String,
    /// Packaging, defaulting to `jar`.
    pub packaging: String,
    /// Effective dependencies.
    pub dependencies: Vec<Dependency>,
    /// Effective dependency management.
    pub dependency_management: Vec<Dependency>,
    /// Optional relocation.
    pub relocation: Option<ArtifactCoord>,
    /// Resolved project properties.
    pub properties: BTreeMap<String, String>,
    property_templates: BTreeMap<String, String>,
    build_template: Build,
    /// Effective build configuration.
    pub build: Build,
    /// Reactor module paths.
    pub modules: Vec<String>,
    conditional_profiles: BTreeSet<(String, String)>,
    managed_conditional_profiles: BTreeSet<(String, String)>,
}
impl EffectivePom {
    /// Returns owning POM coordinates and profile IDs whose dependencies depend on the host.
    pub fn conditional_dependency_profiles(&self) -> &BTreeSet<(String, String)> {
        &self.conditional_profiles
    }
}
/// Resolves effective POMs using a repository and optional local parents.
pub struct EffectivePomResolver<'a> {
    client: &'a RepositoryClient,
    os: String,
    arch: String,
    jdk: String,
    platform_sensitive: Cell<bool>,
}
impl std::fmt::Debug for EffectivePomResolver<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectivePomResolver")
            .field("os", &self.os)
            .field("arch", &self.arch)
            .finish_non_exhaustive()
    }
}
impl Dependency {
    /// Maven management identity, defaulting an absent type to jar and classifier to empty.
    #[must_use]
    pub fn management_key(&self) -> (&str, &str, &str, &str) {
        (
            &self.group,
            &self.artifact,
            self.kind.as_deref().unwrap_or("jar"),
            self.classifier.as_deref().unwrap_or(""),
        )
    }
}
fn interpolate(s: &str, props: &BTreeMap<String, String>) -> Result<String, MavenError> {
    let mut value = s.to_owned();
    let mut seen = HashSet::new();
    for _ in 0..64 {
        if !seen.insert(value.clone()) {
            return Err(MavenError::Invalid(format!(
                "cyclic property interpolation: {s}"
            )));
        }
        let mut out = String::new();
        let mut tail = value.as_str();
        let mut changed = false;
        while let Some(i) = tail.find("${") {
            out.push_str(&tail[..i]);
            let rest = &tail[i + 2..];
            let Some(end) = rest.find('}') else {
                out.push_str(&tail[i..]);
                tail = "";
                break;
            };
            let name = &rest[..end];
            if let Some(v) = props.get(name) {
                out.push_str(v);
                changed = true;
            } else {
                out.push_str(&tail[i..i + end + 3]);
            }
            tail = &rest[end + 1..];
        }
        out.push_str(tail);
        if !changed {
            return Ok(out);
        }
        value = out;
    }
    Err(MavenError::Invalid(format!(
        "property interpolation exceeds limit: {s}"
    )))
}
fn interp_dep(d: &mut Dependency, p: &BTreeMap<String, String>) -> Result<(), MavenError> {
    d.group = interpolate(&d.group, p)?;
    d.artifact = interpolate(&d.artifact, p)?;
    for v in [
        &mut d.version,
        &mut d.scope,
        &mut d.kind,
        &mut d.classifier,
        &mut d.system_path,
    ]
    .into_iter()
    .flatten()
    {
        *v = interpolate(v, p)?;
    }
    for e in &mut d.exclusions {
        e.group = interpolate(&e.group, p)?;
        e.artifact = interpolate(&e.artifact, p)?;
    }
    Ok(())
}
fn merge_deps(target: &mut Vec<Dependency>, incoming: Vec<Dependency>) {
    for d in incoming {
        if !target
            .iter()
            .any(|x| x.management_key() == d.management_key())
        {
            target.push(d);
        }
    }
}
impl<'a> EffectivePomResolver<'a> {
    /// Creates a resolver using the current platform.
    pub fn new(client: &'a RepositoryClient) -> Self {
        Self {
            client,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            jdk: host_jdk_version(),
            platform_sensitive: Cell::new(false),
        }
    }
    /// Overrides the target platform used for profile activation.
    #[must_use]
    pub fn with_target(mut self, os: &str, arch: &str, jdk: &str) -> Self {
        self.os = os.into();
        self.arch = arch.into();
        self.jdk = jdk.into();
        self
    }
    /// Overrides the operating system and architecture, leaving the JDK unchanged.
    #[must_use]
    pub fn with_platform(mut self, os: &str, arch: &str) -> Self {
        self.os = os.into();
        self.arch = arch.into();
        self
    }
    /// Repository used for these effective POMs.
    pub fn repository(&self) -> &'a RepositoryClient {
        self.client
    }
    /// Whether any resolved POM can change when targeting a different platform.
    pub fn platform_sensitive(&self) -> bool {
        self.platform_sensitive.get()
    }
    /// Resolves a repository POM and its parents.
    ///
    /// # Errors
    /// Returns metadata, repository, interpolation, or inheritance errors.
    pub fn resolve(&self, coord: &ArtifactCoord) -> Result<EffectivePom, MavenError> {
        self.resolve_coord(coord, &mut HashSet::new())
    }
    /// Resolves a local POM, preferring its relative parent.
    ///
    /// # Errors
    /// Returns filesystem, metadata, repository, or inheritance errors.
    pub fn resolve_file(&self, path: &Path) -> Result<EffectivePom, MavenError> {
        self.resolve_local(path, &mut HashSet::new())
    }
    fn resolve_coord(
        &self,
        c: &ArtifactCoord,
        seen: &mut HashSet<String>,
    ) -> Result<EffectivePom, MavenError> {
        let k = c.to_string();
        if !seen.insert(k.clone()) {
            return Err(MavenError::Invalid(format!("cyclic POM {k}")));
        }
        let raw = self.client.pom(c)?;
        let result = self.resolve_raw(raw, None, seen);
        seen.remove(&k);
        result
    }
    fn resolve_local(
        &self,
        path: &Path,
        seen: &mut HashSet<String>,
    ) -> Result<EffectivePom, MavenError> {
        let path = fs::canonicalize(path)?;
        let k = path.display().to_string();
        if !seen.insert(k.clone()) {
            return Err(MavenError::Invalid(format!("cyclic POM {k}")));
        }
        let raw = RawPom::parse(&fs::read_to_string(&path)?)?;
        let result = self.resolve_raw(raw, path.parent(), seen);
        seen.remove(&k);
        result
    }
    #[expect(
        clippy::too_many_lines,
        reason = "parent inheritance, interpolation, and management must proceed in order"
    )]
    fn resolve_raw(
        &self,
        mut raw: RawPom,
        dir: Option<&Path>,
        seen: &mut HashSet<String>,
    ) -> Result<EffectivePom, MavenError> {
        if raw.platform_sensitive {
            self.platform_sensitive.set(true);
        }
        let parent = if let Some(p) = &raw.parent {
            let local = dir
                .and_then(|dir| {
                    let rel = p.relative_path.as_deref().unwrap_or("../pom.xml");
                    if rel.is_empty() {
                        return None;
                    }
                    let path = dir.join(rel);
                    Some(if path.is_dir() {
                        path.join("pom.xml")
                    } else {
                        path
                    })
                })
                .filter(|p| p.is_file());
            if let Some(path) = local {
                let candidate = self.resolve_local(&path, seen)?;
                if candidate.group == p.group
                    && candidate.artifact == p.artifact
                    && candidate.version == p.version
                {
                    Some(candidate)
                } else {
                    Some(self.resolve_coord(
                        &ArtifactCoord {
                            group: p.group.clone(),
                            artifact: p.artifact.clone(),
                            version: p.version.clone(),
                        },
                        seen,
                    )?)
                }
            } else {
                Some(self.resolve_coord(
                    &ArtifactCoord {
                        group: p.group.clone(),
                        artifact: p.artifact.clone(),
                        version: p.version.clone(),
                    },
                    seen,
                )?)
            }
        } else {
            None
        };
        let mut active: Vec<Profile> = raw
            .profiles
            .iter()
            .filter(|p| {
                let has = p.os_family.is_some()
                    || p.os_name.is_some()
                    || p.arch.is_some()
                    || p.jdk.is_some();
                has && p
                    .os_family
                    .as_ref()
                    .is_none_or(|v| condition(v, &self.os, true))
                    && p.os_name
                        .as_ref()
                        .is_none_or(|v| condition(v, &self.os, false))
                    && p.arch
                        .as_ref()
                        .is_none_or(|v| condition(v, &self.arch, false))
                    && p.jdk.as_ref().is_none_or(|v| jdk_condition(v, &self.jdk))
            })
            .cloned()
            .collect();
        if active.is_empty() {
            active = raw
                .profiles
                .iter()
                .filter(|p| p.active_by_default)
                .cloned()
                .collect();
        }
        let mut props = parent
            .as_ref()
            .map(|p| p.property_templates.clone())
            .unwrap_or_default();
        props.extend(raw.properties);
        for p in &active {
            props.extend(p.properties.clone());
        }
        let property_templates = props.clone();
        if let Some(dir) = dir {
            let basedir = dir.to_string_lossy().into_owned();
            props.insert("project.basedir".into(), basedir.clone());
            props.insert("pom.basedir".into(), basedir.clone());
            props.insert("basedir".into(), basedir);
        }
        if let Some(home) = std::env::var_os("HOME") {
            props
                .entry("user.home".into())
                .or_insert_with(|| home.to_string_lossy().into_owned());
        }
        let os = match self.os.as_str() {
            "macos" | "darwin" => "osx",
            "windows" => "windows",
            "linux" => "linux",
            other => other,
        };
        let arch = match self.arch.as_str() {
            "x86_64" | "amd64" => "x86_64",
            "x86" | "i686" => "x86_32",
            "aarch64" | "arm64" => "aarch_64",
            other => other,
        };
        props
            .entry("os.detected.name".into())
            .or_insert_with(|| os.into());
        props
            .entry("os.detected.arch".into())
            .or_insert_with(|| arch.into());
        props
            .entry("os.detected.classifier".into())
            .or_insert_with(|| format!("{os}-{arch}"));
        let group = raw
            .group
            .or_else(|| parent.as_ref().map(|p| p.group.clone()))
            .unwrap_or_default();
        let version = raw
            .version
            .or_else(|| parent.as_ref().map(|p| p.version.clone()))
            .unwrap_or_default();
        for (k, v) in [
            ("groupId", &group),
            ("artifactId", &raw.artifact),
            ("version", &version),
        ] {
            props.insert(format!("project.{k}"), v.clone());
            props.insert(format!("pom.{k}"), v.clone());
        }
        if let Some(p) = &raw.parent {
            props.insert("project.parent.version".into(), p.version.clone());
            props.insert("pom.parent.version".into(), p.version.clone());
        }
        let keys: Vec<String> = props.keys().cloned().collect();
        for k in keys {
            if let Some(v) = props.get(&k) {
                let v = interpolate(v, &props)?;
                props.insert(k, v);
            }
        }
        let group = interpolate(&group, &props)?;
        let artifact = interpolate(&raw.artifact, &props)?;
        let version = interpolate(&version, &props)?;
        let mut conditional_profiles = parent
            .as_ref()
            .map_or_else(BTreeSet::new, |p| p.conditional_profiles.clone());
        let mut managed_conditional_profiles = parent
            .as_ref()
            .map_or_else(BTreeSet::new, |p| p.managed_conditional_profiles.clone());
        for profile in &raw.profiles {
            if profile.os_family.is_some()
                || profile.os_name.is_some()
                || profile.arch.is_some()
                || profile.jdk.is_some()
            {
                let owner = || (format!("{group}:{artifact}:{version}"), profile.id.clone());
                if !profile.dependencies.is_empty() || !profile.dependency_management.is_empty() {
                    conditional_profiles.insert(owner());
                }
                if !profile.dependency_management.is_empty() {
                    managed_conditional_profiles.insert(owner());
                }
            }
        }
        for p in active {
            raw.dependencies.extend(p.dependencies);
            raw.dependency_management.extend(p.dependency_management);
        }
        for d in raw
            .dependencies
            .iter_mut()
            .chain(raw.dependency_management.iter_mut())
        {
            interp_dep(d, &props)?;
        }
        let mut management = Vec::new();
        let mut imports = Vec::new();
        for d in raw.dependency_management {
            if d.scope.as_deref() == Some("import") && d.kind.as_deref() == Some("pom") {
                imports.push(d);
            } else {
                merge_deps(&mut management, vec![d]);
            }
        }
        for d in imports {
            let c = ArtifactCoord {
                group: d.group,
                artifact: d.artifact,
                version: d
                    .version
                    .ok_or_else(|| MavenError::Invalid("BOM import has no version".into()))?,
            };
            let b = self.resolve_coord(&c, seen)?;
            conditional_profiles.extend(b.managed_conditional_profiles.iter().cloned());
            managed_conditional_profiles.extend(b.managed_conditional_profiles);
            merge_deps(&mut management, b.dependency_management);
        }
        if let Some(p) = &parent {
            merge_deps(&mut management, p.dependency_management.clone());
            merge_deps(&mut raw.dependencies, p.dependencies.clone());
        }
        for d in &mut raw.dependencies {
            if let Some(m) = management
                .iter()
                .find(|m| m.management_key() == d.management_key())
            {
                if d.version.is_none() {
                    d.version.clone_from(&m.version);
                }
                if d.scope.is_none() {
                    d.scope.clone_from(&m.scope);
                }
                if d.exclusions.is_empty() {
                    d.exclusions.clone_from(&m.exclusions);
                }
            }
        }
        let relocation = raw.relocation.map(|r| ArtifactCoord {
            group: if r.group.is_empty() {
                group.clone()
            } else {
                r.group
            },
            artifact: if r.artifact.is_empty() {
                artifact.clone()
            } else {
                r.artifact
            },
            version: if r.version.is_empty() {
                version.clone()
            } else {
                r.version
            },
        });
        let mut build = raw.build;
        if let Some(parent_build) = parent.as_ref().map(|p| &p.build_template) {
            if build.source_directory.is_none() {
                build
                    .source_directory
                    .clone_from(&parent_build.source_directory);
            }
            if build.test_source_directory.is_none() {
                build
                    .test_source_directory
                    .clone_from(&parent_build.test_source_directory);
            }
            if build.resources.is_empty() {
                build.resources.clone_from(&parent_build.resources);
            }
            if build.test_resources.is_empty() {
                build
                    .test_resources
                    .clone_from(&parent_build.test_resources);
            }
            for plugin in &parent_build.plugins {
                if let Some(child) = build
                    .plugins
                    .iter_mut()
                    .find(|x| x.group == plugin.group && x.artifact == plugin.artifact)
                {
                    if child.version.is_none() {
                        child.version.clone_from(&plugin.version);
                    }
                    for (k, v) in &plugin.configuration {
                        child
                            .configuration
                            .entry(k.clone())
                            .or_insert_with(|| v.clone());
                    }
                } else {
                    build.plugins.push(plugin.clone());
                }
            }
        }
        let build_template = build.clone();
        for v in [
            &mut build.source_directory,
            &mut build.test_source_directory,
        ]
        .into_iter()
        .flatten()
        {
            *v = interpolate(v, &props)?;
        }
        for resource in build.resources.iter_mut().chain(&mut build.test_resources) {
            resource.directory = interpolate(&resource.directory, &props)?;
        }
        for plugin in &mut build.plugins {
            for value in plugin.configuration.values_mut() {
                *value = interpolate(value, &props)?;
            }
        }
        Ok(EffectivePom {
            group,
            artifact,
            version,
            packaging: raw.packaging.unwrap_or_else(|| "jar".into()),
            dependencies: raw.dependencies,
            dependency_management: management,
            relocation,
            properties: props,
            property_templates,
            build_template,
            build,
            modules: raw.modules,
            conditional_profiles,
            managed_conditional_profiles,
        })
    }
}
fn condition(pattern: &str, value: &str, family: bool) -> bool {
    if let Some(p) = pattern.strip_prefix('!') {
        return !condition(p, value, family);
    }
    let normalize = |v: &str| match v.to_ascii_lowercase().as_str() {
        "amd64" | "x86_64" => "x86_64".to_owned(),
        "arm64" | "aarch64" => "aarch64".to_owned(),
        "mac os x" | "macos" | "darwin" => "macos".to_owned(),
        other => other.to_owned(),
    };
    normalize(value) == normalize(pattern)
        || (family && pattern.eq_ignore_ascii_case("unix") && value != "windows")
        || (family && pattern.eq_ignore_ascii_case("mac") && value == "macos")
}
fn host_jdk_version() -> String {
    std::env::var("JAVA_VERSION").unwrap_or_else(|_| {
        std::env::var_os("JAVA_HOME")
            .and_then(|home| fs::read_to_string(Path::new(&home).join("release")).ok())
            .and_then(|release| {
                release.lines().find_map(|line| {
                    line.strip_prefix("JAVA_VERSION=")
                        .map(|value| value.trim_matches('"').to_owned())
                })
            })
            .unwrap_or_default()
    })
}

fn jdk_condition(pattern: &str, value: &str) -> bool {
    if let Some(p) = pattern.strip_prefix('!') {
        return !jdk_condition(p, value);
    }
    if pattern.starts_with('[') || pattern.starts_with('(') {
        return pattern
            .parse::<crate::VersionConstraint>()
            .ok()
            .zip(value.parse::<crate::MavenVersion>().ok())
            .is_some_and(|(range, v)| range.contains(&v));
    }
    value.starts_with(pattern)
}

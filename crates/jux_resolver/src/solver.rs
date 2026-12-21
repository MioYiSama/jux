use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet, VecDeque};

use jux_base::{ReleaseTarget, Sha256Digest};
use jux_cache::{CasStore, JuxDirs};
use jux_manifest::{
    LoadedWorkspace, LockArtifact, LockModule, LockPackage, Lockfile, ResolutionProfile,
};
use jux_maven::{
    ArtifactCoord, ArtifactFileSpec, EffectivePomResolver, ExclusionPattern, GroupArtifact,
    MavenVersion, Repository, RepositoryClient, VersionConstraint,
};

use crate::sources::{
    cached_sources, has_fresh_source_absence, record_source_absence, record_source_association,
};
use crate::{ResolveError, ResolvedEntry, ResolvedGraph};

/// A dependency declared by a workspace module.
#[derive(Debug, Clone)]
pub enum Dependency {
    /// A repository dependency.
    External(jux_maven::Dependency),
    /// Another workspace module.
    Module {
        /// Referenced module identifier.
        module_id: String,
        /// Maven scope for this edge.
        scope: String,
        /// Omit this edge when its declaring module is transitive.
        optional: bool,
        /// Exclusions inherited by all paths through this module.
        exclusions: Vec<ExclusionPattern>,
    },
}

/// Ordered declarations and management constraints for one module.
#[derive(Debug, Clone, Default)]
pub struct ModuleRequest {
    /// Workspace identifier.
    pub id: String,
    /// Dependencies in declaration order.
    pub dependencies: Vec<Dependency>,
    /// Independent annotation-processor dependencies.
    pub processors: Vec<Dependency>,
    /// Dependency-management overrides from imported BOMs.
    pub management: Vec<jux_maven::Dependency>,
    /// Direct dependencies exported by workspace modules, keyed by module ID.
    pub module_exports: BTreeMap<String, Vec<Dependency>>,
    /// Java release target used to filter Gradle JVM variants.
    pub target_release: Option<u16>,
}

/// Resolved paths and the corresponding lockfile records.
#[derive(Debug, Clone)]
pub struct Resolution {
    /// Ordered role paths.
    pub graph: ResolvedGraph,
    /// External package records.
    pub packages: Vec<LockPackage>,
    /// Ordered module record.
    pub module: LockModule,
}

#[derive(Clone, Copy)]
enum Role {
    Compile,
    Runtime,
    TestCompile,
    TestRuntime,
    Processor,
}

#[derive(Clone, Copy)]
struct RoleConfig<'a> {
    profile: ResolutionProfile,
    management: &'a [jux_maven::Dependency],
    exports: &'a BTreeMap<String, Vec<Dependency>>,
    target_release: Option<u16>,
}

fn visible(profile: ResolutionProfile, role: Role, scope: &str) -> bool {
    if profile == ResolutionProfile::MavenCompat
        && matches!(role, Role::TestCompile | Role::TestRuntime)
    {
        return matches!(
            scope,
            "compile" | "provided" | "runtime" | "test" | "system"
        );
    }
    match role {
        Role::Compile => matches!(scope, "compile" | "provided" | "system"),
        Role::Runtime | Role::Processor => matches!(scope, "compile" | "runtime"),
        Role::TestCompile => matches!(scope, "compile" | "provided" | "system" | "test"),
        Role::TestRuntime => matches!(scope, "compile" | "runtime" | "test"),
    }
}

fn transitive_scope(parent: &str, child: &str) -> Option<&'static str> {
    match (parent, child) {
        ("compile", "compile") => Some("compile"),
        ("compile", "runtime") | ("runtime", "compile" | "runtime") => Some("runtime"),
        ("provided", "compile" | "runtime") => Some("provided"),
        ("test", "compile" | "runtime") => Some("test"),
        _ => None,
    }
}

fn select_version(
    client: &RepositoryClient,
    dep: &jux_maven::Dependency,
) -> Result<String, ResolveError> {
    let requirement = dep.version.as_deref().ok_or_else(|| {
        ResolveError::Invalid(format!(
            "missing version for {}:{}",
            dep.group, dep.artifact
        ))
    })?;
    if !requirement.starts_with(['[', '(', '^', '~']) {
        return Ok(requirement.to_owned());
    }
    let constraint: VersionConstraint = requirement.parse()?;
    let ga = GroupArtifact {
        group: dep.group.clone(),
        artifact: dep.artifact.clone(),
    };
    let mut versions = client
        .versions(&ga)?
        .into_iter()
        .map(|v| v.parse::<MavenVersion>())
        .collect::<Result<Vec<_>, _>>()?;
    versions.sort();
    versions
        .into_iter()
        .rev()
        .find(|v| constraint.contains(v))
        .map(|v| v.to_string())
        .ok_or_else(|| ResolveError::Invalid(format!("no version of {ga} satisfies {requirement}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GradleVersionMode {
    Strict,
    Required,
}

#[derive(Clone)]
pub(crate) struct GradleEdge {
    pub(crate) dependency: jux_maven::Dependency,
    pub(crate) mode: GradleVersionMode,
}

pub(crate) struct GradleVariant {
    coordinate: ArtifactCoord,
    files: Vec<jux_maven::GradleFile>,
    pub(crate) dependencies: Vec<GradleEdge>,
    pub(crate) constraints: Vec<GradleEdge>,
    pub(crate) capabilities: Vec<jux_maven::GradleCapability>,
}

fn gradle_attribute<'a>(variant: &'a jux_maven::GradleVariant, key: &str) -> Option<&'a str> {
    variant.attributes.get(key).and_then(|value| value.as_str())
}

fn gradle_jvm_version(variant: &jux_maven::GradleVariant) -> Option<u16> {
    let value = variant.attributes.get("org.gradle.jvm.version")?;
    value
        .as_u64()
        .and_then(|number| u16::try_from(number).ok())
        .or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<u16>().ok())
        })
}

/// Selects the standard JVM library variant matching the requested usage and target release.
fn select_gradle_variant(
    module: jux_maven::GradleModule,
    coord: &ArtifactCoord,
    compile: bool,
    target_release: Option<u16>,
) -> Option<jux_maven::GradleVariant> {
    let usage = if compile { "java-api" } else { "java-runtime" };
    module
        .variants
        .into_iter()
        .enumerate()
        .filter_map(|(index, variant)| {
            if gradle_attribute(&variant, "org.gradle.usage") != Some(usage) {
                return None;
            }
            if !matches!(
                gradle_attribute(&variant, "org.gradle.category"),
                None | Some("library")
            ) {
                return None;
            }
            if !matches!(
                gradle_attribute(&variant, "org.gradle.libraryelements"),
                None | Some("jar")
            ) {
                return None;
            }
            if !matches!(
                gradle_attribute(&variant, "org.gradle.jvm.environment"),
                None | Some("standard-jvm")
            ) {
                return None;
            }
            let jvm_version = gradle_jvm_version(&variant);
            if let (Some(max), Some(version)) = (target_release, jvm_version)
                && version > max
            {
                return None;
            }
            let has_default_capability = variant.capabilities.is_empty()
                || variant.capabilities.iter().any(|capability| {
                    capability.group == coord.group && capability.name == coord.artifact
                });
            let is_standard_jvm =
                gradle_attribute(&variant, "org.gradle.jvm.environment") == Some("standard-jvm");
            let version_score = match target_release {
                Some(_) => i32::from(jvm_version.unwrap_or(0)),
                None => -i32::from(jvm_version.unwrap_or(0)),
            };
            Some((
                (
                    has_default_capability,
                    is_standard_jvm,
                    version_score,
                    Reverse(index),
                ),
                variant,
            ))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, variant)| variant)
}

pub(crate) fn gradle_variant(
    client: &RepositoryClient,
    coord: &ArtifactCoord,
    compile: bool,
    target_release: Option<u16>,
) -> Result<Option<GradleVariant>, jux_maven::MavenError> {
    let mut current = coord.clone();
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(current.to_string()) {
            return Err(jux_maven::MavenError::Invalid(format!(
                "Gradle metadata redirect cycle at {current}"
            )));
        }
        let Some(module) = client.gradle_module(&current)? else {
            return Ok(None);
        };
        let Some(variant) = select_gradle_variant(module, &current, compile, target_release) else {
            return Ok(None);
        };
        if let Some(redirect) = variant.available_at {
            current = ArtifactCoord {
                group: redirect.group,
                artifact: redirect.module,
                version: redirect.version,
            };
            continue;
        }
        let convert = |d: jux_maven::GradleDependency| {
            let mode = if d.version.as_ref().is_some_and(|v| v.strictly.is_some()) {
                GradleVersionMode::Strict
            } else {
                GradleVersionMode::Required
            };
            GradleEdge {
                dependency: jux_maven::Dependency {
                    group: d.group,
                    artifact: d.module,
                    version: d
                        .version
                        .and_then(|v| v.strictly.or(v.requires).or(v.prefers)),
                    scope: None,
                    kind: None,
                    classifier: None,
                    optional: false,
                    exclusions: d.excludes,
                    system_path: None,
                },
                mode,
            }
        };
        let dependencies = variant.dependencies.into_iter().map(convert).collect();
        let constraints = variant
            .dependency_constraints
            .into_iter()
            .map(convert)
            .collect();
        return Ok(Some(GradleVariant {
            coordinate: current,
            files: variant.files,
            dependencies,
            constraints,
            capabilities: variant.capabilities,
        }));
    }
}

pub(crate) fn artifact_key(
    group: &str,
    artifact: &str,
    kind: Option<&str>,
    classifier: Option<&str>,
) -> String {
    format!(
        "{group}:{artifact}:{}:{}",
        kind.unwrap_or("jar"),
        classifier.unwrap_or("")
    )
}

pub(crate) fn extend_exclusions(
    mut inherited: Vec<ExclusionPattern>,
    added: Vec<ExclusionPattern>,
) -> Vec<ExclusionPattern> {
    if !added.is_empty() {
        inherited.extend(added);
        inherited.sort_unstable();
        inherited.dedup();
    }
    inherited
}

#[derive(Clone)]
struct Pending {
    dep: Dependency,
    exclusions: Vec<ExclusionPattern>,
    scope: String,
    depth: usize,
    order: Vec<usize>,
}

#[expect(
    clippy::too_many_lines,
    reason = "resolution maintains shared traversal state across dependency kinds"
)]
fn role_graph(
    poms: &EffectivePomResolver<'_>,
    config: RoleConfig<'_>,
    roots: &[Dependency],
    role: Role,
    packages: &mut BTreeMap<String, LockPackage>,
) -> Result<(Vec<ResolvedEntry>, Vec<String>), ResolveError> {
    let profile = config.profile;
    let management = config.management;
    let exports = config.exports;
    let target_release = config.target_release;
    let client = poms.repository();
    let selected = if matches!(profile, ResolutionProfile::PubGrub) {
        let mut selected_roots: Vec<_> = roots
            .iter()
            .filter(|dep| {
                let scope = match dep {
                    Dependency::External(d) => d.scope.as_deref().unwrap_or("compile"),
                    Dependency::Module { scope, .. } => scope,
                };
                visible(profile, role, scope)
            })
            .cloned()
            .collect();
        let mut pending: VecDeque<_> = selected_roots
            .iter()
            .filter_map(|dep| match dep {
                Dependency::Module {
                    module_id,
                    scope,
                    exclusions,
                    ..
                } => Some((module_id.clone(), scope.clone(), exclusions.clone())),
                Dependency::External(_) => None,
            })
            .collect();
        let mut visited = HashSet::new();
        while let Some((id, scope, exclusions)) = pending.pop_front() {
            if !visited.insert((id.clone(), scope.clone(), exclusions.clone())) {
                continue;
            }
            if let Some(children) = exports.get(id.strip_suffix("#test").unwrap_or(&id)) {
                for child in children {
                    let child_scope = match child {
                        Dependency::External(d)
                            if d.optional
                                || exclusions.iter().any(|e| e.matches(&d.group, &d.artifact)) =>
                        {
                            continue;
                        }
                        Dependency::External(d) => d.scope.as_deref().unwrap_or("compile"),
                        Dependency::Module { optional: true, .. } => continue,
                        Dependency::Module { module_id, .. }
                            if module_id.split_once(':').is_some_and(|(g, a)| {
                                exclusions.iter().any(|e| e.matches(g, a))
                            }) =>
                        {
                            continue;
                        }
                        Dependency::Module { scope, .. } => scope,
                    };
                    let Some(scope) = transitive_scope(&scope, child_scope)
                        .filter(|scope| visible(profile, role, scope))
                    else {
                        continue;
                    };
                    let mut child = child.clone();
                    match &mut child {
                        Dependency::External(d) => {
                            d.scope = Some(scope.into());
                            d.exclusions = extend_exclusions(
                                exclusions.clone(),
                                std::mem::take(&mut d.exclusions),
                            );
                        }
                        Dependency::Module {
                            module_id,
                            scope: child_scope,
                            exclusions: child_exclusions,
                            ..
                        } => {
                            *child_scope = scope.into();
                            *child_exclusions = extend_exclusions(
                                exclusions.clone(),
                                std::mem::take(child_exclusions),
                            );
                            pending.push_back((
                                module_id.clone(),
                                child_scope.clone(),
                                child_exclusions.clone(),
                            ));
                        }
                    }
                    selected_roots.push(child);
                }
            }
        }
        crate::pubgrub_solver::solve(
            poms,
            &selected_roots,
            management,
            matches!(role, Role::Compile | Role::TestCompile),
            target_release,
        )?
    } else {
        BTreeMap::new()
    };
    let mut queue = VecDeque::new();
    for (index, dep) in roots.iter().enumerate() {
        let scope = match dep {
            Dependency::External(d) => d.scope.as_deref().unwrap_or("compile"),
            Dependency::Module { scope, .. } => scope,
        };
        if visible(profile, role, scope) {
            queue.push_back(Pending {
                dep: dep.clone(),
                exclusions: Vec::new(),
                scope: scope.to_owned(),
                depth: 0,
                order: vec![index],
            });
        }
    }
    let mut seen = HashSet::new();
    let mut expanded = HashSet::new();
    let mut resolved = BTreeMap::<String, String>::new();
    let mut edges = Vec::<(String, String)>::new();
    let mut entries = Vec::new();
    let mut references = Vec::new();
    let mut order = Vec::new();
    while let Some(pending) = queue.pop_front() {
        let mut dep = match pending.dep {
            Dependency::Module {
                module_id,
                scope: declared_scope,
                optional,
                exclusions,
            } => {
                if pending.depth > 0 && optional {
                    continue;
                }
                if let Some((group, artifact)) = module_id.split_once(':')
                    && pending
                        .exclusions
                        .iter()
                        .any(|e| e.matches(group, artifact))
                {
                    continue;
                }
                let scope = if pending.depth == 0 {
                    pending.scope.clone()
                } else {
                    match transitive_scope(&pending.scope, &declared_scope) {
                        Some(scope) => scope.to_owned(),
                        None => continue,
                    }
                };
                if !visible(profile, role, &scope) {
                    continue;
                }
                let key = format!("module:{module_id}");
                let first = seen.insert(key.clone());
                let inherited = extend_exclusions(pending.exclusions, exclusions);
                if profile == ResolutionProfile::MavenCompat {
                    if !first {
                        continue;
                    }
                } else if !expanded.insert((key.clone(), scope.clone(), inherited.clone())) {
                    continue;
                }
                if first {
                    order.push(pending.order.clone());
                    references.push(key);
                    entries.push(ResolvedEntry::ModuleOutput {
                        module_id: module_id.clone(),
                    });
                }
                if let Some(children) =
                    exports.get(module_id.strip_suffix("#test").unwrap_or(&module_id))
                {
                    for (index, child) in children.iter().enumerate() {
                        if matches!(child, Dependency::External(d) if d.optional)
                            || matches!(child, Dependency::Module { optional: true, .. })
                        {
                            continue;
                        }
                        queue.push_back(Pending {
                            dep: child.clone(),
                            exclusions: inherited.clone(),
                            scope: scope.clone(),
                            depth: pending.depth + 1,
                            order: {
                                let mut order = pending.order.clone();
                                order.push(index);
                                order
                            },
                        });
                    }
                }
                continue;
            }
            Dependency::External(dep) => dep,
        };
        if pending
            .exclusions
            .iter()
            .any(|e| e.matches(&dep.group, &dep.artifact))
        {
            continue;
        }
        if pending.depth > 0
            && let Some(over) = management
                .iter()
                .find(|m| m.management_key() == dep.management_key())
        {
            if over.version.is_some() {
                dep.version.clone_from(&over.version);
            }
            if over.scope.is_some() {
                dep.scope.clone_from(&over.scope);
            }
            if !over.exclusions.is_empty() {
                dep.exclusions.clone_from(&over.exclusions);
            }
        }
        let scope = if pending.depth == 0 {
            pending.scope.clone()
        } else {
            match transitive_scope(&pending.scope, dep.scope.as_deref().unwrap_or("compile")) {
                Some(scope) => scope.to_owned(),
                None => continue,
            }
        };
        if !visible(profile, role, &scope) {
            continue;
        }
        let key = artifact_key(
            &dep.group,
            &dep.artifact,
            dep.kind.as_deref(),
            dep.classifier.as_deref(),
        );
        let first = seen.insert(key.clone());
        let exclusions = extend_exclusions(pending.exclusions, std::mem::take(&mut dep.exclusions));
        if scope == "system" || profile == ResolutionProfile::MavenCompat {
            if !first {
                continue;
            }
        } else if !expanded.insert((key.clone(), scope.clone(), exclusions.clone())) {
            continue;
        }
        let version = selected
            .get(&key)
            .cloned()
            .map_or_else(|| select_version(client, &dep), Ok)?;
        let mut coord = ArtifactCoord {
            group: dep.group.clone(),
            artifact: dep.artifact.clone(),
            version,
        };
        if scope == "system" {
            let system_path = dep.system_path.as_deref().ok_or_else(|| {
                ResolveError::Invalid(format!("system dependency {coord} has no systemPath"))
            })?;
            let artifact = client.import_system_jar(std::path::Path::new(system_path))?;
            let id = coord.to_string();
            resolved.insert(key, id.clone());
            let reference = dep
                .classifier
                .as_ref()
                .map_or_else(|| format!("pkg:{id}"), |c| format!("pkg:{id}:{c}"));
            order.push(pending.order.clone());
            references.push(reference);
            entries.push(ResolvedEntry::ExternalJar {
                path: artifact.path,
                digest: artifact.sha256,
                logical_filename: artifact.logical_filename.clone(),
            });
            packages.entry(id.clone()).or_insert_with(|| LockPackage {
                id,
                group: coord.group,
                artifact: coord.artifact,
                version: coord.version,
                source: format!("system:{system_path}"),
                repository_id: None,
                artifacts: vec![LockArtifact {
                    ext: "jar".into(),
                    classifier: dep.classifier,
                    os: None,
                    arch: None,
                    sha256: artifact.sha256.to_string(),
                    size: artifact.size,
                    optional: dep.optional,
                    logical_filename: Some(artifact.logical_filename),
                    source: Some(format!("system:{system_path}")),
                    repository_id: None,
                    url: None,
                    coordinate: None,
                }],
                dependencies: Vec::new(),
            });
            continue;
        }
        let mut pom = poms.resolve(&coord)?;
        let mut relocations = HashSet::new();
        while let Some(relocation) = pom.relocation.clone() {
            if !relocations.insert(coord.to_string()) {
                return Err(ResolveError::Invalid(format!(
                    "relocation cycle at {coord}"
                )));
            }
            coord = relocation;
            pom = poms.resolve(&coord)?;
        }
        let id = coord.to_string();
        resolved.insert(key, id.clone());
        let extension = if dep.kind.as_deref() == Some("test-jar") {
            dep.classifier.get_or_insert_with(|| "tests".into());
            "jar".into()
        } else {
            dep.kind.clone().unwrap_or_else(|| "jar".into())
        };
        let variant = if matches!(profile, ResolutionProfile::PubGrub)
            && dep.classifier.is_none()
            && extension == "jar"
        {
            gradle_variant(
                client,
                &coord,
                matches!(role, Role::Compile | Role::TestCompile),
                target_release,
            )?
        } else {
            None
        };
        if first && extension != "pom" {
            let spec = ArtifactFileSpec {
                extension: extension.clone(),
                classifier: dep.classifier.clone(),
            };
            let files: Vec<_> = match &variant {
                Some(variant) if !variant.files.is_empty() => variant
                    .files
                    .iter()
                    .map(|file| {
                        client
                            .gradle_artifact(&variant.coordinate, file)
                            .map(|artifact| (artifact, Some((&variant.coordinate, file))))
                    })
                    .collect::<Result<_, _>>()?,
                _ => vec![(client.artifact(&coord, &spec)?, None)],
            };
            for (artifact, gradle_file) in files {
                let reference = crate::graph::artifact_reference(
                    &id,
                    dep.classifier.as_deref(),
                    &artifact.sha256.to_string(),
                    &extension,
                    &artifact.logical_filename,
                );
                order.push(pending.order.clone());
                references.push(reference);
                entries.push(ResolvedEntry::ExternalJar {
                    path: artifact.path,
                    digest: artifact.sha256,
                    logical_filename: artifact.logical_filename.clone(),
                });
                let package = packages.entry(id.clone()).or_insert_with(|| LockPackage {
                    id: id.clone(),
                    group: coord.group.clone(),
                    artifact: coord.artifact.clone(),
                    version: coord.version.clone(),
                    source: artifact.repository.clone(),
                    repository_id: Some(artifact.repository_id.clone()),
                    artifacts: Vec::new(),
                    dependencies: Vec::new(),
                });
                let sha256 = artifact.sha256.to_string();
                if !package.artifacts.iter().any(|a| {
                    a.ext == extension
                        && a.classifier == dep.classifier
                        && a.sha256 == sha256
                        && a.logical_filename.as_deref() == Some(&artifact.logical_filename)
                        && a.url.as_deref() == gradle_file.map(|(_, file)| file.url.as_str())
                        && a.coordinate.as_deref()
                            == gradle_file.map(|(target, _)| target.to_string()).as_deref()
                        && a.source.as_deref() == Some(&artifact.repository)
                        && a.repository_id.as_deref() == Some(&artifact.repository_id)
                }) {
                    package.artifacts.push(LockArtifact {
                        ext: extension.clone(),
                        classifier: dep.classifier.clone(),
                        os: None,
                        arch: None,
                        sha256,
                        size: artifact.size,
                        optional: dep.optional,
                        logical_filename: Some(artifact.logical_filename),
                        source: Some(artifact.repository),
                        repository_id: Some(artifact.repository_id),
                        url: gradle_file.map(|(_, file)| file.url.clone()),
                        coordinate: gradle_file.map(|(target, _)| target.to_string()),
                    });
                }
            }
        }
        let children = variant.map_or(pom.dependencies, |variant| {
            variant
                .dependencies
                .into_iter()
                .map(|edge| edge.dependency)
                .collect()
        });
        for (index, child) in children.into_iter().enumerate() {
            if child.optional
                || exclusions
                    .iter()
                    .any(|e| e.matches(&child.group, &child.artifact))
            {
                continue;
            }
            let child_key = artifact_key(
                &child.group,
                &child.artifact,
                child.kind.as_deref(),
                child.classifier.as_deref(),
            );
            edges.push((id.clone(), child_key));
            queue.push_back(Pending {
                dep: Dependency::External(child),
                exclusions: exclusions.clone(),
                scope: scope.clone(),
                depth: pending.depth + 1,
                order: {
                    let mut order = pending.order.clone();
                    order.push(index);
                    order
                },
            });
        }
    }
    for (parent, child) in edges {
        if let (Some(package), Some(id)) = (packages.get_mut(&parent), resolved.get(&child))
            && !package.dependencies.contains(id)
        {
            package.dependencies.push(id.clone());
        }
    }
    // Mediate conflicts breadth-first, then emit winning nodes in Maven's preorder.
    if matches!(profile, ResolutionProfile::MavenCompat) {
        let mut ordered: Vec<_> = order.into_iter().zip(entries).zip(references).collect();
        ordered.sort_by(|a, b| a.0.0.cmp(&b.0.0));
        let (entries, references) = ordered
            .into_iter()
            .map(|((_, entry), reference)| (entry, reference))
            .unzip();
        Ok((entries, references))
    } else {
        Ok((entries, references))
    }
}

/// Resolves all five ordered paths for a module.
///
/// # Errors
/// Returns repository, metadata, version conflict, or artifact errors.
pub fn resolve_module(
    client: &RepositoryClient,
    profile: ResolutionProfile,
    request: &ModuleRequest,
) -> Result<Resolution, ResolveError> {
    resolve_module_with_exports(
        &EffectivePomResolver::new(client),
        profile,
        request,
        &request.module_exports,
    )
}

fn resolve_module_with_exports(
    poms: &EffectivePomResolver<'_>,
    profile: ResolutionProfile,
    request: &ModuleRequest,
    exports: &BTreeMap<String, Vec<Dependency>>,
) -> Result<Resolution, ResolveError> {
    let mut packages = BTreeMap::new();
    let mut dependencies = request.dependencies.clone();
    let mut processors = request.processors.clone();
    for dependency in dependencies.iter_mut().chain(&mut processors) {
        if let Dependency::External(dep) = dependency
            && dep.version.is_none()
            && let Some(managed) = request
                .management
                .iter()
                .find(|m| m.management_key() == dep.management_key())
        {
            dep.version.clone_from(&managed.version);
        }
    }
    let config = RoleConfig {
        profile,
        management: &request.management,
        exports,
        target_release: request.target_release,
    };
    let (compile, lc) = role_graph(poms, config, &dependencies, Role::Compile, &mut packages)?;
    let (runtime, lr) = role_graph(poms, config, &dependencies, Role::Runtime, &mut packages)?;
    let (test_compile, ltc) = role_graph(
        poms,
        config,
        &dependencies,
        Role::TestCompile,
        &mut packages,
    )?;
    let (test_runtime, ltr) = role_graph(
        poms,
        config,
        &dependencies,
        Role::TestRuntime,
        &mut packages,
    )?;
    let (processor, lp) = role_graph(poms, config, &processors, Role::Processor, &mut packages)?;
    Ok(Resolution {
        graph: ResolvedGraph {
            compile,
            runtime,
            test_compile,
            test_runtime,
            processor,
        },
        packages: packages.into_values().collect(),
        module: LockModule {
            id: request.id.clone(),
            compile: lc,
            runtime: lr,
            test_compile: ltc,
            test_runtime: ltr,
            processor: lp,
        },
    })
}

/// Resolves an executable Maven coordinate and its runtime closure.
///
/// An omitted version selects the repository's release or the highest stable version.
///
/// # Errors
/// Returns an error for malformed coordinates, missing releases, or resolution failures.
pub fn resolve_execution(
    client: &RepositoryClient,
    profile: ResolutionProfile,
    coord: &str,
) -> Result<Vec<ResolvedEntry>, ResolveError> {
    let parts: Vec<_> = coord.split(':').collect();
    if !(parts.len() == 2 || parts.len() == 3) || parts.iter().any(|s| s.is_empty()) {
        return Err(ResolveError::Invalid(format!("invalid coordinate {coord}")));
    }
    let version = if parts.len() == 3 {
        parts[2].to_owned()
    } else {
        let ga = GroupArtifact {
            group: parts[0].into(),
            artifact: parts[1].into(),
        };
        if let Some(release) = client.latest_release(&ga)? {
            release
        } else {
            let mut versions = client
                .versions(&ga)?
                .into_iter()
                .filter(|v| {
                    let lower = v.to_ascii_lowercase();
                    ![
                        "snapshot",
                        "alpha",
                        "beta",
                        "milestone",
                        "preview",
                        "nightly",
                        "-rc",
                        ".rc",
                        "-ea",
                        ".ea",
                        "-dev",
                        ".dev",
                    ]
                    .iter()
                    .any(|qualifier| lower.contains(qualifier))
                })
                .map(|v| v.parse::<MavenVersion>())
                .collect::<Result<Vec<_>, _>>()?;
            versions.sort();
            versions
                .pop()
                .ok_or_else(|| ResolveError::Invalid(format!("no release for {ga}")))?
                .to_string()
        }
    };
    let dep = jux_maven::Dependency {
        group: parts[0].into(),
        artifact: parts[1].into(),
        version: Some(version),
        scope: None,
        kind: None,
        classifier: None,
        optional: false,
        exclusions: Vec::new(),
        system_path: None,
    };
    let exports = BTreeMap::new();
    let config = RoleConfig {
        profile,
        management: &[],
        exports: &exports,
        target_release: None,
    };
    let (runtime, _) = role_graph(
        &EffectivePomResolver::new(client),
        config,
        &[Dependency::External(dep)],
        Role::Runtime,
        &mut BTreeMap::new(),
    )?;
    Ok(runtime)
}

/// Resolves every workspace module and builds a deterministic lockfile.
///
/// # Errors
/// Returns invalid-manifest, repository, resolution, or artifact errors.
pub fn resolve_workspace(
    workspace: &LoadedWorkspace,
    dirs: &JuxDirs,
) -> Result<Lockfile, ResolveError> {
    resolve_workspace_with_mode(workspace, dirs, false)
}

/// Resolves a workspace using cached metadata and artifacts without network access.
///
/// # Errors
/// Returns an error if required metadata or artifacts are not cached.
pub fn resolve_workspace_offline(
    workspace: &LoadedWorkspace,
    dirs: &JuxDirs,
) -> Result<Lockfile, ResolveError> {
    resolve_workspace_with_mode(workspace, dirs, true)
}

/// Returns the ordered repositories configured by a workspace, after adding
/// the implicit Maven Central repository when required.
#[must_use]
pub fn configured_repositories(workspace: &LoadedWorkspace) -> Vec<Repository> {
    let mut repositories: Vec<Repository> = workspace
        .manifest
        .repositories
        .iter()
        .map(|r| Repository {
            id: r.id.clone(),
            url: r.url.clone(),
            releases: r.releases,
            snapshots: r.snapshots,
        })
        .collect();
    for module in &workspace.modules {
        for r in &module.manifest.repositories {
            if !repositories.iter().any(|old| old.id == r.id) {
                repositories.push(Repository {
                    id: r.id.clone(),
                    url: r.url.clone(),
                    releases: r.releases,
                    snapshots: r.snapshots,
                });
            }
        }
    }
    let profile = workspace
        .manifest
        .workspace
        .as_ref()
        .map_or(ResolutionProfile::PubGrub, |w| w.resolver);
    // Maven inherits Central from the super POM unless its ID is overridden.
    if repositories.is_empty()
        || profile == ResolutionProfile::MavenCompat
            && !repositories.iter().any(|repo| repo.id == "central")
    {
        repositories.push(Repository {
            id: "central".into(),
            url: "https://repo.maven.apache.org/maven2".into(),
            releases: true,
            snapshots: false,
        });
    }
    repositories
}

fn resolve_workspace_with_mode(
    workspace: &LoadedWorkspace,
    dirs: &JuxDirs,
    offline: bool,
) -> Result<Lockfile, ResolveError> {
    let _span = jux_base::trace::span_with_arg("resolve", "resolve_workspace", || {
        format!("offline={offline}")
    });
    let repositories = configured_repositories(workspace);
    let profile = workspace
        .manifest
        .workspace
        .as_ref()
        .map_or(ResolutionProfile::PubGrub, |w| w.resolver);
    let client = RepositoryClient::new(repositories, dirs.cache_dir().to_path_buf())?;
    let client = if offline { client.offline() } else { client };
    let poms = EffectivePomResolver::new(&client).with_platform(TARGETS[0].0, TARGETS[0].1);
    let baseline = lock_target(workspace, &poms, profile)?;
    if !poms.platform_sensitive() {
        return Ok(baseline);
    }
    let mut locks = Vec::with_capacity(TARGETS.len());
    locks.push(baseline);
    for &(os, arch) in &TARGETS[1..] {
        let poms = EffectivePomResolver::new(&client).with_platform(os, arch);
        locks.push(lock_target(workspace, &poms, profile).map_err(|error| {
            ResolveError::Invalid(format!("resolving the {os}/{arch} lock: {error}"))
        })?);
    }
    Ok(merge_targets(locks))
}

const TARGETS: &[(&str, &str)] = &[
    ("linux", "x86_64"),
    ("linux", "aarch64"),
    ("macos", "x86_64"),
    ("macos", "aarch64"),
    ("windows", "x86_64"),
    ("windows", "aarch64"),
];

#[expect(
    clippy::too_many_lines,
    reason = "workspace request construction and lock assembly share context"
)]
fn lock_target(
    workspace: &LoadedWorkspace,
    poms: &EffectivePomResolver<'_>,
    profile: ResolutionProfile,
) -> Result<Lockfile, ResolveError> {
    let client = poms.repository();
    let mut requests = BTreeMap::new();
    for module in &workspace.modules {
        let mut request = ModuleRequest {
            id: module.id.clone(),
            target_release: module
                .manifest
                .compile
                .release
                .as_deref()
                .or(module.manifest.compile.target.as_deref())
                .and_then(|value| value.parse::<ReleaseTarget>().ok())
                .map(ReleaseTarget::feature),
            ..ModuleRequest::default()
        };
        macro_rules! add_section {
            ($section:expr, $scope:expr, $target:expr) => {
                for (name, dependency) in $section {
                    if let Some(path) = &dependency.path {
                        let target = std::fs::canonicalize(module.root.join(path))?;
                        let other = workspace
                            .modules
                            .iter()
                            .find(|m| std::fs::canonicalize(&m.root).ok().as_ref() == Some(&target))
                            .ok_or_else(|| {
                                ResolveError::Invalid(format!(
                                    "unknown workspace dependency {path}"
                                ))
                            })?;
                        let exclusions = dependency
                            .exclusions
                            .iter()
                            .map(|value| {
                                let ga: GroupArtifact = value.parse()?;
                                Ok(ExclusionPattern {
                                    group: ga.group,
                                    artifact: ga.artifact,
                                })
                            })
                            .collect::<Result<Vec<_>, jux_maven::MavenError>>()?;
                        $target.push(Dependency::Module {
                            module_id: if dependency.ext.as_deref() == Some("test-jar") {
                                format!("{}#test", other.id)
                            } else {
                                other.id.clone()
                            },
                            scope: $scope.into(),
                            optional: dependency.optional,
                            exclusions,
                        });
                    } else {
                        let ga: GroupArtifact = name.parse()?;
                        let exclusions = dependency
                            .exclusions
                            .iter()
                            .map(|value| {
                                let ga: GroupArtifact = value.parse()?;
                                Ok(ExclusionPattern {
                                    group: ga.group,
                                    artifact: ga.artifact,
                                })
                            })
                            .collect::<Result<Vec<_>, jux_maven::MavenError>>()?;
                        $target.push(Dependency::External(jux_maven::Dependency {
                            group: ga.group,
                            artifact: ga.artifact,
                            version: dependency.version.clone(),
                            scope: Some($scope.into()),
                            kind: dependency.ext.clone(),
                            classifier: dependency.classifier.clone(),
                            optional: dependency.optional,
                            exclusions,
                            system_path: None,
                        }));
                    }
                }
            };
        }
        add_section!(
            &module.manifest.dependencies,
            "compile",
            request.dependencies
        );
        add_section!(
            &module.manifest.provided_dependencies,
            "provided",
            request.dependencies
        );
        add_section!(
            &module.manifest.runtime_dependencies,
            "runtime",
            request.dependencies
        );
        add_section!(
            &module.manifest.test_dependencies,
            "test",
            request.dependencies
        );
        add_section!(
            &module.manifest.annotation_processors,
            "compile",
            request.processors
        );
        if let Some(shared) = &workspace.manifest.workspace {
            for (name, dependency) in &shared.dependencies {
                if dependency.path.is_some() {
                    continue;
                }
                let ga: GroupArtifact = name.parse()?;
                let exclusions = dependency
                    .exclusions
                    .iter()
                    .map(|value| {
                        let ga: GroupArtifact = value.parse()?;
                        Ok(ExclusionPattern {
                            group: ga.group,
                            artifact: ga.artifact,
                        })
                    })
                    .collect::<Result<Vec<_>, jux_maven::MavenError>>()?;
                request.management.push(jux_maven::Dependency {
                    group: ga.group,
                    artifact: ga.artifact,
                    version: dependency.version.clone(),
                    kind: dependency.ext.clone(),
                    classifier: dependency.classifier.clone(),
                    exclusions,
                    ..jux_maven::Dependency::default()
                });
            }
        }
        for (name, bom) in &module.manifest.boms {
            let ga: GroupArtifact = name.parse()?;
            let dep = jux_maven::Dependency {
                group: ga.group,
                artifact: ga.artifact,
                version: bom.version.clone(),
                ..jux_maven::Dependency::default()
            };
            let version = select_version(client, &dep)?;
            let coord = ArtifactCoord {
                group: dep.group,
                artifact: dep.artifact,
                version,
            };
            for managed in poms.resolve(&coord)?.dependency_management {
                if !request
                    .management
                    .iter()
                    .any(|old| old.management_key() == managed.management_key())
                {
                    request.management.push(managed);
                }
            }
        }
        requests.insert(module.id.clone(), request);
    }
    let mut packages = BTreeMap::<String, LockPackage>::new();
    let mut modules = Vec::new();
    let exports: BTreeMap<_, _> = requests
        .iter()
        .map(|(id, request)| (id.clone(), request.dependencies.clone()))
        .collect();
    for request in requests.values() {
        let resolution = resolve_module_with_exports(poms, profile, request, &exports)?;
        for package in resolution.packages {
            if let Some(existing) = packages.get_mut(&package.id) {
                for artifact in package.artifacts {
                    if !existing.artifacts.contains(&artifact) {
                        existing.artifacts.push(artifact);
                    }
                }
            } else {
                packages.insert(package.id.clone(), package);
            }
        }
        modules.push(resolution.module);
    }
    Ok(Lockfile {
        version: 1,
        resolver: profile,
        manifest_hash: format!("sha256:{}", workspace.manifest_hash()),
        package: packages.into_values().collect(),
        module: modules,
        platform: BTreeMap::new(),
    })
}

fn merge_targets(mut locks: Vec<Lockfile>) -> Lockfile {
    let mut baseline = locks.remove(0);
    let mut packages = BTreeMap::<String, (LockPackage, Vec<(LockArtifact, u8)>)>::new();
    let package_sets = std::iter::once(std::mem::take(&mut baseline.package)).chain(
        locks
            .into_iter()
            .zip(&TARGETS[1..])
            .map(|(lock, (os, arch))| {
                if lock.module != baseline.module {
                    baseline
                        .platform
                        .insert(format!("{os}-{arch}"), lock.module);
                }
                lock.package
            }),
    );
    for (index, package_set) in package_sets.enumerate() {
        for mut package in package_set {
            let artifacts = std::mem::take(&mut package.artifacts);
            let dependencies = std::mem::take(&mut package.dependencies);
            let (record, active) = packages
                .entry(package.id.clone())
                .or_insert_with(|| (package, Vec::new()));
            for dependency in dependencies {
                if !record.dependencies.contains(&dependency) {
                    record.dependencies.push(dependency);
                }
            }
            for artifact in artifacts {
                if let Some((_, targets)) = active.iter_mut().find(|(old, _)| old == &artifact) {
                    *targets |= 1 << index;
                } else {
                    active.push((artifact, 1 << index));
                }
            }
        }
    }
    let all = (1 << TARGETS.len()) - 1;
    for (mut package, active) in packages.into_values() {
        for (artifact, targets) in active {
            if targets == all {
                package.artifacts.push(artifact);
            } else {
                for (i, &(os, arch)) in TARGETS.iter().enumerate() {
                    if targets & (1 << i) != 0 {
                        package.artifacts.push(LockArtifact {
                            os: Some(os.into()),
                            arch: Some(arch.into()),
                            ..artifact.clone()
                        });
                    }
                }
            }
        }
        baseline.package.push(package);
    }
    baseline
}

/// Ensures all locked artifacts are verified in the content-addressed cache.
///
fn artifact_matches_platform(artifact: &jux_manifest::LockArtifact) -> bool {
    let os_matches = artifact
        .os
        .as_deref()
        .is_none_or(|os| os == std::env::consts::OS);
    let arch_matches = artifact
        .arch
        .as_deref()
        .is_none_or(|arch| arch == std::env::consts::ARCH);
    os_matches && arch_matches
}

fn ensure_trusted_source(
    client: Option<&RepositoryClient>,
    package_id: &str,
    repository_id: Option<&str>,
    source: &str,
) -> Result<(), ResolveError> {
    let Some(client) = client else {
        unreachable!("offline replay returned before the source check");
    };
    if client.is_trusted_source(repository_id, source) {
        Ok(())
    } else {
        Err(ResolveError::Invalid(format!(
            "locked artifact {package_id} points to repository source {source:?} that is not in the configured repositories; run `jux sync` to refresh jux.lock"
        )))
    }
}

fn locked_repository_client<'a>(
    clients: &'a mut BTreeMap<(String, Option<String>), RepositoryClient>,
    source: &str,
    repository_id: Option<&String>,
    cache_dir: &std::path::Path,
) -> Result<&'a RepositoryClient, ResolveError> {
    let key = (source.to_owned(), repository_id.cloned());
    if !clients.contains_key(&key) {
        let repo = Repository {
            id: repository_id.cloned().unwrap_or_else(|| "locked".into()),
            url: source.to_owned(),
            releases: true,
            snapshots: true,
        };
        clients.insert(
            key.clone(),
            RepositoryClient::new(vec![repo], cache_dir.to_path_buf())?,
        );
    }
    clients
        .get(&key)
        .ok_or_else(|| ResolveError::Invalid("missing repository client".into()))
}

/// Maximum simultaneous optional sources downloads during locked artifact restoration.
const MAX_SOURCE_DOWNLOAD_WORKERS: usize = 4;

struct LockedArtifactContext<'a> {
    cas: &'a CasStore,
    trusted: Option<&'a RepositoryClient>,
    clients: &'a mut BTreeMap<(String, Option<String>), RepositoryClient>,
    cache_dir: &'a std::path::Path,
    offline: bool,
}

impl LockedArtifactContext<'_> {
    fn ensure_binary(
        &mut self,
        package: &LockPackage,
        artifact: &LockArtifact,
        digest: Sha256Digest,
        source: &str,
        repository_id: Option<&String>,
    ) -> Result<(), ResolveError> {
        if self.cas.has_verified_jar(digest)? {
            return Ok(());
        }
        if let Some(path) = source.strip_prefix("system:") {
            let file = std::fs::File::open(path)?;
            self.cas.put_jar_reader(file, Some(digest))?;
            return Ok(());
        }
        if self.offline {
            return Err(ResolveError::Invalid(format!(
                "locked artifact {} is not in the verified cache",
                package.id
            )));
        }
        ensure_trusted_source(
            self.trusted,
            &package.id,
            repository_id.map(String::as_str),
            source,
        )?;
        let cache_dir = self.cache_dir;
        let client =
            locked_repository_client(&mut *self.clients, source, repository_id, cache_dir)?;
        let coord = ArtifactCoord {
            group: package.group.clone(),
            artifact: package.artifact.clone(),
            version: package.version.clone(),
        };
        let spec = ArtifactFileSpec {
            extension: artifact.ext.clone(),
            classifier: artifact.classifier.clone(),
        };
        let result = if let Some(url) = &artifact.url {
            let target: ArtifactCoord = artifact
                .coordinate
                .as_deref()
                .ok_or_else(|| {
                    ResolveError::Invalid(format!("missing Gradle target for {}", package.id))
                })?
                .parse()?;
            let file = jux_maven::GradleFile {
                name: artifact.logical_filename.clone().ok_or_else(|| {
                    ResolveError::Invalid(format!("missing Gradle filename for {}", package.id))
                })?,
                url: url.clone(),
                sha256: Some(digest.to_string()),
                size: Some(artifact.size),
            };
            client.gradle_artifact(&target, &file)?
        } else if let Some(filename) = &artifact.logical_filename {
            client.artifact_with_locked_filename(&coord, &spec, filename, digest)?
        } else {
            client.artifact_with_digest(&coord, &spec, digest)?
        };
        if result.sha256 != digest || result.size != artifact.size {
            return Err(ResolveError::Invalid(format!(
                "locked checksum or size mismatch for {}",
                package.id
            )));
        }
        Ok(())
    }
}

struct SourceTask {
    coordinate: ArtifactCoord,
    source: String,
    repository_id: Option<String>,
    binaries: Vec<Sha256Digest>,
}

fn sources_coordinate(package: &LockPackage, artifact: &LockArtifact) -> Option<ArtifactCoord> {
    match artifact.coordinate.as_deref() {
        Some(value) => value.parse().ok(),
        None => Some(ArtifactCoord {
            group: package.group.clone(),
            artifact: package.artifact.clone(),
            version: package.version.clone(),
        }),
    }
}

fn run_source_task(
    cas: &CasStore,
    clients: &mut BTreeMap<(String, Option<String>), RepositoryClient>,
    cache_dir: &std::path::Path,
    task: &SourceTask,
) {
    let Ok(client) = locked_repository_client(
        clients,
        &task.source,
        task.repository_id.as_ref(),
        cache_dir,
    ) else {
        return;
    };
    let spec = ArtifactFileSpec {
        extension: "jar".into(),
        classifier: Some("sources".into()),
    };
    match client.artifact_if_present(&task.coordinate, &spec) {
        Ok(Some(artifact)) => {
            for &binary in &task.binaries {
                let _ = record_source_association(cas, binary, artifact.sha256);
            }
        }
        Ok(None) => {
            for &binary in &task.binaries {
                let _ = record_source_absence(cas, binary);
            }
        }
        Err(_) => {}
    }
}

fn download_sources(
    cas: &CasStore,
    clients: &mut BTreeMap<(String, Option<String>), RepositoryClient>,
    cache_dir: &std::path::Path,
    source_tasks: BTreeMap<(String, Option<String>, ArtifactCoord), Vec<Sha256Digest>>,
) {
    if source_tasks.is_empty() {
        return;
    }
    let tasks: Vec<SourceTask> = source_tasks
        .into_iter()
        .map(
            |((source, repository_id, coordinate), binaries)| SourceTask {
                coordinate,
                source,
                repository_id,
                binaries,
            },
        )
        .collect();
    if tasks.len() == 1 {
        run_source_task(cas, clients, cache_dir, &tasks[0]);
        return;
    }
    let workers = tasks.len().min(MAX_SOURCE_DOWNLOAD_WORKERS);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut clients = BTreeMap::new();
                loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(task) = tasks.get(index) else {
                        break;
                    };
                    run_source_task(cas, &mut clients, cache_dir, task);
                }
            });
        }
    });
}

/// Offline mode never constructs a repository client or performs network requests.
///
/// Best-effort sources downloads are attempted for verified binary artifacts,
/// including cache hits, and never fail the operation.
///
/// # Errors
/// Returns an error if a binary artifact is unavailable, corrupt, or differs from the lock.
pub fn ensure_locked_artifacts(
    lock: &Lockfile,
    dirs: &JuxDirs,
    offline: bool,
    repositories: &[Repository],
) -> Result<(), ResolveError> {
    let _span = jux_base::trace::span("resolve", "ensure_locked_artifacts");
    let cas = CasStore::new(dirs.cas_dir());
    let trusted = (!offline)
        .then(|| RepositoryClient::new(repositories.to_vec(), dirs.cache_dir().to_path_buf()))
        .transpose()?;
    let mut clients = BTreeMap::new();
    let mut source_tasks: BTreeMap<(String, Option<String>, ArtifactCoord), Vec<Sha256Digest>> =
        BTreeMap::new();
    {
        let mut context = LockedArtifactContext {
            cas: &cas,
            trusted: trusted.as_ref(),
            clients: &mut clients,
            cache_dir: dirs.cache_dir(),
            offline,
        };
        for package in &lock.package {
            for artifact in &package.artifacts {
                if !artifact_matches_platform(artifact) {
                    continue;
                }
                let digest = artifact
                    .sha256
                    .strip_prefix("sha256:")
                    .unwrap_or(&artifact.sha256)
                    .parse()
                    .map_err(|e| ResolveError::Invalid(format!("invalid locked digest: {e}")))?;
                let source = artifact.source.as_deref().unwrap_or(&package.source);
                let repository_id = if artifact.source.is_some() {
                    artifact.repository_id.as_ref()
                } else {
                    artifact
                        .repository_id
                        .as_ref()
                        .or(package.repository_id.as_ref())
                };
                context.ensure_binary(package, artifact, digest, source, repository_id)?;
                if offline || source.starts_with("system:") {
                    continue;
                }
                if artifact.ext != "jar" || artifact.classifier.is_some() {
                    continue;
                }
                if cached_sources(&cas, digest).is_some() || has_fresh_source_absence(&cas, digest)
                {
                    continue;
                }
                let Some(trusted) = trusted.as_ref() else {
                    continue;
                };
                if !trusted.is_trusted_source(repository_id.map(String::as_str), source) {
                    continue;
                }
                let Some(coordinate) = sources_coordinate(package, artifact) else {
                    continue;
                };
                let binaries = source_tasks
                    .entry((source.to_owned(), repository_id.cloned(), coordinate))
                    .or_default();
                if !binaries.contains(&digest) {
                    binaries.push(digest);
                }
            }
        }
    }
    download_sources(&cas, &mut clients, dirs.cache_dir(), source_tasks);
    Ok(())
}

use crate::{Dependency, Manifest, ManifestError, Repository, ResolutionProfile, Workspace};
use indexmap::IndexMap;
use jux_base::{Sha256Digest, Sha256Hasher};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
};

/// A loaded project and its workspace membership.
#[derive(Debug, Clone)]
pub struct LoadedWorkspace {
    /// Absolute workspace root directory.
    pub root: PathBuf,
    /// Root manifest, whether or not it also declares a package.
    pub manifest: Manifest,
    /// Modules in deterministic declaration order.
    pub modules: Vec<WorkspaceModule>,
}
/// A package and its resolved workspace inheritance.
#[derive(Debug, Clone)]
pub struct WorkspaceModule {
    /// Unique `group:name` identifier, or the name without a group.
    pub id: String,
    /// Absolute package directory.
    pub root: PathBuf,
    /// Module manifest with inherited settings resolved.
    pub manifest: Manifest,
}
impl LoadedWorkspace {
    /// Construct a standalone workspace from an in-memory manifest and existing root directory.
    ///
    /// Relative source and dependency paths are interpreted against `root`.
    ///
    /// # Errors
    /// Returns an error if the root cannot be resolved, the package has no name,
    /// or a local path dependency does not identify this workspace's module.
    pub fn from_manifest(root: &Path, manifest: Manifest) -> Result<Self, ManifestError> {
        let root = fs::canonicalize(root).map_err(|e| ManifestError::new(root, e.to_string()))?;
        let package = manifest
            .package
            .as_ref()
            .ok_or_else(|| ManifestError::new(&root, "package: missing package"))?;
        let name = package
            .name
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ManifestError::new(&root, "package.name: missing module name"))?;
        let id = package
            .group
            .as_deref()
            .filter(|s| !s.is_empty())
            .map_or_else(|| name.to_owned(), |group| format!("{group}:{name}"));
        let module = WorkspaceModule {
            id,
            root: root.clone(),
            manifest: manifest.clone(),
        };
        let workspace = Self {
            root,
            manifest,
            modules: vec![module],
        };
        workspace.topological_order()?;
        Ok(workspace)
    }
    /// Discover and load a workspace or standalone project from a file or directory.
    ///
    /// # Errors
    /// Returns a path-qualified diagnostic for invalid manifests, missing members,
    /// inheritance failures, duplicate IDs, or dependency cycles.
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let (root, manifest) = discover_manifest(path)?;
        let mut dirs = Vec::new();
        if manifest.package.is_some() {
            dirs.push(root.clone());
        }
        if let Some(workspace) = &manifest.workspace {
            for pattern in &workspace.members {
                let mut matches = expand(&root, pattern)?;
                matches.sort();
                if matches.is_empty() {
                    return Err(ManifestError::new(
                        root.join("jux.toml"),
                        format!("workspace.members: no directories match {pattern:?}"),
                    ));
                }
                for dir in matches {
                    let relative = dir
                        .strip_prefix(&root)
                        .unwrap_or(&dir)
                        .to_string_lossy()
                        .replace('\\', "/");
                    if workspace.exclude.iter().any(|p| matches_path(p, &relative)) {
                        continue;
                    }
                    let canonical = fs::canonicalize(&dir)
                        .map_err(|e| ManifestError::new(&dir, e.to_string()))?;
                    if !canonical.starts_with(&root) {
                        return Err(ManifestError::new(
                            root.join("jux.toml"),
                            format!(
                                "workspace.members: {} points outside the workspace",
                                dir.display()
                            ),
                        ));
                    }
                    if !dirs.contains(&canonical) {
                        dirs.push(canonical);
                    }
                }
            }
        }
        let mut modules = Vec::new();
        let mut ids = HashSet::new();
        for dir in dirs {
            let mut member = if dir == root {
                manifest.clone()
            } else {
                Manifest::load(&dir.join("jux.toml"))?
            };
            if let Some(shared) = &manifest.workspace {
                inherit(&mut member, shared, &root, &dir)?;
            }
            let package = member.package.as_ref().ok_or_else(|| {
                ManifestError::new(
                    dir.join("jux.toml"),
                    "package: workspace member has no package",
                )
            })?;
            let name = package
                .name
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ManifestError::new(dir.join("jux.toml"), "package.name: missing module name")
                })?;
            let id = package
                .group
                .as_deref()
                .filter(|s| !s.is_empty())
                .map_or_else(|| name.to_owned(), |group| format!("{group}:{name}"));
            if !ids.insert(id.clone()) {
                return Err(ManifestError::new(
                    dir.join("jux.toml"),
                    format!("package.name: duplicate module ID {id}"),
                ));
            }
            modules.push(WorkspaceModule {
                id,
                root: dir,
                manifest: member,
            });
        }
        let result = Self {
            root,
            manifest,
            modules,
        };
        result.topological_order()?;
        Ok(result)
    }
    /// Return a stable SHA-256 over dependency-resolution inputs and relative member paths.
    pub fn manifest_hash(&self) -> Sha256Digest {
        let mut hasher = Sha256Hasher::new();
        feed_str(&mut hasher, "jux-manifest-canonical-v2");
        let workspace = self.manifest.workspace.as_ref();
        let profile = workspace.map_or(ResolutionProfile::PubGrub, |workspace| workspace.resolver);
        feed_str(
            &mut hasher,
            match profile {
                ResolutionProfile::PubGrub => "pubgrub",
                ResolutionProfile::MavenCompat => "maven-compat",
            },
        );
        feed_repositories(&mut hasher, &self.manifest.repositories);
        let empty = IndexMap::new();
        let shared = workspace.map_or(&empty, |workspace| &workspace.dependencies);
        feed_dependency_map(&mut hasher, "workspace-dependencies", shared);
        feed_count(&mut hasher, self.modules.len());
        for module in &self.modules {
            feed_module(&mut hasher, &self.root, module);
        }
        hasher.finalize()
    }
    /// Return modules in dependency-first topological order.
    ///
    /// # Errors
    /// Returns an error for a missing local module or dependency cycle.
    pub fn topological_order(&self) -> Result<Vec<usize>, ManifestError> {
        fn visit(
            i: usize,
            edges: &[Vec<usize>],
            modules: &[WorkspaceModule],
            state: &mut [u8],
            stack: &mut Vec<usize>,
            out: &mut Vec<usize>,
        ) -> Result<(), ManifestError> {
            if state[i] == 2 {
                return Ok(());
            }
            if state[i] == 1 {
                let start = stack.iter().position(|&v| v == i).unwrap_or(0);
                let cycle = stack[start..]
                    .iter()
                    .chain(std::iter::once(&i))
                    .map(|&v| modules[v].id.as_str())
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(ManifestError::new(
                    modules[i].root.join("jux.toml"),
                    format!("dependency cycle: {cycle}"),
                ));
            }
            state[i] = 1;
            stack.push(i);
            for &next in &edges[i] {
                visit(next, edges, modules, state, stack, out)?;
            }
            stack.pop();
            state[i] = 2;
            out.push(i);
            Ok(())
        }
        let by_root: HashMap<_, _> = self
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.root.as_path(), i))
            .collect();
        let mut edges = vec![Vec::new(); self.modules.len()];
        for (i, module) in self.modules.iter().enumerate() {
            for (_, dep) in module.dependencies() {
                if let Some(path) = &dep.path {
                    let target = module.root.join(path);
                    let target = fs::canonicalize(&target).map_err(|e| {
                        ManifestError::new(
                            module.root.join("jux.toml"),
                            format!("dependency path {path:?}: {e}"),
                        )
                    })?;
                    let Some(&index) = by_root.get(target.as_path()) else {
                        return Err(ManifestError::new(
                            module.root.join("jux.toml"),
                            format!("dependency path {path:?} is not a workspace member"),
                        ));
                    };
                    edges[i].push(index);
                }
            }
        }
        let mut state = vec![0; self.modules.len()];
        let mut out = Vec::new();
        let mut stack = Vec::new();
        for i in 0..self.modules.len() {
            visit(i, &edges, &self.modules, &mut state, &mut stack, &mut out)?;
        }
        Ok(out)
    }
}
fn feed_count(hasher: &mut Sha256Hasher, count: usize) {
    hasher.update(&(count as u64).to_le_bytes());
}
fn feed_bytes(hasher: &mut Sha256Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}
fn feed_str(hasher: &mut Sha256Hasher, value: &str) {
    feed_bytes(hasher, value.as_bytes());
}
fn feed_opt_str(hasher: &mut Sha256Hasher, value: Option<&str>) {
    match value {
        Some(value) => {
            hasher.update(&[1]);
            feed_str(hasher, value);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}
fn feed_bool(hasher: &mut Sha256Hasher, value: bool) {
    hasher.update(&[u8::from(value)]);
}
fn feed_repositories(hasher: &mut Sha256Hasher, repositories: &[Repository]) {
    feed_count(hasher, repositories.len());
    for repository in repositories {
        feed_str(hasher, &repository.id);
        feed_str(hasher, &repository.url);
        feed_bool(hasher, repository.releases);
        feed_bool(hasher, repository.snapshots);
    }
}
fn feed_dependency_map(
    hasher: &mut Sha256Hasher,
    label: &str,
    dependencies: &IndexMap<String, Dependency>,
) {
    feed_str(hasher, label);
    feed_count(hasher, dependencies.len());
    for (coordinate, dependency) in dependencies {
        feed_str(hasher, coordinate);
        feed_opt_str(hasher, dependency.version.as_deref());
        feed_opt_str(hasher, dependency.classifier.as_deref());
        feed_opt_str(hasher, dependency.ext.as_deref());
        feed_count(hasher, dependency.exclusions.len());
        for exclusion in &dependency.exclusions {
            feed_str(hasher, exclusion);
        }
        feed_bool(hasher, dependency.optional);
        feed_bool(hasher, dependency.workspace);
        feed_opt_str(hasher, dependency.path.as_deref());
    }
}
fn feed_module(hasher: &mut Sha256Hasher, workspace_root: &Path, module: &WorkspaceModule) {
    let relative = module
        .root
        .strip_prefix(workspace_root)
        .unwrap_or(&module.root);
    feed_str(hasher, &relative.to_string_lossy().replace('\\', "/"));
    feed_str(hasher, &module.id);
    let package = module.manifest.package.as_ref();
    feed_opt_str(hasher, package.and_then(|package| package.group.as_deref()));
    feed_opt_str(hasher, package.and_then(|package| package.name.as_deref()));
    feed_opt_str(
        hasher,
        package.and_then(|package| package.version.as_deref()),
    );
    feed_repositories(hasher, &module.manifest.repositories);
    feed_opt_str(hasher, module.manifest.compile.release.as_deref());
    feed_opt_str(hasher, module.manifest.compile.target.as_deref());
    feed_dependency_map(hasher, "dependencies", &module.manifest.dependencies);
    feed_dependency_map(
        hasher,
        "provided-dependencies",
        &module.manifest.provided_dependencies,
    );
    feed_dependency_map(
        hasher,
        "runtime-dependencies",
        &module.manifest.runtime_dependencies,
    );
    feed_dependency_map(
        hasher,
        "test-dependencies",
        &module.manifest.test_dependencies,
    );
    feed_dependency_map(
        hasher,
        "annotation-processors",
        &module.manifest.annotation_processors,
    );
    feed_dependency_map(hasher, "boms", &module.manifest.boms);
}
fn discover_manifest(path: &Path) -> Result<(PathBuf, Manifest), ManifestError> {
    let start = if path.is_file() {
        path.parent().unwrap_or(Path::new("."))
    } else {
        path
    };
    let start = fs::canonicalize(start).map_err(|e| ManifestError::new(start, e.to_string()))?;
    let mut standalone = None;
    for dir in start.ancestors() {
        let file = dir.join("jux.toml");
        if !file.is_file() {
            continue;
        }
        let manifest = Manifest::load(&file)?;
        if manifest.workspace.is_some() {
            return Ok((dir.to_path_buf(), manifest));
        }
        if standalone.is_none() && manifest.package.is_some() {
            standalone = Some((dir.to_path_buf(), manifest));
        }
    }
    standalone.ok_or_else(|| ManifestError::new(path, "no project or workspace manifest found"))
}

impl WorkspaceModule {
    /// Enumerate dependency sections in compile, provided, runtime, test, BOM, processor order.
    pub fn dependencies(&self) -> impl Iterator<Item = (&String, &Dependency)> {
        self.manifest
            .dependencies
            .iter()
            .chain(&self.manifest.provided_dependencies)
            .chain(&self.manifest.runtime_dependencies)
            .chain(&self.manifest.test_dependencies)
            .chain(&self.manifest.boms)
            .chain(&self.manifest.annotation_processors)
    }
}
fn inherit(
    manifest: &mut Manifest,
    shared: &Workspace,
    root: &Path,
    dir: &Path,
) -> Result<(), ManifestError> {
    if manifest.toolchain.as_ref().is_some_and(|t| t.workspace) {
        manifest.toolchain = Some(shared.toolchain.clone().ok_or_else(|| {
            ManifestError::new(
                dir.join("jux.toml"),
                "toolchain.workspace: workspace toolchain is missing",
            )
        })?);
    }
    for (map, base) in [
        (&mut manifest.dependencies, &shared.dependencies),
        (&mut manifest.provided_dependencies, &shared.dependencies),
        (&mut manifest.runtime_dependencies, &shared.dependencies),
        (&mut manifest.test_dependencies, &shared.dependencies),
        (&mut manifest.annotation_processors, &shared.dependencies),
        (&mut manifest.boms, &shared.boms),
    ] {
        for (key, dep) in map.iter_mut() {
            if !dep.workspace {
                continue;
            }
            let inherited = base.get(key).ok_or_else(|| {
                ManifestError::new(
                    dir.join("jux.toml"),
                    format!("{key}: workspace dependency not found"),
                )
            })?;
            let mut value = inherited.clone();
            if let Some(path) = &value.path {
                value.path = Some(
                    relative_path(dir, &root.join(path))
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
            if dep.version.is_some() {
                value.version.clone_from(&dep.version);
            }
            if dep.classifier.is_some() {
                value.classifier.clone_from(&dep.classifier);
            }
            if dep.ext.is_some() {
                value.ext.clone_from(&dep.ext);
            }
            if dep.path.is_some() {
                value.path.clone_from(&dep.path);
            }
            if dep.cache.is_some() {
                value.cache.clone_from(&dep.cache);
            }
            value.optional |= dep.optional;
            value.exclusions.extend(dep.exclusions.iter().cloned());
            value.extra_inputs.extend(dep.extra_inputs.iter().cloned());
            value.workspace = false;
            *dep = value;
        }
    }
    Ok(())
}
fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut result = PathBuf::new();
    for c in &from[common..] {
        if matches!(c, Component::Normal(_)) {
            result.push("..");
        }
    }
    for c in &to[common..] {
        result.push(c.as_os_str());
    }
    result
}
fn expand(root: &Path, pattern: &str) -> Result<Vec<PathBuf>, ManifestError> {
    if pattern.starts_with('/')
        || pattern.contains(['\\', ':'])
        || pattern.split('/').any(|part| part == "..")
    {
        return Err(ManifestError::new(
            root.join("jux.toml"),
            format!(
                "workspace.members: expected a relative pattern within the workspace, got {pattern:?}"
            ),
        ));
    }
    let mut candidates = vec![root.to_path_buf()];
    for segment in pattern.split('/').filter(|s| !s.is_empty() && *s != ".") {
        let mut next = Vec::new();
        for dir in candidates {
            if segment == "**" {
                descendants(&dir, &mut next)?;
            } else if segment.contains(['*', '?']) {
                let entries =
                    fs::read_dir(&dir).map_err(|e| ManifestError::new(&dir, e.to_string()))?;
                for entry in entries {
                    let entry = entry.map_err(|e| ManifestError::new(&dir, e.to_string()))?;
                    if entry.path().is_dir()
                        && wildcard(
                            segment.as_bytes(),
                            entry.file_name().to_string_lossy().as_bytes(),
                        )
                    {
                        next.push(entry.path());
                    }
                }
            } else {
                let path = dir.join(segment);
                if path.is_dir() {
                    next.push(path);
                }
            }
        }
        candidates = next;
    }
    Ok(candidates)
}
fn descendants(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ManifestError> {
    out.push(dir.to_path_buf());
    for entry in fs::read_dir(dir).map_err(|e| ManifestError::new(dir, e.to_string()))? {
        let entry = entry.map_err(|e| ManifestError::new(dir, e.to_string()))?;
        if entry
            .file_type()
            .map_err(|e| ManifestError::new(entry.path(), e.to_string()))?
            .is_dir()
        {
            descendants(&entry.path(), out)?;
        }
    }
    Ok(())
}
fn matches_path(pattern: &str, path: &str) -> bool {
    fn matches(pattern: &[&str], path: &[&str]) -> bool {
        match pattern.split_first() {
            None => path.is_empty(),
            Some((&"**", rest)) => (0..=path.len()).any(|i| matches(rest, &path[i..])),
            Some((segment, rest)) => {
                !path.is_empty()
                    && wildcard(segment.as_bytes(), path[0].as_bytes())
                    && matches(rest, &path[1..])
            }
        }
    }
    let pattern: Vec<_> = pattern.trim_matches('/').split('/').collect();
    let path: Vec<_> = path.trim_matches('/').split('/').collect();
    matches(&pattern, &path)
}
fn wildcard(mut pattern: &[u8], mut text: &[u8]) -> bool {
    let mut retry = None;
    while let Some((&byte, rest)) = text.split_first() {
        match pattern.split_first() {
            Some((&b'*', suffix)) => {
                pattern = suffix;
                retry = Some((suffix, text));
            }
            Some((&p, suffix)) if p == b'?' || p == byte => {
                pattern = suffix;
                text = rest;
            }
            _ => {
                let Some((suffix, Some((_, remaining)))) =
                    retry.map(|(suffix, tail): (&[u8], &[u8])| (suffix, tail.split_first()))
                else {
                    return false;
                };
                retry = Some((suffix, remaining));
                pattern = suffix;
                text = remaining;
            }
        }
    }
    pattern.iter().all(|byte| *byte == b'*')
}

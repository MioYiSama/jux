//! Deterministic dependency trees built from lockfile dependency edges.

use std::collections::btree_map::Entry as MapEntry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use jux_manifest::{
    Dependency, LoadedWorkspace, LockModule, LockPackage, Lockfile, Manifest, ResolutionProfile,
    WorkspaceModule,
};

use crate::{ResolveError, graph};

/// Dependency role selected for a locked dependency tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeScope {
    /// Main compilation path.
    Compile,
    /// Main execution path.
    Runtime,
    /// Test compilation path.
    TestCompile,
    /// Test execution path.
    TestRuntime,
    /// Isolated annotation processor path.
    Processor,
}

/// One node in a locked dependency tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyTreeNode {
    /// Stable package or workspace module identifier.
    pub label: String,
    /// True when an earlier occurrence already expanded this node's subtree.
    pub shared: bool,
    /// Ordered direct dependencies that remain in the selected scope.
    pub children: Vec<DependencyTreeNode>,
}

/// Builds one workspace module's dependency tree from a fresh lockfile.
///
/// Direct roots come from the module's manifests; children come from locked
/// package edges and workspace module manifests, filtered to the selected
/// scope's locked path entries.
///
/// # Errors
/// Returns an error when the module is missing from the workspace or lockfile,
/// or when a selected lock entry or package reference is invalid.
pub fn locked_dependency_tree(
    workspace: &LoadedWorkspace,
    lock: &Lockfile,
    module_id: &str,
    scope: TreeScope,
) -> Result<DependencyTreeNode, ResolveError> {
    let lock_module = lock
        .target_modules(std::env::consts::OS, std::env::consts::ARCH)
        .iter()
        .find(|module| module.id == module_id)
        .ok_or_else(|| {
            ResolveError::Invalid(format!("module {module_id} is not in the lockfile"))
        })?;
    let workspace_module = workspace
        .modules
        .iter()
        .find(|module| module.id == module_id)
        .ok_or_else(|| {
            ResolveError::Invalid(format!("module {module_id} is not in the workspace"))
        })?;
    Ok(TreeBuilder::new(workspace, lock, lock_module, scope)?.build(module_id, workspace_module))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum NodeKey {
    Module(String),
    Package {
        id: String,
        classifier: Option<String>,
    },
}

#[derive(Debug, Clone, Copy)]
enum EntryKind<'a> {
    Module,
    Package {
        package: &'a LockPackage,
        classifier: Option<&'a str>,
    },
}

struct Entry<'a> {
    key: NodeKey,
    label: String,
    kind: EntryKind<'a>,
}

struct ChildSpec {
    key: NodeKey,
    label: String,
    scope: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Compile,
    Provided,
    Runtime,
    Test,
    Processor,
}

struct TreeBuilder<'a> {
    workspace: &'a LoadedWorkspace,
    lock: &'a Lockfile,
    scope: TreeScope,
    entries: Vec<Entry<'a>>,
    package_by_id: BTreeMap<&'a str, &'a LockPackage>,
    package_entries: BTreeMap<&'a str, usize>,
    present_modules: BTreeSet<String>,
    module_roots: BTreeMap<PathBuf, &'a str>,
    displayed: BTreeSet<NodeKey>,
}

impl<'a> TreeBuilder<'a> {
    fn new(
        workspace: &'a LoadedWorkspace,
        lock: &'a Lockfile,
        module: &'a LockModule,
        scope: TreeScope,
    ) -> Result<Self, ResolveError> {
        let entries = parse_entries(lock, module_entries(module, scope))?;
        let package_by_id = lock
            .package
            .iter()
            .map(|package| (package.id.as_str(), package))
            .collect();
        let mut package_entries: BTreeMap<&'a str, usize> = BTreeMap::new();
        for (index, entry) in entries.iter().enumerate() {
            let EntryKind::Package {
                package,
                classifier,
            } = entry.kind
            else {
                continue;
            };
            match package_entries.entry(package.id.as_str()) {
                MapEntry::Vacant(slot) => {
                    slot.insert(index);
                }
                MapEntry::Occupied(mut slot) => {
                    let existing_classifier = match entries[*slot.get()].kind {
                        EntryKind::Package { classifier, .. } => classifier,
                        EntryKind::Module => None,
                    };
                    if classifier.is_none() && existing_classifier.is_some() {
                        *slot.get_mut() = index;
                    }
                }
            }
        }
        let present_modules = entries
            .iter()
            .filter_map(|entry| match entry.kind {
                EntryKind::Module => Some(entry.label.clone()),
                EntryKind::Package { .. } => None,
            })
            .collect();
        let module_roots = workspace
            .modules
            .iter()
            .filter_map(|module| {
                fs::canonicalize(&module.root)
                    .ok()
                    .map(|root| (root, module.id.as_str()))
            })
            .collect();
        Ok(Self {
            workspace,
            lock,
            scope,
            entries,
            package_by_id,
            package_entries,
            present_modules,
            module_roots,
            displayed: BTreeSet::new(),
        })
    }

    fn build(mut self, module_id: &str, module: &WorkspaceModule) -> DependencyTreeNode {
        self.displayed.insert(NodeKey::Module(module_id.to_owned()));
        let mut seen_children = BTreeSet::new();
        let mut children = Vec::new();
        for spec in self.root_specs(module) {
            if !seen_children.insert(spec.key.clone()) {
                continue;
            }
            children.push(self.build_node(&spec.key, &spec.label, spec.scope));
        }
        for index in 0..self.entries.len() {
            let key = self.entries[index].key.clone();
            if self.displayed.contains(&key) {
                continue;
            }
            let label = self.entries[index].label.clone();
            children.push(self.build_node(&key, &label, None));
        }
        DependencyTreeNode {
            label: module_id.to_owned(),
            shared: false,
            children,
        }
    }

    fn root_specs(&self, module: &WorkspaceModule) -> Vec<ChildSpec> {
        let mut specs = Vec::new();
        for section in root_sections(self.scope, self.lock.resolver) {
            let scope = section_scope(*section);
            for (name, dependency) in section_dependencies(&module.manifest, *section) {
                if let Some(spec) = self.direct_spec(module, name, dependency, scope) {
                    specs.push(spec);
                }
            }
        }
        specs
    }

    fn direct_spec(
        &self,
        module: &WorkspaceModule,
        name: &str,
        dependency: &Dependency,
        scope: &'static str,
    ) -> Option<ChildSpec> {
        if let Some(path) = &dependency.path {
            let reference = self.module_reference(module, dependency, path)?;
            let key = NodeKey::Module(reference.clone());
            return Some(ChildSpec {
                key,
                label: reference,
                scope: Some(scope),
            });
        }
        let key = self.external_key(name, dependency)?;
        let label = self.entry_label(&key)?;
        Some(ChildSpec {
            key,
            label,
            scope: None,
        })
    }

    fn module_reference(
        &self,
        module: &WorkspaceModule,
        dependency: &Dependency,
        path: &str,
    ) -> Option<String> {
        let target = fs::canonicalize(module.root.join(path)).ok()?;
        let target_id = *self.module_roots.get(&target)?;
        let reference = if dependency.ext.as_deref() == Some("test-jar") {
            format!("{target_id}#test")
        } else {
            target_id.to_owned()
        };
        self.present_modules
            .contains(&reference)
            .then_some(reference)
    }

    fn external_key(&self, name: &str, dependency: &Dependency) -> Option<NodeKey> {
        let (group, artifact) = name.split_once(':')?;
        let expected_classifier = dependency
            .classifier
            .as_deref()
            .or_else(|| (dependency.ext.as_deref() == Some("test-jar")).then_some("tests"));
        let mut fallback = None;
        for entry in &self.entries {
            let EntryKind::Package {
                package,
                classifier,
            } = entry.kind
            else {
                continue;
            };
            if package.group.as_str() != group || package.artifact.as_str() != artifact {
                continue;
            }
            if classifier != expected_classifier {
                continue;
            }
            if let Some(version) = dependency.version.as_deref()
                && !version.is_empty()
                && !version.starts_with(['[', '(', '^', '~'])
                && package.version.as_str() == version
            {
                return Some(entry.key.clone());
            }
            if fallback.is_none() {
                fallback = Some(entry.key.clone());
            }
        }
        fallback
    }

    fn entry_label(&self, key: &NodeKey) -> Option<String> {
        self.entries
            .iter()
            .find(|entry| &entry.key == key)
            .map(|entry| entry.label.clone())
    }

    fn build_node(
        &mut self,
        key: &NodeKey,
        label: &str,
        scope: Option<&'static str>,
    ) -> DependencyTreeNode {
        if !self.displayed.insert(key.clone()) {
            return DependencyTreeNode {
                label: label.to_owned(),
                shared: true,
                children: Vec::new(),
            };
        }
        let specs = match key {
            NodeKey::Module(reference) => {
                let module_id = reference
                    .as_str()
                    .strip_suffix("#test")
                    .unwrap_or(reference.as_str());
                let parent_scope = scope.unwrap_or("compile");
                self.module_child_specs(module_id, parent_scope)
            }
            NodeKey::Package { id, .. } => self
                .package_by_id
                .get(id.as_str())
                .map_or_else(Vec::new, |package| self.package_child_specs(package)),
        };
        let mut seen = BTreeSet::new();
        let mut children = Vec::new();
        for spec in specs {
            if !seen.insert(spec.key.clone()) {
                continue;
            }
            children.push(self.build_node(&spec.key, &spec.label, spec.scope));
        }
        DependencyTreeNode {
            label: label.to_owned(),
            shared: false,
            children,
        }
    }

    fn module_child_specs(&self, module_id: &str, parent_scope: &str) -> Vec<ChildSpec> {
        let Some(module) = self
            .workspace
            .modules
            .iter()
            .find(|module| module.id == module_id)
        else {
            return Vec::new();
        };
        let mut specs = Vec::new();
        for section in MODULE_SECTIONS {
            let Some(scope) = transitive_scope(parent_scope, section_scope(*section))
                .filter(|scope| visible_scope(self.lock.resolver, self.scope, scope))
            else {
                continue;
            };
            for (name, dependency) in section_dependencies(&module.manifest, *section) {
                if let Some(spec) = self.direct_spec(module, name, dependency, scope) {
                    specs.push(spec);
                }
            }
        }
        specs
    }

    fn package_child_specs(&self, package: &LockPackage) -> Vec<ChildSpec> {
        let mut specs = Vec::new();
        for dependency in &package.dependencies {
            let Some(&index) = self.package_entries.get(dependency.as_str()) else {
                continue;
            };
            let entry = &self.entries[index];
            specs.push(ChildSpec {
                key: entry.key.clone(),
                label: entry.label.clone(),
                scope: None,
            });
        }
        specs
    }
}

fn module_entries(module: &LockModule, scope: TreeScope) -> &[String] {
    match scope {
        TreeScope::Compile => &module.compile,
        TreeScope::Runtime => &module.runtime,
        TreeScope::TestCompile => &module.test_compile,
        TreeScope::TestRuntime => &module.test_runtime,
        TreeScope::Processor => &module.processor,
    }
}

fn parse_entries<'a>(
    lock: &'a Lockfile,
    raw_entries: &'a [String],
) -> Result<Vec<Entry<'a>>, ResolveError> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in raw_entries {
        if let Some(reference) = raw.strip_prefix("module:") {
            if reference.is_empty() {
                return Err(ResolveError::Invalid(format!(
                    "invalid lock entry {raw}; regenerate the lockfile"
                )));
            }
            let key = NodeKey::Module(reference.to_owned());
            if !seen.insert(key.clone()) {
                continue;
            }
            entries.push(Entry {
                key,
                label: reference.to_owned(),
                kind: EntryKind::Module,
            });
            continue;
        }
        let reference = graph::parse_package_reference(raw)?;
        let (package, classifier) = find_package(&lock.package, reference)
            .ok_or_else(|| ResolveError::Invalid(format!("unknown locked package {reference}")))?;
        let key = NodeKey::Package {
            id: package.id.clone(),
            classifier: classifier.map(str::to_owned),
        };
        if !seen.insert(key.clone()) {
            continue;
        }
        let label = match classifier {
            Some(classifier) => {
                let package_id = package.id.as_str();
                format!("{package_id}:{classifier}")
            }
            None => package.id.clone(),
        };
        entries.push(Entry {
            key,
            label,
            kind: EntryKind::Package {
                package,
                classifier,
            },
        });
    }
    Ok(entries)
}

fn find_package<'p, 'r>(
    packages: &'p [LockPackage],
    reference: &'r str,
) -> Option<(&'p LockPackage, Option<&'r str>)> {
    packages.iter().find_map(|package| {
        if reference == package.id {
            Some((package, None))
        } else {
            reference
                .strip_prefix(&package.id)
                .and_then(|suffix| suffix.strip_prefix(':'))
                .map(|classifier| (package, Some(classifier)))
        }
    })
}

fn root_sections(scope: TreeScope, profile: ResolutionProfile) -> &'static [Section] {
    if scope == TreeScope::Processor {
        return &[Section::Processor];
    }
    visible_sections(scope, profile)
}

fn visible_sections(scope: TreeScope, profile: ResolutionProfile) -> &'static [Section] {
    use Section::{Compile, Provided, Runtime, Test};
    match (profile, scope) {
        (ResolutionProfile::MavenCompat, TreeScope::TestCompile | TreeScope::TestRuntime) => {
            &[Compile, Provided, Runtime, Test]
        }
        (_, TreeScope::Compile) => &[Compile, Provided],
        (_, TreeScope::Runtime) => &[Compile, Runtime],
        (_, TreeScope::TestCompile) => &[Compile, Provided, Test],
        (_, TreeScope::TestRuntime) => &[Compile, Runtime, Test],
        (_, TreeScope::Processor) => &[Section::Processor],
    }
}

const MODULE_SECTIONS: &[Section] = &[
    Section::Compile,
    Section::Provided,
    Section::Runtime,
    Section::Test,
];

fn section_scope(section: Section) -> &'static str {
    match section {
        Section::Compile | Section::Processor => "compile",
        Section::Provided => "provided",
        Section::Runtime => "runtime",
        Section::Test => "test",
    }
}

fn visible_scope(profile: ResolutionProfile, role: TreeScope, scope: &str) -> bool {
    if profile == ResolutionProfile::MavenCompat
        && matches!(role, TreeScope::TestCompile | TreeScope::TestRuntime)
    {
        return matches!(
            scope,
            "compile" | "provided" | "runtime" | "test" | "system"
        );
    }
    match role {
        TreeScope::Compile => matches!(scope, "compile" | "provided" | "system"),
        TreeScope::Runtime | TreeScope::Processor => matches!(scope, "compile" | "runtime"),
        TreeScope::TestCompile => matches!(scope, "compile" | "provided" | "system" | "test"),
        TreeScope::TestRuntime => matches!(scope, "compile" | "runtime" | "test"),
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

fn section_dependencies(
    manifest: &Manifest,
    section: Section,
) -> impl Iterator<Item = (&String, &Dependency)> {
    let dependencies = match section {
        Section::Compile => &manifest.dependencies,
        Section::Provided => &manifest.provided_dependencies,
        Section::Runtime => &manifest.runtime_dependencies,
        Section::Test => &manifest.test_dependencies,
        Section::Processor => &manifest.annotation_processors,
    };
    dependencies.iter()
}

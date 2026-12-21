//! Incremental Java compilation with clean staging and ordered dependency fingerprints.

mod change_stamp;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use jux_base::SpecChannel;
use jux_cache::{JuxDirs, StagingDir};
use jux_javacd::{CompileJob, compile};
use jux_jdk::InstalledJdk;
use serde::{Deserialize, Serialize};

/// Errors raised while scanning, compiling, or publishing a build.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// The supplied build graph or paths are invalid.
    #[error("{0}")]
    Invalid(String),
    /// Java compilation failed.
    #[error("compilation failed for {module}: {output}")]
    Compile {
        /// Module being compiled.
        module: String,
        /// Compiler output.
        output: String,
        /// Diagnostics, including UTF-8 ranges suitable for rendering.
        diagnostics: Vec<jux_javacd::CompileDiagnostic>,
    },
}

/// Counters for work actually performed during a build.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildWorkloadStats {
    /// Directory entries enumerated.
    pub enumerated_paths: u64,
    /// Files whose metadata was checked.
    pub files_stat_checked: u64,
    /// Files whose content was hashed.
    pub files_hashed: u64,
    /// Bytes read to fingerprint input files.
    pub bytes_read: u64,
    /// Compiler invocations.
    pub javac_modules_invoked: u64,
    /// Compilation results reused.
    pub cache_hits: u64,
    /// Downstream compilation avoided through ABI fingerprints.
    pub abi_avoided_downstream: u64,
}

/// Cache safety contract for a compilation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CachePolicy {
    /// No processors are enabled.
    #[default]
    CacheablePure,
    /// All processor inputs are explicitly declared.
    CacheableWithDeclaredInputs,
    /// Unknown processors may observe arbitrary external state.
    UncacheableByDefault,
    /// Tests are cacheable only with an explicit purity opt-in.
    OptInPureOnly,
}

/// A strictly ordered compiler search-path entry.
#[derive(Clone, Debug)]
pub enum PathEntry {
    /// An external archive, identified by its content digest.
    Jar {
        /// Physical archive path.
        path: PathBuf,
        /// SHA-256 content digest, in canonical hexadecimal.
        digest: String,
        /// Filename used for automatic module naming.
        logical_filename: String,
    },
    /// Output of another module in the same build.
    Module {
        /// Build-plan module identifier.
        id: String,
    },
}

/// Inputs for one module and one target (main or test).
#[derive(Clone, Debug)]
pub struct ModulePlan {
    /// Unique identifier within this plan.
    pub id: String,
    /// Module root; output is always beneath this directory.
    pub root: PathBuf,
    /// Source directories, absolute or relative to the module root.
    pub sources: Vec<PathBuf>,
    /// Resource directories, absolute or relative to the module root.
    pub resources: Vec<PathBuf>,
    /// Ordered class path.
    pub classpath: Vec<PathEntry>,
    /// Ordered module path.
    pub modulepath: Vec<PathEntry>,
    /// Ordered processor path.
    pub processor_path: Vec<PathEntry>,
    /// Compiler options in their original order.
    pub options: Vec<String>,
    /// Cache contract derived from annotation processors.
    pub cache_policy: CachePolicy,
    /// Additional files or directories observed by processors.
    pub declared_inputs: Vec<PathBuf>,
    /// Whether this is the test target rather than main.
    pub test: bool,
}

/// A workspace build in dependency order; entries need not be topologically sorted.
#[derive(Clone, Debug, Default)]
pub struct BuildPlan {
    /// Targets to build.
    pub modules: Vec<ModulePlan>,
}

/// Selection and compiler execution controls.
#[derive(Clone, Debug, Default)]
pub struct BuildOptions {
    /// Build only this module and its dependencies, when specified.
    pub package: Option<String>,
    /// Additional main modules required by runtime paths.
    pub additional_packages: Vec<String>,
    /// Include test targets in the selected build.
    pub test_targets: bool,
    /// Disable the resident compiler for this invocation.
    pub no_daemon: bool,
}

/// Build outputs and measured work.
#[derive(Clone, Debug, Default)]
pub struct BuildResult {
    /// Compiler work and cache statistics.
    pub stats: BuildWorkloadStats,
    /// Output directory for each target identifier.
    pub outputs: BTreeMap<String, PathBuf>,
    abis: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Fingerprint {
    size: u64,
    modified_secs: u64,
    modified_nanos: u32,
    stamp: Option<change_stamp::ChangeStamp>,
    hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct OutputMetadata {
    path: PathBuf,
    size: u64,
    modified_secs: u64,
    modified_nanos: u32,
    stamp: Option<change_stamp::ChangeStamp>,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    files: BTreeMap<PathBuf, Fingerprint>,
    key: String,
    #[serde(default)]
    abi: String,
    outputs: Vec<PathBuf>,
    #[serde(default)]
    output_metadata: Vec<OutputMetadata>,
    #[serde(default)]
    generated_metadata: Vec<OutputMetadata>,
}

fn invalid(message: impl Into<String>) -> BuildError {
    BuildError::Invalid(message.into())
}
fn state_namespace(id: &str, root: &Path) -> jux_cache::rkyv_cache::CacheNamespace {
    let mut name = root.as_os_str().to_string_lossy().into_owned();
    name.push('\0');
    name.push_str(id);
    jux_cache::rkyv_cache::CacheNamespace::new(
        *b"BLDSTAT2",
        jux_base::Digest::hash(name.as_bytes()),
    )
}
fn write_state(
    path: &Path,
    namespace: jux_cache::rkyv_cache::CacheNamespace,
    state: &State,
) -> Result<(), BuildError> {
    let json = serde_json::to_vec(state).map_err(|e| invalid(e.to_string()))?;
    let archive =
        rkyv::to_bytes::<rkyv::rancor::Error>(&json).map_err(|e| invalid(e.to_string()))?;
    jux_cache::rkyv_cache::write(path, namespace, &archive)?;
    Ok(())
}
fn ensure_managed_safe(root: &Path) -> Result<(), BuildError> {
    let managed = root.join("target");
    for path in [
        managed.clone(),
        managed.join("jux"),
        managed.join("jux/stage"),
        managed.join("jux/state"),
        managed.join("jux/locks"),
        managed.join("jux/generated-sources"),
        managed.join("jux/generated-sources/apt"),
    ] {
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(invalid(format!(
                "symlink in managed output path: {}",
                path.display()
            )));
        }
    }
    Ok(())
}
fn ensure_task_state_safe(root: &Path, cache_path: &Path) -> Result<(), BuildError> {
    ensure_managed_safe(root)?;
    match fs::symlink_metadata(cache_path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(invalid(format!(
            "symlink in task state path: {}",
            cache_path.display()
        ))),
        Ok(meta) if !meta.is_file() => Err(invalid(format!(
            "task state path is not a regular file: {}",
            cache_path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
fn output_dir(module: &ModulePlan) -> PathBuf {
    module.root.join(if module.test {
        "target/test-classes"
    } else {
        "target/classes"
    })
}
fn safe_id(id: &str) -> bool {
    !id.is_empty()
}
fn target_id(module: &ModulePlan) -> String {
    format!(
        "{}-{}",
        blake3::hash(module.id.as_bytes()).to_hex(),
        if module.test { "test" } else { "main" }
    )
}
fn joined(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}
fn collect(
    root: &Path,
    stats: &mut BuildWorkloadStats,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    collect_tree(root, stats, files, false)
}

fn collect_tree(
    root: &Path,
    stats: &mut BuildWorkloadStats,
    files: &mut Vec<PathBuf>,
    required: bool,
) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) if !required && e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("symlink in build tree: {}", root.display()),
        ));
    }
    if metadata.is_file() {
        files.push(root.to_path_buf());
        return Ok(());
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            stats.enumerated_paths += 1;
            collect_tree(&entry.path(), stats, files, required)?;
        }
    }
    Ok(())
}
fn fingerprint(
    path: &Path,
    previous: &BTreeMap<PathBuf, Fingerprint>,
    next: &mut BTreeMap<PathBuf, Fingerprint>,
    stats: &mut BuildWorkloadStats,
) -> io::Result<String> {
    let _span = jux_base::trace::span("build", "scan_inputs");
    stats.files_stat_checked += 1;
    let metadata = fs::metadata(path)?;
    let time = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    // Coarse filesystem timestamps can alias writes made within the same tick.
    let outside_race = std::time::SystemTime::now()
        .duration_since(metadata.modified()?)
        .is_ok_and(|age| age >= std::time::Duration::from_secs(1));
    let mut stamp = change_stamp::capture(path, &metadata);
    let existing = previous.get(path).filter(|old| {
        outside_race
            && stamp.is_some()
            && old.stamp == stamp
            && old.size == metadata.len()
            && old.modified_secs == time.as_secs()
            && old.modified_nanos == time.subsec_nanos()
    });
    let hash = if let Some(old) = existing {
        old.hash.clone()
    } else {
        let bytes = fs::read(path)?;
        stats.files_hashed += 1;
        stats.bytes_read += bytes.len() as u64;
        let after = fs::metadata(path)?;
        if stamp.is_none()
            || stamp != change_stamp::capture(path, &after)
            || metadata.len() != after.len()
            || metadata.modified()? != after.modified()?
        {
            stamp = None;
        }
        blake3::hash(&bytes).to_hex().to_string()
    };
    next.insert(
        path.to_path_buf(),
        Fingerprint {
            size: metadata.len(),
            modified_secs: time.as_secs(),
            modified_nanos: time.subsec_nanos(),
            stamp,
            hash: hash.clone(),
        },
    );
    Ok(hash)
}
fn feed(h: &mut blake3::Hasher, value: &str) {
    h.update(&(value.len() as u64).to_le_bytes());
    h.update(value.as_bytes());
}
fn fingerprint_toolchain(h: &mut blake3::Hasher, jdk: &InstalledJdk) -> Result<(), BuildError> {
    feed(h, &jdk.id);
    feed(h, &jdk.version);
    feed(h, &jdk.vendor);
    feed(h, &jdk.channel);
    feed(h, path_text(&jdk.home)?);
    for path in [
        jdk.home.join("release"),
        jdk.home
            .join("bin")
            .join(if cfg!(windows) { "javac.exe" } else { "javac" }),
        jdk.home.join("lib/modules"),
    ] {
        match fs::metadata(path) {
            Ok(metadata) => {
                let modified = metadata
                    .modified()?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                feed(
                    h,
                    &format!(
                        "{}:{}:{}",
                        metadata.len(),
                        modified.as_secs(),
                        modified.subsec_nanos()
                    ),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => feed(h, "absent"),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
fn path_text(path: &Path) -> Result<&str, BuildError> {
    path.to_str()
        .ok_or_else(|| invalid(format!("non-UTF-8 path: {}", path.display())))
}
fn remove_tree(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
fn copy_tree(from: &Path, to: &Path, stats: &mut BuildWorkloadStats) -> Result<(), BuildError> {
    let mut files = Vec::new();
    collect(from, stats, &mut files)?;
    for file in files {
        let rel = file
            .strip_prefix(from)
            .map_err(|e| invalid(e.to_string()))?;
        let dest = to.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(file, dest)?;
    }
    Ok(())
}
fn output_paths(root: &Path, stats: &mut BuildWorkloadStats) -> Result<Vec<PathBuf>, BuildError> {
    let mut files = Vec::new();
    collect(root, stats, &mut files)?;
    files
        .into_iter()
        .map(|p| {
            p.strip_prefix(root)
                .map(Path::to_path_buf)
                .map_err(|e| invalid(e.to_string()))
        })
        .collect()
}
fn tree_metadata(
    root: &Path,
    stats: &mut BuildWorkloadStats,
) -> Result<Vec<OutputMetadata>, BuildError> {
    let mut files = Vec::new();
    collect(root, stats, &mut files)?;
    files.sort();
    files
        .into_iter()
        .map(|path| {
            stats.files_stat_checked += 1;
            let metadata = fs::metadata(&path)?;
            let time = metadata
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let rel = path
                .strip_prefix(root)
                .map_err(|e| invalid(e.to_string()))?
                .to_path_buf();
            Ok(OutputMetadata {
                path: rel,
                size: metadata.len(),
                modified_secs: time.as_secs(),
                modified_nanos: time.subsec_nanos(),
                stamp: change_stamp::capture(&path, &metadata),
            })
        })
        .collect()
}
fn publish(from: &Path, to: &Path, stats: &mut BuildWorkloadStats) -> Result<(), BuildError> {
    // Both trees are tool-owned; replacing the entire tree also removes unrecorded stale files.
    remove_tree(to)?;
    fs::create_dir_all(to)?;
    copy_tree(from, to, stats)
}
fn entry_paths(
    entries: &[PathEntry],
    outputs: &BTreeMap<String, PathBuf>,
    abis: &BTreeMap<String, String>,
    channel: &SpecChannel,
    dirs: &JuxDirs,
    module_path: bool,
    hasher: &mut blake3::Hasher,
) -> Result<Vec<PathBuf>, BuildError> {
    let mut paths = Vec::new();
    for entry in entries {
        match entry {
            PathEntry::Jar {
                path,
                digest,
                logical_filename,
            } => {
                feed(hasher, "jar");
                feed(hasher, digest);
                feed(hasher, logical_filename);
                if module_path {
                    let digest = digest
                        .parse()
                        .map_err(|e| invalid(format!("invalid archive digest: {e}")))?;
                    paths.push(jux_cache::materialize_modulepath_jar(
                        path,
                        &dirs.modulepath_cache_dir(),
                        digest,
                        logical_filename,
                    )?);
                } else {
                    paths.push(path.clone());
                }
            }
            PathEntry::Module { id } => {
                let path = outputs
                    .get(id)
                    .ok_or_else(|| invalid(format!("missing dependency module {id}")))?;
                let abi = if let Some(abi) = abis.get(id) {
                    abi.clone()
                } else {
                    jux_classfile::abi::compute_dir_public_abi(path, channel)
                        .map_err(|e| invalid(e.to_string()))?
                        .to_string()
                };
                feed(hasher, "module");
                feed(hasher, id);
                feed(hasher, &abi);
                paths.push(path.clone());
            }
        }
    }
    Ok(paths)
}
fn path_arg(paths: &[PathBuf]) -> Result<String, BuildError> {
    // The JVM's classpath URL loader does not handle Windows verbatim paths.
    std::env::join_paths(paths.iter().map(|path| dunce::simplified(path)))
        .map_err(|e| invalid(e.to_string()))?
        .into_string()
        .map_err(|_| invalid("non-UTF-8 search path"))
}
fn dependencies_ready(module: &ModulePlan, outputs: &BTreeMap<String, PathBuf>) -> bool {
    module
        .classpath
        .iter()
        .chain(&module.modulepath)
        .chain(&module.processor_path)
        .all(|entry| match entry {
            PathEntry::Module { id } => outputs.contains_key(id),
            PathEntry::Jar { .. } => true,
        })
}
fn dependency_snapshot(module: &ModulePlan, result: &BuildResult) -> BuildResult {
    let mut dependencies = BuildResult::default();
    for entry in module
        .classpath
        .iter()
        .chain(&module.modulepath)
        .chain(&module.processor_path)
    {
        let PathEntry::Module { id } = entry else {
            continue;
        };
        if let Some(path) = result.outputs.get(id) {
            dependencies.outputs.insert(id.clone(), path.clone());
        }
        if let Some(abi) = result.abis.get(id) {
            dependencies.abis.insert(id.clone(), abi.clone());
        }
    }
    dependencies
}

/// Compiles a workspace plan, always staging recompilations in empty directories.
///
/// # Errors
/// Returns an error for invalid graphs, I/O errors, or compiler failures.
pub fn build(
    plan: &BuildPlan,
    jdk: &InstalledJdk,
    host_jdk: Option<&InstalledJdk>,
    dirs: &JuxDirs,
) -> Result<BuildResult, BuildError> {
    build_with_options(
        plan,
        jdk,
        host_jdk,
        dirs,
        &BuildOptions {
            test_targets: true,
            ..BuildOptions::default()
        },
    )
}

/// Compiles selected targets and their transitive workspace dependencies.
///
/// # Errors
/// Returns an error for invalid selections, graphs, I/O errors, or compiler failures.
#[expect(
    clippy::too_many_lines,
    reason = "Graph selection, scheduling, and dependent invalidation share one build lifecycle"
)]
pub fn build_with_options(
    plan: &BuildPlan,
    jdk: &InstalledJdk,
    host_jdk: Option<&InstalledJdk>,
    dirs: &JuxDirs,
    options: &BuildOptions,
) -> Result<BuildResult, BuildError> {
    let mut result = BuildResult::default();
    let mut all: BTreeMap<&str, &ModulePlan> = BTreeMap::new();
    let mut owned_outputs = BTreeSet::new();
    let mut roots = Vec::new();
    for module in &plan.modules {
        if !safe_id(&module.id) || all.insert(&module.id, module).is_some() {
            return Err(invalid(format!(
                "invalid or duplicate module id: {}",
                module.id
            )));
        }
        let root = fs::canonicalize(&module.root)?;
        if !owned_outputs.insert((root.clone(), module.test)) {
            return Err(invalid(format!("multiple targets own {}", root.display())));
        }
        roots.push(root);
    }
    for root in &roots {
        for other in &roots {
            if root != other && other.starts_with(root.join("target")) {
                return Err(invalid(format!(
                    "module {} is inside another module's managed output",
                    other.display()
                )));
            }
        }
    }
    let mut selected = BTreeSet::new();
    if let Some(package) = &options.package {
        if !all.contains_key(package.as_str()) {
            return Err(invalid(format!("unknown package {package}")));
        }
        selected.insert(package.as_str());
        if options.test_targets {
            let test_id = format!("{package}#test");
            if let Some((id, _)) = all.get_key_value(test_id.as_str()) {
                selected.insert(*id);
            }
        }
    } else {
        selected.extend(
            all.iter()
                .filter(|(_, m)| options.test_targets || !m.test)
                .map(|(id, _)| *id),
        );
    }
    for id in &options.additional_packages {
        if !all.contains_key(id.as_str()) {
            return Err(invalid(format!("unknown runtime package {id}")));
        }
        selected.insert(id.as_str());
    }
    loop {
        let before = selected.len();
        for id in selected.clone() {
            let module = all
                .get(id)
                .ok_or_else(|| invalid(format!("unknown dependency {id}")))?;
            for entry in module
                .classpath
                .iter()
                .chain(&module.modulepath)
                .chain(&module.processor_path)
            {
                if let PathEntry::Module { id } = entry {
                    selected.insert(id.as_str());
                }
            }
        }
        if before == selected.len() {
            break;
        }
    }
    let mut remaining: BTreeMap<&str, &ModulePlan> = selected
        .into_iter()
        .map(|id| {
            all.get(id)
                .copied()
                .map(|m| (id, m))
                .ok_or_else(|| invalid(format!("unknown dependency {id}")))
        })
        .collect::<Result<_, _>>()?;
    let parallelism = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut failures: Vec<(String, BuildError)> = Vec::new();
    let built = std::thread::scope(|scope| -> Result<(), BuildError> {
        let (sender, receiver) =
            std::sync::mpsc::channel::<(String, Result<BuildResult, BuildError>)>();
        let mut ready: BTreeSet<&str> = remaining
            .iter()
            .filter(|(_, module)| dependencies_ready(module, &result.outputs))
            .map(|(id, _)| *id)
            .collect();
        let mut in_flight = 0usize;
        let mut failed = false;
        loop {
            while !failed && in_flight < parallelism {
                let Some(id) = ready.pop_first() else {
                    break;
                };
                let module = remaining
                    .remove(id)
                    .ok_or_else(|| invalid("module disappeared"))?;
                let snapshot = dependency_snapshot(module, &result);
                let sender = sender.clone();
                let host = if options.no_daemon { None } else { host_jdk };
                in_flight += 1;
                scope.spawn(move || {
                    let local = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        build_module(module, jdk, host, dirs, &snapshot)
                    }))
                    .unwrap_or_else(|_| Err(invalid("build worker panicked")));
                    let _ = sender.send((module.id.clone(), local));
                });
            }
            if in_flight == 0 {
                break;
            }
            let (id, local) = receiver
                .recv()
                .map_err(|_| invalid("build worker disconnected"))?;
            in_flight -= 1;
            let mut local = match local {
                Ok(local) => local,
                Err(error) => {
                    failures.push((id, error));
                    failed = true;
                    continue;
                }
            };
            result.outputs.insert(
                id.clone(),
                local
                    .outputs
                    .remove(&id)
                    .ok_or_else(|| invalid("missing module output"))?,
            );
            result.abis.insert(
                id.clone(),
                local
                    .abis
                    .remove(&id)
                    .ok_or_else(|| invalid("missing module ABI"))?,
            );
            result.stats.enumerated_paths += local.stats.enumerated_paths;
            result.stats.files_stat_checked += local.stats.files_stat_checked;
            result.stats.files_hashed += local.stats.files_hashed;
            result.stats.bytes_read += local.stats.bytes_read;
            result.stats.javac_modules_invoked += local.stats.javac_modules_invoked;
            result.stats.cache_hits += local.stats.cache_hits;
            result.stats.abi_avoided_downstream += local.stats.abi_avoided_downstream;
            if !failed {
                for (candidate, module) in &remaining {
                    if dependencies_ready(module, &result.outputs) {
                        ready.insert(*candidate);
                    }
                }
            }
        }
        if !failed && !remaining.is_empty() {
            return Err(invalid("missing or cyclic module dependency"));
        }
        Ok(())
    });
    built?;
    if failures.is_empty() {
        return Ok(result);
    }
    let mut invalidated: BTreeSet<String> = failures.iter().map(|(id, _)| id.clone()).collect();
    loop {
        let before = invalidated.len();
        for module in remaining.values() {
            if module
                .classpath
                .iter()
                .chain(&module.modulepath)
                .chain(&module.processor_path)
                .any(|entry| matches!(entry, PathEntry::Module { id } if invalidated.contains(id)))
            {
                invalidated.insert(module.id.clone());
            }
        }
        if before == invalidated.len() {
            break;
        }
    }
    for module in remaining.values().filter(|m| invalidated.contains(&m.id)) {
        ensure_managed_safe(&fs::canonicalize(&module.root)?)?;
        remove_tree(&output_dir(module))?;
        remove_tree(
            &module
                .root
                .join("target/jux/generated-sources/apt")
                .join(if module.test { "test" } else { "main" }),
        )?;
        remove_tree(
            &module
                .root
                .join("target/jux/state")
                .join(format!("{}.rkyv", target_id(module))),
        )?;
    }
    failures.sort_by(|(left, _), (right, _)| left.cmp(right));
    Err(failures.remove(0).1)
}

fn finish_state(
    state_path: &Path,
    namespace: jux_cache::rkyv_cache::CacheNamespace,
    state: &mut State,
    output: &Path,
    generated: &Path,
    channel: &SpecChannel,
    workload: &mut BuildWorkloadStats,
) -> Result<(), BuildError> {
    state.outputs = output_paths(output, workload)?;
    state.outputs.sort();
    state.output_metadata = tree_metadata(output, workload)?;
    state.generated_metadata = tree_metadata(generated, workload)?;
    state.abi = {
        let _span = jux_base::trace::span("build", "abi_fingerprint");
        jux_classfile::abi::compute_dir_public_abi(output, channel)
            .map_err(|e| invalid(e.to_string()))?
            .to_string()
    };
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)?;
    }
    write_state(state_path, namespace, state)
}

fn compile_options(
    module: &ModulePlan,
    jdk: &InstalledJdk,
    host: Option<&InstalledJdk>,
    classes: &Path,
    apt: &Path,
    paths: [&[PathBuf]; 3],
) -> Result<(Vec<String>, bool), BuildError> {
    let mut options = module.options.clone();
    let explicit_source_target = options.iter().any(|s| s == "-source" || s == "-target");
    let feature = jdk
        .feature_release()
        .map_err(|e| invalid(e.to_string()))?
        .feature();
    if (host.is_some() || options.iter().any(|s| s == "--enable-preview"))
        && !explicit_source_target
        && !options.iter().any(|s| s == "--release")
    {
        options.extend(["--release".into(), feature.to_string()]);
    }
    if feature == 8
        && (host.is_none() || explicit_source_target)
        && let Some(index) = options.iter().position(|s| s == "--release")
    {
        if index + 1 >= options.len() {
            return Err(invalid("--release requires a value"));
        }
        let release = options.remove(index + 1);
        options.remove(index);
        if release != "8" && release != "1.8" {
            return Err(invalid(format!(
                "JDK 8 cannot provide platform APIs for release {release}"
            )));
        }
        options.splice(
            index..index,
            ["-source".into(), release.clone(), "-target".into(), release],
        );
    }
    options.extend([
        "-d".into(),
        path_text(classes)?.into(),
        "-s".into(),
        path_text(apt)?.into(),
    ]);
    if module.cache_policy == CachePolicy::CacheablePure {
        options.push("-proc:none".into());
    }
    for (flag, paths) in ["-classpath", "--module-path", "-processorpath"]
        .into_iter()
        .zip(paths)
    {
        if !paths.is_empty() {
            options.push(flag.into());
            options.push(path_arg(paths)?);
        }
    }
    Ok((options, explicit_source_target))
}

#[expect(
    clippy::too_many_lines,
    reason = "Scanning, cache restoration, compilation, and publication share locked target state"
)]
fn build_module(
    module: &ModulePlan,
    jdk: &InstalledJdk,
    host: Option<&InstalledJdk>,
    dirs: &JuxDirs,
    dependencies: &BuildResult,
) -> Result<BuildResult, BuildError> {
    let _span =
        jux_base::trace::span_with_arg("build", "build_module", || format!("module={}", module.id));
    let mut result = BuildResult::default();
    if module.cache_policy == CachePolicy::CacheablePure && !module.processor_path.is_empty() {
        return Err(invalid("pure compilation cannot have a processor path"));
    }
    if module.cache_policy != CachePolicy::CacheableWithDeclaredInputs
        && !module.declared_inputs.is_empty()
    {
        return Err(invalid(
            "declared processor inputs require the declared-input cache policy",
        ));
    }
    let id = target_id(module);
    let root = fs::canonicalize(&module.root)?;
    let managed = root.join("target");
    ensure_managed_safe(&root)?;
    let _lock = jux_cache::FileLockGuard::acquire(
        root.join("target/jux/locks").join(format!("{id}.lock")),
    )?;
    for path in module
        .sources
        .iter()
        .chain(&module.resources)
        .chain(&module.declared_inputs)
    {
        let input = joined(&root, path);
        if let Ok(input) = fs::canonicalize(&input)
            && (input.starts_with(&managed) || managed.starts_with(&input))
        {
            return Err(invalid(format!(
                "input overlaps managed output: {}",
                input.display()
            )));
        }
    }
    let state_path = module
        .root
        .join("target/jux/state")
        .join(format!("{id}.rkyv"));
    let namespace = state_namespace(&id, &root);
    let mut state: State = jux_cache::rkyv_cache::read(&state_path, namespace, |bytes| {
        rkyv::from_bytes::<Vec<u8>, rkyv::rancor::Error>(bytes)
    })?
    .and_then(|b| serde_json::from_slice(&b).ok())
    .unwrap_or_default();
    let mut next = State::default();
    let channel = if module.options.iter().any(|arg| arg == "--enable-preview") {
        let identity = format!("{}:{}:{}", jdk.id, jdk.version, jdk.home.display());
        SpecChannel::experimental(
            "preview",
            blake3::hash(identity.as_bytes()).to_hex().to_string(),
        )
        .map_err(|e| invalid(e.to_string()))?
    } else {
        SpecChannel::Stable
    };
    let mut h = blake3::Hasher::new();
    feed(&mut h, "jux.action-key.v2");
    feed(&mut h, &channel.cache_namespace());
    fingerprint_toolchain(&mut h, jdk)?;
    if let Some(host) = host {
        fingerprint_toolchain(&mut h, host)?;
    }
    feed(&mut h, &format!("{:?}", module.cache_policy));
    for option in &module.options {
        feed(&mut h, option);
    }
    let classpath = entry_paths(
        &module.classpath,
        &dependencies.outputs,
        &dependencies.abis,
        &channel,
        dirs,
        false,
        &mut h,
    )?;
    feed(&mut h, "modulepath");
    let modulepath = entry_paths(
        &module.modulepath,
        &dependencies.outputs,
        &dependencies.abis,
        &channel,
        dirs,
        true,
        &mut h,
    )?;
    feed(&mut h, "processorpath");
    let processors = entry_paths(
        &module.processor_path,
        &dependencies.outputs,
        &dependencies.abis,
        &channel,
        dirs,
        false,
        &mut h,
    )?;
    let output = output_dir(module);
    let generated = module
        .root
        .join("target/jux/generated-sources/apt")
        .join(if module.test { "test" } else { "main" });
    let invalidate_outputs = || -> io::Result<()> {
        remove_tree(&output)?;
        remove_tree(&generated)?;
        remove_tree(&state_path)
    };
    let mut java = Vec::new();
    for (kind, roots) in [
        ("source", &module.sources),
        ("resource", &module.resources),
        ("declared", &module.declared_inputs),
    ] {
        feed(&mut h, kind);
        for root in roots {
            let root = joined(&module.root, root);
            feed(&mut h, path_text(&root)?);
            let mut files = Vec::new();
            if let Err(error) =
                collect_tree(&root, &mut result.stats, &mut files, kind == "declared")
            {
                invalidate_outputs()?;
                return Err(invalid(format!(
                    "cannot read {kind} input {}: {error}",
                    root.display()
                )));
            }
            files.sort();
            for path in files {
                feed(&mut h, path_text(&path)?);
                feed(
                    &mut h,
                    &fingerprint(&path, &state.files, &mut next.files, &mut result.stats)?,
                );
                if kind == "source" && path.extension().is_some_and(|x| x == "java") {
                    java.push(path);
                }
            }
        }
    }
    next.key = h.finalize().to_hex().to_string();
    let current = tree_metadata(&output, &mut result.stats)?;
    let current_generated = tree_metadata(&generated, &mut result.stats)?;
    if module.cache_policy != CachePolicy::UncacheableByDefault
        && module.cache_policy != CachePolicy::OptInPureOnly
        && state.key == next.key
        && !state.abi.is_empty()
        && output.is_dir()
        && generated.is_dir()
        && current.iter().all(|entry| entry.stamp.is_some())
        && current_generated.iter().all(|entry| entry.stamp.is_some())
        && current == state.output_metadata
        && current_generated == state.generated_metadata
    {
        if state.files != next.files {
            state.files = next.files;
            write_state(&state_path, namespace, &state)?;
        }
        result.stats.cache_hits += 1;
        if module
            .classpath
            .iter()
            .chain(&module.modulepath)
            .any(|p| matches!(p, PathEntry::Module { .. }))
        {
            result.stats.abi_avoided_downstream += 1;
        }
        result.abis.insert(module.id.clone(), state.abi.clone());
        result.outputs.insert(module.id.clone(), output);
        return Ok(result);
    }
    let staging = module.root.join("target/jux/stage").join(&id);
    remove_tree(&staging)?;
    let classes = staging.join("classes");
    let apt = staging.join("apt-src");
    let cacheable = matches!(
        module.cache_policy,
        CachePolicy::CacheablePure | CachePolicy::CacheableWithDeclaredInputs
    );
    let key = next
        .key
        .parse()
        .map_err(|e| invalid(format!("invalid action key: {e}")))?;
    let store = jux_cache::BuildStore::new(dirs.build_cache_dir());
    if cacheable && store.restore(key, &staging)? {
        publish(&classes, &output, &mut result.stats)?;
        publish(&apt, &generated, &mut result.stats)?;
        finish_state(
            &state_path,
            namespace,
            &mut next,
            &output,
            &generated,
            &channel,
            &mut result.stats,
        )?;
        result.abis.insert(module.id.clone(), next.abi);
        result.stats.cache_hits += 1;
        result.outputs.insert(module.id.clone(), output);
        return Ok(result);
    }
    fs::create_dir_all(&classes)?;
    fs::create_dir_all(&apt)?;
    let isolated_classpath = if !java.is_empty()
        && classpath.is_empty()
        && !module.options.iter().any(|option| {
            matches!(option.as_str(), "-cp" | "-classpath" | "--class-path")
                || option.starts_with("--class-path=")
        }) {
        let path = staging.join("empty-classpath");
        fs::create_dir(&path)?;
        Some([path])
    } else {
        None
    };
    let (options, explicit_source_target) = compile_options(
        module,
        jdk,
        host,
        &classes,
        &apt,
        [
            isolated_classpath
                .as_ref()
                .map_or(classpath.as_slice(), |path| path.as_slice()),
            &modulepath,
            &processors,
        ],
    )?;
    if !java.is_empty() {
        result.stats.javac_modules_invoked += 1;
        let job = CompileJob {
            javac: jdk
                .home
                .join("bin")
                .join(if cfg!(windows) { "javac.exe" } else { "javac" }),
            java: host.filter(|_| !explicit_source_target).map(|h| {
                h.home
                    .join("bin")
                    .join(if cfg!(windows) { "java.exe" } else { "java" })
            }),
            cache_dir: dirs.cache_dir().to_path_buf(),
            cwd: Some(module.root.clone()),
            sources: java,
            options,
        };
        let outcome = match compile(&job) {
            Ok(outcome) => outcome,
            Err(error) => {
                invalidate_outputs()?;
                return Err(error.into());
            }
        };
        if !outcome.success {
            // No stale bytecode may survive a failed clean compilation.
            invalidate_outputs()?;
            let mut output = outcome.output;
            for diagnostic in &outcome.diagnostics {
                write!(output, "\n{}: {}", diagnostic.code, diagnostic.message)
                    .expect("writing to a string cannot fail");
            }
            return Err(BuildError::Compile {
                module: module.id.clone(),
                output,
                diagnostics: outcome.diagnostics,
            });
        }
    }
    if let Some([path]) = isolated_classpath {
        fs::remove_dir(path)?;
    }
    for root in &module.resources {
        copy_tree(&joined(&module.root, root), &classes, &mut result.stats)?;
    }
    if cacheable {
        store.save(key, &staging)?;
    }
    publish(&classes, &output, &mut result.stats)?;
    publish(&apt, &generated, &mut result.stats)?;
    finish_state(
        &state_path,
        namespace,
        &mut next,
        &output,
        &generated,
        &channel,
        &mut result.stats,
    )?;
    result.abis.insert(module.id.clone(), next.abi);
    result.outputs.insert(module.id.clone(), output);
    Ok(result)
}

/// Constructs a build plan from a locked, verified workspace.
///
/// # Errors
/// Returns an error if the lockfile is stale, dependencies are unavailable, or a module is invalid.
pub fn plan_workspace(
    workspace: &jux_manifest::LoadedWorkspace,
    lock: &jux_manifest::Lockfile,
    dirs: &JuxDirs,
    include_tests: bool,
) -> Result<BuildPlan, BuildError> {
    Ok(plan_workspace_inner(workspace, lock, dirs, include_tests, None)?.0)
}

/// Selects the ordered runtime dependencies retained during planning.
#[derive(Clone, Copy, Debug)]
pub enum RuntimeTarget {
    /// Main execution dependencies.
    Main,
    /// Test execution dependencies.
    Test,
}

/// Plans a workspace and retains runtime entries for execution.
///
/// # Errors
/// Returns an error if the lockfile is stale, dependencies are unavailable, or a module is invalid.
pub fn plan_workspace_with_runtime(
    workspace: &jux_manifest::LoadedWorkspace,
    lock: &jux_manifest::Lockfile,
    dirs: &JuxDirs,
    include_tests: bool,
    target: RuntimeTarget,
) -> Result<
    (
        BuildPlan,
        BTreeMap<String, Vec<jux_resolver::ResolvedEntry>>,
    ),
    BuildError,
> {
    plan_workspace_inner(workspace, lock, dirs, include_tests, Some(target))
}

#[expect(
    clippy::too_many_lines,
    reason = "Main and test plans derive together from each module's resolved graph"
)]
fn plan_workspace_inner(
    workspace: &jux_manifest::LoadedWorkspace,
    lock: &jux_manifest::Lockfile,
    dirs: &JuxDirs,
    include_tests: bool,
    target: Option<RuntimeTarget>,
) -> Result<
    (
        BuildPlan,
        BTreeMap<String, Vec<jux_resolver::ResolvedEntry>>,
    ),
    BuildError,
> {
    if lock.manifest_hash != format!("sha256:{}", workspace.manifest_hash()) {
        return Err(invalid("lockfile does not match workspace manifests"));
    }
    let cas = jux_cache::CasStore::new(dirs.cas_dir());
    let mut plan = BuildPlan::default();
    let mut runtime = BTreeMap::new();
    let mut session = jux_resolver::RestoreSession::new(lock, &cas);
    for module in &workspace.modules {
        let manifest = &module.manifest;
        let graph = session
            .restore(&module.id)
            .map_err(|e| invalid(e.to_string()))?;
        let mut options = vec!["-encoding".into(), manifest.compile.encoding.clone()];
        for (flag, value) in [
            ("--release", &manifest.compile.release),
            ("-source", &manifest.compile.source),
            ("-target", &manifest.compile.target),
        ] {
            if let Some(value) = value {
                options.push(flag.into());
                options.push(value.clone());
            }
        }
        if manifest.compile.parameters {
            options.push("-parameters".into());
        }
        if manifest
            .toolchain
            .as_ref()
            .is_some_and(|toolchain| toolchain.preview)
        {
            options.push("--enable-preview".into());
        }
        options.extend(manifest.compile.args.iter().cloned());
        let mut inputs = Vec::new();
        let policy = if manifest.annotation_processors.is_empty() {
            CachePolicy::CacheablePure
        } else if manifest.annotation_processors.iter().all(|(name, p)| {
            name == "org.projectlombok:lombok"
                || (p.cache.as_deref() == Some("unsafe-allow") && !p.extra_inputs.is_empty())
        }) {
            for (name, p) in &manifest.annotation_processors {
                inputs.extend(p.extra_inputs.iter().map(PathBuf::from));
                if name == "org.projectlombok:lombok" {
                    let mut dir = Some(module.root.as_path());
                    while let Some(current) = dir {
                        let config = current.join("lombok.config");
                        if config.is_file() {
                            inputs.push(config.clone());
                            let text = fs::read_to_string(config)?;
                            if text.lines().any(|line| {
                                line.split('#').next().is_some_and(|s| {
                                    s.split_once('=').is_some_and(|(k, v)| {
                                        k.trim() == "config.stopBubbling"
                                            && v.trim().eq_ignore_ascii_case("true")
                                    })
                                })
                            }) {
                                break;
                            }
                        }
                        dir = current.parent();
                    }
                }
            }
            CachePolicy::CacheableWithDeclaredInputs
        } else {
            CachePolicy::UncacheableByDefault
        };
        let map = |entries: &[jux_resolver::ResolvedEntry]| {
            entries
                .iter()
                .map(|entry| match entry {
                    jux_resolver::ResolvedEntry::ModuleOutput { module_id } => PathEntry::Module {
                        id: module_id.clone(),
                    },
                    jux_resolver::ResolvedEntry::ExternalJar {
                        path,
                        digest,
                        logical_filename,
                    } => PathEntry::Jar {
                        path: path.clone(),
                        digest: digest.to_string(),
                        logical_filename: logical_filename.clone(),
                    },
                })
                .collect::<Vec<_>>()
        };
        let modular = manifest
            .sources
            .main
            .iter()
            .any(|root| module.root.join(root).join("module-info.java").is_file());
        let dependencies = map(&graph.compile);
        let (classpath, modulepath) = if modular {
            (Vec::new(), dependencies)
        } else {
            (dependencies, Vec::new())
        };
        let main = ModulePlan {
            id: module.id.clone(),
            root: module.root.clone(),
            sources: manifest.sources.main.iter().map(PathBuf::from).collect(),
            resources: manifest
                .sources
                .resources
                .iter()
                .map(PathBuf::from)
                .collect(),
            classpath,
            modulepath,
            processor_path: map(&graph.processor),
            options: options.clone(),
            cache_policy: policy.clone(),
            declared_inputs: inputs.clone(),
            test: false,
        };
        plan.modules.push(main);
        if include_tests {
            let mut classpath = vec![PathEntry::Module {
                id: module.id.clone(),
            }];
            classpath.extend(map(&graph.test_compile));
            plan.modules.push(ModulePlan {
                id: format!("{}#test", module.id),
                root: module.root.clone(),
                sources: manifest.sources.test.iter().map(PathBuf::from).collect(),
                resources: manifest
                    .sources
                    .test_resources
                    .iter()
                    .map(PathBuf::from)
                    .collect(),
                classpath,
                modulepath: Vec::new(),
                processor_path: map(&graph.processor),
                options,
                cache_policy: policy,
                declared_inputs: inputs,
                test: true,
            });
        }
        if let Some(target) = target {
            let entries = match target {
                RuntimeTarget::Main => graph.runtime,
                RuntimeTarget::Test => graph.test_runtime,
            };
            runtime.insert(module.id.clone(), entries);
        }
    }
    Ok((plan, runtime))
}

/// Constructs ordered physical paths for launching a module, preserving duplicates.
///
/// # Errors
/// Returns an error for unresolved modules or invalid archive names.
pub fn runtime_paths(
    entries: &[PathEntry],
    outputs: &BTreeMap<String, PathBuf>,
    dirs: &JuxDirs,
    module_path: bool,
) -> Result<Vec<PathBuf>, BuildError> {
    entries
        .iter()
        .map(|entry| match entry {
            PathEntry::Module { id } => outputs
                .get(id)
                .cloned()
                .ok_or_else(|| invalid(format!("missing dependency module {id}"))),
            PathEntry::Jar {
                path,
                digest,
                logical_filename,
            } if module_path => {
                let digest = digest
                    .parse()
                    .map_err(|e| invalid(format!("invalid archive digest: {e}")))?;
                Ok(jux_cache::materialize_modulepath_jar(
                    path,
                    &dirs.modulepath_cache_dir(),
                    digest,
                    logical_filename,
                )?)
            }
            PathEntry::Jar { path, .. } => Ok(path.clone()),
        })
        .collect()
}

/// Aggregate result produced by the embedded test launcher.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TestSuiteReport {
    /// Discovered test descriptors, including dynamic registrations.
    pub discovered_tests: u64,
    /// Executed test invocations.
    pub executed_invocations: u64,
    /// Successful invocations.
    pub passed: u64,
    /// Failed invocations.
    pub failed: u64,
    /// Skipped tests.
    pub skipped: u64,
    /// Aborted invocations.
    pub aborted: u64,
    /// Failure messages.
    pub failures: Vec<String>,
}

/// Controls the test JVM's arguments, filtering, working directory, and environment.
#[derive(Clone, Debug)]
pub struct TestRunOptions<'a> {
    /// Arguments passed to the test JVM.
    pub jvm_args: &'a [String],
    /// Optional test name filter.
    pub filter: Option<&'a str>,
    /// Working directory for the test JVM.
    pub cwd: &'a Path,
    /// Environment variables retained by the test JVM, or all variables if absent.
    pub env_allowlist: Option<&'a [String]>,
}

const TEST_RUNNER_SOURCES: &[(&str, &str)] = &[(
    "dev/jux/testrunner/TestRunner.java",
    include_str!("../java/dev/jux/testrunner/TestRunner.java"),
)];
const TEST_RUNNER_RELEASE: u16 = 8;

fn runner_identity_for(sources: &[(&str, &str)], release: u16) -> jux_base::Digest {
    let mut hash = jux_base::DigestHasher::new_domain("jux.test-runner.identity.v1");
    hash.update_u16(release);
    for (path, content) in sources {
        hash.update_bytes(path.as_bytes());
        hash.update_bytes(content.as_bytes());
    }
    hash.finalize()
}

/// Identifies the embedded test runner sources and Java target without compiling them.
pub fn runner_identity() -> jux_base::Digest {
    static IDENTITY: std::sync::LazyLock<jux_base::Digest> =
        std::sync::LazyLock::new(|| runner_identity_for(TEST_RUNNER_SOURCES, TEST_RUNNER_RELEASE));
    *IDENTITY
}

/// Executes tests from a compiled output directory using its ordered runtime classpath.
///
/// # Errors
/// Returns an error if the launcher cannot be compiled, launched, or decoded.
pub fn run_tests(
    classes: &Path,
    classpath: &[PathBuf],
    jdk: &InstalledJdk,
    host: &InstalledJdk,
    dirs: &JuxDirs,
    options: &TestRunOptions<'_>,
) -> Result<TestSuiteReport, BuildError> {
    let mut files = Vec::new();
    collect(classes, &mut BuildWorkloadStats::default(), &mut files)?;
    if !files
        .iter()
        .any(|path| path.extension().is_some_and(|ext| ext == "class"))
    {
        return Ok(TestSuiteReport::default());
    }
    let executable = |home: &Path, name: &str| {
        home.join("bin").join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        })
    };
    let runtime = jux_javacd::compile_embedded_runtime_release(
        &executable(&host.home, "javac"),
        dirs.cache_dir(),
        "testrunner",
        TEST_RUNNER_SOURCES,
        TEST_RUNNER_RELEASE,
    )?;
    let mut paths = vec![runtime, classes.to_path_buf()];
    paths.extend_from_slice(classpath);
    let scratch = StagingDir::new_in(dirs.runtime_dir(), "testrunner-")?;
    let report_file = scratch.path().join("report.json");
    let mut args = options.jvm_args.to_vec();
    args.extend([
        "-classpath".into(),
        path_arg(&paths)?,
        "dev.jux.testrunner.TestRunner".into(),
        path_text(dunce::simplified(classes))?.into(),
        options.filter.unwrap_or("").into(),
        path_text(dunce::simplified(&report_file))?.into(),
    ]);
    let argfile = scratch.path().join("testrunner.args");
    let argfile_supported = jdk
        .feature_release()
        .map_err(|e| invalid(e.to_string()))?
        .feature()
        >= 9;
    let mut command = std::process::Command::new(executable(&jdk.home, "java"));
    command.current_dir(options.cwd);
    if argfile_supported {
        jux_cache::write_argfile(&argfile, &args)?;
        command.arg(format!("@{}", path_text(&argfile)?));
    } else {
        command.args(&args);
    }
    if let Some(allowlist) = options.env_allowlist {
        command.env_clear();
        for name in allowlist {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        if cfg!(windows) {
            for name in ["SystemRoot", "WINDIR"] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
        }
    }
    let output = command.output()?;
    let report_bytes = fs::read(&report_file).map_err(|_| {
        let diagnostics = if output.stderr.is_empty() {
            String::from_utf8_lossy(&output.stdout)
        } else {
            String::from_utf8_lossy(&output.stderr)
        };
        invalid(format!("test launcher failed: {diagnostics}"))
    })?;
    let report: TestSuiteReport = serde_json::from_slice(&report_bytes)
        .map_err(|e| invalid(format!("invalid test report: {e}")))?;
    if !output.status.success() && report.failed == 0 {
        return Err(invalid(format!(
            "test launcher exited with {}",
            output.status
        )));
    }
    Ok(report)
}

#[derive(Clone, Copy)]
enum GlobToken {
    DoubleStarSlash,
    DoubleStar,
    SingleStar,
    Question,
    Literal(u8),
}

fn tokenize_glob(pattern: &[u8]) -> Vec<GlobToken> {
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < pattern.len() {
        let token = match pattern[index] {
            b'*' if pattern.get(index + 1) == Some(&b'*') => {
                if pattern.get(index + 2) == Some(&b'/') {
                    index += 3;
                    GlobToken::DoubleStarSlash
                } else {
                    index += 2;
                    GlobToken::DoubleStar
                }
            }
            b'*' => {
                index += 1;
                GlobToken::SingleStar
            }
            b'?' => {
                index += 1;
                GlobToken::Question
            }
            byte => {
                index += 1;
                GlobToken::Literal(byte)
            }
        };
        if matches!(token, GlobToken::DoubleStar | GlobToken::DoubleStarSlash)
            && matches!(
                tokens.last(),
                Some(GlobToken::DoubleStar | GlobToken::DoubleStarSlash)
            )
        {
            continue;
        }
        tokens.push(token);
    }
    tokens
}

// Matches `pattern` against `text` in `O(|pattern| * |text|)` time with a
// rolling DP row, avoiding the exponential backtracking of recursive `*`.
fn glob_match(pattern: &[u8], text: &[u8]) -> bool {
    let n = text.len();
    let mut dp = vec![false; n + 1];
    dp[0] = true;
    let mut next = vec![false; n + 1];
    for token in tokenize_glob(pattern) {
        match token {
            GlobToken::Literal(expected) => {
                next[0] = false;
                for (j, &byte) in text.iter().enumerate() {
                    next[j + 1] = dp[j] && byte == expected;
                }
            }
            GlobToken::Question => {
                next[0] = false;
                for (j, &byte) in text.iter().enumerate() {
                    next[j + 1] = dp[j] && byte != b'/';
                }
            }
            GlobToken::SingleStar => {
                next[0] = dp[0];
                for (j, &byte) in text.iter().enumerate() {
                    next[j + 1] = dp[j + 1] || (next[j] && byte != b'/');
                }
            }
            // The old recursive matcher lets `**` consume any prefix and then
            // retries the `**/` zero-segment shortcut at the resulting
            // position, so `**/` behaves exactly like `**` for any remainder.
            GlobToken::DoubleStar | GlobToken::DoubleStarSlash => {
                next[0] = dp[0];
                for (j, _) in text.iter().enumerate() {
                    next[j + 1] = dp[j + 1] || next[j];
                }
            }
        }
        std::mem::swap(&mut dp, &mut next);
    }
    dp[n]
}
fn task_pattern_escapes(value: &str) -> bool {
    Path::new(value).is_absolute()
        || value.starts_with('/')
        || Path::new(value).components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
}

fn normalize_task_pattern(pattern: &str) -> Result<String, BuildError> {
    if task_pattern_escapes(pattern) {
        return Err(invalid(format!("task glob escapes module: {pattern}")));
    }
    let mut normalized = pattern;
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest;
    }
    while let Some(rest) = normalized.strip_suffix('/') {
        normalized = rest;
    }
    if task_pattern_escapes(normalized) {
        return Err(invalid(format!("task glob escapes module: {pattern}")));
    }
    if normalized.is_empty() || normalized == "." {
        return Err(invalid(format!(
            "task pattern must name a file, directory, or glob: {pattern:?}"
        )));
    }
    Ok(normalized.to_owned())
}

fn rel_in_directory(rel: &str, directory: &str) -> bool {
    rel.strip_prefix(directory)
        .is_some_and(|suffix| suffix.starts_with('/'))
}

/// Returns true when any component of `root/relative` is a symlink.
/// Components are checked one at a time so ancestor symlinks are never followed.
fn task_path_has_symlink(root: &Path, relative: &str) -> bool {
    let mut current = root.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(part) => current.push(part),
            _ => return true,
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

/// Collects regular files under `dir` for task glob hashing.
/// Symlinks (including `dir` itself) are ignored and never followed.
/// `max_subdirs` bounds directory recursion below `dir` (None = unlimited).
fn collect_task_files(
    dir: &Path,
    max_subdirs: Option<usize>,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_file() {
        files.push(dir.to_path_buf());
        return Ok(());
    }
    if !metadata.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?; // does not follow symlinks
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_file() {
            files.push(path);
        } else if file_type.is_dir() {
            match max_subdirs {
                Some(0) => {}
                Some(depth) => collect_task_files(&path, Some(depth - 1), files)?,
                None => collect_task_files(&path, None, files)?,
            }
        }
    }
    Ok(())
}

fn task_digest(
    root: &Path,
    patterns: &[String],
    hasher: &mut blake3::Hasher,
) -> Result<bool, BuildError> {
    let mut found = false;
    for raw_pattern in patterns {
        let pattern = normalize_task_pattern(raw_pattern)?;
        feed(hasher, &pattern);

        let wildcard = pattern.find(['*', '?']);
        let base_rel = wildcard.map_or(pattern.as_str(), |wildcard| {
            let prefix = &pattern[..wildcard];
            prefix.rsplit_once('/').map_or("", |(dir, _)| dir)
        });
        if task_path_has_symlink(root, base_rel) {
            continue;
        }

        let exact_path = root.join(&pattern);
        let exact_dir = wildcard.is_none()
            && fs::symlink_metadata(&exact_path)
                .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
        if exact_dir {
            found = true;
        }

        let (base, max_subdirs) = if wildcard.is_some() {
            let base = root.join(base_rel);
            let max_subdirs = if pattern.contains("**") {
                None
            } else {
                let base_segments = base_rel
                    .split('/')
                    .filter(|segment| !segment.is_empty())
                    .count();
                let pattern_dir_segments = pattern.matches('/').count();
                Some(pattern_dir_segments.saturating_sub(base_segments))
            };
            (base, max_subdirs)
        } else {
            (exact_path, if exact_dir { None } else { Some(0) })
        };

        let mut files = Vec::new();
        collect_task_files(&base, max_subdirs, &mut files)?;
        files.sort();
        for file in files {
            let rel = file
                .strip_prefix(root)
                .map_err(|e| invalid(e.to_string()))?;
            let rel = path_text(rel)?.replace('\\', "/");
            if glob_match(pattern.as_bytes(), rel.as_bytes())
                || (exact_dir && rel_in_directory(&rel, &pattern))
            {
                found = true;
                feed(hasher, &rel);
                hasher.update(blake3::hash(&fs::read(file)?).as_bytes());
            }
        }
    }
    Ok(found)
}

fn task_visit(
    module: &jux_manifest::WorkspaceModule,
    name: &str,
    no_cache: bool,
    active: &mut BTreeSet<String>,
    done: &mut BTreeSet<String>,
    cached: &mut Vec<String>,
) -> Result<(), BuildError> {
    if done.contains(name) {
        return Ok(());
    }
    if !active.insert(name.to_owned()) {
        return Err(invalid(format!("task dependency cycle at {name}")));
    }
    let task = module
        .manifest
        .tasks
        .get(name)
        .ok_or_else(|| invalid(format!("unknown task {name}")))?;
    for dep in &task.depends {
        task_visit(module, dep, no_cache, active, done, cached)?;
    }
    let mut input = blake3::Hasher::new();
    feed(&mut input, "jux.task.v1");
    feed(&mut input, task.run.as_deref().unwrap_or(""));
    feed(&mut input, task.cwd.as_deref().unwrap_or(""));
    for (key, value) in &task.env {
        feed(&mut input, key);
        feed(&mut input, value);
    }
    task_digest(&module.root, &task.inputs, &mut input)?;
    let mut output = blake3::Hasher::new();
    let outputs_exist = task_digest(&module.root, &task.outputs, &mut output)?;
    let cache_path = module.root.join("target/jux/state").join(format!(
        "task-{}.txt",
        blake3::hash(name.as_bytes()).to_hex()
    ));
    ensure_task_state_safe(&module.root, &cache_path)?;
    let key = format!(
        "{}:{}",
        input.finalize().to_hex(),
        output.finalize().to_hex()
    );
    let cacheable =
        !no_cache && !task.inputs.is_empty() && !task.outputs.is_empty() && outputs_exist;
    if !cacheable || fs::read_to_string(&cache_path).ok().as_deref() != Some(key.as_str()) {
        if let Some(command) = &task.run {
            let mut process = if cfg!(windows) {
                let mut p = std::process::Command::new("cmd");
                p.args(["/C", command]);
                p
            } else {
                let mut p = std::process::Command::new("sh");
                p.args(["-c", command]);
                p
            };
            process
                .current_dir(
                    task.cwd
                        .as_ref()
                        .map_or_else(|| module.root.clone(), |cwd| module.root.join(cwd)),
                )
                .envs(&task.env);
            let status = process.status()?;
            if !status.success() {
                return Err(invalid(format!("task {name} failed with {status}")));
            }
        }
        if !no_cache && !task.inputs.is_empty() && !task.outputs.is_empty() {
            let mut output = blake3::Hasher::new();
            if task_digest(&module.root, &task.outputs, &mut output)? {
                ensure_task_state_safe(&module.root, &cache_path)?;
                if let Some(parent) = cache_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(
                    cache_path,
                    format!(
                        "{}:{}",
                        input.finalize().to_hex(),
                        output.finalize().to_hex()
                    ),
                )?;
            }
        }
    } else {
        cached.push(name.to_owned());
    }
    active.remove(name);
    done.insert(name.to_owned());
    Ok(())
}

/// Executes a named task and its prerequisites, caching only declared input/output tasks.
///
/// Returns the names of tasks whose cached results were reused, in execution order.
///
/// # Errors
/// Returns an error for invalid dependencies, unsafe patterns, I/O, or a failed command.
pub fn task(
    workspace: &jux_manifest::LoadedWorkspace,
    module_id: &str,
    name: &str,
    no_cache: bool,
) -> Result<Vec<String>, BuildError> {
    let root_module;
    let module = if module_id.is_empty() {
        root_module = jux_manifest::WorkspaceModule {
            id: String::new(),
            root: workspace.root.clone(),
            manifest: workspace.manifest.clone(),
        };
        &root_module
    } else {
        workspace
            .modules
            .iter()
            .find(|m| m.id == module_id)
            .ok_or_else(|| invalid(format!("unknown module {module_id}")))?
    };
    let mut cached = Vec::new();
    task_visit(
        module,
        name,
        no_cache,
        &mut BTreeSet::new(),
        &mut BTreeSet::new(),
        &mut cached,
    )?;
    Ok(cached)
}

#[cfg(test)]
mod runner_identity_tests {
    use super::runner_identity_for;

    #[test]
    fn runner_identity_tracks_sources_and_release() {
        let original = runner_identity_for(&[("runner.java", "original")], 8);
        assert_eq!(
            original,
            runner_identity_for(&[("runner.java", "original")], 8)
        );
        assert_ne!(
            original,
            runner_identity_for(&[("runner.java", "changed")], 8)
        );
        assert_ne!(
            original,
            runner_identity_for(&[("other.java", "original")], 8)
        );
        assert_ne!(
            original,
            runner_identity_for(&[("runner.java", "original")], 11)
        );
        assert_ne!(
            runner_identity_for(&[("a", "bc")], 8),
            runner_identity_for(&[("ab", "c")], 8)
        );
    }
}

#[cfg(test)]
mod glob_tests {
    use std::time::{Duration, Instant};

    use super::glob_match;

    fn reference_glob_match(pattern: &[u8], text: &[u8]) -> bool {
        if pattern.is_empty() {
            return text.is_empty();
        }
        if pattern[0] == b'*' {
            let double = pattern.get(1) == Some(&b'*');
            let rest = &pattern[if double { 2 } else { 1 }..];
            if double && rest.first() == Some(&b'/') && reference_glob_match(&rest[1..], text) {
                return true;
            }
            return reference_glob_match(rest, text)
                || (!text.is_empty()
                    && (double || text[0] != b'/')
                    && reference_glob_match(pattern, &text[1..]));
        }
        !text.is_empty()
            && (pattern[0] == text[0] || (pattern[0] == b'?' && text[0] != b'/'))
            && reference_glob_match(&pattern[1..], &text[1..])
    }

    fn collect_byte_sequences(
        alphabet: &[u8],
        max_len: usize,
        prefix: &mut Vec<u8>,
        visit: &mut impl FnMut(&[u8]),
    ) {
        visit(prefix);
        if prefix.len() == max_len {
            return;
        }
        for &byte in alphabet {
            prefix.push(byte);
            collect_byte_sequences(alphabet, max_len, prefix, visit);
            prefix.pop();
        }
    }

    fn byte_sequences(alphabet: &[u8], max_len: usize) -> Vec<Vec<u8>> {
        let mut sequences = Vec::new();
        let mut prefix = Vec::new();
        collect_byte_sequences(alphabet, max_len, &mut prefix, &mut |sequence| {
            sequences.push(sequence.to_vec());
        });
        sequences
    }

    #[test]
    fn matches_expected_task_glob_cases() {
        let cases: &[(&[u8], &[u8], bool)] = &[
            (b"", b"", true),
            (b"", b"a", false),
            (b"*", b"", true),
            (b"*", b"abc", true),
            (b"*", b"a/b", false),
            (b"**", b"", true),
            (b"**", b"a", true),
            (b"**", b"a/b", true),
            (b"**/", b"", true),
            (b"**/", b"a/b", true),
            (b"**/Foo.java", b"Foo.java", true),
            (b"**/Foo.java", b"a/b/Foo.java", true),
            (b"**/Foo.java", b"a/b/Foo.txt", false),
            (b"src/**/test/*.java", b"src/test/A.java", true),
            (b"src/**/test/*.java", b"src/a/b/test/A.java", true),
            (b"src/**/test/*.java", b"src/a/b/test/sub/A.java", false),
            (b"a/**/b", b"a/b", true),
            (b"a/**/b", b"a/x/y/b", true),
            (b"a/**/b", b"ab", false),
            (b"a?c", b"abc", true),
            (b"a?c", b"a/c", false),
            (b"a?c", b"ac", false),
            (b"a**b", b"a/x/b", true),
            (b"a**b", b"ab", true),
            (b"a**b", b"a/x/c", false),
        ];
        for &(pattern, text, expected) in cases {
            assert_eq!(
                glob_match(pattern, text),
                expected,
                "pattern {:?} against text {:?}",
                String::from_utf8_lossy(pattern),
                String::from_utf8_lossy(text),
            );
        }
    }

    #[test]
    fn matches_reference_matcher_exhaustively() {
        let patterns = byte_sequences(b"*/?ab", 4);
        let texts = byte_sequences(b"a/b", 4);
        for pattern in &patterns {
            for text in &texts {
                assert_eq!(
                    glob_match(pattern, text),
                    reference_glob_match(pattern, text),
                    "pattern {:?}, text {:?}",
                    String::from_utf8_lossy(pattern),
                    String::from_utf8_lossy(text),
                );
            }
        }

        let longer_patterns = byte_sequences(b"*/a", 6);
        let longer_texts = byte_sequences(b"a/", 4);
        for pattern in &longer_patterns {
            for text in &longer_texts {
                assert_eq!(
                    glob_match(pattern, text),
                    reference_glob_match(pattern, text),
                    "pattern {:?}, text {:?}",
                    String::from_utf8_lossy(pattern),
                    String::from_utf8_lossy(text),
                );
            }
        }
    }

    #[test]
    fn rejects_adversarial_backtracking_quickly() {
        let pattern = b"**/*a*/*a*/*a*/*a*/*a*/*b";
        let text = "a/".repeat(40) + &"a".repeat(60) + "c";
        let start = Instant::now();
        assert!(!glob_match(pattern, text.as_bytes()));
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "glob_match on adversarial path took {elapsed:?}"
        );
    }
}

#[cfg(test)]
mod task_pattern_tests {
    use std::fs;

    use super::{collect_task_files, normalize_task_pattern};

    #[test]
    fn normalizes_equivalent_pattern_spellings() {
        for pattern in ["src/", "./src/", "./src", "././src/"] {
            assert_eq!(
                normalize_task_pattern(pattern).expect("valid pattern"),
                "src",
                "pattern {pattern:?}"
            );
        }
        for pattern in [
            "", ".", "./", "../x", "/abs", "a/../b", ".//tmp", ".//", "./../x", "//abs",
        ] {
            assert!(
                normalize_task_pattern(pattern).is_err(),
                "pattern {pattern:?} should be rejected"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_prefix_and_root_patterns() {
        for pattern in [
            "C:relative",
            "C:\\abs",
            "\\\\server\\share",
            "\\root",
            "./\\root",
        ] {
            assert!(
                normalize_task_pattern(pattern).is_err(),
                "pattern {pattern:?} should be rejected"
            );
        }
    }

    #[test]
    fn bounds_subdirectory_recursion() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        fs::write(root.join("a.txt"), "a").expect("write a");
        fs::create_dir(root.join("sub")).expect("create sub");
        fs::write(root.join("sub/b.txt"), "b").expect("write b");
        fs::create_dir(root.join("sub/deep")).expect("create deep");
        fs::write(root.join("sub/deep/c.txt"), "c").expect("write c");

        let collect_relative = |max_subdirs: Option<usize>| {
            let mut files = Vec::new();
            collect_task_files(root, max_subdirs, &mut files).expect("collect");
            let mut relative: Vec<String> = files
                .iter()
                .map(|path| {
                    path.strip_prefix(root)
                        .expect("under root")
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect();
            relative.sort();
            relative
        };

        assert_eq!(collect_relative(Some(0)), ["a.txt"]);
        assert_eq!(collect_relative(Some(1)), ["a.txt", "sub/b.txt"]);
        assert_eq!(
            collect_relative(None),
            ["a.txt", "sub/b.txt", "sub/deep/c.txt"]
        );
    }

    #[test]
    fn ignores_symlinks_in_task_collection() {
        #[cfg(unix)]
        {
            let temp = tempfile::tempdir().expect("tempdir");
            let root = temp.path();
            let outside = root.join("outside");
            let dir = root.join("a");
            fs::create_dir(&dir).expect("create dir");
            fs::create_dir(&outside).expect("create outside");
            fs::write(dir.join("real.txt"), "real").expect("write real");
            fs::write(outside.join("leak.txt"), "leak").expect("write leak");
            std::os::unix::fs::symlink(outside.join("leak.txt"), dir.join("link.txt"))
                .expect("link file");
            std::os::unix::fs::symlink(&outside, dir.join("link_dir")).expect("link dir");

            let mut files = Vec::new();
            collect_task_files(&dir, None, &mut files).expect("collect");
            assert_eq!(files, [dir.join("real.txt")]);
            let mut symlink_files = Vec::new();
            collect_task_files(&dir.join("link_dir"), None, &mut symlink_files)
                .expect("collect symlink dir");
            assert_eq!(symlink_files, Vec::<std::path::PathBuf>::new());
            let mut symlink_file = Vec::new();
            collect_task_files(&dir.join("link.txt"), Some(0), &mut symlink_file)
                .expect("collect symlink file");
            assert_eq!(symlink_file, Vec::<std::path::PathBuf>::new());
        }
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinked_ancestors_in_task_paths() {
        use std::os::unix::fs::symlink;

        use super::{task_digest, task_path_has_symlink};

        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        let outside = root.join("outside");
        fs::create_dir_all(outside.join("sub")).expect("create outside");
        fs::create_dir_all(root.join("src")).expect("create src");
        fs::write(outside.join("leak.java"), "leak").expect("write leak");
        fs::write(outside.join("sub/Secret.java"), "secret").expect("write secret");
        symlink(&outside, root.join("src/link")).expect("link dir");

        assert!(task_path_has_symlink(root, "src/link"));
        assert!(task_path_has_symlink(root, "src/link/leak.java"));
        assert!(task_path_has_symlink(root, "src/link/sub"));
        assert!(!task_path_has_symlink(root, "src"));
        assert!(!task_path_has_symlink(root, "src/missing/leak.java"));

        for pattern in [
            "src/link/leak.java",
            "src/link/sub",
            "src/link/sub/*.java",
            "src/link/**",
        ] {
            let mut hasher = blake3::Hasher::new();
            assert!(
                !task_digest(root, &[pattern.to_owned()], &mut hasher).expect("digest"),
                "found files through symlink for {pattern}"
            );
            fs::write(outside.join("leak.java"), format!("changed {pattern}")).expect("write leak");
            let mut after = blake3::Hasher::new();
            assert!(!task_digest(root, &[pattern.to_owned()], &mut after).expect("digest"));
            assert_eq!(
                hasher.finalize(),
                after.finalize(),
                "digest changed with outside content for {pattern}"
            );
        }
    }

    #[test]
    fn missing_base_is_empty_not_error() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut files = Vec::new();
        collect_task_files(&temp.path().join("missing"), None, &mut files).expect("collect");
        assert_eq!(files, Vec::<std::path::PathBuf>::new());
    }
}

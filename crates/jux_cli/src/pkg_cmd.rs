//! Lock and inspect the ordered workspace dependency graph.

use std::collections::BTreeSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::{Args, ValueEnum};
use jux_base::ReleaseTarget;
use jux_cache::{FileLockGuard, JuxDirs};
use jux_jdk::JdkManager;
use jux_manifest::{LoadedWorkspace, Lockfile, Manifest, ResolutionProfile, WorkspaceModule};
use jux_maven::{GroupArtifact, MavenVersion, Repository, RepositoryClient};
use toml_edit::{DocumentMut, Item, Table, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, System, ZipWriter};

use crate::build_cmd::{self, ExecutionOptions};
use crate::file_io;

#[derive(Debug, Args)]
pub(crate) struct LockArgs {
    /// Check that the existing lockfile matches the manifests without changing it.
    #[arg(long)]
    check: bool,
    /// Do not contact repositories.
    #[arg(long)]
    offline: bool,
}

#[derive(Debug, Args)]
pub(crate) struct SyncArgs {
    #[command(flatten)]
    pub(crate) lock: LockOptions,
}

#[derive(Debug, Args, Clone, Default)]
pub(crate) struct LockOptions {
    /// Require a fresh lockfile; never change it.
    #[arg(long)]
    pub(crate) locked: bool,
    /// Do not contact repositories or install a JDK.
    #[arg(long)]
    pub(crate) offline: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum, Default)]
enum Scope {
    #[default]
    Compile,
    Runtime,
    TestCompile,
    #[value(alias = "test")]
    TestRuntime,
    Processor,
}

#[derive(Debug, Args)]
pub(crate) struct TreeArgs {
    /// Limit output to the selected workspace package.
    #[arg(short, long)]
    package: Option<String>,
    /// Ordered dependency path to display.
    #[arg(long, value_enum, default_value = "compile")]
    scope: Scope,
}

#[derive(Debug, Args)]
pub(crate) struct InitArgs {
    /// Package name (defaults to the current directory name).
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    /// Maven group and Java package (defaults to `com.example`).
    #[arg(long, value_name = "GROUP")]
    group: Option<String>,
    /// Create a library project without a main class.
    #[arg(long, conflicts_with = "bin")]
    lib: bool,
    /// Create an executable project with a main class (default).
    #[arg(long, conflicts_with = "lib")]
    bin: bool,
}

#[derive(Debug, Args, Clone, Copy, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the CLI exposes one boolean flag per manifest dependency section"
)]
pub(crate) struct ScopeArgs {
    /// Target `[test-dependencies]`.
    #[arg(long)]
    dev: bool,
    /// Target `[runtime-dependencies]`.
    #[arg(long)]
    runtime: bool,
    /// Target `[provided-dependencies]`.
    #[arg(long)]
    provided: bool,
    /// Target `[annotation-processors]`.
    #[arg(long)]
    processor: bool,
    /// Target `[boms]`.
    #[arg(long)]
    bom: bool,
}

impl ScopeArgs {
    fn section(self) -> Result<&'static str> {
        let selected = [
            (self.dev, "test-dependencies"),
            (self.runtime, "runtime-dependencies"),
            (self.provided, "provided-dependencies"),
            (self.processor, "annotation-processors"),
            (self.bom, "boms"),
        ];
        let mut chosen = None;
        for (flag, section) in selected {
            if flag {
                ensure!(
                    chosen.is_none(),
                    "--dev, --runtime, --provided, --processor, and --bom are mutually exclusive"
                );
                chosen = Some(section);
            }
        }
        Ok(chosen.unwrap_or("dependencies"))
    }
}

#[derive(Debug, Args)]
pub(crate) struct AddArgs {
    /// Maven coordinate: `group:artifact[:version]`.
    #[arg(value_name = "COORDINATE")]
    coordinate: String,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Select the workspace package whose manifest is edited.
    #[arg(short, long, value_name = "PACKAGE")]
    package: Option<String>,
    /// Do not contact repositories (requires an explicit version).
    #[arg(long)]
    offline: bool,
    /// Update `jux.toml` without refreshing `jux.lock`.
    #[arg(long)]
    no_sync: bool,
}

#[derive(Debug, Args)]
pub(crate) struct RemoveArgs {
    /// Maven coordinate: `group:artifact`.
    #[arg(value_name = "COORDINATE")]
    coordinate: String,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Select the workspace package whose manifest is edited.
    #[arg(short, long, value_name = "PACKAGE")]
    package: Option<String>,
    /// Update `jux.toml` without refreshing `jux.lock`.
    #[arg(long)]
    no_sync: bool,
}

#[derive(Debug, Args)]
pub(crate) struct PackArgs {
    /// Select a workspace package.
    #[arg(short, long, value_name = "PACKAGE")]
    package: Option<String>,
    #[command(flatten)]
    lock: LockOptions,
    /// Compile with a direct javac subprocess instead of the resident daemon.
    #[arg(long)]
    no_daemon: bool,
}

pub(crate) fn workspace() -> Result<LoadedWorkspace> {
    let cwd = env::current_dir()?;
    LoadedWorkspace::load(&cwd)
        .with_context(|| format!("cannot load workspace from {}", cwd.display()))
}

pub(crate) fn select_module<'workspace>(
    workspace: &'workspace LoadedWorkspace,
    package: &str,
) -> Result<&'workspace WorkspaceModule> {
    if let Some(module) = workspace.modules.iter().find(|module| module.id == package) {
        return Ok(module);
    }
    let mut by_name = workspace.modules.iter().filter(|module| {
        module
            .manifest
            .package
            .as_ref()
            .and_then(|p| p.name.as_deref())
            == Some(package)
    });
    let module = by_name
        .next()
        .with_context(|| format!("unknown package {package:?}"))?;
    ensure!(
        by_name.next().is_none(),
        "ambiguous package {package:?}; use its full module ID"
    );
    Ok(module)
}

pub(crate) fn current_module<'workspace>(
    workspace: &'workspace LoadedWorkspace,
    cwd: &std::path::Path,
) -> Result<&'workspace WorkspaceModule> {
    if let Some(module) = workspace
        .modules
        .iter()
        .filter(|m| cwd.starts_with(&m.root))
        .max_by_key(|m| m.root.components().count())
    {
        return Ok(module);
    }
    match workspace.modules.as_slice() {
        [module] => Ok(module),
        _ => bail!("select a workspace module with --package"),
    }
}

fn read_lock(workspace: &LoadedWorkspace) -> Result<Option<Lockfile>> {
    let path = workspace.root.join("jux.lock");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    let lock = Lockfile::from_toml(&text).with_context(|| format!("invalid {}", path.display()))?;
    let fresh = lock.manifest_hash == format!("sha256:{}", workspace.manifest_hash());
    Ok(fresh.then_some(lock))
}

fn require_lock(workspace: &LoadedWorkspace) -> Result<Lockfile> {
    read_lock(workspace)?.context("jux.lock is absent or stale; run `jux lock`")
}

pub(crate) fn sync_lock(
    workspace: &LoadedWorkspace,
    dirs: &JuxDirs,
    options: &LockOptions,
) -> Result<Lockfile> {
    let lock = if options.locked {
        require_lock(workspace)?
    } else if let Some(lock) = read_lock(workspace)? {
        lock
    } else {
        let path = workspace.root.join("jux.lock");
        let _guard = FileLockGuard::acquire_project_config(&path)?;
        if let Some(lock) = read_lock(workspace)? {
            lock
        } else {
            let lock = if options.offline {
                jux_resolver::resolve_workspace_offline(workspace, dirs)?
            } else {
                jux_resolver::resolve_workspace(workspace, dirs)?
            };
            lock.save(&path)?;
            lock
        }
    };
    let repositories = jux_resolver::configured_repositories(workspace);
    jux_resolver::ensure_locked_artifacts(&lock, dirs, options.offline, &repositories)?;
    Ok(lock)
}

pub(crate) fn lock(args: &LockArgs) -> Result<ExitCode> {
    let workspace = workspace()?;
    if args.check {
        require_lock(&workspace)?;
    } else {
        sync_lock(
            &workspace,
            &JuxDirs::discover()?,
            &LockOptions {
                offline: args.offline,
                locked: false,
            },
        )?;
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn sync(args: &SyncArgs) -> Result<ExitCode> {
    sync_lock(&workspace()?, &JuxDirs::discover()?, &args.lock)?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn tree(args: &TreeArgs) -> Result<ExitCode> {
    let workspace = workspace()?;
    let lock = require_lock(&workspace)?;
    let package = args
        .package
        .as_deref()
        .map(|id| select_module(&workspace, id))
        .transpose()?;
    let scope = match args.scope {
        Scope::Compile => jux_resolver::TreeScope::Compile,
        Scope::Runtime => jux_resolver::TreeScope::Runtime,
        Scope::TestCompile => jux_resolver::TreeScope::TestCompile,
        Scope::TestRuntime => jux_resolver::TreeScope::TestRuntime,
        Scope::Processor => jux_resolver::TreeScope::Processor,
    };
    let mut out = io::stdout().lock();
    for module in lock.target_modules(std::env::consts::OS, std::env::consts::ARCH) {
        if package.is_some_and(|package| package.id != module.id) {
            continue;
        }
        let tree = jux_resolver::locked_dependency_tree(&workspace, &lock, &module.id, scope)
            .with_context(|| format!("cannot build dependency tree for {}", module.id))?;
        write_tree(&mut out, &tree)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn write_tree(out: &mut impl Write, tree: &jux_resolver::DependencyTreeNode) -> io::Result<()> {
    let label = &tree.label;
    writeln!(out, "{label}")?;
    write_tree_children(out, &tree.children, "")
}

fn write_tree_children(
    out: &mut impl Write,
    children: &[jux_resolver::DependencyTreeNode],
    prefix: &str,
) -> io::Result<()> {
    for (index, child) in children.iter().enumerate() {
        let last = index + 1 == children.len();
        let connector = if last { "└── " } else { "├── " };
        let marker = if child.shared { " (*)" } else { "" };
        let label = &child.label;
        writeln!(out, "{prefix}{connector}{label}{marker}")?;
        let child_prefix = if last {
            format!("{prefix}    ")
        } else {
            format!("{prefix}│   ")
        };
        write_tree_children(out, &child.children, &child_prefix)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ProjectKind {
    Binary,
    Library,
}

struct ProjectSource {
    relative: PathBuf,
    content: String,
    main: Option<String>,
}

pub(crate) fn init(args: &InitArgs) -> Result<ExitCode> {
    let cwd = env::current_dir().context("failed to resolve the current directory")?;
    let name = match &args.name {
        Some(name) => name.clone(),
        None => cwd
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .context("cannot derive a package name from the current directory; pass --name")?,
    };
    validate_package_name(&name)?;
    let group = args
        .group
        .clone()
        .unwrap_or_else(|| "com.example".to_owned());
    validate_group(&group)?;
    let kind = match (args.lib, args.bin) {
        (true, false) => ProjectKind::Library,
        (false, _) => ProjectKind::Binary,
        (true, true) => bail!("--lib and --bin are mutually exclusive"),
    };
    let mut source = project_source(kind, &group, &name);
    let mut format_session = jux_fmt::FormatSession::new();
    let formatted = format_session.format(&source.content, &jux_fmt::FormatOptions::default());
    if formatted.changed {
        source.content = formatted.output;
    }
    let manifest_path = cwd.join("jux.toml");
    ensure!(
        !path_exists(&manifest_path)?,
        "{} already exists; refusing to overwrite",
        manifest_path.display()
    );
    let source_path = cwd.join(&source.relative);
    ensure!(
        !path_exists(&source_path)?,
        "{} already exists; refusing to overwrite",
        source_path.display()
    );
    let release = detected_release(detect_ambient_jdk_major());
    let manifest = render_manifest(&group, &name, source.main.as_deref(), &release);
    Manifest::from_toml(&manifest).context("generated jux.toml failed validation")?;
    if let Some(parent) = source_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    file_io::create_file_safely(&manifest_path, manifest.as_bytes())
        .with_context(|| format!("failed to create {}", manifest_path.display()))?;
    file_io::create_file_safely(&source_path, source.content.as_bytes())
        .with_context(|| format!("failed to create {}", source_path.display()))?;
    ensure_gitignore(&cwd.join(".gitignore"))?;
    writeln!(io::stdout().lock(), "initialized {group}:{name}")?;
    Ok(ExitCode::SUCCESS)
}

fn validate_package_name(name: &str) -> Result<()> {
    ensure!(!name.is_empty(), "package name must not be empty");
    ensure!(
        name.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')),
        "invalid package name {name:?}: use ASCII letters, digits, '.', '_', or '-'"
    );
    ensure!(
        name.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric),
        "invalid package name {name:?}: must start with an ASCII letter or digit"
    );
    Ok(())
}

fn validate_group(group: &str) -> Result<()> {
    ensure!(!group.is_empty(), "group must not be empty");
    for segment in group.split('.') {
        ensure!(
            is_java_identifier(segment),
            "invalid group {group:?}: segment {segment:?} is not a Java identifier"
        );
    }
    Ok(())
}

fn is_java_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|character| character.is_alphabetic() || matches!(character, '_' | '$'))
        && chars.all(|character| character.is_alphanumeric() || matches!(character, '_' | '$'))
}

fn project_source(kind: ProjectKind, group: &str, name: &str) -> ProjectSource {
    let package_dir = group.replace('.', "/");
    let source_root = PathBuf::from("src")
        .join("main")
        .join("java")
        .join(package_dir);
    match kind {
        ProjectKind::Binary => {
            let main = format!("{group}.App");
            ProjectSource {
                relative: source_root.join("App.java"),
                content: format!(
                    "package {group};\n\npublic final class App {{\n  public static void main(String[] args) {{\n    System.out.println(\"Hello from {name}!\");\n  }}\n}}\n"
                ),
                main: Some(main),
            }
        }
        ProjectKind::Library => {
            let class = library_class_name(name);
            ProjectSource {
                relative: source_root.join(format!("{class}.java")),
                content: format!(
                    "package {group};\n\npublic final class {class} {{\n  private {class}() {{}}\n}}\n"
                ),
                main: None,
            }
        }
    }
}

fn library_class_name(name: &str) -> String {
    let mut class = String::new();
    for part in name.split(|character: char| !character.is_ascii_alphanumeric()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            class.push(first.to_ascii_uppercase());
            class.extend(chars);
        }
    }
    if class.is_empty() || class.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        class.insert_str(0, "Lib");
    }
    class
}

fn render_manifest(group: &str, name: &str, main: Option<&str>, release: &str) -> String {
    let mut text = format!("[package]\ngroup = {group:?}\nname = {name:?}\nversion = \"0.1.0\"\n");
    if let Some(main) = main {
        let _ = writeln!(text, "main = {main:?}");
    }
    let _ = write!(text, "\n[compile]\nrelease = {release:?}\n");
    text
}

fn detected_release(detected: Option<u16>) -> String {
    match detected {
        Some(major) if matches!(major, 17 | 21 | 25) => major.to_string(),
        _ => "21".to_owned(),
    }
}

fn detect_ambient_jdk_major() -> Option<u16> {
    if let Some(home) = env::var_os("JAVA_HOME") {
        let home = PathBuf::from(home);
        for candidate in [home.clone(), home.join("Contents").join("Home")] {
            if let Some(major) = release_major(&candidate.join("release")) {
                return Some(major);
            }
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let executable = dir.join(format!("java{}", env::consts::EXE_SUFFIX));
            let Ok(executable) = fs::canonicalize(executable) else {
                continue;
            };
            let Some(home) = executable.parent().and_then(Path::parent) else {
                continue;
            };
            if let Some(major) = release_major(&home.join("release")) {
                return Some(major);
            }
        }
    }
    JdkManager::discover()
        .ok()?
        .discover_system()
        .ok()?
        .into_iter()
        .filter_map(|jdk| jdk.feature_release().ok().map(ReleaseTarget::feature))
        .max()
}

fn release_major(path: &Path) -> Option<u16> {
    let text = fs::read_to_string(path).ok()?;
    let version = text.lines().find_map(|line| {
        line.strip_prefix("JAVA_VERSION=")
            .map(|value| value.trim().trim_matches('"').to_owned())
    })?;
    let normalized = version.strip_prefix("1.").unwrap_or(&version);
    normalized.split(['.', '_', '-', '+']).next()?.parse().ok()
}

fn ensure_gitignore(path: &Path) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };
    let Some(mut text) = existing else {
        file_io::create_file_safely(path, b"/target/\n")
            .with_context(|| format!("failed to create {}", path.display()))?;
        return Ok(());
    };
    if text
        .lines()
        .any(|line| matches!(line.trim(), "/target/" | "target/"))
    {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("/target/\n");
    file_io::replace_file_safely(path, text.as_bytes())
        .with_context(|| format!("failed to update {}", path.display()))
}

fn path_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

struct AddCoordinate {
    group: String,
    artifact: String,
    version: Option<String>,
}

fn parse_add_coordinate(value: &str) -> Result<AddCoordinate> {
    ensure!(
        !value.chars().any(char::is_whitespace),
        "invalid coordinate {value:?}: whitespace is not allowed"
    );
    let parts: Vec<&str> = value.split(':').collect();
    let (group, artifact, version) = match parts.as_slice() {
        [group, artifact] => (*group, *artifact, None),
        [group, artifact, version] => (*group, *artifact, Some(*version)),
        _ => bail!("invalid coordinate {value:?}: expected group:artifact[:version]"),
    };
    let parsed: GroupArtifact = format!("{group}:{artifact}")
        .parse()
        .map_err(|error| anyhow!("invalid coordinate {value:?}: {error}"))?;
    if let Some(version) = version {
        ensure!(
            !version.is_empty(),
            "invalid coordinate {value:?}: empty version"
        );
    }
    Ok(AddCoordinate {
        group: parsed.group,
        artifact: parsed.artifact,
        version: version.map(str::to_owned),
    })
}

pub(crate) fn add(args: &AddArgs) -> Result<ExitCode> {
    let section = args.scope.section()?;
    let coordinate = parse_add_coordinate(&args.coordinate)?;
    let loaded = workspace()?;
    let module = select_target_module(&loaded, args.package.as_deref())?;
    let manifest_path = module.root.join("jux.toml");
    let version = match coordinate.version {
        Some(version) => version,
        None if args.offline => bail!(
            "a version is required with --offline: pass `{}:{}:<version>`",
            coordinate.group,
            coordinate.artifact
        ),
        None => resolve_latest_version(&loaded, &coordinate.group, &coordinate.artifact)?,
    };
    let key = format!("{}:{}", coordinate.group, coordinate.artifact);
    edit_manifest(&manifest_path, |document| {
        add_dependency(document, section, &key, &version)
    })?;
    if !args.no_sync {
        let refreshed = workspace()?;
        let dirs = JuxDirs::discover()?;
        sync_lock(
            &refreshed,
            &dirs,
            &LockOptions {
                locked: false,
                offline: args.offline,
            },
        )?;
    }
    writeln!(
        io::stdout().lock(),
        "added {key} = {version:?} to [{section}]"
    )?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn remove(args: &RemoveArgs) -> Result<ExitCode> {
    let section = args.scope.section()?;
    ensure!(
        !args.coordinate.chars().any(char::is_whitespace),
        "invalid coordinate {:?}: whitespace is not allowed",
        args.coordinate
    );
    let coordinate: GroupArtifact = args.coordinate.parse().with_context(|| {
        format!(
            "invalid coordinate {:?}: expected group:artifact",
            args.coordinate
        )
    })?;
    let key = coordinate.to_string();
    let loaded = workspace()?;
    let module = select_target_module(&loaded, args.package.as_deref())?;
    let manifest_path = module.root.join("jux.toml");
    edit_manifest(&manifest_path, |document| {
        remove_dependency(document, section, &key)
    })?;
    if !args.no_sync {
        let refreshed = workspace()?;
        let dirs = JuxDirs::discover()?;
        sync_lock(&refreshed, &dirs, &LockOptions::default())?;
    }
    writeln!(io::stdout().lock(), "removed {key} from [{section}]")?;
    Ok(ExitCode::SUCCESS)
}

fn select_target_module<'workspace>(
    workspace: &'workspace LoadedWorkspace,
    package: Option<&str>,
) -> Result<&'workspace WorkspaceModule> {
    match package {
        Some(package) => select_module(workspace, package),
        None => current_module(workspace, &env::current_dir()?),
    }
}

fn edit_manifest(path: &Path, edit: impl FnOnce(&mut DocumentMut) -> Result<()>) -> Result<()> {
    let _guard = FileLockGuard::acquire_project_config(path)?;
    let original =
        fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut document = original
        .parse::<DocumentMut>()
        .with_context(|| format!("invalid TOML in {}", path.display()))?;
    edit(&mut document).with_context(|| format!("cannot edit {}", path.display()))?;
    let updated = document.to_string();
    if updated == original {
        return Ok(());
    }
    Manifest::from_toml(&updated)
        .with_context(|| format!("refusing to write invalid manifest {}", path.display()))?;
    file_io::replace_file_safely(path, updated.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))
}

fn add_dependency(
    document: &mut DocumentMut,
    section: &str,
    key: &str,
    version: &str,
) -> Result<()> {
    let item = document
        .as_table_mut()
        .entry(section)
        .or_insert_with(|| Item::Table(Table::new()));
    let table = item
        .as_table_like_mut()
        .with_context(|| format!("[{section}] must be a table"))?;
    if let Some(existing) = table.get_mut(key) {
        update_dependency_version(existing, section, key, version)
    } else {
        table.insert(key, Item::Value(Value::from(version)));
        Ok(())
    }
}

fn update_dependency_version(
    item: &mut Item,
    section: &str,
    key: &str,
    version: &str,
) -> Result<()> {
    match item {
        Item::Value(Value::String(existing)) => {
            let mut value = Value::from(version);
            *value.decor_mut() = existing.decor().clone();
            *item = Item::Value(value);
            Ok(())
        }
        Item::Value(Value::InlineTable(table)) => {
            let mut value = Value::from(version);
            if let Some(old) = table.get("version") {
                *value.decor_mut() = old.decor().clone();
            }
            table.insert("version", value);
            Ok(())
        }
        Item::Table(table) => {
            let mut value = Value::from(version);
            if let Some(old) = table.get("version").and_then(Item::as_value) {
                *value.decor_mut() = old.decor().clone();
            }
            table.insert("version", Item::Value(value));
            Ok(())
        }
        _ => bail!("{section}[\"{key}\"] must be a version string or table to update"),
    }
}

fn remove_dependency(document: &mut DocumentMut, section: &str, key: &str) -> Result<()> {
    let Some(table) = document
        .as_table_mut()
        .get_mut(section)
        .and_then(Item::as_table_like_mut)
    else {
        bail!("{key} is not declared in [{section}]");
    };
    ensure!(
        table.remove(key).is_some(),
        "{key} is not declared in [{section}]"
    );
    Ok(())
}

fn resolve_latest_version(
    workspace: &LoadedWorkspace,
    group: &str,
    artifact: &str,
) -> Result<String> {
    let ga = GroupArtifact {
        group: group.to_owned(),
        artifact: artifact.to_owned(),
    };
    let dirs = JuxDirs::discover()?;
    let client = RepositoryClient::new(
        manifest_repositories(workspace),
        dirs.cache_dir().to_path_buf(),
    )?;
    let versions = client
        .versions(&ga)
        .with_context(|| format!("cannot query published versions for {ga}"))?;
    versions
        .into_iter()
        .filter(|version| !is_pre_release(version))
        .filter_map(|version| {
            version
                .parse::<MavenVersion>()
                .ok()
                .map(|parsed| (parsed, version))
        })
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .map(|(_, version)| version)
        .with_context(|| format!("no release version found for {ga}; pass an explicit version"))
}

fn manifest_repositories(workspace: &LoadedWorkspace) -> Vec<Repository> {
    let mut repositories: Vec<Repository> = workspace
        .manifest
        .repositories
        .iter()
        .map(|repo| Repository {
            id: repo.id.clone(),
            url: repo.url.clone(),
            releases: repo.releases,
            snapshots: repo.snapshots,
        })
        .collect();
    for module in &workspace.modules {
        for repo in &module.manifest.repositories {
            if !repositories.iter().any(|existing| existing.id == repo.id) {
                repositories.push(Repository {
                    id: repo.id.clone(),
                    url: repo.url.clone(),
                    releases: repo.releases,
                    snapshots: repo.snapshots,
                });
            }
        }
    }
    let profile = workspace
        .manifest
        .workspace
        .as_ref()
        .map_or(ResolutionProfile::PubGrub, |workspace| workspace.resolver);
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

fn is_pre_release(version: &str) -> bool {
    version
        .to_ascii_lowercase()
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .any(|token| {
            let stem = token.trim_end_matches(|character: char| character.is_ascii_digit());
            match stem {
                "snapshot" | "alpha" | "beta" | "milestone" | "rc" | "cr" | "ea" | "preview"
                | "m" => true,
                "a" | "b" => stem.len() < token.len(),
                _ => false,
            }
        })
}

pub(crate) fn pack(args: &PackArgs) -> Result<ExitCode> {
    let workspace = workspace()?;
    let cwd = env::current_dir().context("failed to resolve the current directory")?;
    let module = match args.package.as_deref() {
        Some(package) => select_module(&workspace, package)?,
        None => current_module(&workspace, &cwd)?,
    };
    let package = module
        .manifest
        .package
        .as_ref()
        .context("pack requires a [package] manifest")?;
    let name = package
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .context("[package].name is required to pack")?
        .to_owned();
    let version = package.version.as_deref().unwrap_or("0.0.0").to_owned();
    ensure_safe_component(&name, "package name")?;
    ensure_safe_component(&version, "package version")?;
    let main = package.main.clone();
    if let Some(main) = &main {
        crate::run_cmd::valid_main(main)?;
    }
    let id = module.id.clone();
    let root = module.root.clone();
    let options = ExecutionOptions {
        package: Some(id.clone()),
        lock: args.lock.clone(),
        no_daemon: args.no_daemon,
        jdk: None,
    };
    let build = build_cmd::execute(
        workspace,
        &options,
        build_cmd::Target::Build {
            include_tests: false,
        },
    )?;
    let classes = build.output(&id)?.to_path_buf();
    let manifest = manifest_bytes(main.as_deref());
    let target_dir = root.join("target");
    fs::create_dir_all(&target_dir)
        .with_context(|| format!("cannot create {}", target_dir.display()))?;
    let jar_path = target_dir.join(format!("{name}-{version}.jar"));
    let mut temporary = tempfile::Builder::new()
        .prefix(".jux-pack-")
        .suffix(".tmp")
        .tempfile_in(&target_dir)
        .with_context(|| format!("cannot create temporary JAR in {}", target_dir.display()))?;
    write_jar(temporary.as_file_mut(), &classes, &manifest)
        .with_context(|| format!("failed to write {}", jar_path.display()))?;
    temporary.as_file_mut().flush()?;
    temporary
        .persist(&jar_path)
        .map_err(|error| error.error)
        .with_context(|| format!("failed to replace {}", jar_path.display()))?;
    writeln!(
        io::stdout().lock(),
        "{}",
        file_io::display_path(&jar_path, &cwd)
    )?;
    Ok(ExitCode::SUCCESS)
}

fn ensure_safe_component(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value != "." && value != ".." && !value.contains(['/', '\\', '\0']),
        "unsafe {label} {value:?}: must be a single file name"
    );
    Ok(())
}

struct JarEntry {
    name: String,
    path: Option<PathBuf>,
}

fn write_jar(file: &mut fs::File, classes: &Path, manifest: &[u8]) -> io::Result<()> {
    let mut entries = Vec::new();
    collect_jar_entries(classes, classes, &mut entries)?;
    entries.retain(|entry| !entry.name.eq_ignore_ascii_case("META-INF/MANIFEST.MF"));
    entries.push(JarEntry {
        name: "META-INF/MANIFEST.MF".to_owned(),
        path: None,
    });
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644)
        .system(System::Unix);
    let mut writer = ZipWriter::new(file);
    for JarEntry { name, path } in entries {
        writer.start_file(name, options).map_err(io::Error::other)?;
        match path {
            Some(path) => {
                let mut source = fs::File::open(&path)?;
                io::copy(&mut source, &mut writer)?;
            }
            None => writer.write_all(manifest)?,
        }
    }
    writer.finish().map_err(io::Error::other)?;
    Ok(())
}

fn collect_jar_entries(root: &Path, dir: &Path, out: &mut Vec<JarEntry>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let metadata = fs::symlink_metadata(&path)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to package symlink {}", path.display()),
            ));
        }
        if file_type.is_dir() {
            collect_jar_entries(root, &path, out)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let mut parts = Vec::new();
            for component in relative.components() {
                let part = component.as_os_str().to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("non-UTF-8 build output path {}", relative.display()),
                    )
                })?;
                parts.push(part);
            }
            out.push(JarEntry {
                name: parts.join("/"),
                path: Some(path),
            });
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported build output file {}", path.display()),
            ));
        }
    }
    Ok(())
}

const MANIFEST_LINE_LIMIT: usize = 70;

fn manifest_bytes(main: Option<&str>) -> Vec<u8> {
    let mut bytes = Vec::new();
    push_manifest_header(&mut bytes, "Manifest-Version", "1.0");
    if let Some(main) = main {
        push_manifest_header(&mut bytes, "Main-Class", main);
    }
    bytes.extend_from_slice(b"\r\n");
    bytes
}

fn push_manifest_header(out: &mut Vec<u8>, name: &str, value: &str) {
    let line = format!("{name}: {value}");
    let mut remaining = line.as_str();
    let mut continuation = false;
    while !remaining.is_empty() {
        let capacity = if continuation {
            MANIFEST_LINE_LIMIT - 1
        } else {
            MANIFEST_LINE_LIMIT
        };
        let mut split = 0;
        for (index, character) in remaining.char_indices() {
            let end = index + character.len_utf8();
            if end > capacity {
                break;
            }
            split = end;
        }
        debug_assert!(split > 0, "manifest line chunk must make progress");
        if continuation {
            out.push(b' ');
        }
        out.extend_from_slice(&remaining.as_bytes()[..split]);
        out.extend_from_slice(b"\r\n");
        remaining = &remaining[split..];
        continuation = true;
    }
}

fn clean_directory_exists(path: &std::path::Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir(),
                "refusing to clean non-directory {}",
                path.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

fn collect_kept_jars(target: &Path, kept: &mut BTreeSet<PathBuf>) -> Result<()> {
    let entries = match fs::read_dir(target) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot enumerate {}", target.display()));
        }
    };
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot enumerate {}", target.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .with_context(|| format!("cannot inspect {}", path.display()))?;
        if !file_type.is_file() {
            continue;
        }
        let is_jar = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("jar"));
        if is_jar {
            kept.insert(path);
        }
    }
    Ok(())
}

pub(crate) fn clean() -> Result<ExitCode> {
    let workspace = workspace()?;
    let mut inputs = Vec::new();
    for module in &workspace.modules {
        let sources = &module.manifest.sources;
        let paths = sources
            .main
            .iter()
            .chain(&sources.resources)
            .chain(&sources.test)
            .chain(&sources.test_resources)
            .chain(
                module
                    .manifest
                    .annotation_processors
                    .values()
                    .flat_map(|p| &p.extra_inputs),
            );
        for path in paths {
            let path = module.root.join(path);
            match fs::canonicalize(&path) {
                Ok(path) => inputs.push(path),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot resolve input {}", path.display()));
                }
            }
        }
    }
    let mut destinations = Vec::new();
    let mut kept_jars = BTreeSet::new();
    for module in &workspace.modules {
        let target = module.root.join("target");
        if !clean_directory_exists(&target)? {
            continue;
        }
        collect_kept_jars(&target, &mut kept_jars)?;
        for name in ["classes", "test-classes", "jux"] {
            let path = target.join(name);
            if !clean_directory_exists(&path)? {
                continue;
            }
            let canonical = fs::canonicalize(&path)
                .with_context(|| format!("cannot resolve {}", path.display()))?;
            for other in &workspace.modules {
                ensure!(
                    !other.root.starts_with(&canonical),
                    "managed output {} contains module {}",
                    canonical.display(),
                    other.root.display()
                );
            }
            for input in &inputs {
                ensure!(
                    !input.starts_with(&canonical) && !canonical.starts_with(input),
                    "managed output {} overlaps input {}",
                    canonical.display(),
                    input.display()
                );
            }
            destinations.push((target.clone(), path));
        }
    }
    for (target, path) in destinations {
        if !clean_directory_exists(&target)? || !clean_directory_exists(&path)? {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot clean {}", path.display()));
            }
        }
    }
    if !kept_jars.is_empty() {
        let cwd = env::current_dir()?;
        let mut stderr = io::stderr().lock();
        for path in kept_jars {
            writeln!(stderr, "kept JAR: {}", file_io::display_path(&path, &cwd))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::{MANIFEST_LINE_LIMIT, manifest_bytes};

    #[test]
    fn manifest_wraps_long_main_class_within_line_limit() {
        let main = format!("{}.{}", "very.long.package".repeat(8), "Application");
        let bytes = manifest_bytes(Some(&main));
        let text = String::from_utf8(bytes).expect("manifest is UTF-8");
        assert!(text.ends_with("\r\n\r\n"), "{text:?}");
        for line in text.trim_end_matches("\r\n").split("\r\n") {
            assert!(line.len() <= MANIFEST_LINE_LIMIT, "{line}");
        }
        let joined = text
            .split("\r\n\r\n")
            .next()
            .expect("manifest main section")
            .replace("\r\n ", "");
        assert!(
            joined.contains(&format!("Main-Class: {main}")),
            "{joined:?}"
        );
    }
}

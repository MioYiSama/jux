//! Lock and inspect the ordered workspace dependency graph.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, ValueEnum};
use jux_cache::{FileLockGuard, JuxDirs};
use jux_manifest::{LoadedWorkspace, Lockfile, WorkspaceModule};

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
    jux_resolver::ensure_locked_artifacts(&lock, dirs, options.offline)?;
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
    let mut out = io::stdout().lock();
    for module in lock.target_modules(std::env::consts::OS, std::env::consts::ARCH) {
        if package.is_some_and(|package| package.id != module.id) {
            continue;
        }
        writeln!(out, "{}", module.id)?;
        let entries = match args.scope {
            Scope::Compile => &module.compile,
            Scope::Runtime => &module.runtime,
            Scope::TestCompile => &module.test_compile,
            Scope::TestRuntime => &module.test_runtime,
            Scope::Processor => &module.processor,
        };
        for entry in entries {
            writeln!(out, "  {entry}")?;
        }
    }
    Ok(ExitCode::SUCCESS)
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
    for module in &workspace.modules {
        let target = module.root.join("target");
        if !clean_directory_exists(&target)? {
            continue;
        }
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
    Ok(ExitCode::SUCCESS)
}

//! Incremental build command and shared workspace execution setup.

use std::collections::BTreeMap;
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Args;
use jux_build::{BuildOptions, BuildResult, PathEntry};
use jux_cache::JuxDirs;
use jux_jdk::{InstalledJdk, JdkManager};
use jux_manifest::LoadedWorkspace;
use jux_resolver::ResolvedEntry;

use crate::pkg_cmd::{self, LockOptions};

#[derive(Debug, Args, Clone, Default)]
pub(crate) struct ExecutionOptions {
    /// Select a workspace package.
    #[arg(short, long)]
    pub(crate) package: Option<String>,
    #[command(flatten)]
    pub(crate) lock: LockOptions,
    /// Compile with a direct javac subprocess.
    #[arg(long)]
    pub(crate) no_daemon: bool,
    /// Toolchain selection or installed JDK path.
    #[arg(long, value_name = "SPEC")]
    pub(crate) jdk: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct BuildArgs {
    #[command(flatten)]
    options: ExecutionOptions,
    /// Also compile test sources.
    #[arg(long)]
    test_targets: bool,
    /// Print the measured build work as JSON.
    #[arg(long)]
    stats_json: bool,
}

pub(crate) struct WorkspaceBuild {
    pub(crate) workspace: LoadedWorkspace,
    pub(crate) runtime: BTreeMap<String, Vec<PathEntry>>,
    pub(crate) dirs: JuxDirs,
    pub(crate) jdk: InstalledJdk,
    pub(crate) host: Option<InstalledJdk>,
    pub(crate) result: BuildResult,
}

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Build { include_tests: bool },
    Run,
    Test,
}

pub(crate) fn execute(
    workspace: LoadedWorkspace,
    options: &ExecutionOptions,
    target: Target,
) -> Result<WorkspaceBuild> {
    let include_tests = matches!(
        target,
        Target::Build {
            include_tests: true
        } | Target::Test
    );
    let selected = options
        .package
        .as_deref()
        .map(|package| pkg_cmd::select_module(&workspace, package))
        .transpose()?;
    let dirs = JuxDirs::discover()?;
    let cwd = selected.map_or(workspace.root.as_path(), |module| module.root.as_path());
    let manager = JdkManager::discover()?;
    let jdk = execution_jdk(&manager, cwd, options.jdk.as_deref(), options.lock.offline)?;
    let host = if options.no_daemon && !include_tests {
        None
    } else {
        manager.resolve_daemon_host_jdk(cwd, &jdk)?
    };
    let lock = pkg_cmd::sync_lock(&workspace, &dirs, &options.lock)?;
    let runtime_target = match target {
        Target::Build { .. } => None,
        Target::Run => Some(jux_build::RuntimeTarget::Main),
        Target::Test => Some(jux_build::RuntimeTarget::Test),
    };
    let (plan, runtime) = match runtime_target {
        None => (
            jux_build::plan_workspace(&workspace, &lock, &dirs, include_tests)?,
            BTreeMap::new(),
        ),
        Some(runtime_target) => {
            let (plan, entries) = jux_build::plan_workspace_with_runtime(
                &workspace,
                &lock,
                &dirs,
                include_tests,
                runtime_target,
            )?;
            (
                plan,
                entries
                    .into_iter()
                    .map(|(id, entries)| (id, entries.into_iter().map(path_entry).collect()))
                    .collect(),
            )
        }
    };
    let additional_packages = if let Some(module) = selected
        && matches!(target, Target::Run | Target::Test)
    {
        let locked = lock
            .module
            .iter()
            .find(|locked| locked.id == module.id)
            .context("selected module missing from jux.lock")?;
        let runtime = if matches!(target, Target::Test) {
            &locked.test_runtime
        } else {
            &locked.runtime
        };
        runtime
            .iter()
            .filter_map(|entry| entry.strip_prefix("module:").map(str::to_owned))
            .collect()
    } else {
        Vec::new()
    };
    let result = jux_build::build_with_options(
        &plan,
        &jdk,
        host.as_ref(),
        &dirs,
        &BuildOptions {
            package: selected.map(|module| module.id.clone()),
            additional_packages,
            test_targets: include_tests,
            no_daemon: options.no_daemon,
        },
    )?;
    Ok(WorkspaceBuild {
        workspace,
        runtime,
        dirs,
        jdk,
        host,
        result,
    })
}

pub(crate) fn execution_jdk(
    manager: &JdkManager,
    cwd: &Path,
    explicit: Option<&str>,
    offline: bool,
) -> Result<InstalledJdk> {
    Ok(if offline {
        manager.resolve_execution_jdk_offline(cwd, explicit)?
    } else {
        manager.resolve_execution_jdk(cwd, explicit)?
    })
}

impl WorkspaceBuild {
    pub(crate) fn runtime(&self, id: &str) -> Result<&[PathEntry]> {
        self.runtime
            .get(id)
            .map(Vec::as_slice)
            .with_context(|| format!("module {id} is not in the lockfile"))
    }

    pub(crate) fn output(&self, id: &str) -> Result<&Path> {
        self.result
            .outputs
            .get(id)
            .map(PathBuf::as_path)
            .with_context(|| format!("no build output for {id}"))
    }
}

pub(crate) fn path_entry(entry: ResolvedEntry) -> PathEntry {
    match entry {
        ResolvedEntry::ModuleOutput { module_id } => PathEntry::Module { id: module_id },
        ResolvedEntry::ExternalJar {
            path,
            digest,
            logical_filename,
        } => PathEntry::Jar {
            path,
            digest: digest.to_string(),
            logical_filename,
        },
    }
}

pub(crate) fn runtime_paths(
    entries: &[PathEntry],
    build: &WorkspaceBuild,
    module_path: bool,
) -> Result<Vec<PathBuf>> {
    Ok(jux_build::runtime_paths(
        entries,
        &build.result.outputs,
        &build.dirs,
        module_path,
    )?)
}

pub(crate) fn java_tool(jdk: &InstalledJdk, tool: &str) -> PathBuf {
    jdk.home
        .join("bin")
        .join(format!("{tool}{}", env::consts::EXE_SUFFIX))
}

pub(crate) fn write_compiler_diagnostic(
    output: &mut impl Write,
    diagnostic: &jux_javacd::CompileDiagnostic,
) -> io::Result<()> {
    use jux_base::{FileId, LineIndex};
    use jux_diagnostics::{
        Diagnostic, FileSpan, RenderOptions, Severity, SingleFileSource, render_diagnostic,
    };
    use jux_javacd::DiagnosticKind;

    let severity = match diagnostic.kind {
        DiagnosticKind::Error => Severity::Error,
        DiagnosticKind::Warning => Severity::Warning,
        DiagnosticKind::Note | DiagnosticKind::Other => Severity::Info,
    };
    if let (Some(path), Some(range)) = (&diagnostic.path, diagnostic.range)
        && let Ok(text) = std::fs::read_to_string(path)
    {
        let file = FileId::new(0);
        let index = LineIndex::new(&text);
        let display_path = path.to_string_lossy();
        let sources = SingleFileSource::new(file, &display_path, &text, &index);
        let entry = Diagnostic::new(
            diagnostic.code.clone(),
            severity,
            &diagnostic.message,
            FileSpan::new(file, range),
        );
        write!(
            output,
            "{}",
            render_diagnostic(&entry, &sources, RenderOptions::plain())
        )
    } else {
        writeln!(
            output,
            "{severity}[{}]: {}",
            diagnostic.code, diagnostic.message
        )
    }
}

pub(crate) fn run(args: &BuildArgs) -> Result<ExitCode> {
    let _span = jux_base::trace::span("cli", "build");
    let build = execute(
        pkg_cmd::workspace()?,
        &args.options,
        Target::Build {
            include_tests: args.test_targets,
        },
    )?;
    if args.stats_json {
        let mut stdout = io::stdout().lock();
        serde_json::to_writer(&mut stdout, &build.result.stats)?;
        writeln!(stdout)?;
    }
    Ok(ExitCode::SUCCESS)
}

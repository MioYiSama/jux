//! `JUnit` execution and explicitly opt-in caching of successful pure tests.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use jux_base::{Digest, DigestHasher};
use jux_build::TestSuiteReport;
use jux_manifest::WorkspaceModule;

use crate::build_cmd::{self, ExecutionOptions, WorkspaceBuild};
use crate::pkg_cmd;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Tty,
    Json,
}

#[derive(Debug, Args)]
pub(crate) struct TestArgs {
    #[command(flatten)]
    options: ExecutionOptions,
    /// Select matching test classes or test invocations.
    #[arg(long)]
    filter: Option<String>,
    /// Allow successful results to be cached for tests declared pure.
    #[arg(long)]
    cache: bool,
    /// Report format.
    #[arg(long, value_enum, default_value = "tty")]
    format: Format,
}

pub(crate) fn run(args: &TestArgs) -> Result<ExitCode> {
    let build = build_cmd::execute(
        pkg_cmd::workspace()?,
        &args.options,
        build_cmd::Target::Test,
    )?;
    let total = test_workspace(&build, args)?;
    if let Some(filter) = &args.filter
        && filter.contains('#')
        && total.discovered_tests == 0
    {
        anyhow::bail!("no tests discovered for selection {filter}");
    }
    let mut out = io::stdout().lock();
    match args.format {
        Format::Json => {
            serde_json::to_writer(&mut out, &total)?;
            writeln!(out)?;
        }
        Format::Tty => {
            for failure in &total.failures {
                writeln!(out, "{failure}")?;
            }
            writeln!(
                out,
                "{} executed: {} passed, {} failed, {} skipped, {} aborted",
                total.executed_invocations,
                total.passed,
                total.failed,
                total.skipped,
                total.aborted
            )?;
        }
    }
    Ok(if total.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn test_workspace(build: &WorkspaceBuild, args: &TestArgs) -> Result<TestSuiteReport> {
    if let Some(package) = &args.options.package {
        let module = pkg_cmd::select_module(&build.workspace, package)?;
        return test_module(build, module, args);
    }
    // Independent modules run in separate JVMs; cap concurrent JVMs to bound memory use.
    let jobs = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    let mut total = TestSuiteReport::default();
    for modules in build.workspace.modules.chunks(jobs) {
        thread::scope(|scope| -> Result<()> {
            let workers: Vec<_> = modules
                .iter()
                .map(|module| scope.spawn(move || test_module(build, module, args)))
                .collect();
            for worker in workers {
                let report = worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("test worker panicked"))??;
                total.discovered_tests += report.discovered_tests;
                total.executed_invocations += report.executed_invocations;
                total.passed += report.passed;
                total.failed += report.failed;
                total.skipped += report.skipped;
                total.aborted += report.aborted;
                total.failures.extend(report.failures);
            }
            Ok(())
        })?;
    }
    Ok(total)
}

fn test_module(
    build: &WorkspaceBuild,
    module: &WorkspaceModule,
    args: &TestArgs,
) -> Result<TestSuiteReport> {
    let classes = build.output(&format!("{}#test", module.id))?;
    if !contains_class(classes)? {
        return Ok(TestSuiteReport::default());
    }
    let host = build
        .host
        .as_ref()
        .context("a local Java 17+ JDK is required to bootstrap the test launcher")?;
    let mut paths = vec![build.output(&module.id)?.to_path_buf()];
    paths.extend(build_cmd::runtime_paths(
        build.runtime(&module.id)?,
        build,
        false,
    )?);
    let options = &module.manifest.test;
    let cache = if args.cache && options.pure {
        let key = test_key(build, module, classes, &paths, args.filter.as_deref())?;
        Some(
            build
                .dirs
                .build_cache_dir()
                .join("test/v2")
                .join(format!("{key}.json")),
        )
    } else {
        None
    };
    if let Some(path) = &cache
        && let Ok(bytes) = fs::read(path)
        && let Ok(report) = serde_json::from_slice::<TestSuiteReport>(&bytes)
        && report.executed_invocations > 0
        && report.failed == 0
        && report.aborted == 0
    {
        return Ok(report);
    }
    let report = jux_build::run_tests(
        classes,
        &paths,
        &build.jdk,
        host,
        &build.dirs,
        &jux_build::TestRunOptions {
            jvm_args: &options.jvm_args,
            filter: args.filter.as_deref(),
            cwd: &module.root,
            env_allowlist: options.pure.then_some(options.env_allowlist.as_slice()),
        },
    )?;
    if let Some(path) = &cache
        && report.executed_invocations > 0
        && report.failed == 0
        && report.aborted == 0
    {
        let parent = path.parent().context("missing test cache directory")?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), &report)?;
        file.persist(path).map_err(|e| e.error)?;
    }
    Ok(report)
}

fn contains_class(path: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && contains_class(&entry.path())?
            || kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "class")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn test_key_prefix(runner: Digest) -> DigestHasher {
    let mut hash = DigestHasher::new_domain("jux.test-result.v2");
    hash.update_bytes(env!("CARGO_PKG_VERSION").as_bytes());
    hash.update_digest(runner);
    hash
}

fn test_key(
    build: &WorkspaceBuild,
    module: &WorkspaceModule,
    classes: &Path,
    paths: &[PathBuf],
    filter: Option<&str>,
) -> Result<Digest> {
    let mut hash = test_key_prefix(jux_build::runner_identity());
    let options = &module.manifest.test;
    hash.update_bytes(build.jdk.home.as_os_str().as_encoded_bytes());
    hash.update_bytes(build.jdk.version.as_bytes());
    hash.update_bytes(&serde_json::to_vec(&(&options.jvm_args, filter))?);
    for key in &options.env_allowlist {
        hash.update_bytes(key.as_bytes());
        if let Some(value) = env::var_os(key) {
            hash.update_bytes(b"set");
            hash.update_bytes(value.as_encoded_bytes());
        } else {
            hash.update_bytes(b"unset");
        }
    }
    for path in std::iter::once(classes).chain(paths.iter().map(PathBuf::as_path)) {
        hash_tree(&mut hash, path)?;
    }
    Ok(hash.finalize())
}

fn hash_tree(hash: &mut DigestHasher, path: &Path) -> io::Result<()> {
    hash.update_bytes(path.as_os_str().as_encoded_bytes());
    if path.is_dir() {
        hash.update_bytes(b"dir");
        let mut entries = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable();
        for entry in entries {
            hash_tree(hash, &entry)?;
        }
    } else {
        hash.update_bytes(b"file");
        let mut file = File::open(path)?;
        let mut content = DigestHasher::new();
        let mut buffer = [0; 8192];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            content.update_raw(&buffer[..count]);
        }
        hash.update_bytes(content.finalize().as_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod runner_identity_tests {
    use super::*;

    #[test]
    fn runner_identity_changes_cached_report_key() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let key = |runner| {
            let mut hash = test_key_prefix(runner);
            hash.update_bytes(b"same execution inputs");
            hash.finalize()
        };
        let original = Digest::hash(b"original runner");
        let changed = Digest::hash(b"changed runner");
        let report = TestSuiteReport {
            executed_invocations: 1,
            passed: 1,
            ..TestSuiteReport::default()
        };
        fs::write(
            dir.path().join(format!("{}.json", key(original))),
            serde_json::to_vec(&report)?,
        )?;
        let cached = fs::read(dir.path().join(format!("{}.json", key(original))))?;
        let cached: TestSuiteReport = serde_json::from_slice(&cached)?;
        assert_eq!(cached.executed_invocations, 1);
        assert_eq!(cached.passed, 1);
        assert!(!dir.path().join(format!("{}.json", key(changed))).exists());
        Ok(())
    }
}

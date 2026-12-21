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

/// Appends a length-prefixed field; `DigestHasher::update_bytes` frames the length.
fn hash_field(hash: &mut DigestHasher, bytes: &[u8]) {
    hash.update_bytes(bytes);
}

fn hash_test_options(
    hash: &mut DigestHasher,
    jdk_home: &Path,
    jdk_version: &str,
    jvm_args: &[String],
    filter: Option<&str>,
    env_allowlist: &[String],
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<()> {
    hash_field(hash, jdk_home.as_os_str().as_encoded_bytes());
    hash_field(hash, jdk_version.as_bytes());
    hash_field(hash, &serde_json::to_vec(&(jvm_args, filter))?);
    for key in env_allowlist {
        hash_field(hash, key.as_bytes());
        match lookup(key) {
            Some(value) => {
                hash.update_u8(1);
                hash_field(hash, value.as_encoded_bytes());
            }
            None => {
                hash.update_u8(0);
            }
        }
    }
    Ok(())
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
    hash_test_options(
        &mut hash,
        &build.jdk.home,
        &build.jdk.version,
        &options.jvm_args,
        filter,
        &options.env_allowlist,
        |key| env::var_os(key),
    )?;
    for path in std::iter::once(classes).chain(paths.iter().map(PathBuf::as_path)) {
        hash_tree(&mut hash, path)?;
    }
    Ok(hash.finalize())
}

fn hash_tree(hash: &mut DigestHasher, path: &Path) -> io::Result<()> {
    hash_field(hash, path.as_os_str().as_encoded_bytes());
    if path.is_dir() {
        hash.update_u8(b'D');
        let mut entries = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable();
        for entry in entries {
            hash_tree(hash, &entry)?;
        }
    } else {
        hash.update_u8(b'F');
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
        hash.update_digest(content.finalize());
    }
    Ok(())
}

#[cfg(test)]
mod runner_identity_tests {
    use super::*;

    fn options_digest(
        jvm_args: &[String],
        filter: Option<&str>,
        env_allowlist: &[String],
        env: &[(&str, &str)],
    ) -> Result<Digest> {
        let mut hash = test_key_prefix(jux_build::runner_identity());
        hash_test_options(
            &mut hash,
            Path::new("/jdk"),
            "21",
            jvm_args,
            filter,
            env_allowlist,
            |key| {
                env.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            },
        )?;
        Ok(hash.finalize())
    }

    #[test]
    fn env_allowlist_boundaries_do_not_collide() -> Result<()> {
        let one = |env: &[(&str, &str)]| options_digest(&[], None, &["A".to_owned()], env);
        let two = |env: &[(&str, &str)]| options_digest(&[], None, &["AB".to_owned()], env);
        assert_ne!(
            one(&[("A", "setX")])?,
            options_digest(&[], None, &["Aset".to_owned()], &[("Aset", "X")])?
        );
        assert_ne!(
            two(&[("AB", "c")])?,
            options_digest(&[], None, &["A".to_owned()], &[("A", "Bc")])?
        );
        Ok(())
    }

    #[test]
    fn filter_and_jvm_args_change_key() -> Result<()> {
        let baseline = options_digest(&["-Xmx64m".to_owned()], Some("a"), &[], &[])?;
        let filtered = options_digest(&["-Xmx64m".to_owned()], Some("b"), &[], &[])?;
        let args = options_digest(&["-Xmx128m".to_owned()], Some("a"), &[], &[])?;
        assert_ne!(baseline, filtered);
        assert_ne!(baseline, args);
        Ok(())
    }

    #[test]
    fn missing_vs_empty_env_value_differ() -> Result<()> {
        let missing = options_digest(&[], None, &["A".to_owned()], &[])?;
        let empty = options_digest(&[], None, &["A".to_owned()], &[("A", "")])?;
        assert_ne!(missing, empty);
        Ok(())
    }

    #[test]
    fn classfile_content_change_changes_key() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("Example.class");
        let tree_digest = |hash: &mut DigestHasher| -> Result<Digest> {
            hash_tree(hash, dir.path())?;
            Ok(hash.finalize())
        };
        fs::write(&file, b"AAAA")?;
        let first = tree_digest(&mut test_key_prefix(jux_build::runner_identity()))?;
        assert_eq!(
            first,
            tree_digest(&mut test_key_prefix(jux_build::runner_identity()))?,
            "unchanged tree must keep the key stable"
        );
        fs::write(&file, b"AAAB")?;
        let changed = tree_digest(&mut test_key_prefix(jux_build::runner_identity()))?;
        assert_ne!(
            first, changed,
            "same-length classfile change must invalidate the key"
        );
        Ok(())
    }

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

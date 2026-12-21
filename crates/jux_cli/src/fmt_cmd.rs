//! Implementation of `jux fmt`.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use clap::Args;
use ignore::WalkBuilder;
use jux_fmt::{FormatOptions, FormatSession, StylePreset};
use similar::TextDiff;

use crate::file_io::{display_path, replace_source_safely};
#[cfg(test)]
use crate::file_io::{replace_file_safely, replace_file_with_writer};

/// Format Java source files without a JVM or project model.
#[derive(Debug, Args)]
pub(crate) struct FmtArgs {
    /// Files or directories to format (defaults to current directory).
    #[arg(value_name = "PATH")]
    pub(crate) paths: Vec<PathBuf>,

    /// Check if files are formatted without writing to disk (exits non-zero if changes are needed).
    #[arg(long, conflicts_with = "diff")]
    pub(crate) check: bool,

    /// Print unified diffs of formatting changes without writing to disk (exits non-zero if changes are needed).
    #[arg(long, conflicts_with = "check")]
    pub(crate) diff: bool,

    /// Read Java source from stdin, resolving config relative to the provided path.
    #[arg(long, value_name = "PATH", conflicts_with = "paths")]
    pub(crate) stdin_filename: Option<PathBuf>,

    /// Override built-in formatting style preset (`google`, `palantir`, or `standard`).
    #[arg(long, value_name = "STYLE")]
    pub(crate) style: Option<StylePreset>,

    /// Override target maximum line width.
    #[arg(long, value_name = "COLS")]
    pub(crate) line_width: Option<usize>,

    /// Override block indentation width.
    #[arg(long, value_name = "SPACES")]
    pub(crate) indent_width: Option<usize>,

    /// Load formatting configuration from an explicit `jux.toml` path.
    #[arg(long, value_name = "FILE")]
    pub(crate) config: Option<PathBuf>,

    /// Number of worker threads for parallel directory traversal (0 = auto).
    #[arg(long, default_value_t = 0)]
    pub(crate) threads: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Write,
    Check,
    Diff,
}

impl FmtArgs {
    const fn mode(&self) -> RunMode {
        if self.diff {
            RunMode::Diff
        } else if self.check {
            RunMode::Check
        } else {
            RunMode::Write
        }
    }
}

#[derive(Debug)]
struct FileChange {
    path: PathBuf,
    diff: Option<String>,
}

#[derive(Debug)]
struct ValidatedTargets {
    direct_files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

fn is_java_file(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("java")
}

fn validate_targets(targets: Vec<PathBuf>, mode: RunMode) -> Result<ValidatedTargets> {
    let mut direct_files = Vec::new();
    let mut dirs = Vec::new();

    for target in targets {
        let symlink_meta = match fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                anyhow::bail!("path does not exist: {}", target.display());
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to inspect path {}", target.display()));
            }
        };

        let is_symlink = symlink_meta.file_type().is_symlink();
        if mode == RunMode::Write && is_symlink {
            anyhow::bail!("refusing to write via symbolic link: {}", target.display());
        }
        let target_meta = if is_symlink {
            match fs::metadata(&target) {
                Ok(meta) => meta,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    anyhow::bail!("path does not exist: {}", target.display());
                }
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("failed to inspect path {}", target.display()));
                }
            }
        } else {
            symlink_meta
        };

        if target_meta.is_dir() {
            dirs.push(target);
        } else if target_meta.is_file() {
            if !is_java_file(&target) {
                anyhow::bail!(
                    "refusing to format non-Java file (expected .java extension): {}",
                    target.display()
                );
            }
            direct_files.push(target);
        } else {
            anyhow::bail!(
                "path is neither a regular file nor a directory: {}",
                target.display()
            );
        }
    }

    Ok(ValidatedTargets { direct_files, dirs })
}

/// Executes the `jux fmt` command and returns the desired process exit code.
pub(crate) fn run(args: &FmtArgs) -> Result<ExitCode> {
    let _span = jux_base::trace::span("cli", "fmt");
    let explicit_config = load_explicit_config(args.config.as_deref())?;
    let mode = args.mode();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    if let Some(ref stdin_path) = args.stdin_filename {
        return run_stdin(stdin_path, args, explicit_config.as_ref(), mode, &cwd);
    }

    let targets: Vec<PathBuf> = if args.paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        args.paths.clone()
    };

    let ValidatedTargets { direct_files, dirs } = validate_targets(targets, mode)?;

    // Validate directory-scoped configuration up front so invalid `jux.toml` settings
    // are rejected even when a target directory contains no Java files.
    if explicit_config.is_none() {
        for dir in &dirs {
            FormatOptions::resolve_for_path(dir)?;
        }
    }

    let total_checked = AtomicUsize::new(0);
    let changes: Mutex<Vec<FileChange>> = Mutex::new(Vec::new());
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());

    // 1. Format explicitly specified files directly (using a single FormatSession).
    if !direct_files.is_empty() {
        let mut session = FormatSession::new();
        let mut dir_cache: HashMap<PathBuf, FormatOptions> = HashMap::new();
        for file in &direct_files {
            process_file(
                file,
                args,
                explicit_config.as_ref(),
                mode,
                &mut session,
                &mut dir_cache,
                &total_checked,
                &changes,
                &errors,
                &cwd,
            );
        }
    }

    // 2. Traverse directories in parallel using `ignore::WalkParallel`, respecting
    //    `.gitignore` and `.juxignore`, with a per-thread reusable `FormatSession`.
    if !dirs.is_empty() {
        walk_directories(
            &dirs,
            args,
            explicit_config.as_ref(),
            mode,
            &cwd,
            &total_checked,
            &changes,
            &errors,
        );
    }

    report_outcomes(
        mode,
        total_checked.load(Ordering::Relaxed),
        changes.into_inner().expect("changes lock poisoned"),
        errors.into_inner().expect("errors lock poisoned"),
        &cwd,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal walker setup shares command options and result accumulators"
)]
fn walk_directories(
    dirs: &[PathBuf],
    args: &FmtArgs,
    explicit_config: Option<&FormatOptions>,
    mode: RunMode,
    cwd: &Path,
    total_checked: &AtomicUsize,
    changes: &Mutex<Vec<FileChange>>,
    errors: &Mutex<Vec<String>>,
) {
    let Some((first_dir, rest_dirs)) = dirs.split_first() else {
        return;
    };
    let mut builder = WalkBuilder::new(first_dir);
    for d in rest_dirs {
        builder.add(d);
    }
    builder
        .standard_filters(true)
        .require_git(false)
        .add_custom_ignore_filename(".juxignore");
    if args.threads > 0 {
        builder.threads(args.threads);
    }

    let walker = builder.build_parallel();
    walker.run(|| {
        let mut session = FormatSession::new();
        let mut dir_cache: HashMap<PathBuf, FormatOptions> = HashMap::new();
        Box::new(move |entry_res| {
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    errors
                        .lock()
                        .expect("errors lock poisoned")
                        .push(err.to_string());
                    return ignore::WalkState::Continue;
                }
            };
            let is_file = entry.file_type().is_some_and(|ft| ft.is_file());
            if !is_file {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            if !is_java_file(path) {
                return ignore::WalkState::Continue;
            }

            process_file(
                path,
                args,
                explicit_config,
                mode,
                &mut session,
                &mut dir_cache,
                total_checked,
                changes,
                errors,
                cwd,
            );
            ignore::WalkState::Continue
        })
    });
}

fn report_outcomes(
    mode: RunMode,
    checked_count: usize,
    mut change_list: Vec<FileChange>,
    mut err_list: Vec<String>,
    cwd: &Path,
) -> Result<ExitCode> {
    err_list.sort();
    let mut stderr = io::stderr().lock();
    for msg in &err_list {
        let _ = writeln!(stderr, "error: {msg}");
    }
    if !err_list.is_empty() {
        return Ok(ExitCode::from(2));
    }

    change_list.sort_by(|a, b| a.path.cmp(&b.path));
    let changed_count = change_list.len();

    let mut stdout = io::stdout().lock();
    match mode {
        RunMode::Diff => {
            for change in &change_list {
                if let Some(ref diff_text) = change.diff {
                    stdout.write_all(diff_text.as_bytes())?;
                }
            }
            if changed_count > 0 {
                return Ok(ExitCode::from(1));
            }
        }
        RunMode::Check => {
            for change in &change_list {
                writeln!(
                    stdout,
                    "Would reformat: {}",
                    display_path(&change.path, cwd)
                )?;
            }
            if changed_count > 0 {
                writeln!(
                    stderr,
                    "{changed_count} file(s) would be reformatted ({checked_count} checked)"
                )?;
                return Ok(ExitCode::from(1));
            }
        }
        RunMode::Write => {
            if changed_count > 0 {
                writeln!(
                    stderr,
                    "Formatted {changed_count} file(s) ({checked_count} checked)"
                )?;
            }
        }
    }

    Ok(ExitCode::SUCCESS)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal worker callback shares per-thread session, config cache, and result accumulators"
)]
fn process_file(
    path: &Path,
    args: &FmtArgs,
    explicit_cfg: Option<&FormatOptions>,
    mode: RunMode,
    session: &mut FormatSession,
    dir_cache: &mut HashMap<PathBuf, FormatOptions>,
    total_checked: &AtomicUsize,
    changes: &Mutex<Vec<FileChange>>,
    errors: &Mutex<Vec<String>>,
    cwd: &Path,
) {
    let options = match resolve_file_options(path, args, explicit_cfg, dir_cache) {
        Ok(opts) => opts,
        Err(err) => {
            errors
                .lock()
                .expect("errors lock poisoned")
                .push(format!("{}: {err}", path.display()));
            return;
        }
    };

    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) => {
            errors
                .lock()
                .expect("errors lock poisoned")
                .push(format!("failed to read {}: {err}", path.display()));
            return;
        }
    };

    total_checked.fetch_add(1, Ordering::Relaxed);
    let formatted = session.format(&src, &options);
    if !formatted.changed {
        return;
    }

    match mode {
        RunMode::Write => {
            if let Err(err) =
                replace_source_safely(path, src.as_bytes(), formatted.output.as_bytes())
            {
                errors
                    .lock()
                    .expect("errors lock poisoned")
                    .push(format!("failed to write {}: {err}", path.display()));
                return;
            }
            changes
                .lock()
                .expect("changes lock poisoned")
                .push(FileChange {
                    path: path.to_path_buf(),
                    diff: None,
                });
        }
        RunMode::Check => {
            changes
                .lock()
                .expect("changes lock poisoned")
                .push(FileChange {
                    path: path.to_path_buf(),
                    diff: None,
                });
        }
        RunMode::Diff => {
            let diff_text = build_unified_diff(path, &src, &formatted.output, cwd);
            changes
                .lock()
                .expect("changes lock poisoned")
                .push(FileChange {
                    path: path.to_path_buf(),
                    diff: Some(diff_text),
                });
        }
    }
}

fn run_stdin(
    stdin_path: &Path,
    args: &FmtArgs,
    explicit_cfg: Option<&FormatOptions>,
    mode: RunMode,
    cwd: &Path,
) -> Result<ExitCode> {
    let mut src = String::new();
    io::stdin()
        .read_to_string(&mut src)
        .context("failed to read Java source from stdin")?;

    let mut dir_cache = HashMap::new();
    let options = resolve_file_options(stdin_path, args, explicit_cfg, &mut dir_cache)?;
    let mut session = FormatSession::new();
    let formatted = session.format(&src, &options);

    let mut stdout = io::stdout().lock();
    match mode {
        RunMode::Write => {
            stdout.write_all(formatted.output.as_bytes())?;
            Ok(ExitCode::SUCCESS)
        }
        RunMode::Check => {
            if formatted.changed {
                writeln!(stdout, "Would reformat: {}", display_path(stdin_path, cwd))?;
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        RunMode::Diff => {
            if formatted.changed {
                let diff_text = build_unified_diff(stdin_path, &src, &formatted.output, cwd);
                stdout.write_all(diff_text.as_bytes())?;
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
    }
}

fn load_explicit_config(config_path: Option<&Path>) -> Result<Option<FormatOptions>> {
    let Some(path) = config_path else {
        return Ok(None);
    };
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read config file {}", path.display()))?;
    let opts = FormatOptions::from_jux_toml_str(&content, path)
        .with_context(|| format!("invalid config file {}", path.display()))?;
    Ok(Some(opts))
}

fn resolve_file_options(
    file_path: &Path,
    args: &FmtArgs,
    explicit_cfg: Option<&FormatOptions>,
    dir_cache: &mut HashMap<PathBuf, FormatOptions>,
) -> Result<FormatOptions> {
    let mut opts = if let Some(cfg) = explicit_cfg {
        cfg.clone()
    } else {
        let dir = file_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if let Some(cached) = dir_cache.get(dir) {
            cached.clone()
        } else {
            let resolved = FormatOptions::resolve_for_path(file_path)?;
            dir_cache.insert(dir.to_path_buf(), resolved.clone());
            resolved
        }
    };

    if let Some(style) = args.style {
        opts = FormatOptions::from_preset(style);
    }
    if let Some(lw) = args.line_width {
        if lw == 0 {
            anyhow::bail!("--line-width must be greater than 0");
        }
        opts.line_width = lw;
    }
    if let Some(iw) = args.indent_width {
        if iw == 0 {
            anyhow::bail!("--indent-width must be greater than 0");
        }
        opts.indent_width = iw;
        opts.continuation_indent_width = iw.saturating_mul(2);
    }

    Ok(opts)
}

fn build_unified_diff(path: &Path, original: &str, formatted: &str, cwd: &Path) -> String {
    let display = display_path(path, cwd);
    let header_path = diff_header_path(&display);
    TextDiff::from_lines(original, formatted)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{header_path}"), &format!("b/{header_path}"))
        .to_string()
}

fn diff_header_path(display: &str) -> &str {
    display.trim_start_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read_dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn set_readonly(path: &Path) -> fs::Permissions {
        let original = fs::metadata(path).expect("metadata").permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(path, readonly).expect("set readonly");
        original
    }

    fn default_test_args() -> FmtArgs {
        FmtArgs {
            paths: Vec::new(),
            check: false,
            diff: false,
            stdin_filename: None,
            style: None,
            line_width: None,
            indent_width: None,
            config: None,
            threads: 0,
        }
    }

    #[test]
    fn is_java_file_enforces_exact_lowercase_extension() {
        assert!(is_java_file(Path::new("App.java")));
        assert!(is_java_file(Path::new("src/main/java/App.java")));
        assert!(!is_java_file(Path::new("App.JAVA")));
        assert!(!is_java_file(Path::new("App.Java")));
        assert!(!is_java_file(Path::new("build.gradle")));
        assert!(!is_java_file(Path::new("README")));
        assert!(!is_java_file(Path::new(".java")));
    }

    #[test]
    fn diff_header_path_strips_root_separators_but_keeps_drives_and_parents() {
        assert_eq!(diff_header_path("/tmp/Ec.java"), "tmp/Ec.java");
        assert_eq!(
            diff_header_path("//server/share/Ec.java"),
            "server/share/Ec.java"
        );
        assert_eq!(diff_header_path("C:/tmp/Ec.java"), "C:/tmp/Ec.java");
        assert_eq!(diff_header_path("../src/Ec.java"), "../src/Ec.java");
        assert_eq!(diff_header_path("src/Ec.java"), "src/Ec.java");
    }

    #[test]
    fn unified_diff_headers_normalize_rooted_and_curdir_paths() {
        let cwd = Path::new("/work/project");
        let outside = build_unified_diff(
            Path::new("/tmp/Ec.java"),
            "class Ec{int x=1;}\n",
            "class Ec {\n  int x = 1;\n}\n",
            cwd,
        );
        assert!(outside.contains("--- a/tmp/Ec.java\n"), "{outside}");
        assert!(outside.contains("+++ b/tmp/Ec.java\n"), "{outside}");
        assert!(!outside.contains("a//"), "{outside}");
        assert!(!outside.contains("b//"), "{outside}");

        let relative = build_unified_diff(
            Path::new("./src/Ec.java"),
            "class Ec{int x=1;}\n",
            "class Ec {\n  int x = 1;\n}\n",
            cwd,
        );
        assert!(relative.contains("--- a/src/Ec.java\n"), "{relative}");
        assert!(relative.contains("+++ b/src/Ec.java\n"), "{relative}");

        let parent = build_unified_diff(
            Path::new("../Ec.java"),
            "class Ec{int x=1;}\n",
            "class Ec {\n  int x = 1;\n}\n",
            cwd,
        );
        assert!(parent.contains("--- a/../Ec.java\n"), "{parent}");
        assert!(parent.contains("+++ b/../Ec.java\n"), "{parent}");
    }

    #[test]
    fn replace_file_mid_write_failure_preserves_original_and_cleans_temp() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("Original.java");
        let original = b"public class Original {\n  int keep = 42;\n}\n";
        fs::write(&path, original).expect("write original");

        let err = replace_file_with_writer(&path, |file| {
            file.write_all(b"public class Partial")?;
            file.flush()?;
            Err(io::Error::other("simulated mid-write disk full"))
        })
        .expect_err("injected write failure must return Err");

        assert!(
            err.to_string().contains("simulated mid-write disk full"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read(&path).expect("read original after failed write"),
            original,
            "original file bytes must remain intact after mid-write failure"
        );
        assert_eq!(
            dir_entries(tmp.path()),
            vec!["Original.java".to_owned()],
            "temporary file must be cleaned up after mid-write failure"
        );
    }

    #[test]
    fn replace_file_safely_updates_target_without_leftover_temp_files() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("Target.java");
        fs::write(&path, b"class Target{int x=1;}\n").expect("write target");

        let updated = b"class Target {\n  int x = 1;\n}\n";
        replace_file_safely(&path, updated).expect("safe replace should succeed");

        assert_eq!(fs::read(&path).expect("read updated target"), updated);
        assert_eq!(dir_entries(tmp.path()), vec!["Target.java".to_owned()]);
    }

    #[test]
    fn replace_file_rejects_readonly_file_and_leaves_no_temp_files() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("ReadOnly.java");
        let original = b"class ReadOnly{int x=1;}\n";
        fs::write(&path, original).expect("write readonly target");

        let original_permissions = set_readonly(&path);

        let err = replace_file_safely(&path, b"class ReadOnly {\n  int x = 1;\n}\n")
            .expect_err("read-only target must be rejected");
        let bytes_after = fs::read(&path).expect("read readonly target after error");
        let entries = dir_entries(tmp.path());

        fs::set_permissions(&path, original_permissions).expect("restore permissions");

        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(bytes_after, original);
        assert_eq!(entries, vec!["ReadOnly.java".to_owned()]);
    }

    #[cfg(unix)]
    #[test]
    fn replace_file_preserves_unix_permissions_and_rejects_symlink() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("CustomMode.java");
        fs::write(&path, b"class CustomMode{int x=1;}\n").expect("write CustomMode.java");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).expect("chmod 750");

        let updated = b"class CustomMode {\n  int x = 1;\n}\n";
        replace_file_safely(&path, updated).expect("replace custom-mode file");

        assert_eq!(fs::read(&path).expect("read replaced file"), updated);
        assert_eq!(
            fs::metadata(&path)
                .expect("stat replaced file")
                .permissions()
                .mode()
                & 0o777,
            0o750
        );

        let link = tmp.path().join("Link.java");
        symlink(&path, &link).expect("create symlink");
        let err = replace_file_safely(&link, b"class Other {}\n")
            .expect_err("symlink target must be rejected");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(
            fs::symlink_metadata(&link)
                .expect("lstat symlink")
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&path).expect("read symlink target"), updated);
        assert_eq!(
            dir_entries(tmp.path()),
            vec!["CustomMode.java".to_owned(), "Link.java".to_owned()]
        );
    }

    #[test]
    fn validate_targets_rejects_mixed_explicit_non_java_tail() {
        let tmp = TempDir::new().expect("tempdir");
        let java = tmp.path().join("Valid.java");
        let gradle = tmp.path().join("build.gradle");
        fs::write(&java, b"class Valid{}\n").expect("write Valid.java");
        fs::write(&gradle, b"plugins {}\n").expect("write build.gradle");

        let err = validate_targets(vec![java, gradle], RunMode::Write)
            .expect_err("mixed explicit targets with non-Java file must fail");
        assert!(
            err.to_string().contains("non-Java"),
            "unexpected validation error: {err}"
        );
    }

    #[test]
    fn process_file_unchanged_skips_write_and_failed_write_omits_change() {
        let tmp = TempDir::new().expect("tempdir");
        let clean = tmp.path().join("Clean.java");
        let dirty = tmp.path().join("Dirty.java");
        let clean_src = "class Clean {\n  int x = 1;\n}\n";
        let dirty_src = "class Dirty{int x=1;}\n";

        fs::write(&clean, clean_src).expect("write Clean.java");
        fs::write(&dirty, dirty_src).expect("write Dirty.java");

        let clean_permissions = set_readonly(&clean);
        let dirty_permissions = set_readonly(&dirty);

        let args = default_test_args();
        let mut session = FormatSession::new();
        let mut dir_cache = HashMap::new();

        // 1. Unchanged read-only file succeeds without writing or creating temp files.
        let checked_clean = AtomicUsize::new(0);
        let changes_clean = Mutex::new(Vec::new());
        let errors_clean = Mutex::new(Vec::new());
        process_file(
            &clean,
            &args,
            None,
            RunMode::Write,
            &mut session,
            &mut dir_cache,
            &checked_clean,
            &changes_clean,
            &errors_clean,
            tmp.path(),
        );

        // 2. Changed read-only file fails write and MUST NOT be counted in changes.
        let checked_dirty = AtomicUsize::new(0);
        let changes_dirty = Mutex::new(Vec::new());
        let errors_dirty = Mutex::new(Vec::new());
        process_file(
            &dirty,
            &args,
            None,
            RunMode::Write,
            &mut session,
            &mut dir_cache,
            &checked_dirty,
            &changes_dirty,
            &errors_dirty,
            tmp.path(),
        );

        let entries = dir_entries(tmp.path());
        fs::set_permissions(&clean, clean_permissions).expect("restore clean permissions");
        fs::set_permissions(&dirty, dirty_permissions).expect("restore dirty permissions");

        assert_eq!(checked_clean.load(Ordering::Relaxed), 1);
        assert!(changes_clean.into_inner().expect("lock").is_empty());
        assert_eq!(
            errors_clean.into_inner().expect("lock"),
            Vec::<String>::new()
        );

        assert_eq!(checked_dirty.load(Ordering::Relaxed), 1);
        assert!(changes_dirty.into_inner().expect("lock").is_empty());
        assert_eq!(errors_dirty.into_inner().expect("lock").len(), 1);
        assert_eq!(
            fs::read_to_string(&dirty).expect("read Dirty.java"),
            dirty_src
        );
        assert_eq!(
            entries,
            vec!["Clean.java".to_owned(), "Dirty.java".to_owned()]
        );
    }
}

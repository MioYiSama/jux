//! Migration of Checkstyle configuration and Maven Reactors.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};

use crate::file_io;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Source {
    Checkstyle,
    Maven,
}

#[derive(Debug, Args)]
pub(crate) struct MigrateArgs {
    /// Existing configuration format.
    #[arg(long)]
    from: Source,

    /// Configuration file (defaults to checkstyle.xml or pom.xml).
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,

    /// `EditorConfig` file (defaults to `.editorconfig` next to the XML file).
    #[arg(long, value_name = "PATH")]
    editorconfig: Option<PathBuf>,

    /// Write to this TOML file (defaults to jux.toml next to the XML file).
    #[arg(long, value_name = "PATH")]
    output: Option<PathBuf>,

    /// Print the proposed TOML without changing any files.
    #[arg(long)]
    dry_run: bool,
}

pub(crate) fn run(args: &MigrateArgs) -> Result<ExitCode> {
    match args.from {
        Source::Checkstyle => migrate_checkstyle(args),
        Source::Maven => migrate_maven(args),
    }
}

fn migrate_checkstyle(args: &MigrateArgs) -> Result<ExitCode> {
    let input = args
        .path
        .as_deref()
        .unwrap_or_else(|| Path::new("checkstyle.xml"));
    let xml = read(input)?;
    let editorconfig = match &args.editorconfig {
        Some(path) => Some(read(path)?),
        None => read_optional(&input.with_file_name(".editorconfig"))?,
    };
    let default_output = input.with_file_name("jux.toml");
    let path = args.output.as_deref().unwrap_or(&default_output);
    let _guard = if args.dry_run {
        None
    } else {
        Some(jux_cache::FileLockGuard::acquire_project_config(path)?)
    };
    let existing = read_optional(path)?;
    let report = jux_migrate::migrate(&xml, editorconfig.as_deref(), existing.as_deref())?;

    if args.dry_run {
        io::stdout().lock().write_all(report.config.as_bytes())?;
    } else {
        let result = if existing.is_some() {
            file_io::replace_file_safely(path, report.config.as_bytes())
        } else {
            file_io::create_file_safely(path, report.config.as_bytes())
        };
        result.with_context(|| format!("failed to write {}", path.display()))?;
        writeln!(
            io::stdout().lock(),
            "{}",
            file_io::display_path(path, &std::env::current_dir()?)
        )?;
    }
    let mut stderr = io::stderr().lock();
    for module in report.covered_by_fmt {
        writeln!(stderr, "handled by jux fmt: {module}")?;
    }
    for module in report.unmapped_modules {
        writeln!(stderr, "not migrated: {module}")?;
    }
    Ok(ExitCode::SUCCESS)
}

fn migrate_maven(args: &MigrateArgs) -> Result<ExitCode> {
    anyhow::ensure!(
        args.editorconfig.is_none() && args.output.is_none(),
        "--editorconfig and --output are only supported for Checkstyle migration"
    );
    let pom = args.path.as_deref().unwrap_or_else(|| Path::new("pom.xml"));
    let cwd = std::env::current_dir()?;
    let pom_absolute = cwd.join(pom);
    let migration_root =
        jux_vfs::normalize_path(pom_absolute.parent().unwrap_or_else(|| Path::new(".")))?;
    let mut plan = jux_migrate::migrate_maven_workspace(pom)?;
    for file in &plan.files {
        anyhow::ensure!(
            jux_vfs::resolve_within(&migration_root, &file.path)?.is_some(),
            "planned manifest {} escapes migration root {}",
            file.path.display(),
            migration_root.display()
        );
    }
    let mut stdout = io::stdout().lock();
    if args.dry_run {
        for file in &plan.files {
            if plan.files.len() > 1 {
                writeln!(stdout, "# {}", file_io::display_path(&file.path, &cwd))?;
            }
            writeln!(stdout, "{}", file.content.trim_end())?;
        }
    } else {
        plan.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let _guards = plan
            .files
            .iter()
            .map(|file| jux_cache::FileLockGuard::acquire_project_config(&file.path))
            .collect::<io::Result<Vec<_>>>()?;
        for file in &plan.files {
            anyhow::ensure!(
                read_optional(&file.path)? == file.original,
                "{} changed during migration; retry",
                file.path.display()
            );
            if let Ok(metadata) = fs::symlink_metadata(&file.path) {
                anyhow::ensure!(
                    metadata.is_file() && !metadata.permissions().readonly(),
                    "cannot overwrite {}",
                    file.path.display()
                );
            }
        }
        for file in plan.files {
            if file.original.as_deref() != Some(&file.content) {
                if file.original.is_some() {
                    file_io::replace_file_safely(&file.path, file.content.as_bytes())?;
                } else {
                    file_io::create_file_safely(&file.path, file.content.as_bytes())?;
                }
            }
            writeln!(stdout, "{}", file_io::display_path(&file.path, &cwd))?;
        }
    }
    let mut stderr = io::stderr().lock();
    for plugin in plan.unmapped_plugins {
        writeln!(stderr, "not migrated: {plugin}")?;
    }
    Ok(ExitCode::SUCCESS)
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read {}", path.display())),
    }
}

//! Checkstyle configuration migration command.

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
}

#[derive(Debug, Args)]
pub(crate) struct MigrateArgs {
    /// Existing configuration format.
    #[arg(long)]
    from: Source,

    /// Checkstyle configuration file.
    #[arg(value_name = "PATH", default_value = "checkstyle.xml")]
    path: PathBuf,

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
    let Source::Checkstyle = args.from;
    let xml = read(&args.path)?;
    let editorconfig = match &args.editorconfig {
        Some(path) => Some(read(path)?),
        None => read_optional(&args.path.with_file_name(".editorconfig"))?,
    };
    let default_output = args.path.with_file_name("jux.toml");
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
        writeln!(io::stdout().lock(), "{}", path.display())?;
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

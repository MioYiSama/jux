use std::{
    io,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context as _, Result, bail};
use clap::Args;
use jux_project::{
    discover,
    model::{ProjectModel, SCHEMA_VERSION_V0, SCHEMA_VERSION_V1},
    sync,
};

use crate::file_io;

#[derive(Debug, Args)]
pub(crate) struct MetadataArgs {
    /// File or directory from which to discover the project.
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Read this project model instead of discovering one.
    #[arg(long, conflicts_with = "sync")]
    project: Option<PathBuf>,
    /// `jux-project.json` format version: 1 (frozen) or 0 (legacy projection).
    #[arg(long, default_value_t = SCHEMA_VERSION_V1)]
    format_version: u32,
    /// Run the project build tool to export its compilation view.
    #[arg(long)]
    sync: bool,
    /// Select an installed JDK or point at a JDK home.
    #[arg(long, value_name = "SPEC_OR_PATH")]
    jdk: Option<String>,
    /// Atomically write the JSON view to this file instead of stdout.
    #[arg(long, value_name = "FILE")]
    output: Option<PathBuf>,
}

pub(crate) fn run(args: &MetadataArgs) -> Result<ExitCode> {
    if !matches!(args.format_version, SCHEMA_VERSION_V0 | SCHEMA_VERSION_V1) {
        bail!(
            "unsupported format version {}; expected {SCHEMA_VERSION_V0} or {SCHEMA_VERSION_V1}",
            args.format_version
        );
    }
    let model = if args.sync {
        sync::sync(&args.path, args.jdk.as_deref())?
    } else {
        discover::discover(&args.path, args.project.as_deref(), args.jdk.as_deref())?
    };
    model.validate()?;
    if let Some(path) = &args.output {
        write_file(path, &model, args.format_version)
            .with_context(|| format!("writing {}", path.display()))?;
    } else {
        let mut stdout = io::stdout().lock();
        model.write_json_versioned(&mut stdout, args.format_version)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn write_file(path: &Path, model: &ProjectModel, version: u32) -> Result<()> {
    let mut content = Vec::new();
    model.write_json_versioned(&mut content, version)?;
    match path.symlink_metadata() {
        Ok(_) => file_io::replace_file_safely(path, &content)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            file_io::create_file_safely(path, &content)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

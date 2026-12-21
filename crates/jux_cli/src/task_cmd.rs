//! Declarative developer tasks.

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Args;

use crate::pkg_cmd;

#[derive(Debug, Args)]
pub(crate) struct TaskArgs {
    /// Task name.
    #[arg(required_unless_present = "list", conflicts_with = "list")]
    name: Option<String>,
    /// List available tasks.
    #[arg(long)]
    list: bool,
    /// Ignore cached task outputs.
    #[arg(long)]
    no_cache: bool,
    /// Select a workspace package.
    #[arg(short, long)]
    package: Option<String>,
}

pub(crate) fn run(args: &TaskArgs) -> Result<ExitCode> {
    let workspace = pkg_cmd::workspace()?;
    let current = || -> Result<_> { pkg_cmd::current_module(&workspace, &env::current_dir()?) };
    let selected = args
        .package
        .as_deref()
        .map(|package| pkg_cmd::select_module(&workspace, package))
        .transpose()?;
    if args.list {
        let mut out = io::stdout().lock();
        if selected.is_none() && workspace.manifest.workspace.is_some() {
            for task in workspace.manifest.tasks.keys() {
                writeln!(out, "{task}")?;
            }
        }
        for module in &workspace.modules {
            if selected.is_some_and(|selected| selected.id != module.id) {
                continue;
            }
            if module.root == workspace.root
                && workspace.manifest.workspace.is_some()
                && selected.is_none()
            {
                continue;
            }
            for task in module.manifest.tasks.keys() {
                if workspace.modules.len() == 1 || selected.is_some() {
                    writeln!(out, "{task}")?;
                } else {
                    writeln!(out, "{}:{task}", module.id)?;
                }
            }
        }
    } else {
        let name = args
            .name
            .as_deref()
            .context("supply a task name or --list")?;
        let id = if let Some(module) = selected {
            module.id.as_str()
        } else if workspace.manifest.workspace.is_some()
            && workspace.manifest.tasks.contains_key(name)
        {
            ""
        } else {
            current()?.id.as_str()
        };
        let cached = jux_build::task(&workspace, id, name, args.no_cache)?;
        if !cached.is_empty() {
            let mut stderr = io::stderr().lock();
            for task in cached {
                writeln!(stderr, "{task}: up-to-date (cached)")?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

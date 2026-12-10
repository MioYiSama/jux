//! `jux jdk` install, selection, adoption, and proxy setup commands.

use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use jux_jdk::JdkManager;

use crate::proxy;

#[derive(Debug, Args)]
pub(crate) struct JdkArgs {
    #[command(subcommand)]
    command: JdkCommand,
}

#[derive(Debug, Subcommand)]
enum JdkCommand {
    /// List installed JDKs or the current platform's downloadable JDKs.
    List {
        #[arg(long)]
        available: bool,
    },
    /// Download and verify a JDK.
    Install { spec: String },
    /// Set the global default JDK.
    Use { spec: String },
    /// Pin the toolchain in the current directory's jux.toml.
    Pin { spec: String },
    /// Print `JAVA_HOME` for the selected toolchain.
    Path { spec: Option<String> },
    /// Remove an installed JDK or forget an adopted JDK.
    Uninstall { spec: String },
    /// Adopt an existing JDK without modifying it; omit PATH to detect JDKs.
    Adopt { path: Option<PathBuf> },
    /// Link Java tools into the jux bin directory.
    SetupProxies,
}

pub(crate) fn run(args: &JdkArgs) -> Result<ExitCode> {
    let mut output = io::stdout().lock();
    if matches!(args.command, JdkCommand::SetupProxies) {
        let bin = proxy::setup_proxy_links()?;
        writeln!(output, "{}", bin.display())?;
        return Ok(ExitCode::SUCCESS);
    }

    let manager = JdkManager::discover()?;
    match &args.command {
        JdkCommand::List { available: true } => {
            for jdk in manager.available()? {
                writeln!(output, "{}\t{}\t{}", jdk.vendor, jdk.version, jdk.channel)?;
            }
        }
        JdkCommand::List { available: false } => {
            for jdk in manager.list()? {
                writeln!(output, "{}\t{}", jdk.id, jdk.home.display())?;
            }
        }
        JdkCommand::Install { spec } => {
            let installed = manager.install(spec)?;
            writeln!(output, "{}", installed.home.display())?;
        }
        JdkCommand::Use { spec } => manager.set_default(spec)?,
        JdkCommand::Pin { spec } => {
            let cwd = env::current_dir().context("failed to resolve the current directory")?;
            manager.pin(&cwd, spec)?;
        }
        JdkCommand::Path { spec } => {
            let cwd = env::current_dir().context("failed to resolve the current directory")?;
            let jdk = manager.resolve_or_install(&cwd, spec.as_deref())?;
            writeln!(output, "{}", jdk.home.display())?;
        }
        JdkCommand::Uninstall { spec } => manager.uninstall(spec)?,
        JdkCommand::Adopt { path: Some(path) } => {
            let jdk = manager.adopt(path)?;
            writeln!(output, "{}\t{}", jdk.id, jdk.home.display())?;
        }
        JdkCommand::Adopt { path: None } => {
            let detected = manager.discover_system()?;
            if let [jdk] = detected.as_slice() {
                let jdk = manager.adopt(&jdk.home)?;
                writeln!(output, "{}\t{}", jdk.id, jdk.home.display())?;
            } else {
                for jdk in detected {
                    writeln!(output, "{}\t{}", jdk.id, jdk.home.display())?;
                }
                anyhow::bail!("specify the JDK directory with `jux jdk adopt PATH`");
            }
        }
        JdkCommand::SetupProxies => unreachable!("handled before loading JDK configuration"),
    }
    Ok(ExitCode::SUCCESS)
}

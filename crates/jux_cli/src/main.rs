//! Unified CLI entrypoint for `jux` — The Unified Java Toolchain.
//!
//! Strictly avoids Tokio runtime initialization for local offline commands like `jux fmt`.

mod explain_cmd;
mod file_io;
mod fmt_cmd;
mod jdk_cmd;
mod lint_cmd;
mod metadata_cmd;
mod migrate_cmd;
mod proxy;

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[cfg(unix)]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(windows)]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Debug, Parser)]
#[command(
    name = "jux",
    version,
    about = "The Unified Java Toolchain",
    propagate_version = true
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Format Java source files (zero-JVM, comment-preserving).
    Fmt(fmt_cmd::FmtArgs),
    /// Check Java source files with syntax and single-file rules.
    Lint(lint_cmd::LintArgs),
    /// Convert existing Java tooling configuration.
    Migrate(migrate_cmd::MigrateArgs),
    /// Install and switch Java toolchains.
    Jdk(jdk_cmd::JdkArgs),
    /// Export the experimental project compilation view.
    Metadata(metadata_cmd::MetadataArgs),
    /// Explain where a Java class or member is resolved.
    Explain(explain_cmd::ExplainArgs),
}

fn main() -> ExitCode {
    if let Some(code) = proxy::try_dispatch_argv0() {
        return code;
    }

    let cli = Cli::parse();
    let result = match &cli.command {
        Commands::Fmt(args) => fmt_cmd::run(args),
        Commands::Lint(args) => lint_cmd::run(args),
        Commands::Migrate(args) => migrate_cmd::run(args),
        Commands::Jdk(args) => jdk_cmd::run(args),
        Commands::Metadata(args) => metadata_cmd::run(args),
        Commands::Explain(args) => explain_cmd::run(args),
    };

    match result {
        Ok(code) => code,
        Err(err) => {
            let _ = writeln!(io::stderr(), "error: {err:#}");
            ExitCode::from(2)
        }
    }
}

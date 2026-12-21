//! Unified CLI entrypoint for `jux` — The Unified Java Toolchain.
//!
//! Strictly avoids Tokio runtime initialization for local offline commands like `jux fmt`.

mod build_cmd;
mod check_cmd;
mod explain_cmd;
mod file_io;
mod fmt_cmd;
mod jdk_cmd;
mod lint_cmd;
mod lsp_cmd;
mod metadata_cmd;
mod migrate_cmd;
mod pkg_cmd;
mod proxy;
mod run_cmd;
mod task_cmd;
mod test_cmd;
mod x_cmd;

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

// macOS uses the system allocator so hardlink proxies need no allocator bootstrap.
#[cfg(all(unix, not(target_os = "macos")))]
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
    /// Compile the selected workspace targets.
    Build(build_cmd::BuildArgs),
    /// Compile and run `JUnit` tests.
    Test(test_cmd::TestArgs),
    /// Run a Java project or single-file script.
    Run(run_cmd::RunArgs),
    /// Execute an application from a Maven repository.
    X(x_cmd::XArgs),
    /// Run a declarative developer task.
    Task(task_cmd::TaskArgs),
    /// Create a new native jux project.
    Init(pkg_cmd::InitArgs),
    /// Add a Maven dependency to the selected package manifest.
    Add(pkg_cmd::AddArgs),
    /// Remove a Maven dependency from the selected package manifest.
    Remove(pkg_cmd::RemoveArgs),
    /// Generate or verify the workspace dependency lockfile.
    Lock(pkg_cmd::LockArgs),
    /// Fetch and verify the locked artifacts.
    Sync(pkg_cmd::SyncArgs),
    /// Show the ordered dependency path for each module.
    Tree(pkg_cmd::TreeArgs),
    /// Remove managed workspace build outputs.
    Clean,
    /// Compile and package the selected package as a thin JAR.
    Pack(pkg_cmd::PackArgs),
    /// Format Java source files (zero-JVM, comment-preserving).
    Fmt(fmt_cmd::FmtArgs),
    /// Check Java source files with syntax, semantic, and lint rules.
    Check(check_cmd::CheckArgs),
    /// Check Java source files with syntax and single-file rules.
    Lint(lint_cmd::LintArgs),
    /// Serve editor requests using the Language Server Protocol.
    Lsp(lsp_cmd::LspArgs),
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
    let trace = match jux_base::trace::init_from_env() {
        Ok(session) => session,
        Err(error) => {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(
                stderr,
                "error: failed to initialize JUX_TRACE_CHROME trace: {error}"
            );
            return ExitCode::from(2);
        }
    };
    let cli_span = jux_base::trace::span("cli", "cli");
    let code = finish(match &cli.command {
        Commands::Build(args) => build_cmd::run(args),
        Commands::Test(args) => test_cmd::run(args),
        Commands::Run(args) => {
            let raw_args: Vec<_> = std::env::args_os().collect();
            run_cmd::run(args, run_cmd::Invocation::from_raw_args(&raw_args))
        }
        Commands::X(args) => x_cmd::run(args),
        Commands::Task(args) => task_cmd::run(args),
        Commands::Init(args) => pkg_cmd::init(args),
        Commands::Add(args) => pkg_cmd::add(args),
        Commands::Remove(args) => pkg_cmd::remove(args),
        Commands::Lock(args) => pkg_cmd::lock(args),
        Commands::Sync(args) => pkg_cmd::sync(args),
        Commands::Tree(args) => pkg_cmd::tree(args),
        Commands::Clean => pkg_cmd::clean(),
        Commands::Pack(args) => pkg_cmd::pack(args),
        Commands::Fmt(args) => fmt_cmd::run(args),
        Commands::Check(args) => check_cmd::run(args),
        Commands::Lint(args) => lint_cmd::run(args),
        Commands::Lsp(args) => lsp_cmd::run(args),
        Commands::Migrate(args) => migrate_cmd::run(args),
        Commands::Jdk(args) => jdk_cmd::run(args),
        Commands::Metadata(args) => metadata_cmd::run(args),
        Commands::Explain(args) => explain_cmd::run(args),
    });
    drop(cli_span);
    if let Some(session) = trace
        && let Err(error) = session.finish()
    {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(
            stderr,
            "warning: failed to flush JUX_TRACE_CHROME trace: {error}"
        );
        return ExitCode::from(2);
    }
    code
}

fn finish(result: anyhow::Result<ExitCode>) -> ExitCode {
    match result {
        Ok(code) => code,
        Err(err) => {
            let mut stderr = io::stderr().lock();
            if let Some(jux_build::BuildError::Compile {
                module,
                diagnostics,
                ..
            }) = err.downcast_ref::<jux_build::BuildError>()
                && !diagnostics.is_empty()
            {
                let _ = writeln!(stderr, "error: compilation failed for {module}");
                for diagnostic in diagnostics {
                    let _ = build_cmd::write_compiler_diagnostic(&mut stderr, diagnostic);
                }
            } else {
                let _ = writeln!(stderr, "error: {err:#}");
            }
            ExitCode::from(2)
        }
    }
}

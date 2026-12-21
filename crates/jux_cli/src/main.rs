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

fn error_message(error: &anyhow::Error) -> String {
    let mut message = String::new();
    for cause in error.chain() {
        let cause = cause.to_string();
        let already_reported = message == cause
            || message
                .strip_suffix(&cause)
                .is_some_and(|prefix| prefix.ends_with(": "));
        if already_reported {
            continue;
        }
        if !message.is_empty() {
            message.push_str(": ");
        }
        message.push_str(&cause);
    }
    message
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
                let _ = writeln!(stderr, "error: {}", error_message(&err));
            }
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::error_message;
    use std::io;

    fn raw_os_error() -> io::Error {
        io::Error::from_raw_os_error(1)
    }

    #[test]
    fn error_message_reports_duplicate_display_once() {
        let reason = raw_os_error().to_string();
        let error = anyhow::Error::new(raw_os_error())
            .context(reason.clone())
            .context(reason.clone());
        let message = error_message(&error);
        assert_eq!(message, reason);
        assert_eq!(message.matches(&reason).count(), 1, "{message}");
    }

    #[test]
    fn error_message_keeps_path_and_reason_after_duplicate_layers() {
        let reason = raw_os_error().to_string();
        let path = if cfg!(windows) {
            r"C:\tmp\input.java"
        } else {
            "/tmp/input.java"
        };
        let error = anyhow::Error::new(raw_os_error())
            .context(reason.clone())
            .context(reason.clone())
            .context(format!("failed to read {path}"));
        let message = error_message(&error);
        assert_eq!(message, format!("failed to read {path}: {reason}"));
        assert_eq!(message.matches(&reason).count(), 1, "{message}");
    }

    #[test]
    fn error_message_preserves_distinct_context_order() {
        let reason = raw_os_error().to_string();
        let error = anyhow::Error::new(raw_os_error())
            .context(format!("failed to read input: {reason}"))
            .context("cannot load source");
        let message = error_message(&error);
        assert_eq!(
            message,
            format!("cannot load source: failed to read input: {reason}")
        );
        assert_eq!(message.matches(&reason).count(), 1, "{message}");
    }

    #[test]
    fn error_message_skips_reason_already_present_as_suffix() {
        let reason = raw_os_error().to_string();
        let message = error_message(
            &anyhow::Error::new(raw_os_error())
                .context(format!("failed to read /tmp/input.java: {reason}")),
        );
        assert_eq!(message, format!("failed to read /tmp/input.java: {reason}"));
        assert_eq!(message.matches(&reason).count(), 1, "{message}");
    }

    #[test]
    fn error_message_does_not_split_paths_on_colons() {
        let reason = raw_os_error().to_string();
        let path = if cfg!(windows) {
            r"C:\tmp\a.java"
        } else {
            "/tmp/a:b.java"
        };
        let message = error_message(
            &anyhow::Error::new(raw_os_error())
                .context(format!("failed to read {path}"))
                .context("outer"),
        );
        assert_eq!(message, format!("outer: failed to read {path}: {reason}"));
        assert_eq!(message.matches(&reason).count(), 1, "{message}");
    }
}

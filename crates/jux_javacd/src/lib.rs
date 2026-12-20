//! Resident Java compilation and embedded Java runtime packaging.

use std::path::PathBuf;

mod bootstrap;
mod client;
mod direct;
mod protocol;

pub use bootstrap::{compile_embedded_runtime, compile_embedded_runtime_release};

/// Inputs for one compilation. Paths and compiler options retain their original order.
#[derive(Debug, Clone, Default)]
pub struct CompileJob {
    /// Target JDK compiler executable, used by the direct fallback.
    pub javac: PathBuf,
    /// Java 17 or newer executable suitable for hosting the daemon, if available.
    pub java: Option<PathBuf>,
    /// Root cache directory used for runtime artifacts and private endpoints.
    pub cache_dir: PathBuf,
    /// Working directory for the compiler; `None` inherits the calling process directory.
    pub cwd: Option<PathBuf>,
    /// Java source files.
    pub sources: Vec<PathBuf>,
    /// Javac options, including output and search paths.
    pub options: Vec<String>,
}

/// Severity reported by the Java compiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticKind {
    /// A compilation error.
    Error,
    /// A compiler warning.
    Warning,
    /// Informational diagnostic.
    Note,
    /// A diagnostic of another kind.
    Other,
}

/// Compiler diagnostic with a UTF-8 byte range when a source position is available.
#[derive(Debug, Clone)]
pub struct CompileDiagnostic {
    /// Source file, if reported.
    pub path: Option<PathBuf>,
    /// Javac diagnostic code, prefixed with `javac/`.
    pub code: String,
    /// Localized compiler message.
    pub message: String,
    /// Diagnostic severity.
    pub kind: DiagnosticKind,
    /// UTF-8 byte range in the source file.
    pub range: Option<jux_base::Utf8Range>,
}

/// Completed compilation, including compiler diagnostics and generated files.
#[derive(Debug, Clone)]
pub struct CompileOutcome {
    /// Whether compilation succeeded.
    pub success: bool,
    /// Structured compiler diagnostics.
    pub diagnostics: Vec<CompileDiagnostic>,
    /// Additional compiler output.
    pub output: String,
    /// Files produced by the daemon, when available.
    pub emitted_files: Vec<PathBuf>,
}

/// Failure to start or communicate with the compiler.
pub type CompileError = std::io::Error;

/// Compile a job, falling back to the target `javac` when the daemon is unavailable.
///
/// # Errors
/// Returns an I/O error if the fallback compiler cannot be executed.
pub fn compile(job: &CompileJob) -> Result<CompileOutcome, CompileError> {
    let _span = jux_base::trace::span("javacd", "compile_request");
    let explicit_source_target = job.options.iter().any(|option| {
        matches!(
            option.as_str(),
            "-source" | "--source" | "-target" | "--target"
        )
    });
    // Processors may retain state or consult process-global working-directory state.
    let processors = job.options.iter().any(|option| {
        matches!(
            option.as_str(),
            "-processor"
                | "-processorpath"
                | "--processor-path"
                | "--processor-module-path"
                | "-proc:only"
                | "-proc:full"
        ) || option.starts_with("--processor-path=")
            || option.starts_with("--processor-module-path=")
    });
    let process_relative_options = job.options.iter().any(|option| {
        option.starts_with("-Xplugin:")
            || option.starts_with("-Xbootclasspath")
            || option.starts_with("--patch-module")
            || option.starts_with("--module-source-path")
            || [
                "--class-path=",
                "--module-path=",
                "--upgrade-module-path=",
                "--source-path=",
                "--system=",
            ]
            .iter()
            .any(|prefix| option.starts_with(prefix))
    });
    if !explicit_source_target
        && !processors
        && !process_relative_options
        && std::env::var_os("JUX_NO_DAEMON").as_deref() != Some(std::ffi::OsStr::new("1"))
        && let Some(java) = &job.java
        && let Ok(outcome) = client::compile(job, java)
    {
        return Ok(outcome);
    }
    direct::compile(job)
}

/// Stop a running daemon associated with a Java executable and cache directory.
///
/// # Errors
/// Returns errors when an existing daemon cannot be contacted.
pub fn shutdown(java: &std::path::Path, cache_dir: &std::path::Path) -> std::io::Result<()> {
    client::shutdown(java, cache_dir)
}

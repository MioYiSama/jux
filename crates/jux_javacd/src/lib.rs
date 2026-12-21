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

#[cfg(all(test, unix))]
mod runtime_cache_tests {
    use super::compile_embedded_runtime_release;
    use std::{
        fs, io,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

    fn shell_quote(path: &Path) -> String {
        format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
    }

    fn fake_javac(dir: &Path, version_file: &Path, log: &Path) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let javac = dir.join("javac");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {log}\nif [ \"$1\" = \"-version\" ]; then\n  printf 'javac %s\\n' \"$(cat {version})\" >&2\n  exit 0\nfi\nout=''\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-d\" ]; then\n    shift\n    out=\"$1\"\n  fi\n  shift\ndone\nmkdir -p \"$out/pkg\"\nprintf '%s' \"$(cat {version})\" > \"$out/pkg/Fake.class\"\n",
            log = shell_quote(log),
            version = shell_quote(version_file),
        );
        fs::write(&javac, script)?;
        let mut permissions = fs::metadata(&javac)?.permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&javac, permissions)?;
        Ok(javac)
    }

    fn compile_invocations(log: &Path) -> io::Result<usize> {
        Ok(fs::read_to_string(log)?
            .lines()
            .filter(|line| !line.is_empty() && *line != "-version")
            .count())
    }

    #[test]
    fn embedded_runtime_cache_tracks_javac_path_and_version() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("cache");
        let log = temp.path().join("invocations.log");
        let version = temp.path().join("version");
        fs::write(&version, "21.0.1")?;
        let first = fake_javac(&temp.path().join("jdk-a/bin"), &version, &log)?;
        let second = fake_javac(&temp.path().join("jdk-b/bin"), &version, &log)?;
        let sources = [("demo/Main.java", "class Main {}")];

        let first_jar = compile_embedded_runtime_release(&first, &cache, "demo", &sources, 17)?;
        assert!(first_jar.is_file());
        assert_eq!(
            compile_invocations(&log)?,
            1,
            "first identity compiles once"
        );

        let second_jar = compile_embedded_runtime_release(&second, &cache, "demo", &sources, 17)?;
        assert_ne!(
            first_jar, second_jar,
            "distinct javac paths must not share a jar"
        );
        assert_eq!(
            compile_invocations(&log)?,
            2,
            "second path compiles separately"
        );

        let cached = compile_embedded_runtime_release(&first, &cache, "demo", &sources, 17)?;
        assert_eq!(cached, first_jar, "same identity reuses its cached jar");
        assert_eq!(
            compile_invocations(&log)?,
            2,
            "cache hit must not recompile"
        );

        fs::write(&version, "25.0.1")?;
        let updated_jar = compile_embedded_runtime_release(&first, &cache, "demo", &sources, 17)?;
        assert_ne!(
            updated_jar, first_jar,
            "changed compiler version must not reuse the old jar"
        );
        assert_ne!(updated_jar, second_jar);
        assert_eq!(
            compile_invocations(&log)?,
            3,
            "changed version compiles separately"
        );

        let updated_cached =
            compile_embedded_runtime_release(&first, &cache, "demo", &sources, 17)?;
        assert_eq!(updated_cached, updated_jar);
        assert_eq!(
            compile_invocations(&log)?,
            3,
            "updated identity reuses its jar"
        );
        Ok(())
    }

    #[test]
    fn jdk8_release_validation_precedes_cache_lookup() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("cache");
        let log = temp.path().join("invocations.log");
        let version = temp.path().join("version");
        fs::write(&version, "21.0.5")?;
        let javac = fake_javac(&temp.path().join("jdk/bin"), &version, &log)?;
        let sources = [("demo/Main.java", "class Main {}")];

        let java21_jar = compile_embedded_runtime_release(&javac, &cache, "demo", &sources, 21)?;
        assert_eq!(compile_invocations(&log)?, 1);

        fs::write(&version, "1.8.0_402")?;
        let error = compile_embedded_runtime_release(&javac, &cache, "demo", &sources, 21)
            .expect_err("JDK 8 must not reuse a Java 21 jar");
        assert!(error.to_string().contains("JDK 8"), "{error}");
        assert_eq!(
            compile_invocations(&log)?,
            1,
            "incompatible compiler must not compile"
        );

        let java8_jar = compile_embedded_runtime_release(&javac, &cache, "demo", &sources, 8)?;
        assert_ne!(java8_jar, java21_jar);
        assert_eq!(compile_invocations(&log)?, 2);
        let log_text = fs::read_to_string(&log)?;
        assert!(
            log_text
                .lines()
                .any(|line| line.contains("-source 8") && line.contains("-target 8")),
            "{log_text}"
        );
        assert_eq!(
            compile_embedded_runtime_release(&javac, &cache, "demo", &sources, 8)?,
            java8_jar
        );
        assert_eq!(compile_invocations(&log)?, 2);
        Ok(())
    }
}

//! Spike B: Strictly ordered heterogeneous `CompilationView`, `ActionKey`,
//! `PublicAbiFingerprint` (with `ConstantValue`), conservative `CachePolicy`,
//! and JEP 247 platform API views validated against real `javac`.

pub mod classfile;
pub mod platform_view;

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use jux_base::{Digest, DigestHasher, PlatformApiMode, ReleaseTarget, Sha256Digest, SpecChannel};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

pub use classfile::{ClassSummary, ClassfileError, ConstantLiteral, compute_dir_public_abi};
pub use platform_view::{
    PlatformBackend, PlatformLookupOutcome, PlatformViewError,
    check_platform_api_buggy_shared_ct_sym, check_platform_api_visibility,
};

/// Errors produced by Spike B compilation, archiving, or caching operations.
#[derive(Debug, Error)]
pub enum SpikeBError {
    /// No JDK (>= 17) could be located on the host.
    #[error("unable to locate a usable JDK (>= 17): {0}")]
    JdkNotFound(String),
    /// Host JDK version is below the minimum supported host requirement (JDK 17+).
    #[error("host JDK {found} is below minimum required host JDK 17")]
    HostJdkTooOld {
        /// Detected host JDK release.
        found: ReleaseTarget,
    },
    /// I/O error invoking `javac`/`java` or manipulating fixture files.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization/deserialization error on `CompilationView`.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// ZIP creation error while packaging test JARs.
    #[error("JAR packaging error: {0}")]
    Zip(#[from] zip::result::ZipError),
    /// Classfile ABI decoding error.
    #[error("classfile ABI error: {0}")]
    Classfile(#[from] ClassfileError),
    /// Platform API view error.
    #[error("platform view error: {0}")]
    PlatformView(#[from] PlatformViewError),
    /// Invalid `CompilationView` cache policy or declared-input manifest.
    #[error("invalid compilation view cache configuration: {0}")]
    InvalidCacheConfig(String),
    /// Failed to read a declared generator input file while computing `ActionKey`.
    #[error("failed to read declared input `{logical_name}` at `{path}`: {source}")]
    DeclaredInputRead {
        /// Stable logical name of the declared input entry.
        logical_name: String,
        /// Local filesystem path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// `javac` or `java` exited with a non-zero exit code when success was required.
    #[error("command `{tool}` failed (status {status}):\nstdout: {stdout}\nstderr: {stderr}")]
    ToolFailed {
        /// Tool binary name (`javac` or `java`).
        tool: &'static str,
        /// Process exit status description.
        status: String,
        /// Captured stdout.
        stdout: String,
        /// Captured stderr.
        stderr: String,
    },
}

/// Discovered host JDK installation used by Spike B to invoke real `javac`/`java`.
#[derive(Debug, Clone)]
pub struct JdkToolchain {
    /// Root `JDK_HOME` directory (containing `bin/` and `lib/`).
    pub home: PathBuf,
    /// Host JDK feature release (must be >= 17).
    pub host_release: ReleaseTarget,
    /// Deterministic fingerprint derived from `javac -version` and `JDK_HOME`.
    pub fingerprint: Digest,
}

impl JdkToolchain {
    /// Discovers a host JDK (>= 17), checking `JUX_SPIKE_JDK_HOME`, then
    /// `JAVA_HOME`, then `javac` on `PATH`.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError::JdkNotFound`] or [`SpikeBError::HostJdkTooOld`]
    /// if no suitable JDK is found.
    pub fn discover() -> Result<Self, SpikeBError> {
        if let Ok(explicit) = env::var("JUX_SPIKE_JDK_HOME")
            && !explicit.is_empty()
        {
            return Self::from_home(PathBuf::from(explicit));
        }

        if let Ok(java_home) = env::var("JAVA_HOME")
            && !java_home.is_empty()
        {
            return Self::from_home(PathBuf::from(java_home));
        }

        // Fall back to resolving `javac` on PATH via `java -XshowSettings:properties`
        let output = Command::new("java")
            .args(["-XshowSettings:properties", "-version"])
            .output()
            .map_err(|e| SpikeBError::JdkNotFound(format!("failed running `java`: {e}")))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr.lines() {
            if let Some((_, value)) = line.split_once("java.home =") {
                let candidate = PathBuf::from(value.trim());
                if candidate.exists() {
                    return Self::from_home(candidate);
                }
            }
        }

        Err(SpikeBError::JdkNotFound(
            "set JAVA_HOME or JUX_SPIKE_JDK_HOME to a JDK 17+ installation".to_owned(),
        ))
    }

    /// Validates an explicit `JDK_HOME` directory.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError`] if `javac` is missing or older than JDK 17.
    pub fn from_home(home: PathBuf) -> Result<Self, SpikeBError> {
        let javac = bin_path(&home, "javac");
        let output = Command::new(&javac).arg("-version").output().map_err(|e| {
            SpikeBError::JdkNotFound(format!("failed executing {}: {e}", javac.display()))
        })?;
        let combined = format!(
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let host_release = parse_javac_version(&combined).ok_or_else(|| {
            SpikeBError::JdkNotFound(format!(
                "unable to parse javac version from `{}`",
                combined.trim()
            ))
        })?;
        if host_release < ReleaseTarget::JAVA_17 {
            return Err(SpikeBError::HostJdkTooOld {
                found: host_release,
            });
        }

        let mut hasher = DigestHasher::new_domain("jux.jdk_fingerprint.v0");
        hasher.update_str(combined.trim());
        hasher.update_u16(host_release.feature());

        Ok(Self {
            home,
            host_release,
            fingerprint: hasher.finalize(),
        })
    }

    /// Path to `$JDK_HOME/bin/javac`.
    pub fn javac_bin(&self) -> PathBuf {
        bin_path(&self.home, "javac")
    }

    /// Path to `$JDK_HOME/bin/java`.
    pub fn java_bin(&self) -> PathBuf {
        bin_path(&self.home, "java")
    }

    /// Runs `javac` with the given arguments and returns `(success, stdout, stderr)`.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError::Io`] if spawning `javac` fails.
    pub fn run_javac_raw(&self, args: &[OsString]) -> Result<ToolOutput, SpikeBError> {
        let output = Command::new(self.javac_bin()).args(args).output()?;
        Ok(ToolOutput {
            success: output.status.success(),
            status: output.status.to_string(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// Runs `javac` and returns an error if compilation fails.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError::ToolFailed`] if `javac` exits non-zero.
    pub fn run_javac(&self, args: &[OsString]) -> Result<ToolOutput, SpikeBError> {
        let out = self.run_javac_raw(args)?;
        if !out.success {
            return Err(SpikeBError::ToolFailed {
                tool: "javac",
                status: out.status,
                stdout: out.stdout,
                stderr: out.stderr,
            });
        }
        Ok(out)
    }

    /// Runs `java` with a strictly ordered classpath and main class, returning stdout.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError::ToolFailed`] if `java` exits non-zero.
    pub fn run_java(&self, classpath: &[PathBuf], main_class: &str) -> Result<String, SpikeBError> {
        let joined_cp = env::join_paths(classpath)
            .map_err(|e| SpikeBError::Io(std::io::Error::other(e.to_string())))?;
        let output = Command::new(self.java_bin())
            .arg("-cp")
            .arg(joined_cp)
            .arg(main_class)
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if !output.status.success() {
            return Err(SpikeBError::ToolFailed {
                tool: "java",
                status: output.status.to_string(),
                stdout,
                stderr,
            });
        }
        Ok(stdout)
    }
}

/// Captured output from invoking `javac`.
#[derive(Debug, Clone)]
pub struct ToolOutput {
    /// Whether the process exited with status 0.
    pub success: bool,
    /// Formatted exit status string.
    pub status: String,
    /// Captured standard output.
    pub stdout: String,
    /// Captured standard error.
    pub stderr: String,
}

/// One ordered slot inside a `CompilationView` search path.
///
/// External JARs and local module output directories freely interleave within
/// the same ordered list (Contract 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SearchPathEntry {
    /// An immutable external JAR artifact addressed by path and SHA-256.
    ExternalJar {
        /// Path to the JAR archive.
        path: PathBuf,
        /// SHA-256 digest of the JAR bytes.
        sha256: Sha256Digest,
    },
    /// A compiled local module output directory addressed by its Public ABI digest.
    ModuleOutput {
        /// Logical module identifier.
        module_id: String,
        /// Directory containing compiled `.class` files.
        dir: PathBuf,
        /// Deterministic `PublicAbiFingerprint` (including `ConstantValue`).
        abi_digest: Digest,
    },
}

impl SearchPathEntry {
    /// Returns the filesystem path passed to `javac -cp` / `java -cp`.
    pub fn fs_path(&self) -> &Path {
        match self {
            Self::ExternalJar { path, .. } => path.as_path(),
            Self::ModuleOutput { dir, .. } => dir.as_path(),
        }
    }

    fn hash_into(&self, hasher: &mut DigestHasher) {
        match self {
            Self::ExternalJar { path: _, sha256 } => {
                hasher.update_u8(0);
                hasher.update_raw(sha256.as_bytes());
            }
            Self::ModuleOutput {
                module_id,
                dir: _,
                abi_digest,
            } => {
                hasher.update_u8(1);
                hasher.update_str(module_id);
                hasher.update_digest(*abi_digest);
            }
        }
    }
}

/// Four-tier conservative caching policy (Contract 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CachePolicy {
    /// Pure compilation (`-proc:none`) with completely enumerated inputs.
    CacheablePure,
    /// Known closed-input generator with all declared config files hashed.
    CacheableWithDeclaredInputs,
    /// Arbitrary / unknown annotation processor: **never** cached by default.
    UncacheableByDefault,
    /// Test execution: never cached unless explicitly opted in as pure unit test.
    OptInPureOnly,
}

impl CachePolicy {
    /// Returns `true` if local cache reuse is permitted under this policy.
    #[inline]
    pub const fn allows_local_cache(self) -> bool {
        matches!(
            self,
            Self::CacheablePure | Self::CacheableWithDeclaredInputs
        )
    }
}

/// One explicitly declared generator input file contributing to `ActionKey`
/// under [`CachePolicy::CacheableWithDeclaredInputs`].
///
/// Mirrors source hashing by separating stable logical identity (`logical_name`)
/// from the local filesystem path (`path`) read during key computation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredInput {
    /// Stable logical name identifying this input in the cache key.
    pub logical_name: String,
    /// Local filesystem path read and hashed when computing `ActionKey`.
    pub path: PathBuf,
}

impl DeclaredInput {
    /// Creates a declared generator input entry from a logical name and local path.
    pub fn new(logical_name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            logical_name: logical_name.into(),
            path: path.into(),
        }
    }
}

/// Ordered, JSON-serializable compilation view consumed by Spike B.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompilationView {
    /// Experimental schema version (`0` in M0–M2A).
    pub schema_version: u32,
    /// Host JDK root directory.
    pub jdk_home: PathBuf,
    /// Host JDK feature release.
    pub host_jdk_release: ReleaseTarget,
    /// Language / API release target.
    pub release: ReleaseTarget,
    /// Stable vs experimental specification channel.
    pub spec_channel: SpecChannel,
    /// JEP 247 platform API mode.
    pub platform_api: PlatformApiMode,
    /// Strictly ordered classpath interleaving `ExternalJar` and `ModuleOutput`.
    pub class_path: Vec<SearchPathEntry>,
    /// Strictly ordered annotation processor path (isolated from `class_path`).
    pub processor_path: Vec<SearchPathEntry>,
    /// Caching policy for this compilation action.
    pub cache_policy: CachePolicy,
    /// Optional ordered manifest of declared generator input files.
    ///
    /// Absent (`None`) in legacy views means no inputs were declared (not an
    /// empty verified set). Required and non-empty when `cache_policy` is
    /// [`CachePolicy::CacheableWithDeclaredInputs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_inputs: Option<Vec<DeclaredInput>>,
}

impl CompilationView {
    /// Serializes this compilation view to pretty JSON.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError::Json`] if serialization fails.
    pub fn to_json(&self) -> Result<String, SpikeBError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Deserializes a compilation view from JSON, preserving exact entry order.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError::Json`] if deserialization fails.
    pub fn from_json(json: &str) -> Result<Self, SpikeBError> {
        Ok(serde_json::from_str(json)?)
    }

    /// Returns the filesystem classpath entries in exact `class_path` order.
    pub fn ordered_classpath_paths(&self) -> Vec<PathBuf> {
        self.class_path
            .iter()
            .map(|e| e.fs_path().to_path_buf())
            .collect()
    }
}

enum ValidatedCachePolicy<'a> {
    Pure,
    DeclaredInputs(&'a [DeclaredInput]),
    UncacheableByDefault,
    OptInPureOnly,
}

fn validate_cache_policy(view: &CompilationView) -> Result<ValidatedCachePolicy<'_>, SpikeBError> {
    match view.cache_policy {
        CachePolicy::CacheablePure => {
            if !view.processor_path.is_empty() {
                return Err(SpikeBError::InvalidCacheConfig(format!(
                    "cache policy `cacheable_pure` cannot be combined with a non-empty processor_path ({} entries)",
                    view.processor_path.len()
                )));
            }
            if let Some(inputs) = &view.declared_inputs
                && !inputs.is_empty()
            {
                return Err(SpikeBError::InvalidCacheConfig(format!(
                    "cache policy `cacheable_pure` cannot carry non-empty declared_inputs ({} entries)",
                    inputs.len()
                )));
            }
            Ok(ValidatedCachePolicy::Pure)
        }
        CachePolicy::CacheableWithDeclaredInputs => {
            let Some(inputs) = view.declared_inputs.as_deref() else {
                return Err(SpikeBError::InvalidCacheConfig(
                    "cache policy `cacheable_with_declared_inputs` requires a declared_inputs manifest"
                        .to_owned(),
                ));
            };
            if inputs.is_empty() {
                return Err(SpikeBError::InvalidCacheConfig(
                    "cache policy `cacheable_with_declared_inputs` requires at least one declared input"
                        .to_owned(),
                ));
            }
            let mut seen_names = HashSet::with_capacity(inputs.len());
            for (index, input) in inputs.iter().enumerate() {
                if input.logical_name.trim().is_empty() {
                    return Err(SpikeBError::InvalidCacheConfig(format!(
                        "declared input at index {index} (path `{}`) has an empty logical_name",
                        input.path.display()
                    )));
                }
                if !seen_names.insert(input.logical_name.as_str()) {
                    return Err(SpikeBError::InvalidCacheConfig(format!(
                        "duplicate declared input logical_name `{}` at index {index}",
                        input.logical_name
                    )));
                }
            }
            Ok(ValidatedCachePolicy::DeclaredInputs(inputs))
        }
        CachePolicy::UncacheableByDefault => {
            if let Some(inputs) = &view.declared_inputs
                && !inputs.is_empty()
            {
                return Err(SpikeBError::InvalidCacheConfig(format!(
                    "cache policy `uncacheable_by_default` cannot carry non-empty declared_inputs ({} entries)",
                    inputs.len()
                )));
            }
            Ok(ValidatedCachePolicy::UncacheableByDefault)
        }
        CachePolicy::OptInPureOnly => {
            if let Some(inputs) = &view.declared_inputs
                && !inputs.is_empty()
            {
                return Err(SpikeBError::InvalidCacheConfig(format!(
                    "cache policy `opt_in_pure_only` cannot carry non-empty declared_inputs ({} entries)",
                    inputs.len()
                )));
            }
            Ok(ValidatedCachePolicy::OptInPureOnly)
        }
    }
}

/// Computes the strictly ordered `ActionKey` for compiling `sources` under `view`.
///
/// Source entries are sorted by relative path (paths within one source set are
/// unique), while `view.class_path`, `view.processor_path`, and any
/// `view.declared_inputs` are hashed **strictly in order** without sorting
/// (Contract 2).
///
/// # Errors
///
/// Returns [`SpikeBError::InvalidCacheConfig`] if the view's cache policy and
/// processor/declared-input fields are inconsistent, [`SpikeBError::Io`] if
/// reading any source file fails, or [`SpikeBError::DeclaredInputRead`] if
/// reading any declared generator input file fails.
pub fn compute_action_key(
    jdk: &JdkToolchain,
    view: &CompilationView,
    sources: &[(String, PathBuf)],
    extra_flags: &[String],
) -> Result<Digest, SpikeBError> {
    let validated_policy = validate_cache_policy(view)?;

    let mut hasher = DigestHasher::new_domain("jux.action_key.v0");
    hasher.update_u32(view.schema_version);
    view.spec_channel.hash_into(&mut hasher);
    hasher.update_digest(jdk.fingerprint);
    hasher.update_u16(view.release.feature());
    view.platform_api.hash_into(&mut hasher);

    hasher.update_u32(u32::try_from(extra_flags.len()).unwrap_or(u32::MAX));
    for flag in extra_flags {
        hasher.update_str(flag);
    }

    let mut sorted_sources: Vec<(&str, &Path)> = sources
        .iter()
        .map(|(rel, p)| (rel.as_str(), p.as_path()))
        .collect();
    sorted_sources.sort_by(|a, b| a.0.cmp(b.0));

    hasher.update_u32(u32::try_from(sorted_sources.len()).unwrap_or(u32::MAX));
    for (rel, path) in sorted_sources {
        let bytes = fs::read(path)?;
        hasher.update_str(rel);
        hasher.update_digest(Digest::hash(&bytes));
    }

    // STRICTLY ORDERED class_path (never sorted!)
    hasher.update_u32(u32::try_from(view.class_path.len()).unwrap_or(u32::MAX));
    for entry in &view.class_path {
        entry.hash_into(&mut hasher);
    }

    // STRICTLY ORDERED processor_path (never sorted!)
    hasher.update_u32(u32::try_from(view.processor_path.len()).unwrap_or(u32::MAX));
    for entry in &view.processor_path {
        entry.hash_into(&mut hasher);
    }

    match validated_policy {
        ValidatedCachePolicy::Pure => {}
        ValidatedCachePolicy::DeclaredInputs(inputs) => {
            hasher.update_str("jux.action_key.declared_inputs.v0");
            hasher.update_u32(u32::try_from(inputs.len()).unwrap_or(u32::MAX));
            for input in inputs {
                let bytes =
                    fs::read(&input.path).map_err(|source| SpikeBError::DeclaredInputRead {
                        logical_name: input.logical_name.clone(),
                        path: input.path.clone(),
                        source,
                    })?;
                hasher.update_str(&input.logical_name);
                hasher.update_digest(Digest::hash(&bytes));
            }
        }
        ValidatedCachePolicy::UncacheableByDefault => {
            hasher.update_str("jux.action_key.uncacheable_by_default.v0");
        }
        ValidatedCachePolicy::OptInPureOnly => {
            hasher.update_str("jux.action_key.opt_in_pure_only.v0");
        }
    }

    Ok(hasher.finalize())
}

/// Whether a compile action hit the build cache or invoked `javac`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheStatus {
    /// Cached outputs were restored without invoking `javac`.
    Hit,
    /// `javac` was executed (cache miss or policy forbids caching).
    Executed,
}

/// Outcome of compiling a module through [`SpikeBuildCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileOutcome {
    /// Computed `ActionKey` for this invocation.
    pub action_key: Digest,
    /// Whether `javac` ran or was skipped.
    pub status: CacheStatus,
}

/// Minimal in-memory build cache enforcing `ActionKey` and `CachePolicy`.
#[derive(Debug, Default)]
pub struct SpikeBuildCache {
    entries: HashMap<Digest, Vec<(String, Vec<u8>)>>,
    javac_executions: usize,
}

impl SpikeBuildCache {
    /// Creates an empty build cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Total number of times real `javac` was executed through this cache.
    pub const fn javac_executions(&self) -> usize {
        self.javac_executions
    }

    /// Compiles `sources` into `output_dir` under `view`, consulting the cache
    /// only when `view.cache_policy.allows_local_cache()` is `true`.
    ///
    /// # Errors
    ///
    /// Returns [`SpikeBError`] if `javac` fails or outputs cannot be read/written.
    pub fn compile(
        &mut self,
        jdk: &JdkToolchain,
        view: &CompilationView,
        sources: &[(String, PathBuf)],
        output_dir: &Path,
        extra_flags: &[String],
    ) -> Result<CompileOutcome, SpikeBError> {
        let action_key = compute_action_key(jdk, view, sources, extra_flags)?;

        if view.cache_policy.allows_local_cache()
            && let Some(cached_files) = self.entries.get(&action_key)
        {
            clear_and_recreate_dir(output_dir)?;
            for (rel, bytes) in cached_files {
                let dst = output_dir.join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(dst, bytes)?;
            }
            return Ok(CompileOutcome {
                action_key,
                status: CacheStatus::Hit,
            });
        }

        clear_and_recreate_dir(output_dir)?;
        let args = build_javac_args(view, sources, output_dir, extra_flags)?;
        let _ = jdk.run_javac(&args)?;
        self.javac_executions += 1;

        if view.cache_policy.allows_local_cache() {
            let mut outputs = Vec::new();
            collect_all_files(output_dir, output_dir, &mut outputs)?;
            outputs.sort_by(|a, b| a.0.cmp(&b.0));
            self.entries.insert(action_key, outputs);
        }

        Ok(CompileOutcome {
            action_key,
            status: CacheStatus::Executed,
        })
    }
}

/// Builds the exact `javac` CLI argument list for `view`.
///
/// # Errors
///
/// Returns [`SpikeBError::InvalidCacheConfig`] if the view's cache policy and
/// processor/declared-input fields are inconsistent, or [`SpikeBError::Io`] if
/// path joining fails.
pub fn build_javac_args(
    view: &CompilationView,
    sources: &[(String, PathBuf)],
    output_dir: &Path,
    extra_flags: &[String],
) -> Result<Vec<OsString>, SpikeBError> {
    let _ = validate_cache_policy(view)?;

    let mut args: Vec<OsString> = Vec::new();

    match view.platform_api {
        PlatformApiMode::HistoricalRelease(rel) | PlatformApiMode::CurrentRelease(rel) => {
            args.push(OsString::from("--release"));
            args.push(OsString::from(rel.to_string()));
        }
        PlatformApiMode::SourceTargetOnly { source, target } => {
            args.push(OsString::from("-source"));
            args.push(OsString::from(source.to_string()));
            args.push(OsString::from("-target"));
            args.push(OsString::from(target.to_string()));
        }
        _ => {}
    }

    if !view.class_path.is_empty() {
        let joined = env::join_paths(view.ordered_classpath_paths())
            .map_err(|e| SpikeBError::Io(std::io::Error::other(e.to_string())))?;
        args.push(OsString::from("-cp"));
        args.push(joined);
    }

    if view.processor_path.is_empty() {
        args.push(OsString::from("-proc:none"));
    } else {
        let joined = env::join_paths(
            view.processor_path
                .iter()
                .map(|e| e.fs_path().to_path_buf()),
        )
        .map_err(|e| SpikeBError::Io(std::io::Error::other(e.to_string())))?;
        args.push(OsString::from("-processorpath"));
        args.push(joined);
    }

    for flag in extra_flags {
        args.push(OsString::from(flag));
    }

    args.push(OsString::from("-d"));
    args.push(output_dir.as_os_str().to_os_string());

    for (_, src_path) in sources {
        args.push(src_path.as_os_str().to_os_string());
    }

    Ok(args)
}

/// Packages all files in `dir` into a standard JAR (ZIP) file at `jar_path` and
/// returns the JAR's [`Sha256Digest`].
///
/// # Errors
///
/// Returns [`SpikeBError`] on I/O or ZIP failure.
pub fn package_dir_to_jar(dir: &Path, jar_path: &Path) -> Result<Sha256Digest, SpikeBError> {
    let mut files = Vec::new();
    collect_all_files(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let file = File::create(jar_path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default();

    for (rel, bytes) in files {
        zip.start_file(rel, options)?;
        zip.write_all(&bytes)?;
    }
    zip.finish()?;

    let jar_bytes = fs::read(jar_path)?;
    Ok(Sha256Digest::hash(&jar_bytes))
}

/// Intentionally **broken** helper that splits `ExternalJar` and `ModuleOutput`
/// slots by moving all `ModuleOutput` entries before `ExternalJar` entries
/// (violating Contract 1). Used by the Spike B self-check red test.
pub fn buggy_move_module_outputs_first(entries: &[SearchPathEntry]) -> Vec<SearchPathEntry> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if matches!(entry, SearchPathEntry::ModuleOutput { .. }) {
            out.push(entry.clone());
        }
    }
    for entry in entries {
        if matches!(entry, SearchPathEntry::ExternalJar { .. }) {
            out.push(entry.clone());
        }
    }
    out
}

/// Intentionally **broken** helper that moves `ModuleOutput` entries after
/// `ExternalJar` entries (violating Contract 1). Used by the self-check red test.
pub fn buggy_move_module_outputs_last(entries: &[SearchPathEntry]) -> Vec<SearchPathEntry> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if matches!(entry, SearchPathEntry::ExternalJar { .. }) {
            out.push(entry.clone());
        }
    }
    for entry in entries {
        if matches!(entry, SearchPathEntry::ModuleOutput { .. }) {
            out.push(entry.clone());
        }
    }
    out
}

/// Intentionally **broken** helper that drops `ModuleOutput` slots (violating
/// Contract 1). Used by the self-check red test.
pub fn buggy_drop_module_outputs(entries: &[SearchPathEntry]) -> Vec<SearchPathEntry> {
    entries
        .iter()
        .filter(|e| matches!(e, SearchPathEntry::ExternalJar { .. }))
        .cloned()
        .collect()
}

fn bin_path(home: &Path, name: &str) -> PathBuf {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    home.join("bin").join(exe_name)
}

fn parse_javac_version(text: &str) -> Option<ReleaseTarget> {
    // Handles strings like `javac 21.0.13.1`, `javac 25.0.5.1`, `javac 17.0.21`.
    for token in text.split_whitespace() {
        if token.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            let major_str = token.split(['.', '-', '+']).next()?;
            let major = major_str.parse::<u16>().ok()?;
            return ReleaseTarget::try_new(major).ok();
        }
    }
    None
}

fn clear_and_recreate_dir(dir: &Path) -> Result<(), std::io::Error> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)
}

fn collect_all_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), std::io::Error> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_all_files(root, &path, out)?;
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, fs::read(&path)?));
        }
    }
    Ok(())
}

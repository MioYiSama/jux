use std::path::PathBuf;

use jux_base::Sha256Digest;
use jux_cache::CasStore;
use jux_manifest::{LockModule, Lockfile};

use crate::ResolveError;

/// One ordered classpath entry, independent of project-model types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedEntry {
    /// A workspace module's output directory, supplied by the caller.
    ModuleOutput {
        /// Workspace module identifier.
        module_id: String,
    },
    /// A verified external artifact in the content-addressed store.
    ExternalJar {
        /// Physical path in the content-addressed store.
        path: PathBuf,
        /// Content digest.
        digest: Sha256Digest,
        /// Original filename, used for automatic module names.
        logical_filename: String,
    },
}

/// Ordered paths for the five independent dependency roles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedGraph {
    /// Main compilation path.
    pub compile: Vec<ResolvedEntry>,
    /// Main execution path.
    pub runtime: Vec<ResolvedEntry>,
    /// Test compilation path.
    pub test_compile: Vec<ResolvedEntry>,
    /// Test execution path.
    pub test_runtime: Vec<ResolvedEntry>,
    /// Isolated annotation processor path.
    pub processor: Vec<ResolvedEntry>,
}

/// Restores a module's ordered paths without contacting a repository.
///
/// Each locked artifact is verified against its digest before being returned.
///
/// # Errors
/// Returns an error for missing modules, invalid references, or missing/corrupt artifacts.
pub fn restore_locked_module(
    lock: &Lockfile,
    module_id: &str,
    cas: &CasStore,
) -> Result<ResolvedGraph, ResolveError> {
    restore_locked_module_for_target(
        lock,
        module_id,
        cas,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// Restores a module for a specific operating system and architecture.
///
/// # Errors
/// Returns an error for missing modules, invalid references, or missing/corrupt artifacts.
pub fn restore_locked_module_for_target(
    lock: &Lockfile,
    module_id: &str,
    cas: &CasStore,
    os: &str,
    arch: &str,
) -> Result<ResolvedGraph, ResolveError> {
    let module = lock
        .target_modules(os, arch)
        .iter()
        .find(|m| m.id == module_id)
        .ok_or_else(|| {
            ResolveError::Invalid(format!("module {module_id} is not in the lockfile"))
        })?;
    restore_module(lock, module, cas, os, arch)
}

fn restore_module(
    lock: &Lockfile,
    module: &LockModule,
    cas: &CasStore,
    os: &str,
    arch: &str,
) -> Result<ResolvedGraph, ResolveError> {
    let mut verified = std::collections::HashSet::new();
    let mut restore = |entries: &[String]| -> Result<Vec<ResolvedEntry>, ResolveError> {
        entries
            .iter()
            .map(|entry| {
                if let Some(id) = entry.strip_prefix("module:") {
                    return Ok(ResolvedEntry::ModuleOutput {
                        module_id: id.to_owned(),
                    });
                }
                let reference = entry
                    .strip_prefix("pkg:")
                    .ok_or_else(|| ResolveError::Invalid(format!("invalid lock entry {entry}")))?;
                let (reference, selected_digest) = reference
                    .rsplit_once('@')
                    .map_or((reference, None), |(reference, digest)| {
                        (reference, Some(digest))
                    });
                let (package, classifier) = lock
                    .package
                    .iter()
                    .find_map(|p| {
                        if reference == p.id {
                            Some((p, None))
                        } else {
                            reference
                                .strip_prefix(&p.id)
                                .and_then(|s| s.strip_prefix(':'))
                                .map(|c| (p, Some(c)))
                        }
                    })
                    .ok_or_else(|| {
                        ResolveError::Invalid(format!("unknown locked package {reference}"))
                    })?;
                let artifact = package
                    .artifacts
                    .iter()
                    .find(|a| {
                        a.classifier.as_deref() == classifier
                            && selected_digest.is_none_or(|digest| {
                                a.sha256.strip_prefix("sha256:").unwrap_or(&a.sha256) == digest
                            })
                            && a.os.as_deref().is_none_or(|target| target == os)
                            && a.arch.as_deref().is_none_or(|target| target == arch)
                    })
                    .ok_or_else(|| {
                        ResolveError::Invalid(format!("no matching artifact for {entry}"))
                    })?;
                let digest: Sha256Digest = artifact
                    .sha256
                    .strip_prefix("sha256:")
                    .unwrap_or(&artifact.sha256)
                    .parse()
                    .map_err(|e| {
                        ResolveError::Invalid(format!("invalid digest for {entry}: {e}"))
                    })?;
                if !verified.contains(&digest) {
                    if !cas.has_verified_jar(digest)? {
                        return Err(ResolveError::Invalid(format!(
                            "locked artifact {entry} is not in the verified cache"
                        )));
                    }
                    verified.insert(digest);
                }
                let classifier = artifact
                    .classifier
                    .as_ref()
                    .map_or_else(String::new, |c| format!("-{c}"));
                Ok(ResolvedEntry::ExternalJar {
                    path: cas.jar_path(digest),
                    digest,
                    logical_filename: artifact.logical_filename.clone().unwrap_or_else(|| {
                        format!(
                            "{}-{}{}.{}",
                            package.artifact, package.version, classifier, artifact.ext
                        )
                    }),
                })
            })
            .collect()
    };
    Ok(ResolvedGraph {
        compile: restore(&module.compile)?,
        runtime: restore(&module.runtime)?,
        test_compile: restore(&module.test_compile)?,
        test_runtime: restore(&module.test_runtime)?,
        processor: restore(&module.processor)?,
    })
}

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
    RestoreSession::for_target(lock, cas, os, arch).restore(module_id)
}

/// Verifies each digest once during a single workspace restoration pass.
///
/// Create a fresh session for each pass. The cache contents must not change during a pass.
#[derive(Debug)]
pub struct RestoreSession<'a> {
    lock: &'a Lockfile,
    cas: &'a CasStore,
    os: &'a str,
    arch: &'a str,
    verified: std::collections::HashSet<Sha256Digest>,
}

impl<'a> RestoreSession<'a> {
    /// Creates a session for the current host target.
    pub fn new(lock: &'a Lockfile, cas: &'a CasStore) -> Self {
        Self::for_target(lock, cas, std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Creates a session for a fixed target.
    pub fn for_target(lock: &'a Lockfile, cas: &'a CasStore, os: &'a str, arch: &'a str) -> Self {
        Self {
            lock,
            cas,
            os,
            arch,
            verified: std::collections::HashSet::new(),
        }
    }

    /// Restores a module, verifying any digest not yet verified in this session.
    ///
    /// # Errors
    /// Returns an error for invalid references or missing or corrupt artifacts.
    pub fn restore(&mut self, module_id: &str) -> Result<ResolvedGraph, ResolveError> {
        let cas = self.cas;
        self.restore_with(module_id, &mut |digest| cas.has_verified_jar(digest))
    }

    fn restore_with(
        &mut self,
        module_id: &str,
        verify: &mut impl FnMut(Sha256Digest) -> std::io::Result<bool>,
    ) -> Result<ResolvedGraph, ResolveError> {
        let module = self
            .lock
            .target_modules(self.os, self.arch)
            .iter()
            .find(|m| m.id == module_id)
            .ok_or_else(|| {
                ResolveError::Invalid(format!("module {module_id} is not in the lockfile"))
            })?;
        restore_module(
            self.lock,
            module,
            self.cas,
            self.os,
            self.arch,
            &mut self.verified,
            verify,
        )
    }
}

fn restore_module(
    lock: &Lockfile,
    module: &LockModule,
    cas: &CasStore,
    os: &str,
    arch: &str,
    verified: &mut std::collections::HashSet<Sha256Digest>,
    verify: &mut impl FnMut(Sha256Digest) -> std::io::Result<bool>,
) -> Result<ResolvedGraph, ResolveError> {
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
                    if !verify(digest)? {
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

#[cfg(test)]
mod tests {
    use super::*;
    use jux_manifest::{LockArtifact, LockPackage};

    #[test]
    fn verification_scales_with_unique_digests() {
        let temp = tempfile::tempdir().expect("create cache");
        let cas = CasStore::new(temp.path());
        let first = cas.put_jar_bytes(b"first", None).expect("store first");
        let second = cas.put_jar_bytes(b"second", None).expect("store second");
        let mut lock = Lockfile {
            package: vec![LockPackage {
                id: "g:a:1".into(),
                group: "g".into(),
                artifact: "a".into(),
                version: "1".into(),
                artifacts: [first, second]
                    .into_iter()
                    .map(|digest| LockArtifact {
                        ext: "jar".into(),
                        sha256: digest.to_string(),
                        ..LockArtifact::default()
                    })
                    .collect(),
                ..LockPackage::default()
            }],
            ..Lockfile::default()
        };
        lock.module = (0..20)
            .map(|i| LockModule {
                id: i.to_string(),
                compile: vec![format!("pkg:g:a:1@{first}"), format!("pkg:g:a:1@{second}")],
                ..LockModule::default()
            })
            .collect();
        for modules in [1, 20] {
            for _ in 0..2 {
                let mut count = 0;
                let mut session = RestoreSession::new(&lock, &cas);
                for i in 0..modules {
                    session
                        .restore_with(&i.to_string(), &mut |digest| {
                            count += 1;
                            cas.has_verified_jar(digest)
                        })
                        .expect("restore graph");
                }
                assert_eq!(count, 2);
            }
        }
        std::fs::remove_file(cas.jar_path(first)).expect("remove first");
        let mut session = RestoreSession::new(&lock, &cas);
        let mut count = 0;
        assert!(
            session
                .restore_with("0", &mut |digest| {
                    count += 1;
                    cas.has_verified_jar(digest)
                })
                .is_err()
        );
        cas.put_jar_bytes(b"first", None).expect("repair first");
        session
            .restore_with("0", &mut |digest| {
                count += 1;
                cas.has_verified_jar(digest)
            })
            .expect("retry after repair");
        assert_eq!(count, 3);
    }
}

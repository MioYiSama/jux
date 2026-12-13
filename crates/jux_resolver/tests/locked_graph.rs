//! Locked graph restoration and integrity checks.

use jux_cache::CasStore;
use jux_manifest::{LockArtifact, LockModule, LockPackage, Lockfile};
use jux_resolver::{ResolvedEntry, restore_locked_module};

#[test]
fn locked_paths_preserve_interleaving_and_reject_corruption() {
    let temp = tempfile::tempdir().expect("create cache");
    let cas = CasStore::new(temp.path());
    let digest = cas.put_jar_bytes(b"archive", None).expect("store artifact");
    let lock = Lockfile {
        package: vec![LockPackage {
            id: "org.example:lib:1".into(),
            group: "org.example".into(),
            artifact: "lib".into(),
            version: "1".into(),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                sha256: digest.to_string(),
                size: 7,
                ..LockArtifact::default()
            }],
            ..LockPackage::default()
        }],
        module: vec![LockModule {
            id: "root".into(),
            compile: vec![
                "module:first".into(),
                "pkg:org.example:lib:1".into(),
                "module:last".into(),
            ],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let graph = restore_locked_module(&lock, "root", &cas).expect("restore graph");
    assert!(
        matches!(&graph.compile[0], ResolvedEntry::ModuleOutput { module_id } if module_id == "first")
    );
    assert!(
        matches!(&graph.compile[1], ResolvedEntry::ExternalJar { logical_filename, digest: actual, .. } if logical_filename == "lib-1.jar" && *actual == digest)
    );
    assert!(
        matches!(&graph.compile[2], ResolvedEntry::ModuleOutput { module_id } if module_id == "last")
    );
    std::fs::remove_file(cas.jar_path(digest)).expect("remove cached artifact");
    assert!(
        restore_locked_module(&lock, "root", &cas).is_err(),
        "missing artifact must not silently satisfy an offline lock"
    );
}

#[test]
fn lock_distinguishes_gradle_variant_files_for_same_coordinate() {
    let temp = tempfile::tempdir().expect("create cache");
    let cas = CasStore::new(temp.path());
    let api = cas.put_jar_bytes(b"api", None).expect("store API jar");
    let runtime = cas
        .put_jar_bytes(b"runtime", None)
        .expect("store runtime jar");
    let lock = Lockfile {
        package: vec![LockPackage {
            id: "g:a:1".into(),
            group: "g".into(),
            artifact: "a".into(),
            version: "1".into(),
            artifacts: vec![
                LockArtifact {
                    ext: "jar".into(),
                    sha256: api.to_string(),
                    logical_filename: Some("api.jar".into()),
                    ..LockArtifact::default()
                },
                LockArtifact {
                    ext: "jar".into(),
                    sha256: runtime.to_string(),
                    logical_filename: Some("runtime.jar".into()),
                    ..LockArtifact::default()
                },
            ],
            ..LockPackage::default()
        }],
        module: vec![LockModule {
            id: "root".into(),
            compile: vec![format!("pkg:g:a:1@{api}")],
            runtime: vec![format!("pkg:g:a:1@{runtime}")],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let graph = restore_locked_module(&lock, "root", &cas).expect("restore variants");
    assert!(
        matches!(&graph.compile[0], ResolvedEntry::ExternalJar { digest, logical_filename, .. } if *digest == api && logical_filename == "api.jar")
    );
    assert!(
        matches!(&graph.runtime[0], ResolvedEntry::ExternalJar { digest, logical_filename, .. } if *digest == runtime && logical_filename == "runtime.jar")
    );
}

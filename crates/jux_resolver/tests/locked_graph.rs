//! Locked graph restoration and integrity checks.

use jux_cache::CasStore;
use jux_manifest::{LockArtifact, LockModule, LockPackage, Lockfile};
use jux_resolver::{ResolvedEntry, RestoreSession, restore_locked_module};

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
fn shared_jar_order_and_fresh_validation() {
    let temp = tempfile::tempdir().expect("create cache");
    let cas = CasStore::new(temp.path());
    let first = cas.put_jar_bytes(b"first", None).expect("store first");
    let second = cas.put_jar_bytes(b"second", None).expect("store second");
    let refs = vec![
        format!("pkg:g:a:1@{first}"),
        format!("pkg:g:a:1@{second}"),
        format!("pkg:g:a:1@{first}"),
    ];
    let lock = Lockfile {
        package: vec![LockPackage {
            id: "g:a:1".into(),
            group: "g".into(),
            artifact: "a".into(),
            version: "1".into(),
            artifacts: vec![
                LockArtifact {
                    ext: "jar".into(),
                    sha256: first.to_string(),
                    logical_filename: Some("first.jar".into()),
                    ..LockArtifact::default()
                },
                LockArtifact {
                    ext: "jar".into(),
                    sha256: second.to_string(),
                    logical_filename: Some("second.jar".into()),
                    ..LockArtifact::default()
                },
            ],
            ..LockPackage::default()
        }],
        module: ["one", "two"]
            .into_iter()
            .map(|id| LockModule {
                id: id.into(),
                compile: refs.clone(),
                runtime: refs.clone(),
                test_runtime: refs.clone(),
                ..LockModule::default()
            })
            .collect(),
        ..Lockfile::default()
    };
    let expected = vec![
        ResolvedEntry::ExternalJar {
            path: cas.jar_path(first),
            digest: first,
            logical_filename: "first.jar".into(),
        },
        ResolvedEntry::ExternalJar {
            path: cas.jar_path(second),
            digest: second,
            logical_filename: "second.jar".into(),
        },
        ResolvedEntry::ExternalJar {
            path: cas.jar_path(first),
            digest: first,
            logical_filename: "first.jar".into(),
        },
    ];
    let mut session = RestoreSession::new(&lock, &cas);
    for id in ["one", "two"] {
        let graph = session.restore(id).expect("restore shared graph");
        assert_eq!(graph.compile, expected);
        assert_eq!(graph.runtime, expected);
        assert_eq!(graph.test_runtime, expected);
    }
    std::fs::remove_file(cas.jar_path(first)).expect("remove artifact");
    assert!(restore_locked_module(&lock, "one", &cas).is_err());
    std::fs::write(cas.jar_path(first), b"corrupt").expect("replace artifact");
    assert!(restore_locked_module(&lock, "two", &cas).is_err());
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

#[test]
fn artifact_identity_selects_extensions_and_equal_content_aliases() {
    let temp = tempfile::tempdir().expect("cache");
    let cas = CasStore::new(temp.path());
    let first = cas.put_jar_bytes(b"first", None).expect("first");
    let second = cas.put_jar_bytes(b"second", None).expect("second");
    let encode = |value: &str| {
        use std::fmt::Write;
        value.bytes().fold(String::new(), |mut result, byte| {
            write!(result, "{byte:02x}").expect("write hex");
            result
        })
    };
    let selected =
        |digest, ext, name| format!("pkg:g:a:1@v1:{digest}:{}:{}", encode(ext), encode(name));
    let mut lock = Lockfile {
        package: vec![LockPackage {
            id: "g:a:1".into(),
            group: "g".into(),
            artifact: "a".into(),
            version: "1".into(),
            artifacts: vec![
                LockArtifact {
                    ext: "jar".into(),
                    sha256: first.to_string(),
                    logical_filename: Some("one@.jar".into()),
                    ..LockArtifact::default()
                },
                LockArtifact {
                    ext: "zip".into(),
                    sha256: second.to_string(),
                    logical_filename: Some("two.zip".into()),
                    ..LockArtifact::default()
                },
                LockArtifact {
                    ext: "jar".into(),
                    sha256: first.to_string(),
                    logical_filename: Some("other.jar".into()),
                    ..LockArtifact::default()
                },
                LockArtifact {
                    ext: "jar".into(),
                    sha256: first.to_string(),
                    logical_filename: Some("one@.jar".into()),
                    source: Some("https://other.example".into()),
                    ..LockArtifact::default()
                },
            ],
            ..LockPackage::default()
        }],
        module: vec![LockModule {
            id: "root".into(),
            compile: vec![
                selected(first, "jar", "one@.jar"),
                "module:between".into(),
                selected(second, "zip", "two.zip"),
                selected(first, "jar", "other.jar"),
                selected(first, "jar", "one@.jar"),
            ],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let graph = restore_locked_module(&lock, "root", &cas).expect("restore selected identities");
    assert!(
        matches!(&graph.compile[0], ResolvedEntry::ExternalJar { digest, logical_filename, .. } if *digest == first && logical_filename == "one@.jar")
    );
    assert!(
        matches!(&graph.compile[1], ResolvedEntry::ModuleOutput { module_id } if module_id == "between")
    );
    assert!(
        matches!(&graph.compile[2], ResolvedEntry::ExternalJar { digest, logical_filename, .. } if *digest == second && logical_filename == "two.zip")
    );
    assert!(
        matches!(&graph.compile[3], ResolvedEntry::ExternalJar { digest, logical_filename, .. } if *digest == first && logical_filename == "other.jar")
    );
    assert_eq!(graph.compile[0], graph.compile[4]);
    for reference in [
        "pkg:g:a:1".to_owned(),
        format!("pkg:g:a:1@{first}"),
        format!("pkg:g:a:1@v1:{first}:zz:00"),
    ] {
        lock.module[0].compile = vec![reference];
        let error = restore_locked_module(&lock, "root", &cas)
            .expect_err("reject ambiguous or malformed reference")
            .to_string();
        assert!(error.contains("regenerate"), "{error}");
    }
    lock.package[0].artifacts[2].os = Some("other-os".into());
    lock.package[0].artifacts[1].os = Some("other-os".into());
    lock.module[0].compile = vec!["pkg:g:a:1".into()];
    let graph = restore_locked_module(&lock, "root", &cas)
        .expect("platform filtering resolves legacy reference");
    assert!(
        matches!(&graph.compile[0], ResolvedEntry::ExternalJar { logical_filename, .. } if logical_filename == "one@.jar")
    );
}

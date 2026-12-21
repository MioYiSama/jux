//! Locked artifact sources must match the workspace's configured repositories.

use jux_base::Sha256Digest;
use jux_cache::{CasStore, JuxDirs};
use jux_manifest::{LockArtifact, LockPackage, Lockfile};
use jux_maven::Repository;
use std::fs;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;

#[test]
fn locked_artifact_source_must_match_configured_repositories() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind attacker listener");
    listener
        .set_nonblocking(true)
        .expect("make attacker listener nonblocking");
    let attacker_url = format!(
        "http://{}",
        listener.local_addr().expect("attacker listener address")
    );
    let lock = Lockfile {
        version: 1,
        manifest_hash: String::new(),
        package: vec![LockPackage {
            id: "g:a:1".into(),
            group: "g".into(),
            artifact: "a".into(),
            version: "1".into(),
            source: attacker_url,
            repository_id: Some("private".into()),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                sha256: "0".repeat(64),
                size: 0,
                ..LockArtifact::default()
            }],
            ..LockPackage::default()
        }],
        ..Lockfile::default()
    };
    let repositories = vec![Repository {
        id: "private".into(),
        url: "https://repo.example/maven".into(),
        releases: true,
        snapshots: false,
    }];

    let offline = jux_resolver::ensure_locked_artifacts(&lock, &dirs, true, &repositories)
        .expect_err("offline replay must not reach an uncached artifact");
    assert!(
        offline.to_string().contains("not in the verified cache"),
        "{offline}"
    );

    let error = jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &repositories)
        .expect_err("untrusted lock source must be rejected");
    assert!(
        error
            .to_string()
            .contains("not in the configured repositories"),
        "{error}"
    );
    let rejected = listener
        .accept()
        .expect_err("attacker listener must not receive a connection");
    assert_eq!(rejected.kind(), ErrorKind::WouldBlock);
}

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    format!("file:///{}", path.trim_start_matches('/'))
}

fn fixture_repository(repo: &Path) -> Repository {
    Repository {
        id: "fixture".into(),
        url: file_url(repo),
        releases: true,
        snapshots: false,
    }
}

fn publish(repo: &Path, relative: &str, bytes: &[u8]) -> Sha256Digest {
    let path = repo.join(relative);
    fs::create_dir_all(path.parent().expect("artifact parent")).expect("create artifact directory");
    fs::write(&path, bytes).expect("write artifact");
    let digest = Sha256Digest::hash(bytes);
    fs::write(format!("{}.sha256", path.display()), digest.to_string())
        .expect("write artifact checksum");
    digest
}

fn source_lock(repo: &Path, bytes: &[u8], digest: Sha256Digest) -> Lockfile {
    Lockfile {
        version: 1,
        manifest_hash: String::new(),
        package: vec![LockPackage {
            id: "fixture.sources:lib:1".into(),
            group: "fixture.sources".into(),
            artifact: "lib".into(),
            version: "1".into(),
            source: file_url(repo),
            repository_id: Some("fixture".into()),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                sha256: digest.to_string(),
                size: bytes.len() as u64,
                ..LockArtifact::default()
            }],
            ..LockPackage::default()
        }],
        ..Lockfile::default()
    }
}

#[test]
fn missing_sources_are_best_effort_and_briefly_remembered() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let repo = temp.path().join("repo");
    let bytes = b"binary";
    let digest = publish(&repo, "fixture/sources/lib/1/lib-1.jar", bytes);
    let lock = source_lock(&repo, bytes, digest);
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let cas = CasStore::new(dirs.cas_dir());

    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &[fixture_repository(&repo)])
        .expect("missing sources must not fail artifact sync");
    assert_eq!(jux_resolver::cached_sources(&cas, digest), None);

    publish(&repo, "fixture/sources/lib/1/lib-1-sources.jar", b"sources");
    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &[fixture_repository(&repo)])
        .expect("warm sync must tolerate a fresh source absence");
    assert_eq!(
        jux_resolver::cached_sources(&cas, digest),
        None,
        "confirmed absence must suppress warm retries"
    );
}

#[test]
fn cached_binary_downloads_verified_sources() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let repo = temp.path().join("repo");
    let bytes = b"binary";
    let source_bytes = b"source archive";
    let digest = Sha256Digest::hash(bytes);
    publish(
        &repo,
        "fixture/sources/lib/1/lib-1-sources.jar",
        source_bytes,
    );
    let lock = source_lock(&repo, bytes, digest);
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let cas = CasStore::new(dirs.cas_dir());
    cas.put_jar_bytes(bytes, Some(digest))
        .expect("seed binary cache");

    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &[fixture_repository(&repo)])
        .expect("sources download must not fail artifact sync");
    let sources = jux_resolver::cached_sources(&cas, digest).expect("sources associated");
    assert_eq!(sources, cas.jar_path(Sha256Digest::hash(source_bytes)));
    assert_eq!(fs::read(&sources).expect("read sources"), source_bytes);

    fs::remove_dir_all(&repo).expect("remove fixture repository");
    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &[fixture_repository(&repo)])
        .expect("warm sync must reuse cached sources");
    assert_eq!(jux_resolver::cached_sources(&cas, digest), Some(sources));
}

#[test]
fn invalid_sources_checksum_is_not_associated() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let repo = temp.path().join("repo");
    let bytes = b"binary";
    let source_bytes = b"source archive";
    let source_digest = publish(
        &repo,
        "fixture/sources/lib/1/lib-1-sources.jar",
        source_bytes,
    );
    let checksum = repo.join("fixture/sources/lib/1/lib-1-sources.jar.sha256");
    fs::write(&checksum, "0".repeat(64)).expect("corrupt sources checksum");
    let digest = Sha256Digest::hash(bytes);
    let lock = source_lock(&repo, bytes, digest);
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let cas = CasStore::new(dirs.cas_dir());
    cas.put_jar_bytes(bytes, Some(digest))
        .expect("seed binary cache");

    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &[fixture_repository(&repo)])
        .expect("unverified sources must not fail artifact sync");
    assert_eq!(jux_resolver::cached_sources(&cas, digest), None);
    assert!(!cas.jar_path(source_digest).exists());
}

#[test]
fn offline_sync_does_not_download_sources() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let repo = temp.path().join("repo");
    let bytes = b"binary";
    publish(
        &repo,
        "fixture/sources/lib/1/lib-1-sources.jar",
        b"source archive",
    );
    let digest = Sha256Digest::hash(bytes);
    let lock = source_lock(&repo, bytes, digest);
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let cas = CasStore::new(dirs.cas_dir());
    cas.put_jar_bytes(bytes, Some(digest))
        .expect("seed binary cache");

    jux_resolver::ensure_locked_artifacts(&lock, &dirs, true, &[fixture_repository(&repo)])
        .expect("offline cache hit must not attempt sources downloads");
    assert_eq!(jux_resolver::cached_sources(&cas, digest), None);
}

#[test]
fn cached_binary_does_not_fetch_sources_from_untrusted_source() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let cas = CasStore::new(dirs.cas_dir());
    let bytes = b"binary";
    let digest = cas.put_jar_bytes(bytes, None).expect("seed binary cache");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind attacker listener");
    listener
        .set_nonblocking(true)
        .expect("make attacker listener nonblocking");
    let attacker_url = format!(
        "http://{}",
        listener.local_addr().expect("attacker listener address")
    );
    let lock = Lockfile {
        version: 1,
        manifest_hash: String::new(),
        package: vec![LockPackage {
            id: "g:a:1".into(),
            group: "g".into(),
            artifact: "a".into(),
            version: "1".into(),
            source: attacker_url,
            repository_id: Some("private".into()),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                sha256: digest.to_string(),
                size: bytes.len() as u64,
                ..LockArtifact::default()
            }],
            ..LockPackage::default()
        }],
        ..Lockfile::default()
    };
    let repositories = vec![Repository {
        id: "private".into(),
        url: "https://repo.example/maven".into(),
        releases: true,
        snapshots: false,
    }];

    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &repositories)
        .expect("best-effort sources must not fail on an untrusted source");
    assert_eq!(jux_resolver::cached_sources(&cas, digest), None);
    let rejected = listener
        .accept()
        .expect_err("attacker source must not be contacted");
    assert_eq!(rejected.kind(), ErrorKind::WouldBlock);
}

#[test]
fn gradle_target_coordinate_downloads_sources_from_target() {
    let temp = tempfile::tempdir().expect("create temporary root");
    let repo = temp.path().join("repo");
    let bytes = b"binary";
    let source_bytes = b"target sources";
    let source_digest = publish(&repo, "g/target/2/target-2-sources.jar", source_bytes);
    let digest = Sha256Digest::hash(bytes);
    let repo_url = file_url(&repo);
    let lock = Lockfile {
        version: 1,
        manifest_hash: String::new(),
        package: vec![LockPackage {
            id: "g:redirect:1".into(),
            group: "g".into(),
            artifact: "redirect".into(),
            version: "1".into(),
            source: repo_url.clone(),
            repository_id: Some("fixture".into()),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                logical_filename: Some("target-2.jar".into()),
                source: Some(repo_url),
                repository_id: Some("fixture".into()),
                url: Some("target-2.jar".into()),
                coordinate: Some("g:target:2".into()),
                sha256: digest.to_string(),
                size: bytes.len() as u64,
                ..LockArtifact::default()
            }],
            ..LockPackage::default()
        }],
        ..Lockfile::default()
    };
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("create cache dirs");
    let cas = CasStore::new(dirs.cas_dir());
    cas.put_jar_bytes(bytes, Some(digest))
        .expect("seed binary cache");

    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &[fixture_repository(&repo)])
        .expect("target-coordinate sources download must not fail artifact sync");
    let sources = jux_resolver::cached_sources(&cas, digest).expect("target sources associated");
    assert_eq!(sources, cas.jar_path(source_digest));
    assert_eq!(
        fs::read(&sources).expect("read target sources"),
        source_bytes
    );
}

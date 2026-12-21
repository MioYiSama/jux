//! Locked artifact sources must match the workspace's configured repositories.

use jux_cache::JuxDirs;
use jux_manifest::{LockArtifact, LockPackage, Lockfile};
use jux_maven::Repository;
use std::io::ErrorKind;
use std::net::TcpListener;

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

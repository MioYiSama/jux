//! Filesystem and cross-process cache publication contracts.

use jux_base::Sha256Digest;
use jux_cache::{CasStore, StagingDir, materialize_executable_link, with_single_flight};
use std::fs;
use std::io::{self, Write};
use std::process::Command;

#[test]
fn single_flight_worker() -> io::Result<()> {
    let Some(root) = std::env::var_os("JUX_CACHE_TEST_WORKER") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    let result = root.join("published");
    with_single_flight(
        root.join("locks/key.lock"),
        || Ok(result.exists().then_some(())),
        || {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("attempt"))?
                .write_all(b"winner\n")?;
            let staging = StagingDir::new_in(&root, ".tmp-key-")?;
            fs::write(staging.path().join("payload"), b"complete")?;
            staging.publish_atomic(&result)
        },
    )
}

#[test]
fn competing_processes_observe_the_same_complete_publication() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut children = Vec::new();
    for _ in 0..6 {
        children.push(
            Command::new(std::env::current_exe()?)
                .args(["--exact", "single_flight_worker"])
                .env("JUX_CACHE_TEST_WORKER", root.path())
                .spawn()?,
        );
    }
    for mut child in children {
        assert!(child.wait()?.success());
    }
    assert_eq!(fs::read(root.path().join("attempt"))?, b"winner\n");
    assert_eq!(
        fs::read(root.path().join("published/payload"))?,
        b"complete"
    );
    assert!(root.path().join("published/.complete").is_file());
    Ok(())
}

#[test]
fn publication_never_replaces_an_existing_directory() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let target = root.path().join("target");
    fs::create_dir(&target)?;
    let stage = StagingDir::new_in(root.path(), ".tmp-key-")?;
    fs::write(stage.path().join("data"), b"new")?;
    assert!(stage.publish_atomic(&target).is_err());
    assert!(!target.join("data").exists());
    Ok(())
}

#[test]
fn stale_cleanup_is_scoped_to_its_installation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join(".tmp-a-old"))?;
    fs::create_dir(root.path().join(".tmp-b-active"))?;
    StagingDir::cleanup_stale(root.path(), ".tmp-a-")?;
    assert!(!root.path().join(".tmp-a-old").exists());
    assert!(root.path().join(".tmp-b-active").is_dir());
    Ok(())
}

#[test]
fn cas_verifies_input_and_existing_entries() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = CasStore::new(root.path());
    let digest = Sha256Digest::hash(b"artifact");
    assert!(store.put_reader(&b"bad"[..], Some(digest)).is_err());
    assert!(!store.path(digest).exists());
    assert_eq!(store.put_reader(&b"artifact"[..], Some(digest))?, digest);
    assert_eq!(store.put_reader(&b"artifact"[..], None)?, digest);
    let entry = store.path(digest);
    assert_eq!(fs::read(&entry)?, b"artifact");
    assert!(fs::metadata(&entry)?.permissions().readonly());
    Ok(())
}

#[test]
fn materialization_never_overwrites_destination() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("source");
    let destination = root.path().join("bin");
    fs::write(&source, b"executable")?;
    materialize_executable_link(&source, &destination)?;
    assert_eq!(fs::read(&destination)?, b"executable");
    assert!(materialize_executable_link(&source, &destination).is_err());
    assert_eq!(fs::read(&destination)?, b"executable");
    Ok(())
}

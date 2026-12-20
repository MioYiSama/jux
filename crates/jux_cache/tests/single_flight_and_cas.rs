//! Filesystem and cross-process cache publication contracts.

use jux_base::Sha256Digest;
use jux_cache::{CasStore, StagingDir, materialize_executable_link, with_single_flight};
use std::fs;
use std::io::{self, Write};
use std::process::Command;

#[test]
fn project_config_lock_blocks_aliases_but_not_other_destinations() -> io::Result<()> {
    use fs4::FileExt;
    use jux_cache::FileLockGuard;
    let root = tempfile::tempdir()?;
    let guard = FileLockGuard::acquire_project_config(root.path().join("jux.toml"))?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.path().join(".jux.toml.write.lock"))?;
    assert!(
        matches!(FileExt::try_lock(&lock), Err(fs4::TryLockError::WouldBlock)),
        "same destination must be locked"
    );
    let other = FileLockGuard::acquire_project_config(root.path().join("other.toml"))?;
    drop(other);
    assert!(
        !root.path().join(".other.toml.write.lock").exists(),
        "released lock files must be removed"
    );
    drop(guard);
    assert!(
        !root.path().join(".jux.toml.write.lock").exists(),
        "released lock files must be removed"
    );
    FileExt::try_lock(&lock)?;
    FileExt::unlock(&lock)?;
    let lockfile = FileLockGuard::acquire_project_config(root.path().join("jux.lock"))?;
    assert!(root.path().join(".jux.lock.write.lock").is_file());
    drop(lockfile);
    assert!(
        !root.path().join(".jux.lock.write.lock").exists(),
        "released lock files must be removed"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn project_config_lock_canonicalizes_parent_symlink() -> io::Result<()> {
    use jux_cache::FileLockGuard;
    use std::sync::mpsc;
    use std::time::Duration;

    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("real"))?;
    std::os::unix::fs::symlink("real", root.path().join("alias"))?;
    let guard = FileLockGuard::acquire_project_config(root.path().join("real/jux.toml"))?;
    let alias = root.path().join("alias/jux.toml");
    let (sent, received) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = FileLockGuard::acquire_project_config(alias);
        sent.send(result.is_ok()).expect("receiver present");
    });
    let blocked = received.recv_timeout(Duration::from_millis(500));
    drop(guard);
    assert!(blocked.is_err(), "alias acquired the lock before release");
    assert!(
        received
            .recv_timeout(Duration::from_secs(5))
            .expect("worker result")
    );
    worker.join().expect("worker thread");
    Ok(())
}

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

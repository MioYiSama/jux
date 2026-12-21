//! Repository credential collisions and artifact integrity policy.

use jux_maven::{ArtifactCoord, ArtifactFileSpec, MavenError, Repository, RepositoryClient};
use sha2::Digest as _;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn has_files(root: &Path) -> io::Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                stack.push(entry.path());
            } else {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn file_repository(root: &Path) -> Repository {
    Repository {
        id: "fixture".into(),
        url: format!("file://{}", root.display()),
        releases: true,
        snapshots: false,
    }
}

fn publish(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let jar = folder.join(format!("{name}.jar"));
    fs::write(&jar, bytes)?;
    Ok(jar)
}

#[test]
fn sha256_verified_artifact_is_stored_and_reused_offline() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a/1");
    publish(&folder, "a-1", b"content")?;
    fs::write(
        folder.join("a-1.jar.sha256"),
        "ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73",
    )?;
    let repository = file_repository(&repo);
    let cache = dir.path().join("cache");
    let client = RepositoryClient::new(vec![repository.clone()], cache.clone())?;
    let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
    let artifact = client.artifact(&coord, &ArtifactFileSpec::default())?;
    assert_eq!(fs::read(&artifact.path)?, b"content");
    fs::remove_dir_all(&repo)?;
    let offline = RepositoryClient::new(vec![repository], cache)?.offline();
    let cached = offline.artifact(&coord, &ArtifactFileSpec::default())?;
    assert_eq!(fs::read(cached.path)?, b"content");
    Ok(())
}

#[test]
fn sha256_mismatch_leaves_cache_empty() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a/1");
    publish(&folder, "a-1", b"content")?;
    fs::write(folder.join("a-1.jar.sha256"), "0".repeat(64))?;
    let cache = dir.path().join("cache");
    let client = RepositoryClient::new(vec![file_repository(&repo)], cache.clone())?;
    let error = client
        .artifact(
            &"g:a:1".parse().expect("coordinate"),
            &ArtifactFileSpec::default(),
        )
        .expect_err("checksum mismatch must fail");
    assert!(
        matches!(&error, MavenError::Io(source) if source.kind() == io::ErrorKind::InvalidData),
        "unexpected error: {error:?}"
    );
    assert!(
        error.to_string().contains("SHA-256 checksum mismatch"),
        "{error}"
    );
    assert!(
        !has_files(&cache.join("cas"))?,
        "mismatched artifact must not enter CAS"
    );
    assert!(
        !has_files(&cache.join("metadata"))?,
        "mismatched artifact must not get an index entry"
    );
    Ok(())
}

#[test]
fn sha1_only_artifact_is_rejected_by_default() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a/1");
    publish(&folder, "a-1", b"content")?;
    let sha1 = format!("{:x}", sha1::Sha1::digest(b"content"));
    assert_eq!(sha1, "040f06fd774092478d450774f5ba30c5da78acc8");
    fs::write(folder.join("a-1.jar.sha1"), sha1)?;
    let cache = dir.path().join("cache");
    let client = RepositoryClient::new(vec![file_repository(&repo)], cache.clone())?;
    let error = client
        .artifact(
            &"g:a:1".parse().expect("coordinate"),
            &ArtifactFileSpec::default(),
        )
        .expect_err("SHA-1-only artifact must fail");
    assert!(
        matches!(&error, MavenError::Invalid(message) if message.contains("no SHA-256 checksum for g:a:1")),
        "unexpected error: {error:?}"
    );
    assert!(
        !has_files(&cache.join("cas"))?,
        "unverified artifact must not enter CAS"
    );
    assert!(
        !has_files(&cache.join("metadata"))?,
        "unverified artifact must not get an index entry"
    );
    Ok(())
}

#[test]
fn colliding_repository_ids_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let url = format!("file://{}", dir.path().display());
    let error = RepositoryClient::new(
        vec![
            Repository {
                id: "my-repo".into(),
                url: url.clone(),
                releases: true,
                snapshots: false,
            },
            Repository {
                id: "my_repo".into(),
                url,
                releases: true,
                snapshots: false,
            },
        ],
        dir.path().join("cache"),
    )
    .expect_err("normalized collision must fail");
    let rendered = format!("{error} {error:?}");
    assert!(
        rendered.contains("ambiguous repository credentials"),
        "{rendered}"
    );
    assert!(
        rendered.contains("\"my-repo\"") && rendered.contains("\"my_repo\""),
        "error must name both ids: {rendered}"
    );
    Ok(())
}

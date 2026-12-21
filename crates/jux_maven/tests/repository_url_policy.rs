//! Repository client URL transport policy errors.

use jux_maven::{MavenError, Repository, RepositoryClient};

fn repository(id: &str, url: &str) -> Repository {
    Repository {
        id: id.into(),
        url: url.into(),
        releases: true,
        snapshots: false,
    }
}

#[test]
fn rejects_plain_http_repository_with_id_and_policy() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let error = RepositoryClient::new(
        vec![repository("insecure", "http://insecure.example.com/repo")],
        dir.path().join("cache"),
    )
    .expect_err("plain HTTP repository must be rejected");
    assert!(matches!(&error, MavenError::Invalid(_)), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("repository \"insecure\""), "{message}");
    assert!(
        message.contains("must use HTTPS or loopback HTTP"),
        "{message}"
    );
    assert!(
        message.contains("127.0.0.1") && message.contains("::1"),
        "{message}"
    );
}

#[test]
fn rejects_malformed_repository_url_with_id() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let error = RepositoryClient::new(
        vec![repository("bad", "not a url")],
        dir.path().join("cache"),
    )
    .expect_err("malformed repository URL must be rejected");
    let message = error.to_string();
    assert!(message.contains("repository \"bad\""), "{message}");
    assert!(message.contains("invalid repository URL"), "{message}");
}

#[test]
fn accepts_https_file_and_loopback_http_repositories() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let file_url = format!("file://{}", dir.path().display());
    for url in [
        "https://repo.example.com/maven".to_owned(),
        file_url,
        "http://127.0.0.1:8080/repo".to_owned(),
        "http://[::1]:8080/repo".to_owned(),
    ] {
        RepositoryClient::new(vec![repository("allowed", &url)], dir.path().join("cache"))
            .expect("allowed repository URL");
    }
}

#[test]
fn rejects_inline_credentials_without_echoing_them() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let secret = "s3cr3t-token";
    let url = format!("https://user:{secret}@example.com/repo");
    let error = RepositoryClient::new(vec![repository("private", &url)], dir.path().join("cache"))
        .expect_err("inline credentials must be rejected");
    let message = error.to_string();
    assert!(message.contains("repository \"private\""), "{message}");
    assert!(
        message.contains("credentials are not permitted"),
        "{message}"
    );
    assert!(!message.contains(secret), "{message}");
}

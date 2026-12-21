//! Shared repository URL transport and credential policy.

use jux_manifest::{
    LoadedWorkspace, Manifest, RepositoryUrlError, ScriptHeader, repository_transport_allowed,
    validate_repository_url,
};
use std::fs;

#[test]
fn transport_policy_accepts_https_file_and_loopback_http() {
    for input in [
        "https://repo.example.com/maven",
        "file:///tmp/maven-repo",
        "http://127.0.0.1:8080/repo",
        "http://[::1]:8080/repo",
    ] {
        assert!(validate_repository_url(input).is_ok(), "accepted: {input}");
    }
    for input in [
        "http://insecure.example.com/repo",
        "http://localhost/repo",
        "http://192.0.2.1/repo",
        "ftp://example.com/repo",
    ] {
        assert_eq!(
            validate_repository_url(input),
            Err(RepositoryUrlError::InsecureTransport),
            "rejected: {input}"
        );
    }
    assert_eq!(
        validate_repository_url("not a url"),
        Err(RepositoryUrlError::Invalid)
    );
    assert!(repository_transport_allowed("http", Some("[::1]")));
    assert!(repository_transport_allowed("http", Some("::1")));
    assert!(repository_transport_allowed("http", Some("127.0.0.1")));
    assert!(!repository_transport_allowed("http", Some("localhost")));
}

#[test]
fn credentials_are_rejected_without_echoing_secrets() {
    for input in [
        "https://user:s3cr3t-token@example.com/repo",
        "http://user:s3cr3t-token@127.0.0.1/repo",
        "file://user:s3cr3t-token@example.com/repo",
        "https://@example.com/repo",
    ] {
        assert_eq!(
            validate_repository_url(input),
            Err(RepositoryUrlError::Credentials),
            "credentials: {input}"
        );
    }
    let secret = "s3cr3t-token";
    let text = format!(
        "[[repositories]]\nid = \"private\"\nurl = \"https://user:{secret}@example.com/repo\"\n"
    );
    let error = Manifest::from_toml(&text)
        .expect_err("inline credentials must be rejected")
        .to_string();
    assert!(error.contains("credentials are not permitted"), "{error}");
    assert!(!error.contains(secret), "{error}");
}

#[test]
fn manifest_rejects_plain_http_with_repository_id_and_policy() {
    let text = "[[repositories]]\nid = \"insecure\"\nurl = \"http://insecure.example.com/repo\"\n";
    let error = Manifest::from_toml(text)
        .expect_err("plain HTTP repository must be rejected")
        .to_string();
    assert!(error.contains("repositories[0].url"), "{error}");
    assert!(error.contains("repository \"insecure\""), "{error}");
    assert!(error.contains("must use HTTPS or loopback HTTP"), "{error}");
    assert!(
        error.contains("127.0.0.1") && error.contains("::1"),
        "{error}"
    );
}

#[test]
fn manifest_accepts_allowed_repository_urls() {
    for url in [
        "https://repo.example.com/maven",
        "file:///tmp/maven-repo",
        "http://127.0.0.1:8080/repo",
        "http://[::1]:8080/repo",
    ] {
        let text = format!("[[repositories]]\nid = \"fixture\"\nurl = \"{url}\"\n");
        Manifest::from_toml(&text).expect("allowed repository URL");
    }
}

#[test]
fn script_headers_reject_plain_http_with_repository_id_and_policy() {
    let source = "/// jux\n/// repositories = [{ id = \"insecure\", url = \"http://insecure.example.com/repo\" }]\n///\nclass Script {}\n";
    let error = ScriptHeader::parse(source)
        .expect_err("plain HTTP repository in script header must be rejected")
        .to_string();
    assert!(error.contains("repositories[0].url"), "{error}");
    assert!(error.contains("repository \"insecure\""), "{error}");
    assert!(error.contains("must use HTTPS or loopback HTTP"), "{error}");
    assert!(!error.contains("http://"), "{error}");
    assert!(
        ScriptHeader::parse(
            "/// jux\n/// repositories = [{ id = \"loopback\", url = \"http://127.0.0.1:8080/repo\" }]\n///\nclass Script {}\n"
        )
        .expect("allowed loopback repository in script header")
        .is_some()
    );
}

#[test]
fn workspace_load_rejects_invalid_repository_before_resolution() {
    let dir = tempfile::tempdir().expect("temporary directory");
    fs::write(
        dir.path().join("jux.toml"),
        "[package]\nname = \"app\"\n[[repositories]]\nid = \"insecure\"\nurl = \"http://insecure.example.com/repo\"\n",
    )
    .expect("write manifest");
    let error = LoadedWorkspace::load(dir.path())
        .expect_err("workspace load must reject plain HTTP repository")
        .to_string();
    assert!(error.contains("repository \"insecure\""), "{error}");
    assert!(error.contains("must use HTTPS or loopback HTTP"), "{error}");
}

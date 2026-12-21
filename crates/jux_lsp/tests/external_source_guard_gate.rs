//! External materialized sources stay read-only across canonical and symlinked caches.
mod support;

use jux_base::Sha256Digest;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use support::{Client, Fixture, uri};

const WORKSPACE: &str = "class Workspace{int value(){return 1;}}\n";
const EXTERNAL: &str = "import java.util.List;\nclass Ext{int value(){return 1;}}\n";
const READ_ONLY: &str = "external source is read-only";

fn workspace() -> Fixture {
    Fixture::new(&[("Workspace.java", WORKSPACE)])
}

fn external_path(cache: &Path) -> PathBuf {
    cache.join("lsp-sources/stubs/digest/Ext.java")
}

fn prepare_cache(fixture: &Fixture, name: &str, via_symlink: bool) -> PathBuf {
    let real = fixture.dir.path().join(format!("{name}-real"));
    fs::create_dir_all(&real).expect("create real cache directory");
    let configured = if via_symlink {
        symlink_cache(fixture, name, &real)
    } else {
        dunce::canonicalize(&real).expect("canonical cache directory")
    };
    let external = external_path(&configured);
    fs::create_dir_all(external.parent().expect("external source parent"))
        .expect("create external source directory");
    fs::write(&external, EXTERNAL).expect("write external source");
    configured
}

#[cfg(unix)]
fn symlink_cache(fixture: &Fixture, name: &str, real: &Path) -> PathBuf {
    let link = fixture.dir.path().join(name);
    std::os::unix::fs::symlink(real, &link).expect("symlink cache directory");
    link
}

#[cfg(not(unix))]
fn symlink_cache(fixture: &Fixture, name: &str, real: &Path) -> PathBuf {
    let _ = (fixture, name);
    real.to_path_buf()
}

fn cache_paths(fixture: &Fixture) -> Vec<PathBuf> {
    let canonical = prepare_cache(fixture, "canonical-cache", false);
    #[cfg(unix)]
    {
        let linked = prepare_cache(fixture, "linked-cache", true);
        vec![canonical, linked]
    }
    #[cfg(not(unix))]
    {
        vec![canonical]
    }
}

fn formatting_params(path: &Path) -> Value {
    json!({
        "textDocument": {"uri": uri(path)},
        "options": {"tabSize": 4, "insertSpaces": true}
    })
}

fn assert_read_only(client: &mut Client, method: &str, params: Value) {
    let response = client.request(method, params);
    assert!(
        response.error.is_some(),
        "{method} must reject an external source: {:?}",
        response.result
    );
    assert!(
        response.result.is_none(),
        "{method} must not return edits for an external source"
    );
    let error = response.error.expect("read-only error");
    assert_eq!(error.message, READ_ONLY, "{method}");
}

fn assert_external_format_rejected(fixture: &Fixture, cache: &Path) {
    let mut client = Client::start(fixture, vec![], false, cache);
    let external = external_path(cache);
    client.open(&fixture.files[0], WORKSPACE);
    client.open(&external, EXTERNAL);
    client.ready();
    assert_read_only(
        &mut client,
        "textDocument/formatting",
        formatting_params(&external),
    );
    let control = client.ok(
        "textDocument/formatting",
        formatting_params(&fixture.files[0]),
    );
    assert!(
        control.as_array().is_some_and(|edits| !edits.is_empty()),
        "workspace formatting must still return edits: {control}"
    );
}

#[test]
fn external_source_cannot_be_formatted_through_symlinked_cache() {
    let fixture = workspace();
    for cache in cache_paths(&fixture) {
        assert_external_format_rejected(&fixture, &cache);
    }
}

fn assert_external_rename_rejected(fixture: &Fixture, cache: &Path) {
    let mut client = Client::start(fixture, vec![], false, cache);
    let external = external_path(cache);
    client.open(&fixture.files[0], WORKSPACE);
    client.open(&external, EXTERNAL);
    client.ready();
    assert_read_only(
        &mut client,
        "textDocument/prepareRename",
        Client::position(&external, 0, 0),
    );
    let mut params = Client::position(&external, 0, 0);
    params["newName"] = json!("Renamed");
    assert_read_only(&mut client, "textDocument/rename", params);
}

#[test]
fn external_source_rename_is_rejected() {
    let fixture = workspace();
    for cache in cache_paths(&fixture) {
        assert_external_rename_rejected(&fixture, &cache);
    }
}

fn assert_verify_rejected(fixture: &Fixture, cache: &Path) {
    let mut client = Client::start(fixture, vec![], false, cache);
    let external = external_path(cache);
    client.open(&external, EXTERNAL);
    client.ready();
    client.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri(&external)}}),
    );
    let mut digests = serde_json::Map::new();
    digests.insert(
        uri(&external),
        json!(Sha256Digest::hash(EXTERNAL.as_bytes()).to_hex()),
    );
    let arguments = json!([Value::Object(digests)]);
    for command in ["jux.verifyUnopenedDigests", "jux.verifyAndApplyRename"] {
        assert_read_only(
            &mut client,
            "workspace/executeCommand",
            json!({"command": command, "arguments": arguments.clone()}),
        );
    }
}

#[test]
fn verify_execute_command_rejects_external_digest() {
    let fixture = workspace();
    for cache in cache_paths(&fixture) {
        assert_verify_rejected(&fixture, &cache);
    }
}

fn assert_code_action_rejected(fixture: &Fixture, cache: &Path) {
    let mut client = Client::start(fixture, vec![], false, cache);
    let external = external_path(cache);
    client.open(&fixture.files[0], WORKSPACE);
    client.open(&external, EXTERNAL);
    client.ready();
    assert_read_only(
        &mut client,
        "textDocument/codeAction",
        json!({
            "textDocument": {"uri": uri(&external)},
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
            "context": {"diagnostics": [], "only": ["source.organizeImports"]}
        }),
    );
}

#[test]
fn code_action_does_not_edit_external_source() {
    let fixture = workspace();
    for cache in cache_paths(&fixture) {
        assert_code_action_rejected(&fixture, &cache);
    }
}

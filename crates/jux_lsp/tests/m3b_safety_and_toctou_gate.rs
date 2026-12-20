//! Global rename must respect model completeness and unopened-file ownership.
mod support;

use serde_json::{Value, json};
use std::fs;
use support::{Client, Fixture, uri};

const A: &str = "class A { int value() { return 1; } int use() { return value(); } }\n";
const B: &str = "class B { int call(A a) { return a.value(); } }\n";

fn fixture() -> Fixture {
    Fixture::new(&[("A.java", A), ("B.java", B)])
}
fn position(text: &str, token: &str) -> u32 {
    u32::try_from(text.find(token).expect("token in source")).expect("position fits")
}
fn rename(client: &mut Client, fixture: &Fixture) -> lsp_server::Response {
    let mut params = Client::position(&fixture.files[0], 0, position(A, "value"));
    params["newName"] = json!("amount");
    client.request("textDocument/rename", params)
}

#[test]
fn partial_model_blocks_global_rename_but_keeps_local_features() {
    let fixture = fixture();
    let mut client = Client::start(
        &fixture,
        vec!["missing generated source root".into()],
        false,
        &fixture.dir.path().join("cache"),
    );
    client.open(&fixture.files[0], A);
    client.ready();
    let call = position(A, "return value") + 7;
    for method in [
        "textDocument/hover",
        "textDocument/definition",
        "textDocument/completion",
    ] {
        let result = client.ok(method, Client::position(&fixture.files[0], 0, call));
        assert!(!result.is_null(), "{method} must work with partial model");
    }
    let error = rename(&mut client, &fixture)
        .error
        .expect("partial model must reject rename");
    assert!(
        error.message.to_lowercase().contains("partial"),
        "actionable partial-model error: {error:?}"
    );
}

#[test]
fn unopened_edits_require_capability_and_digest_verification() {
    let fixture = fixture();
    {
        let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
        client.open(&fixture.files[0], A);
        client.ready();
        assert!(
            rename(&mut client, &fixture).error.is_some(),
            "bare client must not receive unguarded disk edits"
        );
    }
    let mut client = Client::start(&fixture, vec![], true, &fixture.dir.path().join("cache"));
    client.open(&fixture.files[0], A);
    client.ready();
    let response = rename(&mut client, &fixture);
    assert!(
        response.error.is_none(),
        "capable rename: {:?}",
        response.error
    );
    let edit = response.result.expect("workspace edit");
    let changes = edit["documentChanges"]
        .as_array()
        .expect("versioned document edits");
    let open_uri = uri(&fixture.files[0]);
    let closed_uri = uri(&fixture.files[1]);
    let open = changes
        .iter()
        .find(|change| change["textDocument"]["uri"] == open_uri)
        .expect("open document edit");
    assert_eq!(open["textDocument"]["version"], 1);
    let closed = changes
        .iter()
        .find(|change| change["textDocument"]["uri"] == closed_uri)
        .expect("unopened document edit");
    assert!(closed["textDocument"]["version"].is_null());
    let annotation = closed["edits"][0]["annotationId"]
        .as_str()
        .expect("unopened edit annotation");
    assert_eq!(
        edit["changeAnnotations"][annotation]["needsConfirmation"],
        true
    );
    let digests = &edit["experimental"]["expectedDigests"];
    let digest = digests[&closed_uri].as_str().expect("unopened digest");
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let valid = client.ok(
        "workspace/executeCommand",
        json!({"command":"jux.verifyUnopenedDigests","arguments":[digests]}),
    );
    assert_eq!(valid, Value::Bool(true));
    let external = format!("{B}// concurrent external edit\n");
    fs::write(&fixture.files[1], &external).expect("concurrent disk edit");
    let check = client.request(
        "workspace/executeCommand",
        json!({"command":"jux.verifyUnopenedDigests","arguments":[digests]}),
    );
    assert!(
        check.error.is_some() || check.result == Some(Value::Bool(false)),
        "client must refuse stale rename: {check:?}"
    );
    assert_eq!(
        fs::read_to_string(&fixture.files[1]).expect("disk file"),
        external
    );
}

#[test]
fn reload_preserves_overlays_and_failed_sync_blocks_edits_until_recovery() {
    let fixture = fixture();
    let mut client = Client::start(&fixture, vec![], true, &fixture.dir.path().join("cache"));
    let path = &fixture.files[0];
    let overlay = "class A { int overlay() { return 2; } }\n";
    client.open(path, overlay);
    client.ready();
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&fixture.dir.path().join("build.gradle")),"type":2}]}),
    );
    client.wait_notification(|note| {
        note.method == "jux/status"
            && note.params["stage"] == "GlobalIndexReady"
            && note.params["environmentEpoch"] == 2
            && note.params["loading"] == false
    });
    let document = json!({"textDocument":{"uri":uri(path)}});
    let symbols = client.ok("textDocument/documentSymbol", document.clone());
    assert_eq!(symbols[0]["children"][0]["name"], "overlay");
    let sync = json!({"command":"jux.syncProject"});
    fs::remove_file(&fixture.files[1]).expect("invalidate model input");
    assert!(
        client
            .request("workspace/executeCommand", sync.clone())
            .error
            .is_some()
    );
    client.wait_notification(|note| {
        note.method == "window/showMessage"
            && note.params["message"]
                .as_str()
                .is_some_and(|msg| msg.contains("stale/partial"))
    });
    let mut params = Client::position(path, 0, position(overlay, "overlay"));
    params["newName"] = json!("renamed");
    assert!(
        client
            .request("textDocument/rename", params)
            .error
            .is_some()
    );
    fs::write(&fixture.files[1], B).expect("repair input");
    client.ok("workspace/executeCommand", sync);
    client.wait_notification(|note| {
        note.method == "jux/status"
            && note.params["stage"] == "GlobalIndexReady"
            && note.params["environmentEpoch"] == 3
            && note.params["gaps"] == json!([])
    });
    client.notify("textDocument/didClose", document.clone());
    let symbols = client.ok("textDocument/documentSymbol", document);
    assert_eq!(symbols[0]["children"][0]["name"], "value");
}

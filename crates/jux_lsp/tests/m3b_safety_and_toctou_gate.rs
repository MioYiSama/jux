//! Global rename must respect model completeness and unopened-file ownership.
mod support;

use serde_json::{Value, json};
use std::{fs, path::Path};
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
fn lsp_offset(source: &str, position: &Value) -> usize {
    let line = usize::try_from(position["line"].as_u64().expect("line")).expect("line fits");
    let character = usize::try_from(position["character"].as_u64().expect("character"))
        .expect("character fits");
    let mut start = 0;
    for _ in 0..line {
        start += source[start..].find('\n').expect("line break") + 1;
    }
    start + character
}
fn apply_lsp_edits(source: &str, edits: &[Value]) -> String {
    let mut result = source.to_owned();
    let mut ordered: Vec<_> = edits
        .iter()
        .map(|edit| {
            (
                lsp_offset(source, &edit["range"]["start"]),
                lsp_offset(source, &edit["range"]["end"]),
                edit["newText"]
                    .as_str()
                    .expect("replacement text")
                    .to_owned(),
            )
        })
        .collect();
    ordered.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    for (start, end, replacement) in ordered {
        result.replace_range(start..end, &replacement);
    }
    result
}
fn change_for<'a>(edit: &'a Value, path: &Path) -> &'a Value {
    let target = uri(path);
    edit["documentChanges"]
        .as_array()
        .expect("document changes")
        .iter()
        .find(|change| change["textDocument"]["uri"] == target)
        .unwrap_or_else(|| panic!("missing edit for {target}"))
}
fn has_unresolved_type(diagnostics: &Value, name: &str) -> bool {
    diagnostics.as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item["code"] == "semantic/unresolved-type"
                && item["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(name))
        })
    })
}
fn wait_diagnostics(client: &mut Client, path: &Path, version: i32, empty: bool) -> Value {
    let target = uri(path);
    let note = client.wait_notification(|note| {
        note.method == "textDocument/publishDiagnostics"
            && note.params["uri"] == target
            && note.params["version"] == version
            && note.params["diagnostics"]
                .as_array()
                .is_some_and(|items| items.is_empty() == empty)
    });
    note.params["diagnostics"].clone()
}
fn wait_unresolved_type(client: &mut Client, path: &Path, version: i32, unresolved: bool) -> Value {
    let target = uri(path);
    let note = client.wait_notification(|note| {
        note.method == "textDocument/publishDiagnostics"
            && note.params["uri"] == target
            && note.params["version"] == version
            && has_unresolved_type(&note.params["diagnostics"], "C") == unresolved
    });
    note.params["diagnostics"].clone()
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

#[test]
fn unopened_disk_java_edits_and_consecutive_renames_stay_in_sync() {
    const A_SOURCE: &str = "class A { int call() { return new B().helper(); } }\n";
    const B_SOURCE: &str = "class B { int helper() { return 1; } }\n";
    let fixture = Fixture::new(&[("A.java", A_SOURCE), ("B.java", B_SOURCE)]);
    let mut client = Client::start(&fixture, vec![], true, &fixture.dir.path().join("cache"));
    let a_path = &fixture.files[0];
    let b_path = &fixture.files[1];
    client.open(a_path, A_SOURCE);
    client.ready();
    client.notifications.clear();
    let mut params = Client::position(a_path, 0, position(A_SOURCE, "helper"));
    params["newName"] = json!("helperV2");
    let first = client.request("textDocument/rename", params);
    assert!(first.error.is_none(), "first rename: {:?}", first.error);
    let first = first.result.expect("first rename result");
    let a_change = change_for(&first, a_path);
    let b_change = change_for(&first, b_path);
    assert_eq!(a_change["textDocument"]["version"], 1);
    assert!(b_change["textDocument"]["version"].is_null());
    let a_v2 = apply_lsp_edits(A_SOURCE, a_change["edits"].as_array().expect("A edits"));
    let b_v2 = apply_lsp_edits(B_SOURCE, b_change["edits"].as_array().expect("B edits"));
    assert_eq!(
        a_v2,
        "class A { int call() { return new B().helperV2(); } }\n"
    );
    assert_eq!(b_v2, "class B { int helperV2() { return 1; } }\n");
    fs::write(b_path, &b_v2).expect("write renamed unopened file");
    client.change(a_path, 2, &a_v2);
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(b_path),"type":2}]}),
    );
    let diagnostics = wait_diagnostics(&mut client, a_path, 2, true);
    assert_eq!(
        diagnostics,
        json!([]),
        "renamed open document must have no diagnostics after disk sync"
    );
    client.ready();
    let mut params = Client::position(a_path, 0, position(&a_v2, "helperV2"));
    params["newName"] = json!("helperV3");
    let second = client.request("textDocument/rename", params);
    assert!(second.error.is_none(), "second rename: {:?}", second.error);
    let second = second.result.expect("second rename result");
    let digests = second["experimental"]["expectedDigests"].clone();
    assert_eq!(
        client.ok(
            "workspace/executeCommand",
            json!({"command":"jux.verifyUnopenedDigests","arguments":[digests]}),
        ),
        Value::Bool(true),
        "renamed unopened digest must match the synchronized disk contents"
    );
}

#[test]
fn unopened_java_file_create_and_delete_updates_diagnostics_without_clobbering_overlays() {
    const A_DISK: &str = "class A { int value() { return 1; } }\n";
    const A_OVERLAY: &str = "class A { C unsaved; }\n";
    let fixture = Fixture::new(&[("app/A.java", A_DISK), ("lib/B.java", "class B {}\n")]);
    let a_path = &fixture.files[0];
    let root = a_path
        .parent()
        .expect("app source root")
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let c_path = root.join("app/src/main/java/C.java");
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    client.open(a_path, A_OVERLAY);
    client.ready();
    let initial = wait_unresolved_type(&mut client, a_path, 1, true);
    assert!(
        has_unresolved_type(&initial, "C"),
        "missing initial unresolved type: {initial}"
    );
    fs::create_dir_all(c_path.parent().expect("C source root")).expect("create C source root");
    fs::write(&c_path, "class C {}\n").expect("write C");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&c_path),"type":1}]}),
    );
    let _ = wait_unresolved_type(&mut client, a_path, 1, false);
    client.ready();
    client.notifications.clear();
    fs::remove_file(&c_path).expect("delete C");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&c_path),"type":3}]}),
    );
    let unresolved = wait_unresolved_type(&mut client, a_path, 1, true);
    assert!(
        has_unresolved_type(&unresolved, "C"),
        "deleted C must be unresolved: {unresolved}"
    );
    client.ready();
    let document = json!({"textDocument":{"uri":uri(a_path)}});
    let symbols = client.ok("textDocument/documentSymbol", document.clone());
    assert_eq!(
        symbols[0]["children"][0]["name"], "unsaved",
        "open overlay must survive unopened file synchronization"
    );
    let target = root.join("target/Generated.java");
    fs::create_dir_all(target.parent().expect("target directory"))
        .expect("create target directory");
    fs::write(&target, "class Generated {}\n").expect("write target source");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&target),"type":1}]}),
    );
    let workload = client.ok("jux/workload", json!({}));
    assert!(
        workload["inferByUri"].get(uri(&target)).is_none(),
        "target source outside project roots must not be mounted: {workload}"
    );
    assert_eq!(
        workload["sources"].as_u64(),
        Some(2),
        "only project sources are mounted: {workload}"
    );
    fs::write(a_path, "class A { int diskChanged() { return 9; } }\n")
        .expect("disk edit of open file");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(a_path),"type":2}]}),
    );
    let symbols = client.ok("textDocument/documentSymbol", document);
    assert_eq!(
        symbols[0]["children"][0]["name"], "unsaved",
        "disk events must not overwrite open overlays"
    );
}

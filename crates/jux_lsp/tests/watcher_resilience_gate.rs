//! Watcher failures are surfaced and unreadable sources do not abort mounting.
mod support;

use serde_json::json;
use std::fs;
use support::{Client, Fixture, uri};

const A: &str = "class A { int value() { return 1; } }\n";

fn position(text: &str, token: &str) -> u32 {
    u32::try_from(text.find(token).expect("token in source")).expect("position fits")
}

#[test]
fn unwatchable_root_reports_warning_and_stays_responsive() {
    let fixture = Fixture::new(&[]);
    fs::remove_dir_all(fixture.dir.path()).expect("remove workspace root");
    let cache = fixture.dir.path().join("cache");
    let mut client = Client::start(&fixture, vec![], false, &cache);
    let warning = client.wait_notification(|note| {
        note.method == "window/showMessage"
            && note.params["type"] == 2
            && note.params["message"]
                .as_str()
                .is_some_and(|message| message.contains("file watching unavailable"))
    });
    assert_eq!(warning.params["type"], 2, "warning severity: {warning:?}");
    let symbols = client.ok("workspace/symbol", json!({"query": "A"}));
    assert_eq!(symbols, json!([]));
}

#[test]
fn missing_source_at_startup_warns_and_explicit_sync_still_fails() {
    let mut fixture = Fixture::new(&[("A.java", A)]);
    let missing = fixture.files[0]
        .parent()
        .expect("workspace root")
        .join("Missing.java");
    fixture.files.push(missing.clone());
    let cache = fixture.dir.path().join("cache");
    let mut client = Client::start(&fixture, vec![], false, &cache);
    client.open(&fixture.files[0], A);
    client.ready();
    let warning = client.wait_notification(|note| {
        note.method == "window/showMessage"
            && note.params["type"] == 2
            && note.params["message"].as_str().is_some_and(|message| {
                message.contains("cannot read") && message.contains(&missing.display().to_string())
            })
    });
    assert_eq!(warning.params["type"], 2, "warning severity: {warning:?}");
    let symbols = client.ok("workspace/symbol", json!({"query": "A"}));
    assert!(
        symbols
            .as_array()
            .is_some_and(|items| items.iter().any(|symbol| symbol["name"] == "A")),
        "valid source must remain queryable: {symbols}"
    );
    let workload = client.ok("jux/workload", json!({}));
    assert_eq!(
        workload["sources"], 1,
        "only the readable source may be mounted: {workload}"
    );
    assert!(
        workload["inferByUri"].get(uri(&missing)).is_none(),
        "missing source must not be mounted: {workload}"
    );
    let sync = client.request(
        "workspace/executeCommand",
        json!({"command": "jux.syncProject"}),
    );
    assert!(
        sync.error.is_some(),
        "explicit sync of a stale model must fail: {sync:?}"
    );
}

#[test]
fn unreadable_source_does_not_abort_mount() {
    let mut fixture = Fixture::new(&[("A.java", A)]);
    let root = fixture.files[0]
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let unreadable_utf8 = root.join("B.java");
    fs::write(&unreadable_utf8, [0xff, 0xfe, 0xfd]).expect("write invalid UTF-8 source");
    fixture.files.push(unreadable_utf8.clone());
    #[cfg(unix)]
    let unreadable_permissions = {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join("C.java");
        fs::write(&path, "class C {}\n").expect("write unreadable source");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000))
            .expect("revoke source permissions");
        fixture.files.push(path.clone());
        path
    };
    let cache = fixture.dir.path().join("cache");
    let mut client = Client::start(&fixture, vec![], false, &cache);
    client.open(&fixture.files[0], A);
    client.ready();
    let warning = client.wait_notification(|note| {
        note.method == "window/showMessage"
            && note.params["type"] == 2
            && note.params["message"].as_str().is_some_and(|message| {
                message.contains("cannot read")
                    && message.contains(&unreadable_utf8.display().to_string())
            })
    });
    assert_eq!(warning.params["type"], 2, "warning severity: {warning:?}");
    #[cfg(unix)]
    assert!(
        warning.params["message"]
            .as_str()
            .is_some_and(|message| message.contains(&unreadable_permissions.display().to_string())),
        "unreadable permission warning: {warning:?}"
    );
    let symbols = client.ok("workspace/symbol", json!({"query": "A"}));
    assert!(
        symbols
            .as_array()
            .is_some_and(|items| items.iter().any(|symbol| symbol["name"] == "A")),
        "valid source must remain queryable: {symbols}"
    );
    let hover = client.ok(
        "textDocument/hover",
        Client::position(&fixture.files[0], 0, position(A, "value") + 1),
    );
    assert!(!hover.is_null(), "valid source hover must respond: {hover}");
    let workload = client.ok("jux/workload", json!({}));
    assert_eq!(
        workload["sources"], 1,
        "only the readable source may be mounted: {workload}"
    );
    assert!(
        workload["inferByUri"].get(uri(&unreadable_utf8)).is_none(),
        "unreadable source must not be mounted: {workload}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&unreadable_permissions, fs::Permissions::from_mode(0o644));
    }
}

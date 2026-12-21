//! Invalid editor input must not disconnect or poison the worker pool.
mod support;

use serde_json::json;
use support::{Client, Fixture};

const A: &str = "class A { int value() { return 1; } }\n";

fn position(text: &str, token: &str) -> u32 {
    u32::try_from(text.find(token).expect("token in source")).expect("position fits")
}

#[test]
fn invalid_document_notifications_leave_workers_responsive() {
    let fixture = Fixture::new(&[("A.java", A)]);
    let cache = fixture.dir.path().join("cache");
    let mut client = Client::start(&fixture, vec![], false, &cache);
    client.open(&fixture.files[0], A);
    client.ready();
    let uri = support::uri(&fixture.files[0]);
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 1},
            "contentChanges": [{"text": "class Broken {}"}]
        }),
    );
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{}]
        }),
    );
    let hover = client.ok(
        "textDocument/hover",
        Client::position(&fixture.files[0], 0, position(A, "value") + 1),
    );
    assert!(!hover.is_null(), "valid hover after invalid input: {hover}");
    let missing = fixture
        .files
        .first()
        .expect("fixture file")
        .parent()
        .expect("workspace root")
        .join("Missing.java");
    let response = client.request("textDocument/hover", Client::position(&missing, 0, 0));
    assert!(
        response.error.is_some(),
        "unknown document must return an error: {response:?}"
    );
    let hover = client.ok(
        "textDocument/hover",
        Client::position(&fixture.files[0], 0, position(A, "value") + 1),
    );
    assert!(!hover.is_null(), "worker pool must still serve: {hover}");
}

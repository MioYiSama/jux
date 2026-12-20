//! End-to-end readiness and incremental-edit workload gates.
mod support;

use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    time::{Duration, Instant},
};
use support::{Client, Fixture, uri};
use zip::{ZipWriter, write::SimpleFileOptions};

const A: &str = "class A { public int value() { return 1; } }\n";
const B: &str = "class B { int use(A a) { return a.value(); } }\n";

fn number(value: &Value, name: &str) -> u64 {
    value[name]
        .as_u64()
        .unwrap_or_else(|| panic!("missing workload counter {name}: {value}"))
}
fn metric(client: &mut Client) -> Value {
    client.ok("jux/workload", json!({}))
}
fn per_file(value: &Value, path: &std::path::Path) -> u64 {
    value["inferByUri"][uri(path)].as_u64().unwrap_or(0)
}
fn completion(client: &mut Client, path: &std::path::Path) {
    let _ = client.ok("textDocument/completion", Client::position(path, 0, 34));
}

fn class_bytes(name: &str) -> Vec<u8> {
    let mut bytes = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52, 0, 5];
    for text in [name, "java/lang/Object"] {
        bytes.push(1);
        bytes.extend_from_slice(
            &u16::try_from(text.len())
                .expect("class name length")
                .to_be_bytes(),
        );
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(&[7, 0, if text == name { 1 } else { 3 }]);
    }
    bytes.extend_from_slice(&[0, 0x21, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

#[test]
fn readiness_and_warm_cache_are_observable() {
    let source = "class A { ext.Used value; }\n";
    let fixture = Fixture::new(&[("app/A.java", source), ("lib/B.java", B)]);
    let mut jar =
        ZipWriter::new(File::create(fixture.dir.path().join("library.jar")).expect("jar"));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for index in 0..64 {
        let name = if index == 0 {
            "ext/Used".to_owned()
        } else {
            format!("ext/Unrelated{index}")
        };
        jar.start_file(format!("{name}.class"), options)
            .expect("jar entry");
        jar.write_all(&class_bytes(&name)).expect("class bytes");
    }
    jar.finish().expect("finish jar");
    let cache = fixture.dir.path().join("cache");
    let mut measurements = Vec::new();
    for label in ["cold", "warm"] {
        let mut client = Client::start(&fixture, vec![], false, &cache);
        client.open(&fixture.files[0], source);
        let mut times = Vec::new();
        let mut tier_two = None;
        for stage in ["SyntaxReady", "LocalSemanticReady", "GlobalIndexReady"] {
            client.wait_notification(|note| {
                note.method == "jux/status" && note.params["stage"] == stage
            });
            if stage == "LocalSemanticReady" {
                let target = client.ok(
                    "textDocument/definition",
                    Client::position(&fixture.files[0], 0, 15),
                );
                assert!(
                    target[0]["uri"]
                        .as_str()
                        .is_some_and(|uri| uri.ends_with("/ext/Used.java")),
                    "referenced external binary must resolve: {target}"
                );
                tier_two = Some(metric(&mut client));
            }
            times.push(client.started.elapsed());
        }
        let counters = metric(&mut client);
        let tier_two = tier_two.expect("local semantic metrics");
        assert!(
            number(&tier_two, "classEntriesLoaded") > 0
                && number(&tier_two, "classEntriesLoaded") < 64,
            "tier 2 must load referenced classes only: {tier_two}"
        );
        assert!(
            number(&tier_two, "classBytesLoaded")
                < 64 * u64::try_from(class_bytes("ext/Unrelated63").len()).expect("length"),
            "tier 2 archive byte bound: {tier_two}"
        );
        assert_eq!(
            number(&counters, "sources"),
            2,
            "both source files must be indexed"
        );
        for path in &fixture.files {
            assert!(
                counters["inferByUri"].get(uri(path)).is_some(),
                "{label}: missing {path:?} in {counters}"
            );
        }
        assert!(
            number(&counters, "classEntriesLoaded") > 0,
            "referenced binary class must resolve: {counters}"
        );
        assert!(
            number(&counters, "classEntriesLoaded") < 64,
            "unreferenced archive entries must not be decompressed: {counters}"
        );
        assert!(
            number(&counters, "classBytesLoaded") > 0
                && number(&counters, "classBytesLoaded")
                    < 64 * u64::try_from(class_bytes("ext/Unrelated63").len()).expect("length"),
            "archive bytes must be bounded to references: {counters}"
        );
        let _ = writeln!(
            std::io::stderr().lock(),
            "{label}: syntax={:?} local={:?} global={:?} counters={counters}",
            times[0],
            times[1],
            times[2]
        );
        measurements.push(counters);
    }
    assert!(
        number(&measurements[1], "parseSkeleton") <= number(&measurements[0], "parseSkeleton"),
        "warm cache must not increase source parsing"
    );
}

fn edit_workload(extra_files: usize) -> (u64, Vec<Duration>) {
    let mut sources = vec![
        ("A.java".to_owned(), A.to_owned()),
        ("B.java".to_owned(), B.to_owned()),
    ];
    sources.extend((0..extra_files).map(|i| {
        (
            format!("other/C{i}.java"),
            format!("class C{i} {{ int x() {{ return {i}; }} }}\n"),
        )
    }));
    let refs: Vec<_> = sources
        .iter()
        .map(|(name, source)| (name.as_str(), source.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    client.open(&fixture.files[0], A);
    client.open(&fixture.files[1], B);
    client.ready();
    client.wait_notification(|note| {
        note.method == "textDocument/publishDiagnostics"
            && note.params["uri"] == uri(&fixture.files[1])
            && note.params["version"] == 1
    });
    completion(&mut client, &fixture.files[0]);
    let before = metric(&mut client);
    let mut latencies = Vec::new();
    for version in 2..=21 {
        let source = format!("class A {{ public int value() {{ return {version}; }} }}\n");
        let started = Instant::now();
        client.change(&fixture.files[0], version, &source);
        completion(&mut client, &fixture.files[0]);
        latencies.push(started.elapsed());
        client.wait_notification(|note| {
            note.method == "textDocument/publishDiagnostics"
                && note.params["uri"] == uri(&fixture.files[0])
                && note.params["version"] == version
        });
    }
    let after = metric(&mut client);
    let edited = per_file(&after, &fixture.files[0]) - per_file(&before, &fixture.files[0]);
    let callers = per_file(&after, &fixture.files[1]) - per_file(&before, &fixture.files[1]);
    assert_eq!(edited, 20, "one edited-body inference per committed change");
    assert_eq!(callers, 0, "body-only changes must not invalidate callers");
    assert!(
        number(&after, "rssBytes") < 200 * 1024 * 1024,
        "RSS exceeds 200 MiB: {after}"
    );
    client.change(
        &fixture.files[0],
        22,
        "class A { public boolean value() { return true; } }\n",
    );
    client.wait_notification(|note| {
        note.method == "textDocument/publishDiagnostics"
            && note.params["uri"] == uri(&fixture.files[1])
            && note.params["diagnostics"].as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    let message = item["message"].as_str().unwrap_or_default().to_lowercase();
                    message.contains("boolean") && message.contains("int")
                })
            })
    });
    let changed = metric(&mut client);
    assert!(
        per_file(&changed, &fixture.files[1]) > per_file(&after, &fixture.files[1]),
        "signature change must re-infer caller"
    );
    let mut burst = Vec::new();
    for version in 23..43 {
        let source = format!("class A {{ public int value() {{ return {version}; }} }}\n");
        client.change(&fixture.files[0], version, &source);
        let id = client.send(
            "textDocument/completion",
            Client::position(&fixture.files[0], 0, 34),
        );
        client.notify("$/cancelRequest", json!({"id":id}));
        burst.push(id);
    }
    let cancelled = burst
        .into_iter()
        .filter(|id| client.response(id).error.is_some())
        .count();
    assert!(
        cancelled > 0,
        "overlapping edits and explicit cancellations must cancel requests"
    );
    let final_metrics = metric(&mut client);
    let _ = writeln!(
        std::io::stderr().lock(),
        "cancelled requests: {cancelled}, cancelled CPU: {} us",
        number(&final_metrics, "cancelledMicros")
    );
    (edited, latencies)
}

#[test]
fn body_edit_with_inflight_request_retains_global_index_ready() {
    use std::fmt::Write as _;
    let initial_a = "class A { public int value() { return 1; } }\n";
    let edited_a = "class A { public int value() { B b = null; return 1; } }\n";
    let initial_b = "class B { int use(A a) { return a.value(); } }\n";
    // One large unopened source keeps the first references scan busy long enough
    // to remain in flight while the body edit reaches the main loop.
    let mut big = String::from("class Big { B field;\nvoid heavy() {\n");
    for index in 0..4000 {
        writeln!(big, "int local{index} = {index};").expect("write big source");
    }
    big.push_str("}\n}\n");
    let sources = [
        ("A.java", initial_a.to_owned()),
        ("B.java", initial_b.to_owned()),
        ("other/Big.java", big),
    ];
    let refs: Vec<_> = sources
        .iter()
        .map(|(name, source)| (*name, source.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    client.open(&fixture.files[0], initial_a);
    client.open(&fixture.files[1], initial_b);
    client.ready();
    client
        .notifications
        .retain(|note| note.method != "jux/status");
    let b_position =
        u32::try_from(initial_b.find("B ").expect("class B declaration")).expect("position fits");
    let reference_params = || {
        let mut params = Client::position(&fixture.files[1], 0, b_position);
        params["context"] = json!({"includeDeclaration": false});
        params
    };
    let inflight = client.send("textDocument/references", reference_params());
    client.change(&fixture.files[0], 2, edited_a);
    let found = client.ok("textDocument/references", reference_params());
    let _ = client.response(&inflight);
    client.wait_notification(|note| {
        note.method == "textDocument/publishDiagnostics"
            && note.params["uri"] == uri(&fixture.files[0])
            && note.params["version"] == 2
    });
    let downgraded: Vec<_> = client
        .notifications
        .iter()
        .filter(|note| note.method == "jux/status" && note.params["stage"] == "LocalSemanticReady")
        .collect();
    assert!(
        downgraded.is_empty(),
        "body-only edit with an in-flight request must not downgrade readiness: {downgraded:?}"
    );
    let edited_uri = uri(&fixture.files[0]);
    assert!(
        found.as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["uri"].as_str() == Some(edited_uri.as_str()))
        }),
        "references on the new revision must find the usage added to the body: {found}"
    );
}

#[test]
fn body_edits_scale_with_delta_and_signature_changes_invalidate_callers() {
    let (small, mut latencies) = edit_workload(2);
    let (large, more) = edit_workload(20);
    assert_eq!(
        small, large,
        "tenfold unrelated source growth must not increase inference work"
    );
    latencies.extend(more);
    latencies.sort_unstable();
    let p95 = latencies[(latencies.len() * 95).div_ceil(100) - 1];
    let _ = writeln!(
        std::io::stderr().lock(),
        "version-matched completion p95: {p95:?}"
    );
    assert!(
        p95 < Duration::from_secs(2),
        "completion p95 exceeds 2 s: {p95:?}"
    );
}

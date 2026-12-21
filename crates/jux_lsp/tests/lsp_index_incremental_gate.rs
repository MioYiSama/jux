//! Global index updates stay incremental while queries remain complete.
mod support;

#[cfg(debug_assertions)]
use jux_ide::index_metrics;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};
use support::{Client, Fixture, uri};
use zip::{ZipWriter, write::SimpleFileOptions};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().expect("serial test lock poisoned")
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

fn write_jar(path: &Path, names: &[&str]) {
    let mut jar = ZipWriter::new(File::create(path).expect("create jar"));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for name in names {
        jar.start_file(format!("{name}.class"), options)
            .expect("jar entry");
        jar.write_all(&class_bytes(name)).expect("class bytes");
    }
    jar.finish().expect("finish jar");
}

fn position_after(source: &str, token: &str) -> u32 {
    let start = source.find(token).expect("token in source");
    u32::try_from(start + token.len()).expect("position fits in u32")
}

fn completion_labels(client: &mut Client, path: &Path, line: u32, character: u32) -> Vec<String> {
    let result = client.ok(
        "textDocument/completion",
        Client::position(path, line, character),
    );
    result["items"]
        .as_array()
        .expect("completion items")
        .iter()
        .filter_map(|item| item["label"].as_str().map(str::to_owned))
        .collect()
}

fn wait_diagnostics(client: &mut Client, path: &Path, version: i32) -> Value {
    let target = uri(path);
    let note = client.wait_notification(|note| {
        note.method == "textDocument/publishDiagnostics"
            && note.params["uri"] == target
            && note.params["version"] == version
    });
    note.params["diagnostics"].clone()
}

fn wait_ready_epoch(client: &mut Client, epoch: u64) {
    client.wait_notification(|note| {
        note.method == "jux/status"
            && note.params["stage"] == "GlobalIndexReady"
            && note.params["loading"] == false
            && note.params["environmentEpoch"].as_u64() == Some(epoch)
    });
}

fn workspace_symbol_names(client: &mut Client, query: &str) -> Vec<String> {
    client
        .ok("workspace/symbol", json!({"query": query}))
        .as_array()
        .expect("workspace symbols")
        .iter()
        .filter_map(|symbol| symbol["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn declaration_edits_update_index_without_rebuilding_binaries() {
    const A: &str = "class Alpha { int value() { return 1; } }\n";
    const B: &str = "class B { Alpha a; int call() { return a.value(); } }\n";
    const A_EDITED: &str = "@Deprecated class Omega { int value() { return 1; } }\n";
    const B_EDITED: &str = "class B { Omega a; int call() { return a.value(); } }\n";
    let _guard = serial();
    #[cfg(debug_assertions)]
    {
        index_metrics::reset();
    }
    let fixture = Fixture::new(&[("A.java", A), ("B.java", B)]);
    let root: PathBuf = fixture.files[0]
        .parent()
        .expect("workspace root")
        .to_path_buf();
    write_jar(&root.join("library.jar"), &["ext/Lib"]);
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    let a_path = &fixture.files[0];
    let b_path = &fixture.files[1];
    client.open(a_path, A);
    client.open(b_path, B);
    client.ready();
    wait_diagnostics(&mut client, a_path, 1);
    wait_diagnostics(&mut client, b_path, 1);
    #[cfg(debug_assertions)]
    let baseline = index_metrics::snapshot();
    #[cfg(debug_assertions)]
    {
        assert!(baseline.binary_builds >= 1, "{baseline:?}");
        assert!(baseline.jar_listings >= 1, "{baseline:?}");
    }

    let alpha_at = position_after(B, "Alpha");
    assert!(
        completion_labels(&mut client, b_path, 0, alpha_at).contains(&"Alpha".to_owned()),
        "initial source symbol must be indexed"
    );

    client.change(a_path, 2, A_EDITED);
    wait_diagnostics(&mut client, a_path, 2);
    client.ready();
    #[cfg(debug_assertions)]
    {
        let edited = index_metrics::snapshot();
        assert_eq!(
            edited.binary_builds, baseline.binary_builds,
            "source declaration edit must not rebuild binaries: {edited:?}"
        );
        assert_eq!(
            edited.jar_listings, baseline.jar_listings,
            "source declaration edit must not list jars: {edited:?}"
        );
        assert_eq!(
            edited.source_scans, baseline.source_scans,
            "source declaration edit must not rescan all sources: {edited:?}"
        );
        assert_eq!(
            edited.source_replacements,
            baseline.source_replacements + 1,
            "edited source must be replaced once: {edited:?}"
        );
        assert_eq!(edited.source_removals, baseline.source_removals);
    }

    let labels = completion_labels(&mut client, b_path, 0, alpha_at);
    assert!(
        !labels.contains(&"Alpha".to_owned()),
        "stale short-name entry must disappear: {labels:?}"
    );
    let omega_at = position_after(A_EDITED, "Omega");
    let labels = completion_labels(&mut client, a_path, 0, omega_at);
    assert!(
        labels.contains(&"Omega".to_owned()),
        "renamed class must be searchable: {labels:?}"
    );
    assert!(
        !workspace_symbol_names(&mut client, "Alpha").contains(&"Alpha".to_owned()),
        "old workspace symbol must disappear"
    );
    assert!(
        workspace_symbol_names(&mut client, "Omega").contains(&"Omega".to_owned()),
        "new workspace symbol must appear"
    );

    client.change(b_path, 2, B_EDITED);
    wait_diagnostics(&mut client, b_path, 2);
    client.ready();
    let omega_start = u32::try_from(A_EDITED.find("Omega").expect("Omega declaration"))
        .expect("position fits in u32");
    let mut params = Client::position(a_path, 0, omega_start + 1);
    params["context"] = json!({"includeDeclaration": true});
    let references = client.ok("textDocument/references", params);
    let targets: Vec<_> = references
        .as_array()
        .expect("references array")
        .iter()
        .filter_map(|target| target["uri"].as_str())
        .collect();
    assert!(targets.contains(&uri(a_path).as_str()), "{references}");
    assert!(targets.contains(&uri(b_path).as_str()), "{references}");
}

#[test]
fn disk_file_removal_and_addition_update_source_index() {
    const A: &str = "class A { Beta x; Gamma y; }\n";
    const B: &str = "class Beta {}\n";
    let _guard = serial();
    let fixture = Fixture::new(&[("A.java", A), ("B.java", B)]);
    let a_path = &fixture.files[0];
    let b_path = &fixture.files[1];
    let c_path = b_path.with_file_name("C.java");
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    client.open(a_path, A);
    client.ready();
    wait_diagnostics(&mut client, a_path, 1);
    let beta_at = position_after(A, "Beta");
    assert!(
        completion_labels(&mut client, a_path, 0, beta_at).contains(&"Beta".to_owned()),
        "existing unopened source must be indexed"
    );

    std::fs::remove_file(b_path).expect("remove B.java");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(b_path),"type":3}]}),
    );
    let labels = completion_labels(&mut client, a_path, 0, beta_at);
    assert!(
        !labels.contains(&"Beta".to_owned()),
        "removed source must leave the index: {labels:?}"
    );
    wait_diagnostics(&mut client, a_path, 1);
    client.ready();
    assert!(
        !workspace_symbol_names(&mut client, "Beta").contains(&"Beta".to_owned()),
        "removed source must leave workspace symbols"
    );

    std::fs::write(&c_path, "class Gamma {}\n").expect("write C.java");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&c_path),"type":1}]}),
    );
    let gamma_at = position_after(A, "Gamma");
    let labels = completion_labels(&mut client, a_path, 0, gamma_at);
    assert!(
        labels.contains(&"Gamma".to_owned()),
        "added source must enter the index: {labels:?}"
    );
    wait_diagnostics(&mut client, a_path, 1);
    client.ready();
    assert!(
        workspace_symbol_names(&mut client, "Gamma").contains(&"Gamma".to_owned()),
        "added source must appear in workspace symbols"
    );
}

#[test]
fn closing_same_shape_overlay_only_refreshes_filter() {
    const DISK: &str = "class Alpha { int value() { return 1; } }\n";
    const OVERLAY: &str = "class Alpha { int value() { return 2; } }\n";
    let _guard = serial();
    #[cfg(debug_assertions)]
    index_metrics::reset();
    let fixture = Fixture::new(&[("A.java", DISK)]);
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    let a_path = &fixture.files[0];
    client.open(a_path, OVERLAY);
    client.ready();
    wait_diagnostics(&mut client, a_path, 1);
    #[cfg(debug_assertions)]
    let before = index_metrics::snapshot();
    client.notify(
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(a_path)}}),
    );
    let symbols = client.ok(
        "textDocument/documentSymbol",
        json!({"textDocument":{"uri":uri(a_path)}}),
    );
    assert_eq!(symbols[0]["name"], "Alpha");
    #[cfg(debug_assertions)]
    {
        let after = index_metrics::snapshot();
        assert_eq!(
            after.source_replacements, before.source_replacements,
            "same-shape close must only refresh the filter: {after:?}"
        );
        assert_eq!(after.source_removals, before.source_removals);
        assert_eq!(after.binary_builds, before.binary_builds);
    }
}

#[test]
fn jar_sorting_before_sources_keeps_source_shadowing_precedence() {
    const A: &str = "class Shared { int value() { return 1; } }\n";
    const A_EDITED: &str = "@Deprecated class Shared { int value() { return 2; } }\n";
    const B: &str = "class B { Shared value; Lib lib; }\n";
    let _guard = serial();
    let fixture = Fixture::new(&[("source/A.java", A), ("source/B.java", B)]);
    let root: PathBuf = fixture.files[0]
        .parent()
        .expect("source root")
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let jar = root.join("library.jar");
    assert!(
        jar < fixture.files[0],
        "jar path must sort before the first source path: {jar:?} vs {:?}",
        fixture.files[0]
    );
    write_jar(&jar, &["Shared", "Lib"]);
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    let a_path = &fixture.files[0];
    let b_path = &fixture.files[1];
    client.open(a_path, A);
    client.open(b_path, B);
    client.ready();
    wait_diagnostics(&mut client, a_path, 1);
    wait_diagnostics(&mut client, b_path, 1);

    let shared_at =
        u32::try_from(B.find("Shared").expect("Shared reference")).expect("position fits u32");
    let lib_at = u32::try_from(B.find("Lib").expect("Lib reference")).expect("position fits u32");
    let target = client.ok(
        "textDocument/definition",
        Client::position(b_path, 0, shared_at),
    );
    assert_eq!(
        target[0]["uri"],
        uri(a_path),
        "source must shadow a jar with an earlier path: {target}"
    );
    let lib_target = client.ok(
        "textDocument/definition",
        Client::position(b_path, 0, lib_at),
    );
    assert!(
        lib_target
            .as_array()
            .is_some_and(|targets| !targets.is_empty()),
        "jar class must be indexed: {lib_target}"
    );

    client.change(a_path, 2, A_EDITED);
    wait_diagnostics(&mut client, a_path, 2);
    client.ready();
    let target = client.ok(
        "textDocument/definition",
        Client::position(b_path, 0, shared_at),
    );
    assert_eq!(
        target[0]["uri"],
        uri(a_path),
        "incremental replacement must preserve source-before-binary precedence: {target}"
    );
}

#[test]
fn classpath_changes_rebuild_binaries_while_unchanged_reloads_reuse_them() {
    const A: &str = "class A { Li x; }\n";
    let _guard = serial();
    #[cfg(debug_assertions)]
    index_metrics::reset();
    let fixture = Fixture::new(&[("A.java", A)]);
    let root: PathBuf = fixture.files[0]
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let mut client = Client::start(&fixture, vec![], false, &fixture.dir.path().join("cache"));
    let a_path = &fixture.files[0];
    client.open(a_path, A);
    client.ready();
    wait_diagnostics(&mut client, a_path, 1);
    let li_at = position_after(A, "Li");
    assert!(
        !completion_labels(&mut client, a_path, 0, li_at).contains(&"Lib".to_owned()),
        "absent jar must not contribute symbols"
    );
    #[cfg(debug_assertions)]
    let baseline = index_metrics::snapshot();

    write_jar(&root.join("library.jar"), &["ext/Lib"]);
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&root.join("build.gradle")),"type":2}]}),
    );
    wait_ready_epoch(&mut client, 2);
    #[cfg(debug_assertions)]
    let with_jar = {
        let with_jar = index_metrics::snapshot();
        assert_eq!(
            with_jar.binary_builds,
            baseline.binary_builds + 1,
            "new classpath must build binaries: {with_jar:?}"
        );
        assert_eq!(
            with_jar.jar_listings,
            baseline.jar_listings + 1,
            "new jar must be listed once: {with_jar:?}"
        );
        with_jar
    };
    assert!(
        completion_labels(&mut client, a_path, 0, li_at).contains(&"Lib".to_owned()),
        "new jar symbol must appear in completion"
    );

    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri": uri(&root.join("build.gradle")),"type":2}]}),
    );
    wait_ready_epoch(&mut client, 3);
    #[cfg(debug_assertions)]
    {
        let reloaded = index_metrics::snapshot();
        assert_eq!(
            reloaded.binary_builds, with_jar.binary_builds,
            "unchanged classpath must reuse binary index: {reloaded:?}"
        );
        assert_eq!(
            reloaded.jar_listings, with_jar.jar_listings,
            "unchanged classpath must not list jars again: {reloaded:?}"
        );
        assert!(
            reloaded.source_scans > with_jar.source_scans,
            "reload still refreshes source entries: {reloaded:?}"
        );
    }
    assert!(
        completion_labels(&mut client, a_path, 0, li_at).contains(&"Lib".to_owned()),
        "cached binary symbol must remain searchable"
    );
}

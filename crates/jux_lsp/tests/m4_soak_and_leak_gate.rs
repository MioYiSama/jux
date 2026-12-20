//! M4 long-running stability and leak gates for the language server.
//!
//! The deterministic gate drives 500 mixed edit/reload/query cycles and checks
//! bounded RSS, latency, cancellation, buffer reclamation, and a clean server exit.
//! The ignored extended gate repeats the same workload until `JUX_SOAK_SECONDS`
//! elapses (default 300), printing JSON checkpoints with RSS and P95 latency.
mod support;

use lsp_server::{RequestId, Response};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    env, fs,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use support::{Client, Fixture, uri};
use zip::{ZipWriter, write::SimpleFileOptions};

const A_INT_DISK: &str = "class A { public int value() { return 1; } }\n";
const A_BOOL: &str = "class A { public boolean value() { return true; } }\n";
const B_SOURCE: &str = "class B { int use(A a) { return a.value(); } }\n";
const OVERLAY_DISK: &str = "class Overlay { int disk() { return 0; } }\n";
const OVERLAY_TEXT: &str = "class Overlay { int unsaved() { return 7; } }\n";
const USES_JAR: &str = "class UsesJar { ext.Lib value; }\n";

const TOTAL_CYCLES: usize = 500;
const WARMUP_CYCLE: usize = 100;
const LATENCY_WINDOW: usize = 2048;
const MAX_RSS_BUDGET_BYTES: u64 = 200 * 1024 * 1024;
const MAX_RSS_GROWTH_BYTES: u64 = 24 * 1024 * 1024;
const MAX_P95_LATENCY: Duration = Duration::from_secs(2);
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(5);

fn number(value: &Value, name: &str) -> u64 {
    value[name]
        .as_u64()
        .unwrap_or_else(|| panic!("missing workload counter {name}: {value}"))
}
fn per_file(value: &Value, path: &Path) -> u64 {
    value["inferByUri"][uri(path)].as_u64().unwrap_or(0)
}
fn position_after(text: &str, token: &str, offset: usize) -> u32 {
    let start = text.find(token).expect("token in source");
    u32::try_from(start + offset).expect("position fits in u32")
}
fn position_params(path: &Path, line: u32, character: u32, version: i32) -> Value {
    let mut params = Client::position(path, line, character);
    params["textDocument"]["version"] = json!(version);
    params
}
fn a_int_source(value: i32) -> String {
    format!("class A {{ public int value() {{ return {value}; }} }}\n")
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

struct Workspace {
    fixture: Fixture,
    root: PathBuf,
    a: PathBuf,
    b: PathBuf,
    overlay: PathBuf,
    uses_jar: PathBuf,
    build_file: PathBuf,
    baseline_sources: usize,
}

fn workspace() -> Workspace {
    let mut sources = vec![
        ("lib/A.java".to_owned(), A_INT_DISK.to_owned()),
        ("app/B.java".to_owned(), B_SOURCE.to_owned()),
        ("app/Overlay.java".to_owned(), OVERLAY_DISK.to_owned()),
        ("app/UsesJar.java".to_owned(), USES_JAR.to_owned()),
    ];
    sources.extend((0..44).map(|index| {
        (
            format!("app/other/C{index}.java"),
            format!("class C{index} {{ int x() {{ return {index}; }} }}\n"),
        )
    }));
    sources.extend((0..10).map(|index| {
        (
            format!("lib/other/D{index}.java"),
            format!("class D{index} {{ int y() {{ return {index}; }} }}\n"),
        )
    }));
    let refs: Vec<(&str, &str)> = sources
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    let a = fixture.files[0].clone();
    let b = fixture.files[1].clone();
    let overlay = fixture.files[2].clone();
    let uses_jar = fixture.files[3].clone();
    let root = a
        .parent()
        .expect("lib directory")
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let mut jar =
        ZipWriter::new(File::create(root.join("library.jar")).expect("create external jar"));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for index in 0..32 {
        let name = if index == 0 {
            "ext/Lib".to_owned()
        } else {
            format!("ext/Unrelated{index}")
        };
        jar.start_file(format!("{name}.class"), options)
            .expect("jar entry");
        jar.write_all(&class_bytes(&name)).expect("class bytes");
    }
    jar.finish().expect("finish external jar");
    let build_file = root.join("build.gradle");
    fs::write(&build_file, "// soak build file\n").expect("initial build file");
    let baseline_sources = fixture.files.len();
    Workspace {
        fixture,
        root,
        a,
        b,
        overlay,
        uses_jar,
        build_file,
        baseline_sources,
    }
}

struct Soak {
    ws: Workspace,
    client: Client,
    pending: HashSet<RequestId>,
    latencies: VecDeque<Duration>,
    a_version: i32,
    a_text: String,
    epoch: u64,
    cancelled: u64,
}

impl Soak {
    fn new() -> Self {
        let ws = workspace();
        let cache = ws.root.join("cache");
        let mut client = Client::start(&ws.fixture, vec![], false, &cache);
        client.open(&ws.a, A_INT_DISK);
        client.open(&ws.b, B_SOURCE);
        client.open(&ws.overlay, OVERLAY_TEXT);
        client.ready();
        client.notifications.clear();
        let mut soak = Self {
            ws,
            client,
            pending: HashSet::new(),
            latencies: VecDeque::new(),
            a_version: 1,
            a_text: A_INT_DISK.to_owned(),
            epoch: 1,
            cancelled: 0,
        };
        soak.verify_external_jar();
        soak
    }

    fn verify_external_jar(&mut self) {
        let character = position_after(USES_JAR, "Lib", 1);
        let uses_jar = self.ws.uses_jar.clone();
        let result = self.ok_tracked(
            "textDocument/definition",
            Client::position(&uses_jar, 0, character),
        );
        assert!(
            result.as_array().is_some_and(|targets| {
                targets.iter().any(|target| {
                    target["uri"]
                        .as_str()
                        .is_some_and(|uri| uri.ends_with("/ext/Lib.java"))
                })
            }),
            "external JAR type must resolve: {result}"
        );
    }

    fn send_tracked(&mut self, method: &str, params: Value) -> RequestId {
        let id = self.client.send(method, params);
        assert!(self.pending.insert(id.clone()), "duplicate request id");
        id
    }

    fn response_tracked(&mut self, id: &RequestId) -> Response {
        let response = self.client.response(id);
        assert!(self.pending.remove(id), "response for unknown request id");
        response
    }

    fn request_tracked(&mut self, method: &str, params: Value) -> Response {
        let id = self.send_tracked(method, params);
        self.response_tracked(&id)
    }

    fn ok_tracked(&mut self, method: &str, params: Value) -> Value {
        let response = self.request_tracked(method, params);
        assert!(response.error.is_none(), "{method}: {:?}", response.error);
        response.result.expect("successful response result")
    }

    fn metric(&mut self) -> Value {
        self.ok_tracked("jux/workload", json!({}))
    }

    fn wait_diag_version(&mut self, path: &Path, version: i32) -> Value {
        let target = uri(path);
        let note = self.client.wait_notification(|note| {
            note.method == "textDocument/publishDiagnostics"
                && note.params["uri"] == target
                && note.params["version"] == version
        });
        note.params["diagnostics"].clone()
    }

    fn wait_diag_matching(&mut self, path: &Path, predicate: impl Fn(&Value) -> bool) -> Value {
        let target = uri(path);
        let note = self.client.wait_notification(|note| {
            note.method == "textDocument/publishDiagnostics"
                && note.params["uri"] == target
                && predicate(&note.params["diagnostics"])
        });
        note.params["diagnostics"].clone()
    }

    fn wait_global_ready(&mut self) {
        self.client.wait_notification(|note| {
            note.method == "jux/status"
                && note.params["stage"] == "GlobalIndexReady"
                && note.params["loading"] == false
        });
    }

    fn wait_environment(&mut self, target: u64) -> u64 {
        let note = self.client.wait_notification(|note| {
            note.method == "jux/status"
                && note.params["stage"] == "GlobalIndexReady"
                && note.params["loading"] == false
                && note.params["environmentEpoch"]
                    .as_u64()
                    .is_some_and(|epoch| epoch == target)
        });
        note.params["environmentEpoch"].as_u64().expect("epoch")
    }

    fn push_latency(&mut self, latency: Duration) {
        self.latencies.push_back(latency);
        if self.latencies.len() > LATENCY_WINDOW {
            self.latencies.pop_front();
        }
    }

    fn p95(&self) -> Duration {
        if self.latencies.is_empty() {
            return Duration::ZERO;
        }
        let mut sorted: Vec<_> = self.latencies.iter().copied().collect();
        sorted.sort_unstable();
        sorted[(sorted.len() * 95).div_ceil(100) - 1]
    }

    fn body_cycle(&mut self, cycle: usize) {
        let path = self.ws.a.clone();
        let value = i32::try_from(cycle).expect("cycle fits in i32");
        let source = a_int_source(value);
        self.a_version += 1;
        let version = self.a_version;
        let started = Instant::now();
        self.client.change(&path, version, &source);
        self.a_text = source;
        let (method, character) = if cycle.is_multiple_of(2) {
            (
                "textDocument/completion",
                position_after(&self.a_text, "return", 3),
            )
        } else {
            (
                "textDocument/hover",
                position_after(&self.a_text, "value", 1),
            )
        };
        let params = position_params(&path, 0, character, version);
        let result = self.ok_tracked(method, params);
        self.push_latency(started.elapsed());
        if method == "textDocument/completion" {
            assert!(
                result["items"].is_array(),
                "completion result shape: {result}"
            );
        } else {
            assert!(result.is_object(), "hover result shape: {result}");
        }
        let diagnostics = self.wait_diag_version(&path, version);
        assert!(
            diagnostics.as_array().is_some_and(Vec::is_empty),
            "body edit must be clean: {diagnostics}"
        );
        self.client.notifications.clear();
    }

    fn burst(&mut self) {
        let path = self.ws.a.clone();
        let mut ids = Vec::with_capacity(4);
        for index in 0..4 {
            let (method, character) = if index % 2 == 0 {
                (
                    "textDocument/completion",
                    position_after(&self.a_text, "return", 3),
                )
            } else {
                (
                    "textDocument/hover",
                    position_after(&self.a_text, "value", 1),
                )
            };
            let params = position_params(&path, 0, character, self.a_version);
            let id = self.send_tracked(method, params);
            self.client.notify("$/cancelRequest", json!({"id": id}));
            ids.push(id);
        }
        for id in ids {
            let response = self.response_tracked(&id);
            if let Some(error) = response.error {
                assert_eq!(
                    error.code,
                    lsp_server::ErrorCode::RequestCanceled as i32,
                    "burst cancellation error: {error:?}"
                );
                self.cancelled += 1;
            } else {
                assert!(
                    response.result.is_some(),
                    "successful burst response needs a result"
                );
            }
        }
        self.client.notifications.clear();
    }

    fn signature_roundtrip(&mut self, cycle: usize) {
        let a = self.ws.a.clone();
        let b = self.ws.b.clone();
        let before = self.metric();
        let b_before = per_file(&before, &b);
        self.client.notifications.clear();

        self.a_version += 1;
        self.client.change(&a, self.a_version, A_BOOL);
        A_BOOL.clone_into(&mut self.a_text);
        let error = self.wait_diag_matching(&b, |diagnostics| {
            diagnostics.as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    let message = item["message"].as_str().unwrap_or_default().to_lowercase();
                    message.contains("boolean") && message.contains("int")
                })
            })
        });
        assert!(
            error.as_array().is_some_and(|items| !items.is_empty()),
            "signature change must publish caller diagnostics: {error}"
        );
        let changed = self.metric();
        assert!(
            per_file(&changed, &b) > b_before,
            "signature change must re-infer caller: before={b_before}, after={changed}"
        );

        self.client.notifications.clear();
        let value = i32::try_from(cycle).expect("cycle fits in i32");
        let restored = a_int_source(value);
        self.a_version += 1;
        let version = self.a_version;
        self.client.change(&a, version, &restored);
        self.a_text = restored;
        let clean = self.wait_diag_matching(&b, |diagnostics| {
            diagnostics.as_array().is_some_and(Vec::is_empty)
        });
        assert!(
            clean.as_array().is_some_and(Vec::is_empty),
            "restored signature must clear caller diagnostics: {clean}"
        );
        let own = self.wait_diag_version(&a, version);
        assert!(
            own.as_array().is_some_and(Vec::is_empty),
            "restored signature must leave A clean: {own}"
        );
        self.wait_global_ready();
        self.client.notifications.clear();
    }

    fn churn(&mut self, cycle: usize) {
        let scratch = self.ws.root.join(format!("app/Scratch{cycle}.java"));
        let text = format!("class Scratch{cycle} {{ int scratch() {{ return {cycle}; }} }}\n");
        self.client.notifications.clear();
        self.client.open(&scratch, &text);
        let opened = self.wait_diag_version(&scratch, 1);
        assert!(
            opened.as_array().is_some_and(Vec::is_empty),
            "scratch diagnostics: {opened}"
        );
        self.wait_global_ready();
        let opened_metrics = self.metric();
        let baseline = u64::try_from(self.ws.baseline_sources).expect("source count fits in u64");
        assert_eq!(
            number(&opened_metrics, "sources"),
            baseline + 1,
            "open scratch buffer must be mounted: {opened_metrics}"
        );
        assert!(
            opened_metrics["inferByUri"].get(uri(&scratch)).is_some(),
            "open scratch buffer missing from workload: {opened_metrics}"
        );

        self.client.notifications.clear();
        self.client.notify(
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&scratch)}}),
        );
        let closed = self.wait_diag_matching(&scratch, |diagnostics| {
            diagnostics.as_array().is_some_and(Vec::is_empty)
        });
        assert!(
            closed.as_array().is_some_and(Vec::is_empty),
            "closed buffer must publish empty diagnostics: {closed}"
        );
        self.wait_global_ready();
        let closed_metrics = self.metric();
        assert_eq!(
            number(&closed_metrics, "sources"),
            baseline,
            "closed scratch buffer must be reclaimed: {closed_metrics}"
        );
        assert!(
            closed_metrics["inferByUri"].get(uri(&scratch)).is_none(),
            "closed scratch inference must be reclaimed: {closed_metrics}"
        );
        let response = self.request_tracked(
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":uri(&scratch)}}),
        );
        assert!(
            response.error.is_some(),
            "closed scratch buffer must be unloaded: {response:?}"
        );
        self.client.notifications.clear();
    }

    fn reload(&mut self, cycle: usize) {
        self.client.notifications.clear();
        self.epoch += 1;
        let target = self.epoch;
        let build_file = self.ws.build_file.clone();
        fs::write(&build_file, format!("// soak reload {cycle}\n")).expect("touch build file");
        let epoch = self.wait_environment(target);
        assert_eq!(epoch, target, "environment swap must advance the epoch");
        let a_uri = uri(&self.ws.a);
        let version = self.a_version;
        assert!(
            self.client.notifications.iter().any(|note| {
                note.method == "textDocument/publishDiagnostics"
                    && note.params["uri"] == a_uri
                    && note.params["version"] == version
            }),
            "open A buffer version must survive environment swap: {:?}",
            self.client.notifications
        );
        let overlay = self.ws.overlay.clone();
        let symbols = self.ok_tracked(
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":uri(&overlay)}}),
        );
        let names: Vec<&str> = symbols
            .as_array()
            .and_then(|array| array.first())
            .and_then(|symbol| symbol["children"].as_array())
            .map(|children| {
                children
                    .iter()
                    .filter_map(|child| child["name"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            names.contains(&"unsaved"),
            "unsaved overlay must survive environment swap: {symbols}"
        );
        self.verify_external_jar();
        self.client.notifications.clear();
    }

    fn run_cycle(&mut self, cycle: usize) {
        if cycle % 100 == 50 {
            self.signature_roundtrip(cycle);
        } else {
            self.body_cycle(cycle);
        }
        if cycle.is_multiple_of(20) && cycle != WARMUP_CYCLE && cycle != TOTAL_CYCLES {
            self.burst();
        }
        if cycle.is_multiple_of(80) {
            self.churn(cycle);
        }
        if cycle % 100 == 25 {
            self.reload(cycle);
        }
    }

    fn print_checkpoint(&self, label: &str, cycle: usize, elapsed: Duration, rss: u64) {
        let p95 = u64::try_from(self.p95().as_micros()).unwrap_or(u64::MAX);
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let line = json!({
            "kind": "jux_lsp_soak",
            "checkpoint": label,
            "cycle": cycle,
            "elapsedMs": elapsed_ms,
            "rssBytes": rss,
            "rssKiB": rss / 1024,
            "p95LatencyMicros": p95,
            "cancelledRequests": self.cancelled,
            "pendingRequests": self.pending.len(),
        });
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

#[test]
fn lsp_sustained_edits_and_reloads_keep_bounded_rss() {
    let mut soak = Soak::new();
    let mut warm_rss = None;
    for cycle in 1..=TOTAL_CYCLES {
        soak.run_cycle(cycle);
        if cycle == WARMUP_CYCLE {
            let metrics = soak.metric();
            warm_rss = Some(number(&metrics, "rssBytes"));
            soak.client.notifications.clear();
        }
    }
    soak.verify_external_jar();
    let final_metrics = soak.metric();
    let final_rss = number(&final_metrics, "rssBytes");
    let warm_rss = warm_rss.expect("warmup RSS sample");
    let p95 = soak.p95();
    soak.print_checkpoint("fast-warmup", WARMUP_CYCLE, Duration::ZERO, warm_rss);
    soak.print_checkpoint("fast-final", TOTAL_CYCLES, Duration::ZERO, final_rss);
    assert!(
        soak.pending.is_empty(),
        "leaked pending request flags: {:?}",
        soak.pending
    );
    assert!(
        soak.cancelled > 0,
        "cancellation bursts must cancel at least one request"
    );
    assert!(
        number(&final_metrics, "classEntriesLoaded") > 0,
        "external JAR classes must be exercised: {final_metrics}"
    );
    assert!(
        final_rss < MAX_RSS_BUDGET_BYTES,
        "RSS exceeds 200 MiB budget: warm={warm_rss}, final={final_rss}, metrics={final_metrics}"
    );
    assert!(
        final_rss <= warm_rss + MAX_RSS_GROWTH_BYTES,
        "RSS grew beyond the post-warmup bound: warm={warm_rss}, final={final_rss}"
    );
    assert!(
        p95 < MAX_P95_LATENCY,
        "query p95 latency exceeds budget: {p95:?}"
    );
    drop(soak);
}

#[test]
#[ignore = "long-running soak; run explicitly with JUX_SOAK_SECONDS"]
fn lsp_extended_soak_stress() {
    let seconds = env::var("JUX_SOAK_SECONDS").ok().map_or(300, |raw| {
        raw.parse::<u64>()
            .expect("JUX_SOAK_SECONDS must be an integer number of seconds")
    });
    assert!(seconds > 0, "JUX_SOAK_SECONDS must be positive");
    let target = Duration::from_secs(seconds);
    let warmup_target = Duration::from_secs((seconds / 10).max(1)).min(Duration::from_secs(30));
    let mut soak = Soak::new();
    let started = Instant::now();
    let mut last_checkpoint = started;
    let mut warm_rss = None;
    let mut peak_after_warmup = 0;
    let mut cycle = 0usize;
    while started.elapsed() < target || cycle < 20 {
        cycle += 1;
        soak.run_cycle(cycle);
        let now = Instant::now();
        if warm_rss.is_none() && now.duration_since(started) >= warmup_target {
            let metrics = soak.metric();
            let rss = number(&metrics, "rssBytes");
            warm_rss = Some(rss);
            peak_after_warmup = rss;
            soak.print_checkpoint("warmup", cycle, now.duration_since(started), rss);
            last_checkpoint = now;
            soak.client.notifications.clear();
        } else if warm_rss.is_some() && now.duration_since(last_checkpoint) >= CHECKPOINT_INTERVAL {
            let metrics = soak.metric();
            let rss = number(&metrics, "rssBytes");
            peak_after_warmup = peak_after_warmup.max(rss);
            soak.print_checkpoint("checkpoint", cycle, now.duration_since(started), rss);
            last_checkpoint = now;
            soak.client.notifications.clear();
        }
    }
    soak.verify_external_jar();
    let final_metrics = soak.metric();
    let final_rss = number(&final_metrics, "rssBytes");
    let warm_rss = warm_rss.unwrap_or(final_rss);
    peak_after_warmup = peak_after_warmup.max(final_rss);
    let elapsed = started.elapsed();
    let p95 = soak.p95();
    soak.print_checkpoint("final", cycle, elapsed, final_rss);
    assert!(
        number(&final_metrics, "classEntriesLoaded") > 0,
        "external JAR classes must be exercised: {final_metrics}"
    );
    assert!(
        soak.pending.is_empty(),
        "leaked pending request flags: {:?}",
        soak.pending
    );
    assert!(
        soak.cancelled > 0,
        "cancellation bursts must cancel at least one request"
    );
    assert!(
        final_rss < MAX_RSS_BUDGET_BYTES,
        "RSS exceeds 200 MiB budget: warm={warm_rss}, final={final_rss}"
    );
    assert!(
        final_rss <= warm_rss + MAX_RSS_GROWTH_BYTES
            && peak_after_warmup <= warm_rss + MAX_RSS_GROWTH_BYTES,
        "RSS drift after warmup exceeded bound: warm={warm_rss}, peak={peak_after_warmup}, final={final_rss}"
    );
    assert!(
        p95 < MAX_P95_LATENCY,
        "query p95 latency exceeds budget: {p95:?}"
    );
    let _ = writeln!(
        std::io::stderr().lock(),
        "extended soak completed: elapsed={} ms cycles={cycle} p95={p95:?} rss={} KiB",
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        final_rss / 1024,
    );
    drop(soak);
}

//! Editor position, snapshot and CLI diagnostic parity; all document changes are in-memory overlays.

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use jux_base::{FileId, LineIndex, LspPosition, PlatformApiMode, Utf8Offset};
use jux_sema::{
    AnalysisHost, CompilationView, CompilationViewInput, NavigationTarget, QueryEventKind,
};
use serde_json::Value;
use tempfile::TempDir;

const A: &str =
    "class A { int first() { return 1; } public static int second(int x) { return x; } }\r\n";
const B: &str = "class B {\r\n  int caller() { /* 🚀 */ return A.second(42); }\r\n}\r\n";

#[derive(Clone)]
struct Document {
    id: FileId,
    version: i64,
    generation: u64,
    text: Arc<str>,
    index: LineIndex,
}

struct Owner {
    host: AnalysisHost,
    module: CompilationViewInput,
    documents: BTreeMap<PathBuf, Document>,
    epoch: u64,
    environment_epoch: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum InputError {
    UnknownDocument,
    InvalidPosition,
    OldVersion,
}

#[derive(Debug, PartialEq, Eq)]
enum Destination {
    Source {
        path: PathBuf,
        start: LspPosition,
        end: LspPosition,
    },
    Binary {
        class_name: String,
        signature: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Diagnostic {
    path: PathBuf,
    code: String,
    severity: String,
    start: u32,
    end: u32,
    editor_start: (u32, u32),
    editor_end: (u32, u32),
}

#[derive(Clone, Copy)]
enum Request {
    Definition(LspPosition),
    Diagnostics,
}

#[derive(Debug)]
enum Values {
    Definition(Vec<Destination>),
    Diagnostics(Vec<Diagnostic>),
}

struct Reply {
    epoch: u64,
    environment_epoch: u64,
    path: PathBuf,
    version: i64,
    generation: u64,
    result: Result<Values, ()>,
    inference_count: usize,
    elapsed: Duration,
}

impl Owner {
    fn new(view: CompilationView) -> Self {
        let mut host = AnalysisHost::default();
        let module = host.add_module(view);
        Self {
            host,
            module,
            documents: BTreeMap::new(),
            epoch: 0,
            environment_epoch: 0,
        }
    }

    fn open(&mut self, path: PathBuf, version: i64, text: &str) {
        self.epoch += 1;
        let text: Arc<str> = Arc::from(text);
        let id = self
            .host
            .add_file(self.module, path.clone(), Arc::clone(&text));
        let document = Document {
            id,
            version,
            generation: self.epoch,
            index: LineIndex::new(&text),
            text,
        };
        self.documents.insert(path, document);
    }

    fn change(&mut self, path: &Path, version: i64, text: &str) -> Result<(), InputError> {
        let document = self
            .documents
            .get_mut(path)
            .ok_or(InputError::UnknownDocument)?;
        if version <= document.version {
            return Err(InputError::OldVersion);
        }
        self.epoch += 1;
        document.version = version;
        document.generation = self.epoch;
        document.text = Arc::from(text);
        document.index = LineIndex::new(text);
        self.host
            .update_file(document.id, Arc::clone(&document.text));
        Ok(())
    }

    fn close(&mut self, path: &Path) -> Result<(), InputError> {
        self.documents
            .remove(path)
            .ok_or(InputError::UnknownDocument)?;
        self.epoch += 1;
        Ok(())
    }

    fn offset(&self, path: &Path, position: LspPosition) -> Result<Utf8Offset, InputError> {
        self.documents
            .get(path)
            .ok_or(InputError::UnknownDocument)?
            .index
            .lsp_to_utf8(position)
            .ok_or(InputError::InvalidPosition)
    }

    fn request(&self, path: &Path, request: Request) -> Result<mpsc::Receiver<Reply>, InputError> {
        let doc = self
            .documents
            .get(path)
            .ok_or(InputError::UnknownDocument)?;
        let offset = match request {
            Request::Definition(pos) => Some(self.offset(path, pos)?),
            Request::Diagnostics => None,
        };
        let (id, version, generation) = (doc.id, doc.version, doc.generation);
        let epoch = self.epoch;
        let environment_epoch = self.environment_epoch;
        let path = path.to_owned();
        let documents = self.documents.clone();
        let snapshot = self.host.snapshot();
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let start = Instant::now();
            let result = snapshot.try_analyze(|session| {
                let values = match offset {
                    Some(offset) => Values::Definition(
                        session
                            .goto_definition(id, offset)
                            .into_iter()
                            .filter_map(|target| match target {
                                NavigationTarget::Source { file, range } => {
                                    let (path, document) =
                                        documents.iter().find(|(_, d)| d.id == file)?;
                                    Some(Destination::Source {
                                        path: path.clone(),
                                        start: document.index.utf8_to_lsp(range.start())?,
                                        end: document.index.utf8_to_lsp(range.end())?,
                                    })
                                }
                                NavigationTarget::Binary {
                                    class_name,
                                    signature,
                                } => Some(Destination::Binary {
                                    class_name,
                                    signature,
                                }),
                            })
                            .collect(),
                    ),
                    None => Values::Diagnostics(
                        session
                            .check_file(id)
                            .diagnostics
                            .into_iter()
                            .map(|diagnostic| {
                                let (destination, document) = documents
                                    .iter()
                                    .find(|(_, doc)| doc.id == diagnostic.primary_span.file_id)
                                    .expect("diagnostic source revision");
                                let range = diagnostic.primary_span.range;
                                let start = document
                                    .index
                                    .utf8_to_lsp(range.start())
                                    .expect("diagnostic start in revision");
                                let end = document
                                    .index
                                    .utf8_to_lsp(range.end())
                                    .expect("diagnostic end in revision");
                                Diagnostic {
                                    path: destination.clone(),
                                    code: diagnostic.code.as_str().to_owned(),
                                    severity: diagnostic.severity.as_str().to_owned(),
                                    start: range.start().as_u32(),
                                    end: range.end().as_u32(),
                                    editor_start: (start.line, start.utf16_col),
                                    editor_end: (end.line, end.utf16_col),
                                }
                            })
                            .collect(),
                    ),
                };
                (values, session.executions(QueryEventKind::InferBody))
            });
            let elapsed = start.elapsed();
            drop(snapshot);
            let (result, inference_count) = match result {
                Ok((values, count)) => (Ok(values), count),
                Err(_) => (Err(()), 0),
            };
            send.send(Reply {
                epoch,
                environment_epoch,
                path,
                version,
                generation,
                result,
                inference_count,
                elapsed,
            })
            .expect("request receiver remains live");
        });
        Ok(receive)
    }

    fn publish(&self, reply: Reply) -> Option<Values> {
        let document = self.documents.get(&reply.path)?;
        if self.epoch != reply.epoch
            || self.environment_epoch != reply.environment_epoch
            || document.version != reply.version
            || document.generation != reply.generation
        {
            return None;
        }
        reply.result.ok()
    }
}

fn assert_original_files(a: &Path, b: &Path) {
    assert_eq!(fs::read(a).expect("original A"), A.as_bytes());
    assert_eq!(fs::read(b).expect("original B"), B.as_bytes());
}

fn position(owner: &Owner, path: &Path, needle: &str) -> LspPosition {
    let doc = &owner.documents[path];
    let offset = Utf8Offset::try_from_usize(doc.text.find(needle).expect("fixture needle"))
        .expect("small fixture");
    doc.index.utf8_to_lsp(offset).expect("valid position")
}

fn receive(owner: &Owner, path: &Path, request: Request) -> Reply {
    owner
        .request(path, request)
        .expect("valid request")
        .recv()
        .expect("worker reply")
}

fn target(owner: &Owner, caller: &Path, destination: &Path) {
    let reply = receive(
        owner,
        caller,
        Request::Definition(position(owner, caller, "second")),
    );
    let Some(Values::Definition(targets)) = owner.publish(reply) else {
        panic!("current definition should be published")
    };
    let [Destination::Source { path, start, end }] = targets.as_slice() else {
        panic!("one source destination expected: {targets:?}")
    };
    assert_eq!(path, destination);
    let doc = &owner.documents[path];
    let start = doc
        .index
        .lsp_to_utf8(*start)
        .expect("target start")
        .as_usize();
    let end = doc.index.lsp_to_utf8(*end).expect("target end").as_usize();
    assert_eq!(&doc.text[start..end], "second");
    assert_eq!(start, doc.text.find("second").expect("target name"));
}

#[test]
fn editor_positions_unicode_and_invalid_documents() {
    let mut owner = Owner::new(CompilationView::default());
    let path = PathBuf::from("A.java");
    let text = "class A {\r\n  // 🚀 before\r\n}\r\n";
    owner.open(path.clone(), 1, text);
    let byte =
        Utf8Offset::try_from_usize(text.find("before").expect("word")).expect("small fixture");
    let position = owner.documents[&path]
        .index
        .utf8_to_lsp(byte)
        .expect("valid byte boundary");
    assert_eq!(owner.offset(&path, position), Ok(byte));
    assert_eq!(
        owner.offset(&path, LspPosition::new(1, 6)),
        Err(InputError::InvalidPosition)
    );
    assert_eq!(
        owner.offset(Path::new("missing"), position),
        Err(InputError::UnknownDocument)
    );
    assert_eq!(owner.change(&path, 1, text), Err(InputError::OldVersion));
    owner.close(&path).expect("open document");
    assert_eq!(
        owner.offset(&path, position),
        Err(InputError::UnknownDocument)
    );
}

#[test]
fn two_file_stale_replies_and_incremental_measurements() {
    let temp = TempDir::new().expect("temporary workspace");
    let a = temp.path().join("A.java");
    let b = temp.path().join("B.java");
    fs::write(&a, A).expect("write original A");
    fs::write(&b, B).expect("write original B");
    let mut owner = Owner::new(CompilationView::default());
    owner.open(a.clone(), 1, A);
    owner.open(b.clone(), 1, B);
    let initial_count = owner
        .host
        .snapshot()
        .session()
        .executions(QueryEventKind::InferBody);
    let cold = receive(&owner, &b, Request::Diagnostics);
    let (cold_count, cold_time) = (cold.inference_count, cold.elapsed);
    assert!(matches!(owner.publish(cold), Some(Values::Diagnostics(_))));
    let repeated = receive(&owner, &b, Request::Diagnostics);
    let (repeat_count, repeat_time) = (repeated.inference_count, repeated.elapsed);
    assert!(matches!(
        owner.publish(repeated),
        Some(Values::Diagnostics(_))
    ));
    target(&owner, &b, &a);
    let old = receive(
        &owner,
        &b,
        Request::Definition(position(&owner, &b, "second")),
    );
    let before_body_count = old.inference_count;
    let shifted = A.replace("return 1;", "// 中文 🚀\r\nreturn 12345;");
    owner.change(&a, 2, &shifted).expect("body edit");
    assert!(
        owner.publish(old).is_none(),
        "completed old destination must not publish"
    );
    let after_body = receive(&owner, &b, Request::Diagnostics);
    let body_count = after_body.inference_count;
    assert!(matches!(
        owner.publish(after_body),
        Some(Values::Diagnostics(_))
    ));
    target(&owner, &b, &a);
    let old = receive(&owner, &b, Request::Diagnostics);
    let before_signature_count = old.inference_count;
    owner
        .change(&a, 3, &shifted.replace("int second", "long second"))
        .expect("signature edit");
    assert!(owner.publish(old).is_none());
    let after_signature = receive(&owner, &b, Request::Diagnostics);
    let signature_count = after_signature.inference_count;
    let Some(Values::Diagnostics(diagnostics)) = owner.publish(after_signature) else {
        panic!("current diagnostics")
    };
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "type/incompatible-assignment"),
        "{diagnostics:?}"
    );
    assert_eq!(owner.change(&a, 2, A), Err(InputError::OldVersion));
    let old_environment = receive(&owner, &b, Request::Diagnostics);
    owner.environment_epoch += 1;
    assert!(
        owner.publish(old_environment).is_none(),
        "environment generation invalidates replies"
    );
    let old = receive(&owner, &b, Request::Diagnostics);
    owner.close(&b).expect("close caller");
    owner.open(b.clone(), 1, B);
    assert!(
        owner.publish(old).is_none(),
        "reopened version must not resurrect old replies"
    );
    assert_original_files(&a, &b);
    writeln!(
        std::io::stdout().lock(),
        "measurements: cold={cold_time:?} repeated={repeat_time:?}; inference initial={initial_count} cold={cold_count} repeated={repeat_count} before_body={before_body_count} after_body={body_count} before_signature={before_signature_count} after_signature={signature_count}"
    )
    .expect("write measurements");
}

fn detached_view(path: &Path) -> CompilationView {
    let model = jux_project::discover::detached(path, None).expect("detached model");
    let module = &model.modules[0];
    let jdk = &model.jdks[&module.jdk];
    let mut view = CompilationView::default();
    view.module_id.clone_from(&module.id);
    view.jdk_home.clone_from(&jdk.home);
    view.host_release = jdk.feature;
    view.mode = PlatformApiMode::for_source_target(view.source_level, view.release)
        .expect("valid source and target");
    view
}

#[test]
fn compiler_diagnostics_match_cli_saved_copy() {
    let original = TempDir::new().expect("original workspace");
    let saved = TempDir::new().expect("saved workspace");
    let a = original.path().join("A.java");
    let b = original.path().join("B.java");
    fs::write(&a, A).expect("original A");
    fs::write(&b, B).expect("original B");
    let edited = A.replace("int second", "long second");
    fs::write(saved.path().join("A.java"), &edited).expect("saved A");
    fs::write(saved.path().join("B.java"), B).expect("saved B");
    let mut owner = Owner::new(detached_view(saved.path()));
    owner.open(a.clone(), 1, &edited);
    owner.open(b.clone(), 1, B);
    let mut native = Vec::new();
    for path in [&a, &b] {
        let reply = receive(&owner, path, Request::Diagnostics);
        let Some(Values::Diagnostics(mut diagnostics)) = owner.publish(reply) else {
            panic!("current diagnostics")
        };
        for d in &mut diagnostics {
            d.path = PathBuf::from(d.path.file_name().expect("file name"));
        }
        native.extend(diagnostics);
    }
    native.sort();
    let output = Command::new(env!("CARGO_BIN_EXE_jux"))
        .current_dir(saved.path())
        .args(["check", "--format", "json", "--preset", "minimal", "."])
        .output()
        .expect("run CLI");
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).expect("CLI JSON");
    let mut cli: Vec<_> = json["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .map(|d| Diagnostic {
            path: Path::new(d["primary_span"]["path"].as_str().expect("path"))
                .file_name()
                .expect("name")
                .into(),
            code: d["code"].as_str().expect("code").into(),
            severity: d["severity"].as_str().expect("severity").into(),
            start: u32::try_from(
                d["primary_span"]["utf8_range"]["start"]
                    .as_u64()
                    .expect("start"),
            )
            .expect("u32 start"),
            end: u32::try_from(
                d["primary_span"]["utf8_range"]["end"]
                    .as_u64()
                    .expect("end"),
            )
            .expect("u32 end"),
            editor_start: (
                u32::try_from(d["primary_span"]["start"]["line"].as_u64().expect("line") - 1)
                    .expect("u32 line"),
                u32::try_from(
                    d["primary_span"]["start"]["utf16_column"]
                        .as_u64()
                        .expect("column")
                        - 1,
                )
                .expect("u32 column"),
            ),
            editor_end: (
                u32::try_from(d["primary_span"]["end"]["line"].as_u64().expect("line") - 1)
                    .expect("u32 line"),
                u32::try_from(
                    d["primary_span"]["end"]["utf16_column"]
                        .as_u64()
                        .expect("column")
                        - 1,
                )
                .expect("u32 column"),
            ),
        })
        .collect();
    cli.sort();
    assert!(
        native
            .iter()
            .any(|d| d.code == "type/incompatible-assignment"),
        "{native:?}"
    );
    assert_eq!(native, cli, "normalized compiler diagnostics");
    assert_original_files(&a, &b);
}

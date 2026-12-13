//! Real-parser declaration extraction and Salsa cutoff experiments.

use jux_base::{LineIndex, Utf8Range};
use jux_syntax::{
    ParseMode, SyntaxKind, SyntaxNode,
    ast::{AstNode, BlockOrLazy, MethodDecl},
    parse,
};

const FILE_A: &str = concat!(
    "// café\nclass A {\n",
    "    public int first() { return 1; }\n",
    "    public static String second(int x) { return \"ok\"; }\n",
    "    public long second(String x) { return 2; }\n",
    "}\n",
);
const FILE_B: &str = "// 调用\nclass B { void caller() { A.second(42); } }\n";

#[derive(Debug, Clone, PartialEq, Eq)]
struct MethodShape {
    name: String,
    return_type: Vec<String>,
    param_types: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceMap {
    names: Vec<Utf8Range>,
    lines: LineIndex,
}

fn type_tokens(node: &SyntaxNode) -> Vec<String> {
    let ty = node
        .children()
        .find(|child| child.kind() != SyntaxKind::Modifiers)
        .expect("fixture declaration has a type");
    let tokens: Vec<_> = ty
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .map(|token| token.text().to_owned())
        .collect();
    assert!(!tokens.is_empty(), "fixture type has tokens");
    tokens
}

fn extract(text: &str, mode: ParseMode) -> (Vec<MethodShape>, SourceMap) {
    let parsed = parse(text, mode);
    assert!(parsed.ok(), "fixture must parse: {:?}", parsed.errors());
    let root = parsed.syntax();
    assert_eq!(root.to_full_string(), text);
    let mut shapes = Vec::new();
    let mut names = Vec::new();
    for method in root.descendants().filter_map(MethodDecl::cast) {
        let name = method.name().expect("method name");
        assert_ne!(name.text(), "");
        assert_eq!(name.text_range().slice(text), Some(name.text()));
        match mode {
            ParseMode::Chameleon => assert!(matches!(method.body(), Some(BlockOrLazy::Lazy(_)))),
            ParseMode::Full => assert!(matches!(method.body(), Some(BlockOrLazy::Block(_)))),
            _ => unreachable!("only the two fixture modes are used"),
        }
        names.push(name.text_range());
        shapes.push(MethodShape {
            name: name.text().to_owned(),
            return_type: type_tokens(method.syntax()),
            param_types: method
                .params()
                .expect("method parameters")
                .params()
                .map(|param| {
                    param.name().expect("parameter name");
                    type_tokens(param.syntax())
                })
                .collect(),
        });
    }
    (
        shapes,
        SourceMap {
            names,
            lines: LineIndex::new(text),
        },
    )
}

fn assert_extraction(text: &str, expected_names: &[&str]) {
    let (full, full_map) = extract(text, ParseMode::Full);
    let (lazy, lazy_map) = extract(text, ParseMode::Chameleon);
    assert_eq!(full, lazy);
    assert_eq!(full_map, lazy_map);
    assert_eq!(
        full.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        expected_names
    );
    assert_eq!(full_map.names.len(), expected_names.len());
    for (range, name) in full_map.names.iter().zip(expected_names) {
        assert_eq!(range.slice(text), Some(*name));
        assert!(range.start() < range.end());
    }
}

#[test]
fn extraction_overloads_and_utf8() {
    assert_extraction(FILE_A, &["first", "second", "second"]);
    let (shapes, _) = extract(FILE_A, ParseMode::Full);
    assert_eq!(shapes[1].return_type, ["String"]);
    assert_eq!(shapes[1].param_types, [["int"]]);
    assert_eq!(shapes[2].param_types, [["String"]]);
}

#[test]
fn extraction_caller_and_utf8() {
    assert_extraction(FILE_B, &["caller"]);
}

use jux_base::FileId;
use jux_spikes::spike_a::{Db, SourceFile, SpikeADb, WorkspaceFiles};
use salsa::Setter as _;

#[salsa::tracked]
fn shape(db: &dyn Db, file: SourceFile, mode: ParseMode) -> Vec<MethodShape> {
    extract(file.text(db), mode).0
}

#[salsa::tracked]
fn source_map(db: &dyn Db, file: SourceFile, mode: ParseMode) -> SourceMap {
    extract(file.text(db), mode).1
}

fn invocation(text: &str, mode: ParseMode) -> (String, Vec<String>) {
    let parsed = parse(text, mode);
    assert!(parsed.ok(), "caller must parse: {:?}", parsed.errors());
    let root = parsed.syntax();
    let body = root
        .descendants()
        .find_map(MethodDecl::cast)
        .expect("caller method")
        .body()
        .expect("caller body");
    let root = match body {
        BlockOrLazy::Block(block) => block.syntax().clone(),
        BlockOrLazy::Lazy(lazy) => {
            let expanded = jux_syntax::inflate_lazy_block(lazy.syntax());
            assert!(
                expanded.ok(),
                "caller block must parse: {:?}",
                expanded.errors()
            );
            expanded.syntax()
        }
    };
    let call = root
        .descendants()
        .find(|node| node.kind() == SyntaxKind::CallExpr)
        .expect("caller contains a call");
    let tokens: Vec<_> = call
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .map(|token| (token.kind(), token.text().to_owned()))
        .collect();
    assert_eq!(
        tokens.len(),
        6,
        "fixture is a simple qualified call: {tokens:?}"
    );
    assert_eq!(tokens[0].1, "A");
    assert_eq!(tokens[1].0, SyntaxKind::Dot);
    assert_eq!(tokens[2].0, SyntaxKind::Ident);
    assert_eq!(tokens[3].0, SyntaxKind::LParen);
    assert_eq!(tokens[4].0, SyntaxKind::IntLiteral);
    assert_eq!(tokens[5].0, SyntaxKind::RParen);
    (tokens[2].1.clone(), vec!["int".to_owned()])
}

fn resolve(db: &dyn Db, ws: WorkspaceFiles, mode: ParseMode) -> (usize, MethodShape) {
    let (name, args) = invocation(ws.file_b(db).text(db), mode);
    let (index, method) = shape(db, ws.file_a(db), mode)
        .iter()
        .enumerate()
        .find(|(_, method)| {
            method.name == name
                && method
                    .param_types
                    .iter()
                    .map(|tokens| tokens.join(""))
                    .eq(args.iter().cloned())
        })
        .expect("fixture invocation resolves by name and argument types");
    (index, method.clone())
}

#[salsa::tracked]
fn caller(db: &dyn Db, ws: WorkspaceFiles, mode: ParseMode) -> (usize, MethodShape) {
    db.record_infer_body_run();
    resolve(db, ws, mode)
}

#[salsa::tracked]
fn coupled_caller(db: &dyn Db, ws: WorkspaceFiles, mode: ParseMode) -> (usize, MethodShape) {
    db.record_broken_infer_body_run();
    let result = resolve(db, ws, mode);
    let map = source_map(db, ws.file_a(db), mode);
    assert!(map.names.get(result.0).is_some());
    result
}

fn with_padding() -> String {
    FILE_A.replace(
        "public int first() {",
        &format!("public int first() {{{}", " // padding\n".repeat(500)),
    )
}

fn cutoff(mode: ParseMode) {
    use std::io::Write as _;

    let mut db = SpikeADb::new();
    let a = SourceFile::new(&db, FileId::new(1), FILE_A.to_owned());
    let b = SourceFile::new(&db, FileId::new(2), FILE_B.to_owned());
    let ws = WorkspaceFiles::new(&db, a, b);
    let initial = caller(&db, ws, mode).clone();
    assert_eq!(initial.0, 1);
    assert_eq!(initial.1.name, "second");
    assert_eq!(db.infer_body_runs(), 1);
    assert_eq!(coupled_caller(&db, ws, mode), &initial);
    let before = source_map(&db, a, mode);
    let line = before
        .lines
        .line_col(before.names[1].start())
        .expect("initial line")
        .line;
    let clean_before = db.infer_body_runs();
    let coupled_before = db.broken_infer_body_runs();
    a.set_text(&mut db).to(with_padding());
    assert_eq!(caller(&db, ws, mode), &initial);
    let body_delta = db.infer_body_runs() - clean_before;
    assert_eq!(body_delta, 0);
    assert_eq!(coupled_caller(&db, ws, mode), &initial);
    assert!(db.broken_infer_body_runs() - coupled_before >= 1);
    let after = source_map(&db, a, mode);
    assert_eq!(
        after
            .lines
            .line_col(after.names[1].start())
            .expect("updated line")
            .line,
        line + 500
    );
    let before_signature = db.infer_body_runs();
    a.set_text(&mut db).to(with_padding().replace(
        "public static String second(int x) { return \"ok\"; }",
        "public static long second(int x) { return 2; }",
    ));
    let changed = caller(&db, ws, mode);
    assert!(db.infer_body_runs() - before_signature >= 1);
    assert_ne!(changed, &initial);
    assert_eq!(changed.1.return_type, ["long"]);
    writeln!(
        std::io::stdout().lock(),
        "{mode:?}: body={}, coupled={}, signature={}",
        body_delta,
        db.broken_infer_body_runs() - coupled_before,
        db.infer_body_runs() - before_signature
    )
    .expect("write experiment counts");
}

#[test]
fn cutoff_full() {
    cutoff(ParseMode::Full);
}

#[test]
fn cutoff_chameleon() {
    cutoff(ParseMode::Chameleon);
}

fn snapshot_isolation(mode: ParseMode) {
    use std::sync::{Arc, Barrier};
    use std::thread;

    let mut db = SpikeADb::new();
    let a = SourceFile::new(&db, FileId::new(1), FILE_A.to_owned());
    let b = SourceFile::new(&db, FileId::new(2), FILE_B.to_owned());
    let ws = WorkspaceFiles::new(&db, a, b);
    let initial = caller(&db, ws, mode).clone();
    assert_eq!(initial.0, 1);
    let old_range = source_map(&db, a, mode).names[1];
    let snapshot = db.clone();
    let barrier = Arc::new(Barrier::new(2));
    let worker_barrier = Arc::clone(&barrier);
    let worker = thread::spawn(move || {
        let ordinal = caller(&snapshot, ws, mode).0;
        assert_eq!(ordinal, 1);
        worker_barrier.wait();
        salsa::Cancelled::catch(|| {
            let map = source_map(&snapshot, a, mode);
            let range = map.names[ordinal];
            let name = range
                .slice(a.text(&snapshot))
                .expect("old name range")
                .to_owned();
            (name, range)
        })
    });
    barrier.wait();
    let shifted = FILE_A.replace("class A {\n", "class A {\n    void inserted() {}\n");
    a.set_text(&mut db).to(shifted.clone());
    if let Ok((name, range)) = worker.join().expect("snapshot worker completed") {
        assert_eq!(name, "second");
        assert_eq!(range, old_range);
    }
    let updated = caller(&db, ws, mode);
    assert_eq!(updated.0, 2);
    let new_range = source_map(&db, a, mode).names[2];
    assert_eq!(new_range.slice(&shifted), Some("second"));
    assert_ne!(new_range, old_range);
}

#[test]
fn snapshot_full() {
    snapshot_isolation(ParseMode::Full);
}

#[test]
fn snapshot_chameleon() {
    snapshot_isolation(ParseMode::Chameleon);
}

//! Real parser, overload selection, Salsa cutoff, and same-revision navigation.

use jux_base::{FileId, Utf8Offset};
use jux_sema::{AnalysisHost, CompilationView, NavigationTarget, QueryEventKind};
use jux_syntax::ast::{AstNode, CallExpr, Expr};
use std::sync::{Arc, Barrier};

const A: &str = concat!(
    "class A { int first() { return 1; } ",
    "public static long second(String x) { return 0L; } ",
    "public static int second(int x) { return x; } }",
);
const B: &str = "class B { int caller() { return A.second(42); } }";

fn workspace() -> (AnalysisHost, FileId, FileId) {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let a = host.add_file(module, "A.java".into(), Arc::from(A));
    let b = host.add_file(module, "B.java".into(), Arc::from(B));
    (host, a, b)
}

fn cursor() -> Utf8Offset {
    Utf8Offset::try_from_usize(B.find("second").expect("method invocation")).expect("small fixture")
}

#[test]
fn body_only_edits_stop_before_other_methods_and_other_files() {
    let (mut host, a, b) = workspace();
    let first = {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        session.check_file(a);
        let report = session.check_file(b);
        let call = report
            .parse
            .syntax()
            .descendants()
            .find_map(CallExpr::cast)
            .expect("call");
        assert!(session.resolve_call(b, &call).is_some());
        let expr = Expr::cast(call.syntax().clone()).expect("call expression");
        assert_eq!(session.type_of_expr(b, &expr).as_deref(), Some("int"));
        session.executions(QueryEventKind::InferBody)
    };
    assert_eq!(first, 4);
    let shifted = A.replace(
        "return 1;",
        &format!("{}return 12345;", "// 中文 🚀\n".repeat(500)),
    );
    host.update_file(a, Arc::from(shifted.as_str()));
    {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        session.check_file(b);
        assert_eq!(
            session.executions(QueryEventKind::InferBody),
            first,
            "cross-file cache miss"
        );
        session.check_file(a);
        assert_eq!(
            session.executions(QueryEventKind::InferBody),
            first + 1,
            "only first changed"
        );
        assert_eq!(session.executions(QueryEventKind::LowerBody), first + 1);
        let jump = session.goto_definition(b, cursor());
        let [NavigationTarget::Source { file, range }] = jump.as_slice() else {
            panic!("source target expected, got {jump:?}")
        };
        assert_eq!(*file, a);
        assert_eq!(
            range.start().as_usize(),
            shifted.find("second(int").expect("selected overload")
        );
        assert_eq!(range.slice(&shifted), Some("second"));
    }
    host.update_file(a, Arc::from(shifted.replace("int second", "long second")));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let report = session.check_file(b);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/incompatible-assignment"),
        "{:?}",
        report.diagnostics
    );
    assert_eq!(session.executions(QueryEventKind::InferBody), first + 2);
}

#[test]
fn concurrent_edit_observes_old_target_or_cancellation() {
    let (mut host, a, b) = workspace();
    let snapshot = host.snapshot();
    let old = snapshot.session().goto_definition(b, cursor());
    assert!(matches!(old.as_slice(), [NavigationTarget::Source { .. }]));
    let gate = Arc::new(Barrier::new(2));
    let ready = Arc::clone(&gate);
    let worker = std::thread::spawn(move || {
        ready.wait();
        snapshot.try_analyze(|s| s.goto_definition(b, cursor()))
    });
    gate.wait();
    host.update_file(
        a,
        Arc::from(A.replace("int first", "void inserted() {} int first")),
    );
    if let Ok(target) = worker.join().expect("snapshot worker") {
        assert_eq!(target, old);
    }
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let current = session.goto_definition(b, cursor());
    let [NavigationTarget::Source { file, range }] = current.as_slice() else {
        panic!("expected source target: {current:?}")
    };
    assert_eq!(*file, a);
    assert_ne!(current, old);
    assert_eq!(
        range.start().as_usize(),
        session
            .text(a)
            .find("second(int")
            .expect("shifted overload")
    );
}

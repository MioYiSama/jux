//! Lexical scope regressions for body-inference local variables.

use std::sync::Arc;

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};

fn analyze(source: &str) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        complete: true,
        ..CompilationView::default()
    });
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    host.snapshot().session().check_file(file)
}

fn pass(source: &str) {
    let report = analyze(source);
    assert!(report.parse.ok(), "{source}: {:?}", report.parse.errors());
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{source}: {:?}",
        report.diagnostics
    );
}

fn error(marked: &str, code: &str) {
    let (prefix, rest) = marked.split_once('«').expect("marked start");
    let (token, suffix) = rest.split_once('»').expect("marked end");
    let source = format!("{prefix}{token}{suffix}");
    let report = analyze(&source);
    assert!(report.parse.ok(), "{source}: {:?}", report.parse.errors());
    let range = prefix.len()..prefix.len() + token.len();
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error
                && d.code.as_str() == code
                && d.primary_span.range.to_usize_range() == range),
        "{marked}: expected {code} at {range:?}, got {:?}",
        report.diagnostics
    );
}

#[test]
fn block_local_does_not_escape() {
    error(
        "class C { void f() { { int x = 1; } «x» = 2; } }",
        "type/unresolved-variable",
    );
}

#[test]
fn loop_local_does_not_escape() {
    error(
        "class C { void f() { for (int i = 0; i < 1; i++) {} «i» = 1; } }",
        "type/unresolved-variable",
    );
    error(
        "class C { void f() { while (false) { int j = 1; } «j» = 1; } }",
        "type/unresolved-variable",
    );
}

#[test]
fn inner_shadow_restores_outer_type() {
    error(
        "class C { void f() { int x = 1; { String x = \"\"; } x = «\"bad\"»; } }",
        "type/incompatible-assignment",
    );
}

#[test]
fn negated_pattern_variable_scoped_to_if() {
    error(
        "class C { void f(Object o) { if (!(o instanceof String s)) { } else { } «s» = null; } }",
        "type/unresolved-variable",
    );
}

#[test]
fn outer_update_survives_block() {
    pass("class C { void f() { int x = 1; { x = 2; } x += 1; } }");
}

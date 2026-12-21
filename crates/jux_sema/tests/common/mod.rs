use std::sync::Arc;

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};

fn analyze(source: &str) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    host.snapshot().session().check_file(file)
}

pub(super) fn pass(source: &str) {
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

pub(super) fn error(marked: &str, code: &str) {
    error_with_parse_status(marked, code, true);
}

pub(super) fn error_with_parse_status(marked: &str, code: &str, parse_ok: bool) {
    let (prefix, rest) = marked.split_once('«').expect("marked start");
    let (token, suffix) = rest.split_once('»').expect("marked end");
    let source = format!("{prefix}{token}{suffix}");
    let report = analyze(&source);
    assert_eq!(
        report.parse.ok(),
        parse_ok,
        "{source}: {:?}",
        report.parse.errors()
    );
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

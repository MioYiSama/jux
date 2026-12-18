//! Source 7 compatibility where the same program changed meaning in Java 8.

use std::sync::Arc;

use jux_base::ReleaseTarget;
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};

fn errors(source: &str, level: ReleaseTarget) -> Vec<String> {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        source_level: level,
        ..CompilationView::default()
    });
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(report.parse.ok(), "{source}: {:?}", report.parse.errors());
    report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.as_str().to_owned())
        .collect()
}

#[test]
fn java8_features_and_target_typing_do_not_leak_into_source7() {
    for (source, code) in [
        (
            "interface I { default int m() { return 1; } }",
            "semantic/unsupported-feature",
        ),
        (
            "interface F { int f(); } class Example { F f = () -> 1; }",
            "semantic/unsupported-feature",
        ),
        (
            "class Example { void m(int n) { class Local { int get() { return n; } } } }",
            "type/capture-requires-final",
        ),
        (
            "class Box<T> { Box(T x) {} } class Example { Box<Number> b = new Box<>(1); }",
            "type/incompatible-assignment",
        ),
        (
            "class Example { <E extends Exception> void f() throws E {} void g() { f(); } }",
            "type/unhandled-exception",
        ),
    ] {
        let old = errors(source, ReleaseTarget::JAVA_7);
        assert!(old.iter().any(|c| c == code), "{source}: {old:?}");
        assert_eq!(
            errors(source, ReleaseTarget::JAVA_8),
            Vec::<String>::new(),
            "{source}"
        );
    }
}

#[test]
fn java7_allows_explicit_final_capture_and_unconstrained_diamond() {
    let source = "class Box<T> {} class Example { Box<Number> b = new Box<>(); void m(final int n) { class Local { int get() { return n; } } } }";
    assert_eq!(errors(source, ReleaseTarget::JAVA_7), Vec::<String>::new());
}

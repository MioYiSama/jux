//! Switch feature availability and control flow across Java releases.

use std::sync::Arc;

use jux_base::ReleaseTarget;
use jux_sema::{AnalysisHost, CompilationView};

fn diagnostics(source: &str, level: u16) -> Vec<String> {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        source_level: ReleaseTarget::try_new(level).expect("supported source level"),
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(report.parse.ok(), "{source}: {:?}", report.parse.errors());
    report
        .diagnostics
        .iter()
        .map(|d| d.code.as_str().to_owned())
        .collect()
}

#[test]
fn source_level_switch_and_instanceof_features() {
    for (source, old, new) in [
        (
            "class Example { void f(int i) { switch (i) { case 1, 2: break; } } }",
            9,
            14,
        ),
        (
            "class Example { boolean f(String s) { return s instanceof String t; } }",
            20,
            21,
        ),
        (
            "class Example { boolean f(String s) { return s instanceof Object t; } }",
            16,
            21,
        ),
        (
            "class Example { void f(Object o) { switch (o) { case String s: break; default: break; } } }",
            16,
            21,
        ),
    ] {
        assert!(
            diagnostics(source, old)
                .iter()
                .any(|c| c == "semantic/unsupported-feature"),
            "{source}"
        );
        assert!(
            !diagnostics(source, new)
                .iter()
                .any(|c| c == "semantic/unsupported-feature"),
            "{source}"
        );
    }
    let source = "class Example { void f(String s) { switch (s) { case default: break; } } }";
    assert!(
        diagnostics(source, 16)
            .iter()
            .any(|c| c == "semantic/unsupported-feature")
    );
}

#[test]
fn parenthesized_guarded_instanceof_parses() {
    let source =
        "class Example { boolean f(Object o) { return o instanceof (String s && s.isEmpty()); } }";
    let parsed = jux_syntax::parse(source, jux_syntax::ParseMode::Full);
    assert!(parsed.ok(), "{:?}", parsed.errors());
    assert_eq!(parsed.syntax().to_full_string(), source);
}

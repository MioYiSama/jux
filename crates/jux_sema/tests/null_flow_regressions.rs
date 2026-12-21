//! Null-flow narrowing and redundant null-check diagnostics.

use std::sync::Arc;

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};

fn redundant_checks(source: &str) -> Vec<(String, String, Severity)> {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code.as_str() == "nullness/redundant-null-check")
        .map(|diagnostic| {
            let range = diagnostic.primary_span.range.to_usize_range();
            (
                source[range].to_owned(),
                diagnostic.message.clone(),
                diagnostic.severity,
            )
        })
        .collect()
}

#[test]
fn redundant_null_checks_cover_definitely_null_and_non_null_values() {
    let source = "\
class Example {
  void direct() {
    String defNull = null;
    if (defNull != null) {}
    if (defNull == null) {}
  }
  void symmetric() {
    String defNull = null;
    if (null != defNull) {}
    if (null == defNull) {}
  }
  void nonNull() {
    String value = \"x\";
    if (value == null) {}
    if (value != null) {}
  }
}
";
    let found = redundant_checks(source);
    let rendered: Vec<_> = found
        .iter()
        .map(|(text, message, severity)| (text.as_str(), message.as_str(), *severity))
        .collect();
    assert_eq!(
        rendered,
        [
            (
                "defNull != null",
                "comparison with null is always false",
                Severity::Warning,
            ),
            (
                "defNull == null",
                "comparison with null is always true",
                Severity::Warning,
            ),
            (
                "null != defNull",
                "comparison with null is always false",
                Severity::Warning,
            ),
            (
                "null == defNull",
                "comparison with null is always true",
                Severity::Warning,
            ),
            (
                "value == null",
                "comparison with null is always false",
                Severity::Warning,
            ),
            (
                "value != null",
                "comparison with null is always true",
                Severity::Warning,
            ),
        ]
    );
}

#[test]
fn reassignment_and_unknown_values_do_not_keep_stale_null_facts() {
    let source = "\
class Example {
  String make() { return null; }
  void unknown(String input, boolean flag) {
    String assigned = null;
    assigned = input;
    if (assigned != null) {}
    String called = null;
    called = make();
    if (called != null) {}
    String branched = null;
    if (flag) branched = \"x\";
    if (branched != null) {}
    String either = null;
    if (flag) either = null;
    else either = \"x\";
    if (either != null) {}
    String bothNull = null;
    if (flag) bothNull = null;
    else bothNull = null;
    if (bothNull != null) {}
  }
  void nullable(@Nullable String input) {
    if (input != null) {}
  }
  void reassignedNonNull() {
    String value = null;
    value = \"ready\";
    if (value == null) {}
  }
  void reassignedNull() {
    String value = \"ready\";
    value = null;
    if (value == null) {}
  }
}
";
    let found = redundant_checks(source);
    let rendered: Vec<_> = found
        .iter()
        .map(|(text, message, _)| (text.as_str(), message.as_str()))
        .collect();
    assert_eq!(
        rendered,
        [
            ("bothNull != null", "comparison with null is always false"),
            ("value == null", "comparison with null is always false"),
            ("value == null", "comparison with null is always true"),
        ]
    );
}

#[test]
fn narrowing_updates_definite_null_facts() {
    let source = "\
class Example {
  void f(Object input) {
    Object value = null;
    if (value instanceof String) {
      if (value == null) {}
    }
    Object copy = value;
    if (copy != null) {}
  }
}
";
    let found = redundant_checks(source);
    let rendered: Vec<_> = found
        .iter()
        .map(|(text, message, _)| (text.as_str(), message.as_str()))
        .collect();
    assert_eq!(
        rendered,
        [("value == null", "comparison with null is always false")]
    );
}

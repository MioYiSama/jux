//! Resource variable scope and precise exception flow.

mod common;

use std::sync::Arc;

use common::{error, pass};
use jux_base::Utf8Offset;
use jux_sema::{AnalysisHost, CompilationView};

#[test]
fn unclosed_resource_diagnostics_cover_nested_scopes_and_sort_by_range() {
    fn order(source: &str) -> Vec<(usize, usize)> {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let offset =
            Utf8Offset::try_from_usize(source.find("R a = new R()").expect("resource declaration"))
                .expect("offset");
        let facts = session.body_facts(file, offset).expect("method body facts");
        let base = facts.base.as_usize();
        facts
            .inference
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "correctness/unclosed-resource")
            .map(|diagnostic| {
                (
                    base + diagnostic.range.start().as_usize(),
                    base + diagnostic.range.end().as_usize(),
                )
            })
            .collect()
    }

    let source = "\
class R implements AutoCloseable { public void close() {} }
class C {
  void f() {
    R a = new R();
    R b = new R();
    R c = new R();
    c.close();
    {
      R d = new R();
      R a = new R();
      a.close();
      R e = new R();
      e.close();
    }
    for (int i = 0; i < 1; i++) {
      R f = new R();
    }
    for (int j = 0; j < 1; j++) {
      R g = new R();
      g.close();
    }
  }
}
";
    let first = order(source);
    let second = order(source);
    assert_eq!(first, second);
    let texts: Vec<_> = first
        .iter()
        .map(|&(start, end)| &source[start..end])
        .collect();
    assert_eq!(
        texts,
        ["a = new R()", "b = new R()", "d = new R()", "f = new R()",]
    );
    assert!(first.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

#[test]
fn resource_scope_allows_members_of_nested_classes() {
    pass(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R r = new R()) { class Inner { int r; void f() { r = 1; } } } } }",
    );
    error(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R r = new R()) { int «r» = 1; } } }",
        "type/duplicate-resource",
    );
}

#[test]
fn switch_initializer_does_not_assign_its_field_early() {
    pass("class C { final int x = switch (0) { case 0 -> 1; default -> 2; }; }");
    error(
        "class C { final int x = 1; C() { «this.x» = 2; } }",
        "type/reassigned-final-field",
    );
}

#[test]
fn inferred_var_resources_inherited_fields_and_clause_bindings() {
    pass(
        "class R implements AutoCloseable { public void close() {} } class C { R make(){return null;} void f(){ try (var r = make()) {} } }",
    );
    pass(
        "class R implements AutoCloseable { public void close() {} } class Base { final R x = new R(); } class C extends Base { void f(){ try (R x = new R()) {} finally { x.close(); } } }",
    );
    pass(
        "class R implements AutoCloseable { public void close() {} } class C { void f(){ try (R x = new R()) {} catch (Exception e) { R x = new R(); x.close(); } } }",
    );
    error(
        "class C { void f(){ try (var x = «new Object()») {} } }",
        "type/not-auto-closeable",
    );
}

#[test]
fn resource_types_use_binary_identity_not_simple_names() {
    pass("class C { void f(){ try (p.String s = null) {} } }");
    pass(
        "package p; class String implements AutoCloseable { public void close() {} } class C { void f(){ try (String s = null) {} } }",
    );
    error(
        "class C { void f(){ try («java.lang.String» s = null) {} } }",
        "type/not-auto-closeable",
    );
}

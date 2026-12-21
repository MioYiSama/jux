//! Variable-arity declarations and unchecked conversions respect lint settings.

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};
use std::sync::Arc;

fn analyze(source: &str, options: &[&str]) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: options.iter().map(|option| (*option).to_owned()).collect(),
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    host.snapshot().session().check_file(file)
}

#[test]
fn non_reifiable_varargs_declarations_are_linted() {
    let source = "class C { <T> void f(T... xs) {} void g(java.util.List<?>... xs) {} }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/unchecked-varargs")
            .count(),
        1,
        "{:?}",
        report.diagnostics
    );
    let report = analyze(source, &["-Xlint:unchecked", "-Werror"]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-varargs" && d.severity == Severity::Error),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn varargs_cannot_use_old_style_array_brackets() {
    let report = analyze(
        "class C { void f(String... xs[]) {} void g(String[]... xs) {} }",
        &[],
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "semantic/varargs-old-array-syntax")
            .count(),
        1,
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn suppressing_a_declaration_does_not_suppress_its_callers() {
    let source = "class C { @SuppressWarnings(\"unchecked\") static <T> void f(T... xs) {} void g(java.util.List<String> x) { f(x); } }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-varargs"),
        "{:?}",
        report.diagnostics
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-generic-array-creation"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn method_reference_expands_non_reifiable_varargs() {
    let source = "class C { interface F { void run(java.util.List<String> a, java.util.List<String> b); } void f(java.util.List<String>... xs) {} F ref = this::f; }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-generic-array-creation"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn exact_method_reference_constrains_primitive_boxing() {
    let source = "class C { interface F<T> { void accept(T x); } static void wide(long x) {} static void exact(int x) {} <T> void first(F<T> f, T x) {} <T> void second(T x, F<T> f) {} void test() { first(C::wide, 23); second(23, C::wide); first(C::exact, 23); second(23, C::exact); } }";
    let report = analyze(source, &[]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/incompatible-bounds")
            .count(),
        2,
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn unchecked_functional_return_is_reported() {
    let source = "interface F<T> { T get(); } class C { F<Box<String>> f(Box raw) { F<Box<String>> x = () -> raw; return x; } } class Box<T> {}";
    let report = analyze(source, &["-Xlint:unchecked", "-Werror"]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-functional-result"
                && d.severity == Severity::Error),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn inaccessible_private_varargs_element_is_rejected() {
    let source = "class A { private class Hidden {} Hidden value() { return null; } void f(Hidden... xs) {} } class B { void g(A a) { a.f(a.value()); } }";
    let report = analyze(source, &[]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/inaccessible-varargs-type"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn bare_null_is_an_inexact_reference_varargs_argument() {
    let source = "class C { void f(Object... args){} void g(){f(null); f((Object[])null); f((Object)null);} }";
    let report = analyze(source, &["-Werror"]);
    let mut errors = report.diagnostics.iter().filter(|d| {
        d.severity == Severity::Error && d.code.as_str() == "type/inexact-varargs-call"
    });
    let span = errors
        .next()
        .expect("bare null warning")
        .primary_span
        .range
        .to_usize_range();
    assert_eq!(span.start, source.find("null").expect("first argument"));
    assert!(errors.next().is_none());
    assert!(
        analyze(source, &["-Werror", "-nowarn"])
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() != "type/inexact-varargs-call")
    );
}

#[test]
fn inexact_array_argument_warns_but_exact_array_does_not() {
    let source = "class C { static void f(Object... xs) {} void g(String[] xs, Object[] ys) { f(xs); f(ys); } }";
    let report = analyze(source, &[]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/inexact-varargs-call")
            .count(),
        1,
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn raw_generic_receiver_erases_generic_method_result() {
    let source = "class C<T> { <U> U id(C<U> x) { return null; } void g(C raw, C<String> value) { String s = raw.id(value); } }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/incompatible-assignment"
                && d.severity == Severity::Error),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn raw_value_assigned_to_parameterized_type_warns() {
    let source = "class Box<T> { void f(Box raw) { Box<String> value = raw; } }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-assignment"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn qualified_receiver_and_overloads_select_the_resolved_varargs_declaration() {
    let source = "class Other { <T> void f(T... xs) {} } class Target { void f(String s) {} } class C { void g(Target t, String s, java.util.List<String> xs) { t.f(s); new Other().f(xs); } }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    let hits: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "type/unchecked-generic-array-creation")
        .collect();
    assert_eq!(hits.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(
        &source[hits[0].primary_span.range.to_usize_range()],
        "new Other().f(xs)"
    );
}

#[test]
fn overloaded_methods_different_arity_are_resolved_by_signature() {
    let source = "class C { static <T> void f(T... xs) {} static void f(String a, String b) {} void g(java.util.List<String> xs) { f(xs); f(\"a\", \"b\"); } }";
    let report = analyze(source, &["-Xlint:unchecked"]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/unchecked-generic-array-creation")
            .count(),
        1,
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn suppression_requires_an_exact_category_value() {
    let with = |annotations: &str| {
        let source = format!(
            "class C {{ static <T> void f(T... xs) {{}} {annotations} void g(java.util.List<String> x) {{ f(x); }} }}"
        );
        analyze(&source, &["-Xlint:unchecked"])
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/unchecked-generic-array-creation")
            .count()
    };
    assert_eq!(with("@SuppressWarnings(\"unchecked\")"), 0);
    assert_eq!(with("@SuppressWarnings({\"unchecked\", \"rawtypes\"})"), 0);
    assert_eq!(with("@SuppressWarnings(\"myunchecked\")"), 1);
}

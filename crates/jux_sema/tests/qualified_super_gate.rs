//! Qualified superclass constructor and member access.

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};
use std::sync::Arc;

fn check(source: &str, expected: &[&str]) {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(report.parse.ok(), "{:?}", report.parse.errors());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(actual, expected, "{:?}", report.diagnostics);
}

#[test]
fn qualified_super_constructor_with_expression_receiver() {
    check(
        "class Outer { class Base {} static class Child extends Outer.Base { Child() { null.super(); } } }",
        &["type/invalid-enclosing-instance"],
    );
    check(
        "class Outer { class Base {} static class Child extends Outer.Base { Child(Outer o) { o.super(); } } }",
        &[],
    );
    check(
        "class Outer { Outer other; class Base { Base(int n) {} } class Child extends Base { Child() { other.super(1); } } }",
        &[],
    );
    check(
        "class Outer { class Base { Base(int n) {} } static class Child extends Outer.Base { Child(Outer o) { o.super(\"bad\"); } } }",
        &["type/no-applicable-constructor"],
    );
    check(
        "class Outer { class Base {} class Child extends Base { Child() { this.super(); } } }",
        &["semantic/early-instance-reference"],
    );
}

#[test]
fn qualified_this_super_constructor_and_outer_super_members() {
    check(
        "class Outer { class Base {} class Child extends Base { Child() { Outer.this.super(); } } }",
        &[],
    );
    check(
        "class Parent { int value; int method(){ return 1; } } class Outer extends Parent { class Inner { int f(){ return Outer.super.value + Outer.super.method(); } } }",
        &[],
    );
    check(
        "class Parent { int value; int method(){ return 1; } } class Outer extends Parent { class Inner { String f(){ return Outer.super.method(); } } }",
        &["type/incompatible-assignment"],
    );
}

#[test]
fn private_superclass_field_does_not_hide_enclosing_field() {
    check(
        "class Outer { int i; class One extends Outer { private Object i; } class Two extends One { Two() { Outer.this.super(); } int j = i; Object k = super.i; } }",
        &[],
    );
    check(
        "class Base { private Object i; } class Outer { int i; class Child extends Base { int j = i; } }",
        &[],
    );
}

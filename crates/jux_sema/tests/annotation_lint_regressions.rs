//! Annotation targets, propagation, and lint diagnostics.

use std::sync::Arc;

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};

#[test]
fn record_component_accepts_propagated_declaration_targets() {
    let source = r"
        import java.lang.annotation.*;
        @Target(ElementType.FIELD) @interface F {}
        @Target(ElementType.METHOD) @interface M {}
        @Target(ElementType.PARAMETER) @interface P {}
        @Target(ElementType.CONSTRUCTOR) @interface C {}
        record R(@F @M @P int x) {}
        record Bad(@C int x) {}
    ";
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "R.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error && d.code.as_str() == "type/annotation-target")
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(&source[errors[0].primary_span.range.to_usize_range()], "@C");
}

#[test]
fn annotation_literal_types_are_checked() {
    let source = r#"
        @interface A { int value(); }
        @A(1) class Good {}
        @A("wrong") class Bad {}
    "#;
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "A.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "type/annotation-value")
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(
        &source[errors[0].primary_span.range.to_usize_range()],
        "\"wrong\""
    );
}

#[test]
fn object_creation_is_not_an_annotation_value() {
    let source = "@interface A { String value(); } @A(new Object(){}) class Bad {}";
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Bad.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "type/nonconstant-annotation-value"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn identity_required_type_parameters_warn_for_value_based_arguments() {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: vec!["-Xlint:identity".into()],
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    host.add_file(
        module,
        "Value.java".into(),
        Arc::from("@jdk.internal.ValueBased class Value {}"),
    );
    host.add_file(
        module,
        "Container.java".into(),
        Arc::from("class Container<@jdk.internal.RequiresIdentity T> {}"),
    );
    let source = "class Use { Container<Value> field; Container<String> ok; void m() { Container<Value> local; } }";
    let file = host.add_file(module, "Use.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let warnings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "lint/identity")
        .collect();
    assert_eq!(warnings.len(), 2, "{:?}", report.diagnostics);
    assert!(
        warnings
            .iter()
            .all(|d| &source[d.primary_span.range.to_usize_range()] == "Value")
    );
}

#[test]
fn identity_required_parameters_warn_on_value_based_arguments() {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: vec!["-Xlint:identity".into()],
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    host.add_file(
        module,
        "Value.java".into(),
        Arc::from("@jdk.internal.ValueBased class Value {}"),
    );
    host.add_file(
        module,
        "Api.java".into(),
        Arc::from("class Api { static void take(@jdk.internal.RequiresIdentity Object x) {} }"),
    );
    let source =
        "class Use { void m(Value value, Object other) { Api.take(value); Api.take(other); } }";
    let file = host.add_file(module, "Use.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let warnings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "lint/identity")
        .collect();
    assert_eq!(warnings.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(
        &source[warnings[0].primary_span.range.to_usize_range()],
        "value"
    );
}

#[test]
fn deprecated_doc_comment_is_detected_across_source_files() {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: vec!["-deprecation".into(), "-Werror".into()],
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    host.add_file(module, "Library.java".into(), Arc::from("class Library { /** @deprecated old */ static void old() {} static void current() {} }"));
    let source = "class Use { void m() { Library.old(); Library.current(); } }";
    let file = host.add_file(module, "Use.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error && d.code.as_str() == "lint/deprecation")
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(
        &source[errors[0].primary_span.range.to_usize_range()],
        "old"
    );
}

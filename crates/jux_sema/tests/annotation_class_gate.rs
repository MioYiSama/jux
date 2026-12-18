//! Annotation subtyping, inherited members and generic inference.

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};
use std::sync::Arc;

fn diagnostics(source: &str) -> Vec<String> {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    host.add_file(
        module,
        "java/lang/annotation/Annotation.java".into(),
        Arc::from("package java.lang.annotation; public interface Annotation { Class<? extends Annotation> annotationType(); }"),
    );
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(report.parse.ok(), "{source}: {:?}", report.parse.errors());
    report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect()
}

#[test]
fn annotation_class_satisfies_inferred_bound_on_typed_receiver() {
    let source = "import java.lang.annotation.Annotation; @interface Foo {} interface Element { <A extends Annotation> A getAnnotation(Class<A> c); <A extends Annotation> A[] getAnnotationsByType(Class<A> c); } class Example { Foo f(Element e) { return e.getAnnotation(Foo.class); } Foo[] g(Element e) { return e.getAnnotationsByType(Foo.class); } <A extends Annotation> A h(Element e, Class<A> c) { return e.getAnnotation(c); } }";
    let errors = diagnostics(source);
    assert!(errors.is_empty(), "{source}: {errors:?}");
}

#[test]
fn annotation_is_a_subtype_and_inherits_annotation_methods() {
    let source = "import java.lang.annotation.Annotation; @interface Foo {} class Example { Annotation f(Foo a) { return a; } Class<? extends Annotation> g(Foo a) { return a.annotationType(); } }";
    let errors = diagnostics(source);
    assert!(errors.is_empty(), "{source}: {errors:?}");
}

#[test]
fn non_annotation_class_does_not_satisfy_bound() {
    let source = "import java.lang.annotation.Annotation; interface Element { <A extends Annotation> A getAnnotation(Class<A> c); } class Example { void f(Element e) { e.getAnnotation(String.class); } }";
    let errors = diagnostics(source);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("type/no-applicable-overload")),
        "{source}: {errors:?}"
    );
}

//! Annotation element, cycle and repeatable container rules.

mod common;
use common::{error, pass};

#[test]
fn annotation_element_types_and_modifiers() {
    pass(
        "enum E { A } @interface Nested {} @interface A { int x(); String s(); Class<?> c(); E e(); Nested[] n(); }",
    );
    error(
        "class C {} @interface A { «C» value(); }",
        "annotation/invalid-element-type",
    );
    error(
        "@interface A { «int[][]» value(); }",
        "annotation/invalid-element-type",
    );
    error(
        "@interface A { «void» value(); }",
        "annotation/invalid-element-type",
    );
    error(
        "@interface A { «private» int value(); }",
        "annotation/invalid-element-modifier",
    );
    error(
        "@interface A { int «hashCode»(); }",
        "annotation/reserved-element",
    );
    pass("@interface A { int equals(); int waitTime(); }");
}

#[test]
fn annotation_element_cycles() {
    error("@interface A { «A» value(); }", "annotation/cyclic-element");
    error(
        "@interface A { «B[]» value(); } @interface B { A other(); }",
        "annotation/cyclic-element",
    );
    pass("@interface A { B value(); } @interface B { int value(); }");
}

#[test]
fn repeatable_container_shape() {
    pass(
        "import java.lang.annotation.*; @Repeatable(As.class) @interface A {} @interface As { A[] value(); int count() default 0; }",
    );
    error(
        "import java.lang.annotation.*; @Repeatable(«As.class») @interface A {} @interface As { A value(); }",
        "annotation/invalid-container-value",
    );
    error(
        "import java.lang.annotation.*; @Repeatable(«As.class») @interface A {} @interface As { A[] value(); int count(); }",
        "annotation/container-missing-default",
    );
}

#[test]
fn repeatable_container_meta_annotations() {
    error(
        "import java.lang.annotation.*; @Retention(RetentionPolicy.RUNTIME) @Repeatable(«As.class») @interface A {} @interface As { A[] value(); }",
        "annotation/container-retention",
    );
    error(
        "import java.lang.annotation.*; @Documented @Repeatable(«As.class») @interface A {} @interface As { A[] value(); }",
        "annotation/container-documented",
    );
    error(
        "import java.lang.annotation.*; @Inherited @Repeatable(«As.class») @interface A {} @interface As { A[] value(); }",
        "annotation/container-inherited",
    );
    error(
        "import java.lang.annotation.*; @Target(ElementType.METHOD) @Repeatable(«As.class») @interface A {} @Target(ElementType.TYPE) @interface As { A[] value(); }",
        "annotation/container-target",
    );
    pass(
        "import java.lang.annotation.*; @Target(ElementType.TYPE) @Repeatable(As.class) @interface A {} @Target(ElementType.ANNOTATION_TYPE) @interface As { A[] value(); }",
    );
}

#[test]
fn annotation_element_types_follow_wildcard_imports_and_unresolved_once() {
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        module,
        "p/Defs.java".into(),
        Arc::from("package p; enum E { A } @interface N {}"),
    );
    let use_file = host.add_file(
        module,
        "Use.java".into(),
        Arc::from("import p.*; @interface Use { E e(); N n(); String s(); }"),
    );
    let report = host.snapshot().session().check_file(use_file);
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "annotation/invalid-element-type"),
        "{:?}",
        report.diagnostics
    );

    let missing = host.add_file(
        module,
        "Missing.java".into(),
        Arc::from("@interface Use { Missing value(); }"),
    );
    let report = host.snapshot().session().check_file(missing);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "semantic/unresolved-type")
    );
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() != "annotation/invalid-element-type"
                && d.severity != Severity::Error
                || d.code.as_str() == "semantic/unresolved-type"),
        "{:?}",
        report.diagnostics
    );
}

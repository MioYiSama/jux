//! Source annotation use restrictions.

mod common;
use common::{error, pass};

#[test]
fn constant_annotation_values() {
    pass(
        "enum E { OK } @interface A { E value() default E.OK; int[] counts() default {1,2}; } @A(counts=3) class C {}",
    );
    error(
        "@interface A { int[] value(); } @A(«new int[]{1}») class C {}",
        "type/nonconstant-annotation-value",
    );
    error(
        "@interface A { String value() default «get()»; }",
        "type/nonconstant-annotation-value",
    );
    error(
        "enum E { OK } @interface A { E value() default E.«MISSING»; }",
        "type/annotation-value",
    );
    error(
        "@interface A { int value() default «String.class»; }",
        "type/annotation-value",
    );
    error(
        "@interface A { Class<?> value() default «42»; }",
        "type/annotation-value",
    );
    error(
        "enum E { OK } @interface A { E value() default «0»; }",
        "type/annotation-value",
    );
    pass("@interface A { Class<?> value() default String.class; }");
    error(
        "@interface A {} @interface B { A value(); } @B(«@B») class C {}",
        "type/annotation-value",
    );
    error(
        "import java.lang.annotation.*; @Target({ElementType.TYPE,ElementType.«TYPE»}) @interface A {}",
        "annotation/duplicate-target",
    );
}

#[test]
fn static_member_scoping_type_annotations() {
    error(
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class Outer { static class Nested {} } class C { «@A» Outer.Nested value; }",
        "type/annotation-scoping",
    );
    pass(
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class Outer { class Nested {} } class C { @A Outer.Nested value; }",
    );
    pass(
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class Outer { static class Nested {} } class C { Outer.@A Nested value; }",
    );
    error(
        "package p; import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class T {} class C { «@A» p.T value; }",
        "type/annotation-scoping",
    );
    pass(
        "package p; import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class T {} class C { p.@A T value; }",
    );
    pass(
        "package p; import java.lang.annotation.*; @Target({ElementType.TYPE_USE, ElementType.FIELD}) @interface A {} class T {} class C { @A p.T value; }",
    );
    error(
        "package p; import java.lang.annotation.*; @Target(ElementType.FIELD) @interface A {} class T {} class C { p.«@A» T value; }",
        "type/annotation-target",
    );
}

#[test]
fn annotation_elements() {
    pass(
        "@interface A { int value(); int extra() default 0; } @A(1) class C {} @A(value=2, extra=3) class D {}",
    );
    pass("@interface A {} @interface Group { A[] value(); } @Group({@A, @A}) class C {}");
    error(
        "@interface A { int value(); } «@A» class C {}",
        "type/missing-annotation-element",
    );
    error(
        "@interface A { int value() default 0; } @A(«other»=1) class C {}",
        "type/unknown-annotation-element",
    );
    error(
        "@interface A { int value(); } @A(value=1, «value»=2) class C {}",
        "type/duplicate-annotation-element",
    );
    error("class A {} «@A» class C {}", "type/not-annotation");
    error(
        "@A(«ONE») enum E { ONE } @interface A { E value(); }",
        "type/annotation-value",
    );
    pass("@A(E.ONE) enum E { ONE } @interface A { E value(); }");
    pass("enum E { ONE; @A(ONE) void f() {} } @interface A { E value(); }");
}

#[test]
fn one_annotated_package_declaration_per_module() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let first = host.add_file(
        module,
        "one/package-info.java".into(),
        Arc::from("@Deprecated package p;"),
    );
    let second = host.add_file(
        module,
        "two/package-info.java".into(),
        Arc::from("@Deprecated package p;"),
    );
    let snapshot = host.snapshot();
    for (file, duplicate) in [(first, false), (second, true)] {
        let report = snapshot.session().check_file(file);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "type/duplicate-package-annotation"),
            duplicate
        );
    }
}

#[test]
fn annotation_target_contexts() {
    pass("@interface A {} class C { <T> @A String f(T t){ return null; } }");
    pass(
        "import java.lang.annotation.*; @Target(ElementType.FIELD) @interface A {} class C { @A int x; }",
    );
    error(
        "import java.lang.annotation.*; @Target(ElementType.METHOD) @interface A {} class C { «@A» int x; }",
        "type/annotation-target",
    );
    pass(
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class C { java.util.List<@A String> x; }",
    );
    error(
        "import java.lang.annotation.*; @Target(ElementType.FIELD) @interface A {} class C { java.util.List<«@A» String> x; }",
        "type/annotation-target",
    );
    error(
        "@interface A {} class C { java.util.List<«@A» String> x; }",
        "type/annotation-target",
    );
    pass(
        "import java.lang.annotation.*; @Target(ElementType.TYPE_PARAMETER) @interface A {} class C<@A T> {}",
    );
}

#[test]
fn repetition_and_containers() {
    error(
        "@interface A {} @A «@A» class C {}",
        "type/repeated-annotation",
    );
    pass(
        "import java.lang.annotation.*; @Repeatable(As.class) @interface A {} @interface As { A[] value(); } @A @A class C {}",
    );
    error(
        "import java.lang.annotation.*; @Repeatable(As.class) @interface A {} @interface As { A[] value(); } @A @A «@As({})» class C {}",
        "type/repeated-annotation-container",
    );
    error(
        "import java.lang.annotation.*; @Repeatable(As.class) @interface A {} @Target(ElementType.METHOD) @interface As { A[] value(); } class C { @A «@A» int x; }",
        "type/annotation-target",
    );
}

#[test]
fn nested_annotation_interface_resolution() {
    error(
        "class C { @interface A { int value(); } «@A» class D {} }",
        "type/missing-annotation-element",
    );
    pass("class C { @interface A { int value(); } @A(1) class D {} }");
}

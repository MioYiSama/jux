//! Annotation values check literal ranges, widening and enum constants.

mod common;
use common::{error, pass};

#[test]
fn numeric_literals_follow_narrowing_and_widening_rules() {
    pass(
        "@interface A { byte b(); short s(); int i(); long l(); float f(); double d(); char c(); } @A(b=-128, s=-32768, i=-2147483648, l=1, f=1, d=1.5f, c=65) class C {}",
    );
    pass("@interface A { byte b(); } @A(b=127) class C {}");
    error(
        "@interface A { byte value(); } @A(«128») class C {}",
        "type/annotation-value",
    );
    error(
        "@interface A { byte value(); } @A(«-129») class C {}",
        "type/annotation-value",
    );
    error(
        "@interface A { short value(); } @A(«40000») class C {}",
        "type/annotation-value",
    );
    error(
        "@interface A { char value(); } @A(«-1») class C {}",
        "type/annotation-value",
    );
    error(
        "@interface A { int value(); } @A(«1L») class C {}",
        "type/annotation-value",
    );
    error(
        "@interface A { float value(); } @A(«1.0») class C {}",
        "type/annotation-value",
    );
}

#[test]
fn string_and_enum_constant_values_are_accepted() {
    pass("enum E { ONE } @interface A { String s(); E e(); } @A(s=\"ok\", e=E.ONE) class C {}");
    error(
        "enum E { ONE } enum F { ONE } @interface A { E value(); } @A(«F.ONE») class C {}",
        "type/annotation-value",
    );
}

#[test]
fn invalid_literal_annotation_value_flags_once() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    for (source, expected) in [
        (
            "@interface A { int value(); } @A(\"wrong\") class C {}",
            1_usize,
        ),
        ("@interface A { byte value(); } @A(300) class C {}", 1_usize),
    ] {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        let count = report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/annotation-value")
            .count();
        assert_eq!(count, expected, "{source}: {:?}", report.diagnostics);
    }
}

#[test]
fn char_octal_escapes_use_their_java_values() {
    pass("@interface A { char c(); byte b(); } @A(c='\\377', b='\\177') class C {}");
    pass("@interface A { byte b(); } @A(b='\\177') class C {}");
    pass("@interface A { byte b(); } @A(b='\\7') class C {}");
    error(
        "@interface A { byte value(); } @A(«'\\377'») class C {}",
        "type/annotation-value",
    );
}

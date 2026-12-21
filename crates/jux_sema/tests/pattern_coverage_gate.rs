//! Switch dominance, exhaustiveness and target types.

mod common;
use common::{error, pass};

#[test]
fn enum_and_enhanced_statement_coverage() {
    pass(
        "enum E { A, B } class Example { int f(E e) { return switch(e) { case A -> 1; case B -> 2; }; } }",
    );
    pass(
        "enum E { A, B } class Example { int f(E e) { return switch(e) { case E.A -> 1; case E.B -> 2; }; } }",
    );
    error(
        "enum E { A, B } class Example { int f(E e) { return switch(e) { case A -> 1; case «E.A» -> 2; default -> 3; }; } }",
        "type/dominated-pattern",
    );
    error(
        "enum E { A, B } class Example { int f(E e) { return «switch(e) { case A -> 1; }»; } }",
        "type/non-exhaustive-switch",
    );
    error(
        "sealed interface S permits A, B {} final class A implements S {} final class B implements S {} class Example { void f(S s) { «switch(s) { case A a -> {} }» } }",
        "type/non-exhaustive-switch",
    );
}

#[test]
fn nested_records_and_guards() {
    pass(
        "sealed interface S permits A, B {} record A(int x) implements S {} record B(int x) implements S {} record Box(S item) {} class Example { int f(Box b) { return switch(b) { case Box(A(int x)) -> x; case Box(B(int x)) -> x; }; } }",
    );
    error(
        "sealed interface S permits A, B {} record A(int x) implements S {} record B(int x) implements S {} record Box(S item) {} class Example { int f(Box b) { return «switch(b) { case Box(A(int x)) -> x; }»; } }",
        "type/non-exhaustive-switch",
    );
    pass(
        "class Example { int f(Object o) { return switch(o) { case String s when s.length() > 0 -> 1; case String s -> 2; default -> 3; }; } }",
    );
    error(
        "class Example { int f(Object o) { return switch(o) { case Object o1 -> 1; case «String s» -> 2; }; } }",
        "type/dominated-pattern",
    );
}

#[test]
fn pattern_binding_conflicts() {
    pass(
        "class Example { boolean f(Object a, Object b) { return a instanceof String s && b instanceof Integer n; } }",
    );
    pass(
        "class Example { void f(Object a) { if (a instanceof String s) {} if (a instanceof Integer s) {} } }",
    );
    error(
        "class Example { boolean f(Object a, Object b) { return a instanceof String s && b instanceof Integer «s»; } }",
        "semantic/pattern-binding-conflict",
    );
    error(
        "class Example { boolean f(Object a, Object b) { return a instanceof String s || b instanceof Integer «s»; } }",
        "semantic/pattern-binding-conflict",
    );
    error(
        "class Example { void f(Object a) { int s = 0; if (a instanceof String «s») {} } }",
        "semantic/pattern-variable-redeclared",
    );
}

#[test]
fn pattern_variable_flow_scope() {
    pass(
        "class Example { int f(Object o) { if (o instanceof String s && s.length() > 0) return s.length(); return 0; } }",
    );
    pass(
        "class Example { int f(Object o) { if (!(o instanceof String s)) return 0; return s.length(); } }",
    );
    error(
        "class Example { int f(Object o) { if (o instanceof String s || «s».length() > 0) return 1; return 0; } }",
        "semantic/pattern-variable-out-of-scope",
    );
    error(
        "class Example { int f(Object o) { if (o instanceof String s) return 1; else return «s».length(); } }",
        "semantic/pattern-variable-out-of-scope",
    );
    error(
        "class Example { int f(Object o) { return o instanceof String s ? 1 : «s».length(); } }",
        "semantic/pattern-variable-out-of-scope",
    );
}

#[test]
fn switch_label_flow_rules() {
    pass(
        "class Example { void f(Object o) { switch (o) { case String s: break; default: break; } } }",
    );
    error(
        "class Example { void f(Object o) { switch (o) { «case String s»: default: break; } } }",
        "semantic/fallthrough-from-pattern",
    );
    error(
        "class Example { void f(Object o) { switch (o) { case null: «case String s»: break; default: break; } } }",
        "semantic/fallthrough-to-pattern",
    );
    error(
        "class Example { int f(Object o) { return switch (o) { case Object x -> 1; «default» -> 2; }; } }",
        "type/default-with-total-pattern",
    );
}

#[test]
fn qualified_generic_member_patterns_cover_permitted_classes() {
    pass(
        "class Example { sealed interface J<T> permits A, X.S {} final class A implements J<Integer> {} class X<T> { final class S<U> implements J<T> {} } int f(J<Integer> j) { return switch (j) { case A a -> 1; case X<Integer>.S<Integer> s -> 2; }; } }",
    );
    error(
        "class Example { sealed interface J<T> permits A, X.S {} final class A implements J<Integer> {} class X<T> { final class S<U> implements J<T> {} } int f(J<Integer> j) { return «switch (j) { case A a -> 1; }»; } }",
        "type/non-exhaustive-switch",
    );
}

#[test]
fn yield_lambdas_and_unqualified_calls() {
    pass(
        "class Example { interface F { int get(); } F f(int n) { return switch (n) { default -> { int x = n; yield () -> x; } }; } }",
    );
    pass("class Example { void yield(int a, int b) {} void f() { this.yield(1, 2); } }");
    error(
        "class Example { static class Pair<A, B> {} static void yield(Pair<String, String> p, int i) {} static void f() { «yield»((Pair<String, String>) null, 2); } }",
        "semantic/unqualified-yield-invocation",
    );
    error(
        "class Example { void f() { «yield 1;» } }",
        "semantic/yield-outside-switch-expression",
    );
}

#[test]
fn unqualified_yield_remains_valid_before_java_14() {
    use jux_base::ReleaseTarget;
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let level = ReleaseTarget::try_new(13).expect("Java 13 release");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        source_level: level,
        release: level,
        ..CompilationView::default()
    });
    let file = host.add_file(
        module,
        "Example.java".into(),
        Arc::from("class Example { void yield(int a, int b) {} void f() { yield(1, 2); } }"),
    );
    let report = host.snapshot().session().check_file(file);
    assert!(report.parse.ok(), "{:?}", report.parse.errors());
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn primitive_switch_selector_requires_preview() {
    use jux_base::ReleaseTarget;
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "class Example { void f(boolean b, long l, float f, double d, int i) { switch(b) { case true: break; } switch(l) { case 0: break; } switch(f) { case 0: break; } switch(d) { case 0: break; } switch(i) { case 0: break; } } }";
    for (release, preview, expected) in [
        (17, false, 4),
        (21, false, 4),
        (22, true, 4),
        (23, true, 0),
        (25, false, 4),
        (25, true, 0),
    ] {
        let level = ReleaseTarget::try_new(release).expect("supported Java release");
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            source_level: level,
            release: level,
            compiler_options: if preview {
                vec!["--enable-preview".into()]
            } else {
                Vec::new()
            },
            ..CompilationView::default()
        });
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        assert!(report.parse.ok(), "{release}: {:?}", report.parse.errors());
        let count = report
            .diagnostics
            .iter()
            .filter(|d| {
                d.severity == Severity::Error && d.code.as_str() == "type/incompatible-switch-label"
            })
            .count();
        assert_eq!(
            count, expected,
            "release {release}, preview {preview}: {:?}",
            report.diagnostics
        );
    }
    pass("class Example { void f(int i) { switch(i) { case 0: break; } } }");
    error(
        "class Example { void f(long n) { switch(n) { case «0»: break; } } }",
        "type/incompatible-switch-label",
    );
    error(
        "class Example { void f(long n) { switch(«n») { default: break; } } }",
        "type/unsupported-switch-selector",
    );
}

#[test]
fn switch_rules_and_scope() {
    pass(
        "class Example { int f(int i) { return switch (i) { case 0 -> { int x = 1; yield x; } default -> { int x = 2; yield x; } }; } }",
    );
    error(
        "class Example { int f(int i) { return switch (i) { case 0 -> «{}» default -> 1; }; } }",
        "semantic/switch-rule-completes",
    );
    error(
        "class Example { void f(int i) { switch (i) { case 0 -> {} «case 1: break;» } } }",
        "semantic/mixed-switch-label-styles",
    );
    error(
        "class Example { void f(int i) { switch (i) { case 0 -> { int x = 0; } default -> { «x» = 1; } } } }",
        "semantic/switch-local-out-of-scope",
    );
    error(
        "class Example { void f(int i) { switch (i) { case 0: class Local {} case 1: new «Local»(); } } }",
        "semantic/switch-local-class-out-of-scope",
    );
    error(
        "class Example { void f() { switch («missing») { default -> {} } } }",
        "type/unresolved-switch-selector",
    );
    error(
        "class Example { void f(Object o) { switch (o) { case «1»: break; default: break; } } }",
        "type/incompatible-switch-label",
    );
    error(
        "enum E { A } class Example { void f(Object o) { switch (o) { case E.A, «String _» -> {} default -> {} } } }",
        "semantic/mixed-case-elements",
    );
    error(
        "class Example { boolean f(Object o) { return o instanceof «var»(int x); } }",
        "semantic/var-record-pattern-type",
    );
}

#[test]
fn incompatible_pattern_conversions() {
    pass("class Example { boolean f(Object o) { return o instanceof String s; } }");
    pass("class Example { boolean f(Object o) { return o instanceof java.util.List<?> s; } }");
    error(
        "class Example { boolean f(String[] a) { return «a» instanceof String s; } }",
        "type/incompatible-pattern",
    );
    error(
        "class Example { boolean f(Object o) { return «o» instanceof java.util.List<String> s; } }",
        "type/unchecked-pattern",
    );
}

#[test]
fn guard_and_capture_effective_finality() {
    pass(
        "class Example { int f(Object o, int n) { return switch (o) { case Integer i when i == n -> 1; default -> 0; }; } }",
    );
    error(
        "class Example { int f(Object o, int n) { int r = switch (o) { case Integer i when i == «n» -> 1; default -> 0; }; n = 1; return r; } }",
        "semantic/non-final-guard-variable",
    );
    error(
        "class Example { int f(Object o) { int n = 0; return switch (o) { case Integer i when «n»++ == 0 -> 1; default -> 0; }; } }",
        "semantic/non-final-guard-variable",
    );
    error(
        "class Example { void f(Object o) { if (o instanceof String s) { s = \"x\"; Runnable r = () -> System.out.println(«s»); } } }",
        "semantic/non-final-pattern-capture",
    );
}

#[test]
fn string_switch_constants() {
    pass(
        "class Example { void f(String s) { final String x = \"ab\"; switch (s) { case x: break; case \"other\": break; } } }",
    );
    error(
        "class Example { void f(String s) { switch (s) { case \"ab\": break; case «\"a\" + \"b\"»: break; } } }",
        "type/dominated-pattern",
    );
    error(
        "class Example { void f(String s) { final String x = \"a\" + \"b\"; switch (s) { case \"ab\": break; case «x»: break; } } }",
        "type/dominated-pattern",
    );
    error(
        "class Example { void f(String s) { String x = \"a\"; switch (s) { case «x»: break; } } }",
        "type/nonconstant-switch-label",
    );
    error(
        "class Example { void f(String s) { switch (s) { case «42»: break; } } }",
        "type/incompatible-switch-label",
    );
}

#[test]
fn pattern_and_switch_expression_restrictions() {
    pass(
        "record Box(Object x) {} class Example { int f(Box b) { return switch (b) { case Box(var x) -> 1; }; } }",
    );
    error(
        "class Example { boolean f(Object o) { return o instanceof «var» x; } }",
        "semantic/var-pattern-type",
    );
    error(
        "class Example { int f(int x) { return switch (x) { default -> { «return 1;» } }; } }",
        "semantic/return-from-switch-expression",
    );
    error(
        "class Example { int f(Object o) { return switch (o) { case String s when «false» -> 1; default -> 0; }; } }",
        "semantic/false-pattern-guard",
    );
}

#[test]
fn invalid_record_and_type_only_patterns() {
    error(
        "class C {} class Example { boolean f(Object o) { return o instanceof «C»(int n); } }",
        "type/non-record-pattern",
    );
    error(
        "record R(int n) {} class Example { boolean f(Object o) { return o instanceof «R»(); } }",
        "type/record-pattern-arity",
    );
    error(
        "class C {} class Example { void f(Object o) { switch(o) { case «C»: break; default: break; } } }",
        "semantic/pattern-expected",
    );
    error(
        "class Example { void f(Object o) { switch(o) { case «String»: break; default: break; } } }",
        "semantic/pattern-expected",
    );
    pass(
        "record R(int n) {} class Example { boolean f(Object o) { return o instanceof R(int n); } }",
    );
    pass("enum E { String } class Example { void f(E e) { switch(e) { case String: break; } } }");
    pass(
        "class Example { static final int String = 1; void f(int n) { switch(n) { case String: break; } } }",
    );
}

#[test]
fn expression_qualified_case_constant_is_not_constant() {
    error(
        "class C { static final int X = 1; } class Example { void f(int n, C c) { switch(n) { case «c.X»: break; } } }",
        "type/nonconstant-switch-label",
    );
    pass(
        "class C { static final int X = 1; } class Example { void f(int n) { switch(n) { case C.X: break; } } }",
    );
}

#[test]
fn pattern_features_follow_source_and_preview() {
    use jux_base::ReleaseTarget;
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "class Example { boolean f(Object o) { return o instanceof int n; } boolean h(Object o) { return o instanceof int; } boolean i(String s) { return s instanceof int; } boolean j(Object x) { return x instanceof byte; } void g(String s) { switch(s) { case null: break; default: break; } } }";
    for (release, preview, primitive_error, null_error) in [
        (17, false, true, true),
        (17, true, true, false),
        (20, false, true, true),
        (21, false, true, false),
        (25, false, true, false),
        (25, true, false, false),
    ] {
        let level = ReleaseTarget::try_new(release).expect("supported Java release");
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            source_level: level,
            release: level,
            compiler_options: if preview {
                vec!["--enable-preview".into()]
            } else {
                Vec::new()
            },
            ..CompilationView::default()
        });
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        let primitive_at = source.find("int n").expect("primitive pattern");
        let bare_at = source
            .find("o instanceof int;")
            .expect("primitive type test")
            + "o instanceof ".len();
        let string_bare_at = source
            .find("s instanceof int;")
            .expect("String primitive test")
            + "s instanceof ".len();
        let byte_at = source
            .find("x instanceof byte;")
            .expect("byte primitive test")
            + "x instanceof ".len();
        let null_at = source.find("null").expect("null label");
        for (at, expected) in [
            (primitive_at, primitive_error),
            (bare_at, primitive_error),
            (string_bare_at, primitive_error),
            (byte_at, primitive_error),
            (null_at, null_error),
        ] {
            let matching: Vec<_> = report
                .diagnostics
                .iter()
                .filter(|d| {
                    d.severity == Severity::Error
                        && d.primary_span.range.to_usize_range().start == at
                })
                .collect();
            assert_eq!(
                !matching.is_empty(),
                expected,
                "release {release}, preview {preview}: {:?}",
                report.diagnostics
            );
            if expected && at != null_at {
                let code = if release >= 23 {
                    "semantic/preview-disabled"
                } else {
                    "type/primitive-pattern"
                };
                assert!(
                    matching.iter().any(|d| d.code.as_str() == code),
                    "release {release}, preview {preview}: expected {code}, got {matching:?}"
                );
            }
        }
    }
}

#[test]
fn multiple_unbound_patterns_require_java_22() {
    use jux_base::ReleaseTarget;
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "record A() {} record B() {} class Example { void f(Object x) { switch(x) { case A(), B() -> {} default -> {} } } }";
    for release in [21, 22] {
        let level = ReleaseTarget::try_new(release).expect("supported Java release");
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            source_level: level,
            release: level,
            ..CompilationView::default()
        });
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        let at = source.find("B() ->").expect("second pattern");
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error
                    && d.code.as_str() == "semantic/unsupported-feature"
                    && d.primary_span.range.to_usize_range().start == at),
            release == 21,
            "{:?}",
            report.diagnostics
        );
    }
}

#[test]
fn preview_primitive_patterns_cover_exact_conversions() {
    use jux_base::ReleaseTarget;
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "class Example { int a(Byte x) { return switch(x) { case short s -> 1; }; } int b(int x) { return switch(x) { case Integer i -> 1; case byte b -> 2; }; } int d(Float x) { return switch(x) { case double d -> 1; default -> 2; }; } int c(int x) { return switch(x) { case float f -> 1; }; } }";
    let level = ReleaseTarget::try_new(25).expect("supported Java release");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        source_level: level,
        release: level,
        compiler_options: vec!["--enable-preview".into()],
        ..CompilationView::default()
    });
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| {
            d.severity == Severity::Error && d.code.as_str() == "type/non-exhaustive-switch"
        })
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(
        errors[0].primary_span.range.to_usize_range().start,
        source.rfind("switch(x)").expect("last switch")
    );
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() != "type/default-with-total-pattern"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn legacy_false_pattern_guard_is_allowed() {
    use jux_base::ReleaseTarget;
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "class Example { void f(Object x) { switch(x) { case (String s && false) -> {} default -> {} } } String g(Object x) { if (x instanceof (CharSequence cs && cs instanceof String s)) return s; return null; } }";
    let level = ReleaseTarget::try_new(17).expect("supported Java release");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        source_level: level,
        release: level,
        compiler_options: vec!["--enable-preview".into()],
        ..CompilationView::default()
    });
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(report.parse.ok(), "{:?}", report.parse.errors());
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn unknown_reference_selector_still_requires_coverage() {
    error(
        "import missing.Base; class Example { void f(Base x) { «switch(x) { case String s -> {} }» } }",
        "type/non-exhaustive-switch",
    );
    pass("class Example { void f(Object x) { switch(x) { case String s -> {} default -> {} } } }");
}

#[test]
fn missing_permitted_subtypes_do_not_prove_exhaustiveness() {
    error(
        "sealed interface S permits A, Missing {} final class A implements S {} class Example { void f(S x) { «switch(x) { case A a -> {} }» } }",
        "type/non-exhaustive-switch",
    );
}

#[test]
fn null_unnamed_and_switch_result() {
    pass(
        "record Pair(int x, int y) {} class Example { int f(Pair p) { return switch(p) { case null, default -> 0; }; } int g(Pair p) { return switch(p) { case Pair(int _, int _) -> 1; }; } }",
    );
    error(
        "class Example { boolean f(int n) { return «switch(n) { default -> 1; }»; } }",
        "type/incompatible-assignment",
    );
    pass(
        "@NullMarked class Example { int f(@Nullable String s) { return switch(s) { case null -> 0; case String text -> text.length(); }; } }",
    );
}

//! Compiler lint categories and warnings-as-errors through the semantic API.

use std::sync::Arc;

use jux_base::ReleaseTarget;
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};

fn diagnostics(source: &str, options: &[&str]) -> Vec<(String, Severity)> {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: options.iter().map(|option| (*option).to_owned()).collect(),
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    host.snapshot()
        .session()
        .check_file(file)
        .diagnostics
        .into_iter()
        .map(|diagnostic| (diagnostic.code.as_str().to_owned(), diagnostic.severity))
        .collect()
}

#[test]
fn serial_warning_respects_selection_and_werror() {
    let source = "class Example implements java.io.Serializable {}";
    assert!(
        !diagnostics(source, &[])
            .iter()
            .any(|(code, _)| code == "lint/serial")
    );
    assert!(
        diagnostics(source, &["-Xlint:serial"])
            .iter()
            .any(|(code, severity)| code == "lint/serial" && *severity == Severity::Warning)
    );
    assert!(
        diagnostics(source, &["-Xlint:serial", "-Werror"])
            .iter()
            .any(|(code, severity)| code == "lint/serial" && *severity == Severity::Error)
    );
    let with_uid = "class Example implements java.io.Serializable { private static final long serialVersionUID = 1L; }";
    assert!(
        !diagnostics(with_uid, &["-Xlint:serial"])
            .iter()
            .any(|(code, _)| code == "lint/serial")
    );
}

#[test]
fn deprecated_documentation_requires_annotation() {
    let source = "/** @deprecated */ class Old {}";
    assert!(
        diagnostics(source, &["-Xlint:dep-ann", "-Werror"])
            .iter()
            .any(|(code, severity)| code == "lint/dep-ann" && *severity == Severity::Error)
    );
    let annotated = "/** @deprecated */ @Deprecated class Old {}";
    assert!(
        !diagnostics(annotated, &["-Xlint:dep-ann"])
            .iter()
            .any(|(code, _)| code == "lint/dep-ann")
    );
}

#[test]
fn fallthrough_requires_a_completing_case() {
    let source = "class Example { void f(int x) { switch (x) { case 0: x++; case 1: break; default: x++; } } }";
    assert_eq!(
        diagnostics(source, &["-Xlint:fallthrough"])
            .iter()
            .filter(|(code, _)| code == "lint/fallthrough")
            .count(),
        1
    );
}

#[test]
fn potential_lambda_requires_finder_option() {
    let source = "class Example { interface Action { void run(); } void f() { Action a = new Action() { public void run() {} }; } }";
    assert!(
        !diagnostics(source, &[])
            .iter()
            .any(|(code, _)| code == "lint/potential-lambda")
    );
    assert!(diagnostics(source, &["-XDfind=lambda", "-Werror"]).iter().any(|(code, severity)| code == "lint/potential-lambda" && *severity == Severity::Error));
}

#[test]
fn enclosing_suppression_applies_to_detached_bodies() {
    let source =
        r#"@SuppressWarnings("cast") class Example { String f() { return (String) "x"; } }"#;
    assert!(
        !diagnostics(source, &["-Xlint:cast", "-Werror"])
            .iter()
            .any(|(code, _)| code == "lint/cast")
    );
}

#[test]
fn suppression_can_reference_a_constant() {
    let source = r#"@SuppressWarnings(KIND) class Example { static final String KIND = (String) "cast"; String f() { return (String) "x"; } }"#;
    assert!(
        !diagnostics(source, &["-Xlint:cast", "-Werror"])
            .iter()
            .any(|(code, _)| code == "lint/cast")
    );
}

#[test]
fn finder_preserves_inherited_member_type_scope() {
    let source = "class Example { interface Factory { class Product {} Product get(); } void f() { Factory f = new Factory() { public Product get() { return new Product() {}; } }; } }";
    assert!(
        !diagnostics(source, &["-XDfind=lambda", "-Werror"])
            .iter()
            .any(|(code, _)| code == "lint/potential-lambda")
    );
}

#[test]
fn compound_narrowing_respects_constant_range() {
    let source = "class Example { void f() { byte b = 0; b += 1; b += 1000; b += 1.0; } }";
    let warnings = diagnostics(source, &["-Xlint:lossy-conversions"]);
    assert_eq!(
        warnings
            .iter()
            .filter(|(code, _)| code == "lint/lossy-conversions")
            .count(),
        2
    );
}

#[test]
fn serializable_inner_class_accesses_outer_member() {
    let source = "class Example { class Outer { int value; class Inner implements java.io.Serializable { int f() { return value; } } } }";
    assert!(
        diagnostics(source, &["-XDwarnOnAccessToMembers", "-Werror"])
            .iter()
            .any(|(code, severity)| code == "lint/serializable-access"
                && *severity == Severity::Error)
    );
}

#[test]
fn deprecated_local_annotation_is_ineffective() {
    let source = "class Example { void f(@Deprecated int x) { @Deprecated int y = x; } }";
    assert!(
        diagnostics(source, &["-Xlint:deprecation", "-Werror"])
            .iter()
            .any(|(code, severity)| code == "lint/deprecated-ineffective"
                && *severity == Severity::Error)
    );
}

#[test]
fn rawtype_suppression_applies_to_parameters_and_locals() {
    let source = r#"class Box<T> {} class Example {
        @SuppressWarnings("rawtypes") Box field;
        void f(@SuppressWarnings("rawtypes") Box parameter) {
            @SuppressWarnings("rawtypes") Box local;
            Box unsuppressed;
        }
    }"#;
    assert_eq!(
        diagnostics(source, &["-Xlint:rawtypes"])
            .iter()
            .filter(|(code, _)| code == "lint/rawtypes")
            .count(),
        1
    );
}

#[test]
fn raw_casts_to_unbounded_wildcard_targets_do_not_warn() {
    let source = "class Box<T> {} class Example { void f(Box<?> x) {} void g(Box<? extends Object> x) {} void h(Box<String> x) { f((Box) x); g((Box) x); } }";
    assert!(
        !diagnostics(source, &["-Xlint:rawtypes", "-Werror"])
            .iter()
            .any(|(code, _)| code == "lint/rawtypes")
    );
}

#[test]
fn overload_warning_uses_host_compiler_declaration_order() {
    let source = "interface A { void run(int n); } interface B { void run(boolean b); } class Example { void choose(A a) {} void choose(B b) {} }";
    let expected: Vec<_> = source
        .match_indices("choose")
        .map(|(offset, _)| offset)
        .collect();
    for (release, expected_index) in [(ReleaseTarget::JAVA_17, 0), (ReleaseTarget::JAVA_21, 1)] {
        let mut host = AnalysisHost::default();
        let view = CompilationView {
            host_release: Some(release),
            compiler_options: vec!["-Xlint:overloads".into()],
            ..CompilationView::default()
        };
        let module = host.add_module(view);
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        let diagnostic = report
            .diagnostics
            .iter()
            .find(|d| d.code.as_str() == "lint/overloads")
            .expect("ambiguous functional overloads must be diagnosed");
        assert_eq!(
            diagnostic.primary_span.range.to_usize_range().start,
            expected[expected_index]
        );
    }
}

#[test]
fn finally_warning_requires_abrupt_completion() {
    let source = "class Example { void f(boolean b) { try {} finally { if (b) return; } } void g() { try {} finally { return; } } }";
    assert_eq!(
        diagnostics(source, &["-Xlint:finally"])
            .iter()
            .filter(|(code, _)| code == "lint/finally")
            .count(),
        1
    );
    assert!(
        !diagnostics(source, &[])
            .iter()
            .any(|(code, _)| code == "lint/finally")
    );
}

#[test]
fn throwable_subclasses_are_serializable() {
    let source = "class Base extends Exception {} class Child extends Base {} class Plain {}";
    assert_eq!(
        diagnostics(source, &["-Xlint:serial"])
            .iter()
            .filter(|(code, _)| code == "lint/serial")
            .count(),
        2
    );
}

#[test]
fn documented_deprecated_method_warns_at_use() {
    let unrelated = "class Old { /** @deprecatedNOT!\n * @deprecated*\n * @deprecated-my-foot\n * @deprecatedly\n */ void f() {} } class Example { void g(Old old) { old.f(); } }";
    assert!(
        !diagnostics(unrelated, &["-Xlint:deprecation", "-Werror"])
            .iter()
            .any(|(code, _)| matches!(code.as_str(), "lint/dep-ann" | "lint/deprecation"))
    );
    let source = "class Old { /** @deprecated */ void f() {} } class Example { void g(Old old) { old.f(); } }";
    assert!(
        diagnostics(source, &["-Xlint:deprecation"])
            .iter()
            .any(|(code, _)| code == "lint/deprecation")
    );
    assert!(
        !diagnostics(source, &["-Xlint:-deprecation"])
            .iter()
            .any(|(code, _)| code == "lint/deprecation")
    );
}

#[test]
fn static_member_access_through_value_warns() {
    let source = "class Example { static int n; static int f() { return 0; } void g(Example e) { int a = Example.n; int b = e.n; int c = e.f(); } }";
    assert_eq!(
        diagnostics(source, &["-Xlint:static"])
            .iter()
            .filter(|(code, _)| code == "lint/static")
            .count(),
        2
    );
    assert!(
        !diagnostics(source, &["-Xlint:all,-static"])
            .iter()
            .any(|(code, _)| code == "lint/static")
    );
    let anonymous = "class Example { void f() { var value = new Object() { static void run() {} }; value.run(); } }";
    assert_eq!(
        diagnostics(anonymous, &["-Xlint:static"])
            .iter()
            .filter(|(code, _)| code == "lint/static")
            .count(),
        1
    );
}

#[test]
fn restricted_method_calls_and_references_respect_suppression() {
    let source = r#"class Api { @jdk.internal.javac.Restricted void danger() {} void safe() {} } class Example { void f(Api a) { a.danger(); a.safe(); Runnable r = a::danger; } @SuppressWarnings("restricted") void g(Api a) { a.danger(); } }"#;
    assert_eq!(
        diagnostics(source, &["-Xlint:restricted"])
            .iter()
            .filter(|(code, _)| code == "lint/restricted")
            .count(),
        2
    );
    assert!(
        !diagnostics(source, &["-Xlint:-restricted"])
            .iter()
            .any(|(code, _)| code == "lint/restricted")
    );
}

#[test]
fn value_based_monitor_warning_respects_suppression() {
    let source = r#"class Example { Integer value; String text; void f() { synchronized (value) {} synchronized (text) {} } @SuppressWarnings("synchronization") void g() { synchronized (value) {} } }"#;
    assert_eq!(
        diagnostics(source, &["-Xlint:synchronization"])
            .iter()
            .filter(|(code, _)| code == "lint/synchronization")
            .count(),
        1
    );
    assert!(
        !diagnostics(source, &["-Xlint:-synchronization"])
            .iter()
            .any(|(code, _)| code == "lint/synchronization")
    );
}

#[test]
fn auxiliary_type_warning_requires_a_different_source_file() {
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: vec!["-Xlint:auxiliaryclass".into()],
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    host.add_file(
        module,
        "Other.java".into(),
        Arc::from("class Helper {} class Other { Helper h; }"),
    );
    let file = host.add_file(
        module,
        "Example.java".into(),
        Arc::from("class Example { Helper h; Other o; }"),
    );
    let report = host.snapshot().session().check_file(file);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "lint/auxiliaryclass")
            .count(),
        1
    );
}

#[test]
fn source_option_warning_respects_lint_selection() {
    for (flags, expected) in [
        (&["-source", "8", "-Werror"][..], true),
        (&["-source", "8", "-Werror", "-Xlint:-options"][..], false),
        (&["--release", "8", "-Werror"][..], false),
    ] {
        let mut host = AnalysisHost::default();
        let view = CompilationView {
            source_level: ReleaseTarget::JAVA_8,
            host_release: Some(ReleaseTarget::JAVA_25),
            compiler_options: flags.iter().map(|flag| (*flag).to_owned()).collect(),
            ..CompilationView::default()
        };
        let module = host.add_module(view);
        let file = host.add_file(module, "Example.java".into(), Arc::from("class Example {}"));
        let report = host.snapshot().session().check_file(file);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "lint/options" && d.severity == Severity::Error),
            expected
        );
    }
}

#[test]
fn raw_generic_declaration_is_reported() {
    let source = "class Box<T> {} class Example { Box value; Box<String> typed; }";
    assert_eq!(
        diagnostics(source, &["-Xlint:rawtypes"])
            .iter()
            .filter(|(code, _)| code == "lint/rawtypes")
            .count(),
        1
    );
}

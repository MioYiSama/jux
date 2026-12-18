//! Declaration and initializer legality across nested scopes.

mod common;
use common::{error, pass};

#[test]
fn illegal_modifiers_and_local_types() {
    error(
        "«synchronized» class Example {}",
        "semantic/invalid-type-modifier",
    );
    error(
        "interface Example { «private» class Nested {} }",
        "semantic/invalid-type-modifier",
    );
    error(
        "class Example { private «protected» void m() {} }",
        "semantic/conflicting-access-modifiers",
    );
    error(
        "class Example { void m() { @interface «A» {} } }",
        "semantic/local-annotation",
    );
    error(
        "class Example { class «Example» {} }",
        "semantic/duplicate-type",
    );
    error(
        "class Example { void m() { class A {} { class «A» {} } } }",
        "semantic/duplicate-type",
    );
    pass("class Example { void m() { class A {} class B { void n() { class A {} } } } }");
}

#[test]
fn constructor_interface_fields_and_lambda_styles() {
    error(
        "class Example { «strictfp» Example() {} }",
        "semantic/invalid-constructor-modifier",
    );
    error(
        "interface Example { int a = 1, «b»; }",
        "semantic/interface-field-initializer",
    );
    error(
        "class Example { Object f = («x», var y) -> x; }",
        "semantic/mixed-lambda-parameters",
    );
    error(
        "class Example { Object f = (var x«[]») -> x; }",
        "semantic/invalid-var-array",
    );
    pass("interface Example { int a = 1, b = 2; }");
}

#[test]
fn var_is_restricted_only_in_type_names() {
    error("class «var» {}", "semantic/restricted-type-name");
    error("class Example<«var»> {}", "semantic/restricted-type-name");
    pass("class Example { int var; void var() { var x = 1; } }");
}

#[test]
fn legacy_var_is_a_type_name_in_declarators_and_lambdas() {
    use jux_base::ReleaseTarget;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let level = ReleaseTarget::try_new(9).expect("Java 9");
    let module = host.add_module(CompilationView {
        release: level,
        source_level: level,
        ..CompilationView::default()
    });
    let source = "class Example<var>{ class var{} interface F<T>{void m(T x);} void f(Object x) { var a[] = null; F<var> y=(var v)->{}; boolean b=x instanceof var; } }";
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    assert!(
        report.parse.ok() && report.diagnostics.is_empty(),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn inner_static_declarations_depend_on_source_level() {
    use jux_base::ReleaseTarget;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "class Example { static class Constants { static int value = 1; static final int GOOD = 2; } class Inner { static int x; static final int y = Constants.value * 5; static final int z = Constants.GOOD * 5; static final int c = Integer.parseInt(\"1\"); static void f() {} interface I {} enum E {} } void f() { interface L {} enum M {} } Object x = new Object() { static int f; }; }";
    for (version, expected) in [(15, 9), (16, 0)] {
        let level = ReleaseTarget::try_new(version).expect("supported release");
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            source_level: level,
            release: level,
            ..CompilationView::default()
        });
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        assert!(report.parse.ok(), "{:?}", report.parse.errors());
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|d| d.code.as_str() == "semantic/inner-static-declaration")
                .count(),
            expected,
            "Java {version}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn binary_names_and_fields() {
    error(
        "class Example { class A$B {} class A { class «B» {} } }",
        "semantic/duplicate-binary-name",
    );
    error(
        "class Example { int x; int «x»; }",
        "semantic/duplicate-field",
    );
    error(
        "class Example { void m() { int x; int «x»; } }",
        "semantic/duplicate-local",
    );
    error(
        "class Example { int x = «x»; }",
        "semantic/illegal-self-reference",
    );
    error(
        "class Example { static int x = «y»; static int y = 1; }",
        "semantic/illegal-forward-reference",
    );
    pass("class Example { int x = this.y; int y = 1; void m() { int x = y; } }");
    pass("class Example { Runnable r = () -> { int y = 1; System.out.println(y); }; int y = 1; }");
}

#[test]
fn parenthesized_forward_assignments() {
    pass("class Example { static { int a = ((x)) = 3; } static int x; }");
    error(
        "class Example { static { int a = ((«x»)) + 1; } static int x; }",
        "semantic/illegal-forward-reference",
    );
    error(
        "class Example { static { ((«x»)) += 1; } static int x; }",
        "semantic/illegal-forward-reference",
    );
}

#[test]
fn parameter_and_label_scopes() {
    error(
        "class Example { void f(float x, int «x») {} }",
        "semantic/duplicate-parameter",
    );
    pass("class Example { void f() { label: {} label: {} } }");
    pass("class Example { void f() { label: { Runnable r = () -> { label: {} }; } } }");
}

#[test]
fn receivers_and_captured_fields() {
    error(
        "class Example { void f(«Example a.b») {} }",
        "semantic/invalid-receiver",
    );
    error(
        "class Example { static void f(«Example this») {} }",
        "semantic/invalid-receiver",
    );
    error(
        "class Example { void f(int p) { class L { int «val$p» = p; } } }",
        "semantic/synthetic-name-conflict",
    );
    pass("class Example { void f(Example this) {} }");
    pass(
        "class Example { void f(int p) { class L { Object val$p; int f() { return p; } } new L(); } }",
    );
    pass("class Example { void f(int p) { class L { int val$p; int f(int p) { return p; } } } }");
}

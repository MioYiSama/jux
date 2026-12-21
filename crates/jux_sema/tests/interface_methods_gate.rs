//! Interface method restrictions, overriding and abstract implementations.

mod common;
use common::{error, pass};
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};
use std::sync::Arc;

#[test]
fn specialization_can_supply_a_concrete_implementation_in_the_same_base() {
    pass(
        "abstract class Base<A>{ abstract void f(A x); void f(String x){} } class Derived extends Base<String>{}",
    );
    error(
        "abstract class Base<A>{ void f(String x){} abstract void f(A x); } class «Derived» extends Base<Integer>{}",
        "semantic/missing-abstract-implementation",
    );
}

#[test]
fn interface_method_modifiers_and_bodies() {
    pass("interface I { void a(); default void b() {} static void c() {} private void d() {} }");
    pass("abstract class A { abstract void a(); native void b(); }");
    error(
        "interface I { protected void «f»(); }",
        "semantic/method-modifier",
    );
    error(
        "interface I { private abstract void «f»(); }",
        "semantic/method-modifier",
    );
    error(
        "interface I { private void «f»(); }",
        "semantic/method-body",
    );
    error(
        "interface I { default void «f»(); }",
        "semantic/method-body",
    );
    error(
        "class C { default void «f»() {} }",
        "semantic/method-modifier",
    );
    error(
        "abstract class C { abstract void «f»() {} }",
        "semantic/method-body",
    );
}

#[test]
fn object_members_and_override_annotation() {
    pass(
        "interface I { boolean equals(Object o); int hashCode(); String toString(); default Object clone() { return null; } }",
    );
    pass(
        "class A { void f() {} } class B extends A { @Override void f() {} @Override public String toString() { return null; } }",
    );
    error(
        "interface I { default int «hashCode»() { return 1; } }",
        "semantic/interface-object-method",
    );
    error(
        "interface I { void «wait»(); }",
        "semantic/interface-object-method",
    );
    error(
        "interface I { String «toString»() throws Exception; }",
        "semantic/object-method-throws",
    );
    error(
        "class C { «@»Override void f() {} }",
        "semantic/invalid-override",
    );
    error(
        "class A { void f() {} } class B extends A { «@»Override static void g() {} }",
        "semantic/invalid-override",
    );
}

#[test]
fn concrete_classes_implement_abstract_members() {
    pass("interface I { void f(); } class C implements I { public void f() {} }");
    pass("interface I { default void f() {} } class C implements I {}");
    pass("interface I { void f(); } abstract class C implements I {}");
    pass(
        "interface ComparableX<T> { int compareTo(T x); } abstract class Base<T> implements ComparableX<T> { public int compareTo(T x) { return 0; } } class C extends Base {}",
    );
    pass(
        "interface I { void f(); } class A { public void f() {} } class C extends A implements I {}",
    );
    error(
        "interface I { void f(); } class «C» implements I {}",
        "semantic/missing-abstract-implementation",
    );
    error(
        "interface I { default void f() {} } interface J extends I { void f(); } class «C» implements J {}",
        "semantic/missing-abstract-implementation",
    );
    error(
        "interface I { void f(); } class «C» implements I { public void g() {} }",
        "semantic/missing-abstract-implementation",
    );
}

#[test]
fn functional_annotation_requires_one_abstract_signature() {
    pass("@FunctionalInterface interface I { void f(); boolean equals(Object x); }");
    pass("interface A { void f(); } @FunctionalInterface interface I extends A { void f(); }");
    error(
        "«@»FunctionalInterface class C {}",
        "semantic/invalid-functional-interface",
    );
    error(
        "«@»FunctionalInterface interface I { default void f() {} }",
        "semantic/invalid-functional-interface",
    );
    error(
        "«@»FunctionalInterface interface I { void f(); void g(); }",
        "semantic/invalid-functional-interface",
    );
    error(
        "«@»FunctionalInterface interface I { String toString(); }",
        "semantic/invalid-functional-interface",
    );
}

#[test]
fn interface_static_calls_and_function_targets() {
    pass("interface I { static void f() {} } class C { void m() { I.f(); } }");
    error(
        "interface I { static void f() {} } class C { void m() { I i = null; i.«f»(); } }",
        "semantic/static-interface-instance-call",
    );
    error(
        "interface I { default Object clone() { return null; } void f(); } class C { I x = «(»)->{}; }",
        "semantic/functional-object-access",
    );
    pass(
        "interface F<T> { void f(T x); } class C { F<String> x = new F<String>() { public void f(String x) {} }; }",
    );
    error(
        "interface F<T> { void f(T x); } class C { F<String> x = new F<String>() { public void «f»(String x) throws Exception {} }; }",
        "semantic/override-throws",
    );
}

#[test]
fn inherited_erasure_conflicts_point_at_each_implementing_method() {
    pass(
        "class List<T> {} interface A { int get(List<String> x); } interface B { int get(List<Integer> x); } interface C extends A, B { int get(List x); }",
    );
    pass(
        "class A<T> { T id(T x) { return x; } } interface I<T> { T id(T x); } class C extends A<String> implements I<String> { public String id(String x) { return x; } }",
    );
    error(
        "class A<T> { T id(T x) { return x; } } interface I<T> { T id(T x); } class C extends A<String> implements I<Integer> { public String «id»(String x) { return x; } public Integer id(Integer x) { return x; } }",
        "semantic/name-clash",
    );
    error(
        "class A<T> { T id(T x) { return x; } } interface I<T> { T id(T x); } class C extends A<String> implements I<Integer> { public String id(String x) { return x; } public Integer «id»(Integer x) { return x; } }",
        "semantic/name-clash",
    );
}

#[test]
fn hidden_abstract_methods_remain_obligations() {
    for (declaration, missing) in [
        ("abstract void f();", true),
        ("protected abstract void f();", false),
    ] {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        host.add_file(
            module,
            "one/Parent.java".into(),
            Arc::from(format!(
                "package one; public abstract class Parent {{ {declaration} }}"
            )),
        );
        let child = host.add_file(
            module,
            "two/Child.java".into(),
            Arc::from("package two; public class Child extends one.Parent { public void f() {} }"),
        );
        let report = host.snapshot().session().check_file(child);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "semantic/missing-abstract-implementation"),
            missing,
            "{declaration}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn abstract_overrides_can_bridge_package_access() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    host.add_file(
        module,
        "one/A.java".into(),
        Arc::from("package one; public abstract class A { abstract void f(); }"),
    );
    host.add_file(
        module,
        "one/B.java".into(),
        Arc::from(
            "package one; public abstract class B extends A { protected abstract void f(); }",
        ),
    );
    let child = host.add_file(
        module,
        "two/C.java".into(),
        Arc::from("package two; class C extends one.B { public void f() {} }"),
    );
    let report = host.snapshot().session().check_file(child);
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "semantic/missing-abstract-implementation"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn generic_method_return_override_requires_unchecked_conversion() {
    for (method, warning) in [
        ("public Object f() { return null; }", true),
        ("public <T> T f() { return null; }", false),
    ] {
        let source = format!("interface I {{ <T> T f(); }} class C implements I {{ {method} }}");
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            compiler_options: vec!["-Xlint:unchecked".into(), "-Werror".into()],
            ..CompilationView::default()
        });
        let offset = source.find(method).expect("method in source")
            + method.find("f()").expect("method name");
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "type/unchecked-override-return"
                    && d.severity == Severity::Error
                    && d.primary_span.range.to_usize_range() == (offset..offset + 1)),
            warning,
            "{method}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn inheritance_cannot_depend_on_a_member_of_the_same_type() {
    error(
        "interface «A» extends A.B { interface B {} }",
        "semantic/cyclic-inheritance",
    );
    error(
        "class B { interface K {} } class «A» extends B implements A.I { interface I extends K {} }",
        "semantic/cyclic-inheritance",
    );
    pass("class A { interface I {} } class B implements A.I {}");
    pass("class A { class B extends A {} }");
    pass("class Outer { class J {} class X { class S extends J { class J {} } } }");
}

#[test]
fn redundant_qualified_superinterfaces_are_rejected() {
    error(
        "interface I { default void f() {} } interface J extends I {} class C implements I,J { void x() { «I».super.f(); } }",
        "semantic/illegal-interface-super",
    );
}

#[test]
fn static_interface_calls_through_parameters_and_fields() {
    error(
        "interface I { static void f() {} } class C { void m(I i) { i.«f»(); } }",
        "semantic/static-interface-instance-call",
    );
    error(
        "interface I { static void f() {} } class C { I i; void m() { i.«f»(); } }",
        "semantic/static-interface-instance-call",
    );
    pass(
        "interface I { static void f() {} } class A { void f() {} } class C { I i; void m() { A i = new A(); i.f(); } }",
    );
    pass(
        "interface I { static void f() {} } class A { void f() {} } class C { I i; void m(A i) { i.f(); } }",
    );
}

//! Qualified names, lexical type identity and anonymous member access.

mod common;
use common::{error, pass};

#[test]
fn anonymous_class_supertype_restrictions() {
    error(
        "class C { static final class F {} Object x = new «F»() {}; }",
        "type/anonymous-final-class",
    );
    pass("class C { static class F {} Object x = new F() {}; }");
    error(
        "class C { interface I {} Object x = new «<String>» I() {}; }",
        "type/anonymous-interface-type-arguments",
    );
    error(
        "class C { interface I {} Object x = new I«(1)» {}; }",
        "type/anonymous-interface-arguments",
    );
    error(
        "class C { interface I {} void f(C c) { Object x = «c».new I() {}; } }",
        "type/qualified-interface-creation",
    );
    pass("class C { interface I {} Object x = new I() {}; }");
}

#[test]
fn anonymous_implementation_does_not_inherit_private_interface_methods() {
    error(
        "class C { interface I { private void f() {} } void g() { Runnable r = «(new I() {})::f»; } }",
        "type/unresolved-method-reference",
    );
    pass(
        "class C { interface I { private void f() {} } void g() { Runnable r = ((I) new I() {})::f; } }",
    );
    pass(
        "class C { interface I { default void f() {} } void g() { Runnable r = (new I() {})::f; } }",
    );
}

#[test]
fn lexical_type_identity_at_invocations() {
    error(
        "class C { static class String {} <T> void f(String s) {} void g() { «f(\"x\")»; } }",
        "type/no-applicable-overload",
    );
    pass("class C { <T> void f(String s) {} void g() { f(\"x\"); } }");
    error(
        "class C<T extends String> { <S,T extends S> void f(T x) { «g(x)»; } void g(T x) {} }",
        "type/no-applicable-overload",
    );
    pass("class C<T> { <S extends T> void f(S x) { g(x); } void g(T x) {} }");
}

#[test]
fn enclosing_generic_field_and_captured_member_return() {
    error(
        "class O<T> { private T value; void f() { new O<O>() { void g() { O x = «value»; } }; } }",
        "type/incompatible-assignment",
    );
    error(
        "class O<T> { private T value; class I extends O<O<T>> { O<T> x = «value»; } }",
        "type/incompatible-assignment",
    );
    error(
        "class O<T> { class I { T get() { return null; } } void f(O<?>.I i) { T x = «i.get()»; } }",
        "type/incompatible-assignment",
    );
    pass("class O<T> { class I { T get() { return null; } } void f(O<T>.I i) { T x = i.get(); } }");
}

#[test]
fn anonymous_inner_class_with_captured_enclosing_type() {
    error(
        "class O<T> { class I {} void f(O<?> x) { «x».new I() {}; } }",
        "type/non-denotable-enclosing-type",
    );
    pass("class O<T> { class I {} void f(O<?> x) { x.new I(); } }");
    pass("class O<T> { class I {} void f(O<String> x) { x.new I() {}; } }");
}

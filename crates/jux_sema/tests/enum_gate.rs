//! Enum declarations and initialization restrictions.

mod common;
use common::{error, pass};

#[test]
fn enum_modifiers_and_constructors() {
    error("«abstract» enum E { A }", "semantic/invalid-enum-modifier");
    error("«final» enum E { A }", "semantic/invalid-enum-modifier");
    error(
        "enum E { A; «public» E() {} }",
        "semantic/invalid-enum-constructor",
    );
    error(
        "enum E { A; «protected» E() {} }",
        "semantic/invalid-enum-constructor",
    );
    pass("enum E { A; private E() {} }");
}

#[test]
fn finalize_in_enum_and_constant_body() {
    error(
        "enum E { A; void «finalize»() {} }",
        "semantic/enum-finalize",
    );
    error(
        "enum E { A { void «finalize»() {} } }",
        "semantic/enum-finalize",
    );
    pass("enum E { A; void finalize(int value) {} }");
}

#[test]
fn abstract_enum_methods_require_concrete_constants() {
    error(
        "enum «E» { ; abstract void f(); }",
        "semantic/abstract-enum-constant",
    );
    error(
        "enum E { «A»; abstract void f(); }",
        "semantic/abstract-enum-constant",
    );
    error(
        "enum E { «A» { abstract void f(); } }",
        "semantic/abstract-enum-constant",
    );
    pass("enum E { A { void f() {} }, B { void f() {} }; abstract void f(); }");
}

#[test]
fn instance_initialization_cannot_reference_enum_statics() {
    error(
        "enum E { A; static int n = 1; int x = «n»; }",
        "semantic/enum-static-reference",
    );
    error(
        "enum E { A; static int n = 1; { int x = «n»; } }",
        "semantic/enum-static-reference",
    );
    error(
        "enum E { A; static int n = 1; E() { int x = E.«n»; } }",
        "semantic/enum-static-reference",
    );
    error(
        "enum E { A { E x = «A»; } }",
        "semantic/enum-static-reference",
    );
    error(
        "enum E { A; static final int n = make(); int x = «n»; static int make() { return 1; } }",
        "semantic/enum-static-reference",
    );
    pass("enum E { A; static final int n = 1; int x = n; }");
    pass("enum E { A(null), B(A); E(E other) {} }");
    pass("enum E { A { int n = 1; int x = n; }; static int n = 2; }");
    pass("enum E { A(1); static int n; E(int n) { int x = n; } }");
    pass(
        "enum E { A; static int n = 1; E(int n) {} E() { this(1); int x = n(); } static int n() { return n; } }",
    );
    pass("enum E { A; static int n = 1; int f() { return n; } }");
}

#[test]
fn enum_types_cannot_be_extended() {
    error(
        "class C extends «java.lang.Enum» {}",
        "semantic/extends-enum",
    );
    error(
        "enum E { A } class C extends «E» {}",
        "semantic/extends-enum",
    );
    error(
        "class Outer { enum E { A } class C extends «E» {} }",
        "semantic/extends-enum",
    );
    pass("class Outer { class E {} class C extends E {} }");
}

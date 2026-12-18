//! Instance references in static contexts and constructor prologues.

mod common;
use common::{error, pass};

#[test]
fn static_context_requires_an_instance() {
    error(
        "class C { int x; static int f() { return «x»; } }",
        "semantic/static-instance-reference",
    );
    error(
        "class C { void f() {} static void g() { «f»(); } }",
        "semantic/static-instance-reference",
    );
    error(
        "class C { static Object f() { return «this»; } }",
        "semantic/static-instance-reference",
    );
    pass("class C { int x; static int f(C c) { return c.x; } }");
    pass("class C { static int x; static int f() { return x; } }");
    pass("class C { int x; static int f(int x) { return x; } }");
    error(
        "class C { int x; int f() { return C.«x»; } }",
        "semantic/static-instance-reference",
    );
    pass("class C { static int x; int f() { return C.x; } }");
    pass("interface I { int x = 1; } class C { int f() { return I.x; } }");
}

#[test]
fn constructor_invocation_cannot_use_uninitialized_instance() {
    error(
        "class C { int x; C() { this(«x»); } C(int n) {} }",
        "semantic/early-instance-reference",
    );
    error(
        "class C { C() { this(«this»); } C(Object o) {} }",
        "semantic/early-instance-reference",
    );
    error(
        "class C { class Inner {} C() { this(«new» Inner()); } C(Object o) {} }",
        "semantic/early-instance-reference",
    );
    pass("class C { static int x; C() { this(x); } C(int n) {} }");
    pass("class C { static class Inner {} C() { this(new Inner()); } C(Object o) {} }");
    pass("class C { int x; C(int x) { this(); int y = x; } C() {} }");
    pass("class A { private int x; A(int n) {} class B extends A { B() { super(x); } } }");
    pass(
        "class A { A() {} A(Object o) {} void f() { class X extends A {} class Y extends A { Y() { super(new X() {}); } } } }",
    );
    error(
        "class C { class Inner {} C() { this(«Inner»::new); } C(java.util.function.Supplier<Inner> s) {} }",
        "semantic/early-instance-reference",
    );
    error(
        "class A { class B {} } class C extends A.B { C() { «this».super(); } }",
        "semantic/early-instance-reference",
    );
}

#[test]
fn qualified_this_needs_a_lexically_enclosing_class() {
    pass(
        "interface A { default void f() {} } interface B extends A { default void g() { A.super.f(); } }",
    );
    pass("interface A { default void f() {} } class C implements A { void g() { A.super.f(); } }");
    error(
        "class A {} class B { Object f() { return A.«this»; } }",
        "semantic/not-enclosing-class",
    );
    error(
        "class A {} class B { String f() { return A.«super».toString(); } }",
        "semantic/not-enclosing-class",
    );
    error(
        "class A { static class B { Object f() { return A.«this»; } } }",
        "semantic/static-instance-reference",
    );
    pass("class A { class B { Object f() { return A.this; } } }");
    pass(
        "class A { void f() { new Runnable() { public void run() { Object x = /* comment */ A.this; } }; } }",
    );
    error(
        "class A { class B { Object f() { return A.«super»; } } }",
        "semantic/standalone-qualified-super",
    );
    pass("class A { class B { String f() { return A.super.toString(); } } }");
}

#[test]
fn private_nested_types_are_not_accessible_outside_the_nest() {
    error(
        "class A { private static class B {} } class C extends A.«B» {}",
        "semantic/inaccessible-type",
    );
    error(
        "class A { private class B { int x; } B b; } class C { int f(A a) { return a.b.«x»; } }",
        "semantic/inaccessible-type",
    );
    pass("class A { private class B { int x; } B b; int f() { return b.x; } }");
}

#[test]
fn receiver_parameter_is_not_allowed_in_static_method() {
    error(
        "class C { static void f(C «this») {} }",
        "semantic/static-instance-reference",
    );
    pass("class C { void f(C this) {} }");
}

#[test]
fn local_class_in_constructor_prologue_cannot_capture_uninitialized_outer() {
    error(
        "class C { int x; C() { class L { int f() { return «x»; } } super(); } }",
        "semantic/early-instance-reference",
    );
    pass("class C { int x; C() { super(); class L { int f() { return x; } } } }");
}

#[test]
fn nested_creation_and_constructor_reference_require_instances() {
    error(
        "class C { class I {} static Object f() { return «I»::new; } }",
        "semantic/static-instance-reference",
    );
    error(
        "class C { static class I {} void f() { new C().new «I»(); } }",
        "semantic/qualified-static-creation",
    );
    error(
        "class C { class I {} static class «S» extends I { } }",
        "semantic/missing-enclosing-instance",
    );
    pass("class C { class I {} I f() { return this.new I(); } }");
}

#[test]
fn local_capture_is_not_available_in_an_inner_static_context() {
    error(
        "class C { void f(Object x) { class L { { x.toString(); } static { «new» L(); } } } }",
        "semantic/static-local-capture",
    );
    pass("class C { void f(Object x) { class L { { x.toString(); } } new L(); } }");
}

#[test]
fn interface_super_is_not_a_field_qualifier() {
    error(
        "class C { interface I { int x = 1; } class D implements I { int f() { return I.«super».x; } } }",
        "semantic/not-enclosing-class",
    );
    error(
        "class C { interface I { default int f() { return 1; } } static class D implements I { D() { this(I.«super»::f); } D(Object o) {} } }",
        "semantic/early-instance-reference",
    );
}

#[test]
fn type_variables_do_not_inherit_private_members() {
    error(
        "class C { static class A { private int x; } static class B<T extends A> { T t; int f() { return t.«x»; } } }",
        "semantic/inaccessible-member",
    );
    error(
        "class C { static class A { private static int x; } static class B<T extends A> { int f() { return T.«x»; } } }",
        "semantic/inaccessible-member",
    );
    error(
        "class C { static class A { private int x; } static class B extends A {} static class D<U extends B, T extends U> { T t; int f() { return t.«x»; } } }",
        "semantic/inaccessible-member",
    );
    error(
        "class C { <T extends Object & java.io.Serializable> Object f(T x) throws Exception { return x.«clone»(); } }",
        "semantic/inaccessible-member",
    );
    pass(
        "class C { static class A { public int x; } static class B<T extends A> { T t; int f() { return t.x; } } }",
    );
    pass("class C { static class A { private int x; } int f(A a) { return a.x; } }");
}

#[test]
fn nested_type_cannot_be_selected_from_a_value() {
    error(
        "class C { static class N { static int x; } void f() { «new C().N».x = 1; } }",
        "semantic/qualified-type-expression",
    );
}

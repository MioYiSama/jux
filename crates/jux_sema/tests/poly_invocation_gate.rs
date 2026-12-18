//! Lambda body compatibility and variable-arity invocation conversions.

mod common;
use common::{error, pass};

#[test]
fn lambda_statement_expressions_and_block_results() {
    pass(
        "class C { interface V { void run(); } interface I { int get(); } void v(V x) {} void i(I x) {} void test() { v(() -> { return; }); i(() -> { return 1; }); v(() -> { int x = 1; }); } }",
    );
    pass(
        "class C { interface V { void run(); } interface I { int get(); } void f(V x) {} void f(I x) {} void test() { f(() -> { return; }); f(() -> { return 1; }); f(() -> 42); } }",
    );
    error(
        "class C { interface V { void run(); } V v = () -> «-1»; }",
        "type/incompatible-lambda",
    );
    error(
        "class C { interface V { void run(); } V v = () -> «{ return 1; }»; }",
        "type/incompatible-lambda",
    );
}

#[test]
fn reference_overload_selection_precedes_result_conversion() {
    pass(
        "class C { interface F { String apply(String s); } static String m(String s) { return s; } static Object m(Object o) { return o; } F f = C::m; }",
    );
    error(
        "class C { interface F { String apply(String s); } static Integer m(String s) { return null; } static String m(Object o) { return null; } F f = «C::m»; }",
        "type/incompatible-method-reference",
    );
}

#[test]
fn generic_function_descriptors_accept_method_and_constructor_references() {
    pass("class C { interface F { <T> void run(); } void m() {} F f = this::m; }");
    pass("class C { interface F { <T> void use(T x); } void m(Object x) {} F f = this::m; }");
    pass(
        "class C { interface F { <T,U> void use(T x, U y); } static class D { <T,U> D(T x, U y) {} } F f = D::<Object,Object>new; }",
    );
    error(
        "class C { interface F { <T> T get(); } String m() { return null; } F f = «this::m»; }",
        "type/incompatible-method-reference",
    );
}

#[test]
fn unbound_reference_projects_subtype_receiver_arguments() {
    pass(
        "class C { interface Bag<X> { boolean add(X x); } interface Action<A,B> { void run(A a, B b); } <T, S extends Bag<T>> void test() { Action<S,T> action = Bag::add; } }",
    );
    pass(
        "class C { interface Bag<X> { boolean add(X x); } interface Action<A,B> { void run(A a, B b); } static class Strings implements Bag<String> { public boolean add(String x) { return true; } } Action<Strings,String> action = Bag::add; }",
    );
    error(
        "class C { interface Bag<X> { boolean add(X x); } interface Action<A,B> { void run(A a, B b); } static class Strings implements Bag<String> { public boolean add(String x) { return true; } } Action<Strings,Integer> action = «Bag::add»; }",
        "type/incompatible-method-reference",
    );
}

#[test]
fn method_reference_constrains_receiver_and_result_types() {
    pass(
        "class C { interface Mapper<R,T> { R map(T x); } static class P { String name() { return null; } } static <A,B> B map(Mapper<B,A> f) { return null; } String s = map(P::name); }",
    );
}

#[test]
fn nested_invocations_receive_the_selected_formal_type() {
    pass(
        "class C { interface F { int get(); } static <T> T id(T x) { return x; } static void use(F f) {} void test() { use(id(id(() -> 1))); } }",
    );
    pass(
        "class C { static <T> T empty() { return null; } static void use(String s) {} void test() { use(empty()); } }",
    );
    error(
        "class C { static int value() { return 1; } static void use(String s) {} void test() { «use(value())»; } }",
        "type/no-applicable-overload",
    );
}

#[test]
fn concrete_receiver_reports_missing_methods() {
    error(
        "class C { void test(C c) { c.«missing»(); } }",
        "type/unresolved-method",
    );
    error(
        "class C { C get() { return this; } void test(C c){ c.get()\n .«missing»(); } }",
        "type/unresolved-method",
    );
    pass("class C { interface I {} void test(I i) { i.hashCode(); } }");
}

#[test]
fn method_reference_targets_and_qualifiers_are_checked() {
    error(
        "class C { void m() {} Object x = «this::m»; }",
        "type/incompatible-method-reference",
    );
    error(
        "class C<T> { interface F { void apply(Object x); } static void m(Object x) {} F f = «C<String>::m»; }",
        "type/incompatible-method-reference",
    );
    error(
        "class C { interface F { void apply(Object x); } static void m(Object x) {} F f = «new C()::m»; }",
        "type/incompatible-method-reference",
    );
    error(
        "class C { interface F { int get(); } abstract static class A { abstract int m(); } abstract static class B extends A { F f = «super::m»; } }",
        "type/incompatible-method-reference",
    );
    pass("class C { interface F { int get(); } int m() { return 1; } F f = new C()::m; }");
}

#[test]
fn raw_and_wildcard_reference_targets() {
    pass(
        "class C { interface F<A,B> { B apply(A x); } static <T> Object m(Object x) { return x; } F f = C::<String>m; }",
    );
    pass(
        "class C { interface F { String get(); } static <T> T m() { return null; } F f = C::<String>m; }",
    );
    error(
        "class C { interface F { Integer get(); } static <T> T m() { return null; } F f = «C::<String>m»; }",
        "type/incompatible-method-reference",
    );
    error(
        "class C { interface F { Number get(); } static <T extends Number> T m() { return null; } F f = «C::<String>m»; }",
        "type/incompatible-method-reference",
    );
    pass(
        "class C { interface F<A,B> { B apply(A x); } static class Box<T> { T get() { return null; } } F<? extends Box<? extends Number>, Number> f = Box::get; }",
    );
    error(
        "class C { interface F<A,B> { B apply(A x); } static class Box<T> { T get() { return null; } } F<Box<String>, Integer> f = «Box::get»; }",
        "type/incompatible-method-reference",
    );
}

#[test]
fn cast_targets_reach_parenthesized_method_references() {
    pass(
        "class C { interface F { int get(); } int m() { return 1; } Object f = (F) ((this::m)); }",
    );
    error(
        "class C { void m() {} Object f = (Object) («this::m»); }",
        "type/incompatible-method-reference",
    );
}

#[test]
fn constructor_references_check_parameters() {
    error(
        "abstract class C { interface F { C make(); } F f = «C::new»; }",
        "type/incompatible-method-reference",
    );
    pass("class C { C(String s) {} interface F { C make(String s); } F f = C::new; }");
    error(
        "class C { C(String s) {} interface F { C make(int i); } F f = «C::new»; }",
        "type/incompatible-method-reference",
    );
}

#[test]
fn variable_arity_poly_arguments() {
    pass(
        "class C { interface V { void run(); } void f(V... v) {} void test() { f(() -> {}, () -> {}); } }",
    );
    pass(
        "class C { interface V { void run(); } void f(V... v) {} void test(V[] a) { f(a); f(); } }",
    );
}

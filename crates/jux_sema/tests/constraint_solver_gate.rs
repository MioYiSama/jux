//! Regression coverage for inference and capture constraints.
mod common;
use common::{error, pass};

#[test]
fn local_class_contributes_its_parameterized_supertype() {
    pass(
        "class A<T>{} class B<T> extends A<T>{} class C { <U> void accept(A<U> a) {} void run(){ class D extends B<String> {} D d = new D(); accept(d); } }",
    );
}

#[test]
fn invariant_arguments_need_a_shared_capture() {
    error(
        "class Box<T>{} class C { <E> void same(Box<E> a,Box<E> b){} void f(Box<?> x){ «same(x,x)»; } }",
        "type/no-applicable-overload",
    );
    pass(
        "class Box<T>{} class C { <E> void same(Box<E> a,Box<E> b){} <T> void f(Box<T> x){ same(x,x); } }",
    );
}

#[test]
fn nested_wildcard_is_not_an_inference_variable() {
    error(
        "class List<E> {} class C { <Z,U extends List<Z>> void m(List<U> x) {} void f(List<List<?>> x) { «m(x)»; } }",
        "type/no-applicable-overload",
    );
    pass(
        "class List<E> {} class C { <Z,U extends List<Z>> void m(List<U> x) {} void f(List<List<String>> x) { m(x); } }",
    );
    error(
        "class Box<E> {} class C { <T> void f(Box<Box<T>> x) {} void g(Box<Box<? extends Number>> x) { «f(x)»; } }",
        "type/no-applicable-overload",
    );
    pass(
        "class Box<E> {} class C { <T> void f(Box<T> x) {} void g(Box<? extends Number> x) { f(x); } }",
    );
}

#[test]
fn enhanced_for_variable_is_not_in_scope_in_nested_iterable_expression() {
    error(
        "class C { enum E { A } void f() { for (E e : «e».values()) {} } }",
        "type/unresolved-variable",
    );
    pass("class C { int[] xs; void f() { for (int xs : this.xs) {} } }");
}

#[test]
fn unrelated_upper_bounds_can_form_an_intersection_with_a_type_variable() {
    pass(
        "class C { interface Box<X> {} <I> Box<I> glb(Box<? super I> a, Box<? super I> b) { return null; } <T> void f(Box<T> a, Box<Cloneable> b) { Box<? extends T> x = glb(a, b); } }",
    );
    pass(
        "class C { interface Box<X> {} <E extends Cloneable> void take(Box<? super E> a) {} <T> void f(Box<? super T> a) { take(a); } }",
    );
}

#[test]
fn array_wildcard_bounds_are_contained_covariantly() {
    pass(
        "class F {} class E extends F {} class C { interface Box<X> {} <T> T f(Box<? super T> a, Box<? super T> b) { return null; } E[] g(Box<? super E[]> a, Box<? super F[]> b) { return f(a, b); } }",
    );
}

#[test]
fn recursive_declared_capture_bounds_survive_repeated_reads() {
    pass(
        "interface R<T extends R<T>> {} class A implements R<A> {} class B implements R<B> {} class C { <T> T choose(T a, T b) { return a; } void f(A a, B b) { R<? extends R<? extends R<?>>> x = choose(a, b); R<?> y = x; R<? extends R<? extends R<?>>> z = y; } }",
    );
}

#[test]
fn heterogeneous_generic_lub_preserves_recursive_interface_bounds() {
    pass(
        "interface Comp<T> {} class Base {} class A extends Base implements Comp<A> {} class B extends Base implements Comp<B> {} class Box<T> {} class C { <X> X choose(X a, X b) { return a; } <T extends Base & Comp<?>, S extends Base & Comp<? extends T>> void use(Box<S> x) {} void f(Box<A> a, Box<B> b) { use(choose(a, b)); } }",
    );
}

#[test]
fn common_supertype_satisfies_the_declared_bound() {
    pass(
        "interface Mark {} interface Base<T> {} class A implements Mark, Base<String> {} class B implements Mark, Base<String> {} class Box<T> {} class C { <T extends Base<String>> void f(Box<? extends T> a, Box<? extends T> b) {} void g(Box<A> a, Box<B> b) { f(a, b); } }",
    );
}

#[test]
fn unrelated_arguments_have_a_reference_common_supertype() {
    pass(
        "class C { <T> T first(T a, T b) { return a; } void f() { Object x = first(\"s\", 1); } }",
    );
    pass(
        "class C { <T> T first(T a, T b) { return a; } Object[] f(String[] a, Integer[] b) { return first(a, b); } }",
    );
}

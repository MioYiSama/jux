//! Casting, equality, and unary operand conversion rules.

mod common;
use common::{error, pass};
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};
use std::sync::Arc;

#[test]
fn invariant_receiver_captures_are_fresh_at_each_call() {
    error(
        "class C<T> { C<T> read(){ return this; } void write(C<T> a){} void f(C<? extends String> c){ c.write(«c.read()»); } }",
        "type/incompatible-capture",
    );
    pass(
        "class C<T> { C<T> read(){ return this; } void write(C<T> a){} void f(C<T> c){ c.write(c.read()); } }",
    );
}

#[test]
fn primitive_and_array_casts() {
    pass(
        "class C<T> { void f(Object o, int[] a, T[] t) { Object x = (int[]) o; Object y = (Object[]) t; int[] z = (int[]) a; double d = (double) 1; } }",
    );
    error(
        "class C { void f(Integer[] a) { int[] b = (int[]) «a»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C<T> { void f(T[] a) { int[] b = (int[]) «a»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { void f(boolean b) { int i = (int) «b»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { void f(int i) { Boolean b = (Boolean) «i»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { void f(C c) { int i = (int) «c»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { void f(int i) { C c = (C) «i»; } }",
        "type/inconvertible-cast",
    );
}

#[test]
fn narrowing_reference_casts_before_unboxing_require_a_compatible_wrapper() {
    error(
        "class C { int f(Comparable<Short> x) { return (int) «x»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { char f(Number x) { return (char) «x»; } }",
        "type/inconvertible-cast",
    );
    pass(
        "class C { int f(Comparable<Integer> x) { return (int) x; } char g(Object x) { return (char) x; } int h(Short x) { return (int) x; } }",
    );
}

#[test]
fn generic_array_casts_warn_only_when_unchecked() {
    let source = "class C { <T> void f(Object[] a, T[] b) { T[] x = (T[]) a; T[] y = (T[]) b; @SuppressWarnings(\"unchecked\") T[] z = (T[]) a; } }";
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: vec!["-Xlint:unchecked".into()],
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let diagnostics = host.snapshot().session().check_file(file).diagnostics;
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/unchecked-cast")
            .count(),
        1,
        "{diagnostics:?}"
    );
}

#[test]
fn annotations_do_not_change_cast_identity() {
    pass(
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE) @interface A {} class C { void f(int @A [] a) { int[] b = (int[]) a; int[] c = (int @A []) a; } }",
    );
}

#[test]
fn assignment_checks_generic_arguments_and_type_variables() {
    pass(
        "class C<T> { void f(T x) { T y = x; C<? extends Number> a = null; C<? extends Number> b = a; } }",
    );
    error(
        "class C<T> { void f(Class c) { T x = «c»; } }",
        "type/incompatible-assignment",
    );
    error(
        "class C<T> { C<Number> f(C<String> x) { return «x»; } }",
        "type/incompatible-assignment",
    );
    error(
        "class C { void f(Object o) { String s = «o»; } }",
        "type/incompatible-assignment",
    );
    error(
        "class C { static class F<T> {} static class D<X extends F<F<? super X>>> { void f(X x) { F<? super X> y = «x»; } } }",
        "type/incompatible-assignment",
    );
}

#[test]
fn parameterized_casts() {
    pass(
        "class C<T> { void f(C<Integer> x) { C<? extends Number> y = (C<? extends Number>) x; } }",
    );
    error(
        "class C<T> { void f(C<Integer> x) { Object y = (C<String>) «x»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C<T> { void f(C<Integer> x) { Object y = (C<? super Number>) «x»; } }",
        "type/inconvertible-cast",
    );
}

#[test]
fn bounded_and_inherited_generic_casts() {
    pass(
        "class C { static class A {} static class B extends A {} static class F<T> {} <U extends A> void f(F<? super A> x) { Object y = (F<U>) x; } }",
    );
    error(
        "class C { static class A {} static class B extends A {} static class F<T> {} <U extends B> void f(F<? super A> x) { Object y = (F<U>) «x»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { static class F<T> {} <U extends Integer, V extends String> void f(F<V> x) { Object y = (F<U>) «x»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { interface I<T> {} static final class S implements I<String> {} <G extends I<G>> void f(S s) { G g = (G) «s»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C<T extends Integer> { interface I<X> {} static final class S implements I<String> {} void f(S s) { Object x = (I<T>) «s»; } }",
        "type/inconvertible-cast",
    );
    error(
        "class C { <T extends Number & Comparable<String>> void f(T t) { Object x = (Comparable<Integer>) «t»; } }",
        "type/inconvertible-cast",
    );
}

#[test]
fn union_catch_cast_rejects_disjoint_alternatives() {
    error(
        "class C { interface I<T> {} static class A extends Exception implements I<A> {} static class B extends Exception implements I<B> {} void f(boolean b) { try { if (b) throw new A(); throw new B(); } catch (A | B e) { I<Integer> x = (I<Integer>) «e»; } } }",
        "type/inconvertible-cast",
    );
}

#[test]
fn unrelated_interfaces_cannot_inherit_conflicting_arguments() {
    pass(
        "interface I<T> {} interface A extends I<String> {} interface B extends I<String> {} class C { B f(A a) { return (B) a; } }",
    );
    error(
        "interface I<T> {} interface A extends I<String> {} interface B extends I<Integer> {} class C { B f(A a) { return (B) «a»; } }",
        "type/inconvertible-cast",
    );
}

#[test]
fn raw_casts_and_collapsed_wildcard_bounds_remain_valid() {
    pass(
        "class C { interface G<T> {} static class A implements G<Integer> {} interface B extends G<Double> {} static class S<T> extends A {} interface T<X> extends B {} void f(S a) { T b = (T) a; } }",
    );
    pass(
        "class C { static class Box<T extends Number> {} void f(Box<? super Number> x) { Box<Number> y = x; } }",
    );
    pass(
        "class Outer<E> { class Inner { E get() { return null; } } void f(Outer<? extends E>.Inner x) { E y = x.get(); } }",
    );
    pass("class C<T> { C<?>.Inner x; class Inner {} void f() { this.x = new C().new Inner(); } }");
    pass(
        "class C { interface Box<T> { T get(); } <I> Box<I> glb(Box<? super I> a, Box<? super I> b) { return null; } <T> void f(Box<T> a, Box<Cloneable> b) { T x = glb(a, b).get(); } }",
    );
    pass(
        "class C<S,T> { <A,B> C<A,B> create(C<? super A,?> a, C<? super A,B> b) { return null; } <U> C<S,? extends U> cast(Class<U> x) { return null; } <U> C<S,? extends U> f(Class<U> x, C<? super S,?> a, C<? super S,T> b) { return create(a,b.cast(x)); } }",
    );
}

#[test]
fn capture_conversion_keeps_invariant_nested_arguments_distinct() {
    error(
        "interface Seq<T> {} class Parent<T> {} class Child<T> extends Parent<Seq<T>> {} class Base { Parent<Seq<?>> get() { return null; } } class C extends Base { Child<?> «get»() { return null; } }",
        "semantic/incompatible-override-return",
    );
}

#[test]
fn multicatch_get_class_uses_erasure_of_the_common_class() {
    error(
        "class C { interface I {} static class P extends RuntimeException {} static class A extends P implements I {} static class B extends P implements I {} void f(boolean b) { try { if (b) throw new A(); throw new B(); } catch (A | B e) { Class<? extends I> c = «e.getClass()»; } } }",
        "type/incompatible-assignment",
    );
}

#[test]
fn runtime_tests_reject_unchecked_targets() {
    pass("class C<T> { boolean f(T x) { return x instanceof T; } }");
    error(
        "class C { <T> boolean f(Object x) { return «x» instanceof T; } }",
        "type/unchecked-instanceof",
    );
    error(
        "class C { boolean f() { return «this.getClass()» instanceof Class<C>; } }",
        "type/unchecked-instanceof",
    );
}

#[test]
fn inherited_wildcard_returns_require_a_subtype_relation() {
    error(
        "class Box<T> {} interface A { Box<? extends A> f(); } interface B { Box<? extends B> f(); } abstract class «C» implements A, B {}",
        "semantic/inherited-return-conflict",
    );
    pass(
        "class Box<T> {} interface A { Box<? extends A> f(); } interface B extends A {} interface D { Box<? extends B> f(); } abstract class C implements A, D {}",
    );
}

#[test]
fn functional_target_must_be_visible_at_the_call_site() {
    error(
        "class A { private interface F { void run(); } void use(F f) {} } class B { void test(A a) { a.use(«() -> {}»); } }",
        "type/inaccessible-functional-target",
    );
    pass(
        "class A { private interface F { void run(); } void use(F f) {} class B { void test() { use(() -> {}); } } }",
    );
}

#[test]
fn lambda_ground_types_obey_dependent_generic_bounds() {
    error(
        "class C { static class P<T> {} static class Q<T> extends P<T> {} interface I<T,V extends P<T>> { T run(V v); } void use(I<? extends String, ? extends Q<? extends String>> f) {} void f() { «use(x -> null)»; } }",
        "type/invalid-functional-ground",
    );
    pass(
        "class C { static class P<T> {} static class Q<T> extends P<T> {} interface I<T,V extends P<T>> { T run(V v); } void use(I<? extends String, ? extends Q<String>> f) {} void f() { use(x -> null); } }",
    );
}

#[test]
fn diamond_lambda_result_respects_projected_target_bounds() {
    error(
        "class C { static class P<T> {} static class Q<T extends Number> extends P<T> {} interface I<X,Y> { P<Y> run(X x); } <Z,R> P<R> apply(I<Z,R> f, Z z) { return null; } P<String> bad = apply(x -> «new Q<>()», 1); }",
        "type/incompatible-diamond-bound",
    );
    pass(
        "class C { static class P<T> {} static class Q<T extends Number> extends P<T> {} interface I<X,Y> { P<Y> run(X x); } <Z,R> P<R> apply(I<Z,R> f, Z z) { return null; } P<Integer> good = apply(x -> new Q<>(), 1); }",
    );
}

#[test]
fn intersection_function_ground_types_must_satisfy_bounds() {
    pass("interface F { void run(); } class C { Object o = (Object & F) () -> {}; }");
    error(
        "interface F { void run(); } class C { Object o = (C & F) «() -> {}»; }",
        "type/invalid-functional-ground",
    );
    error(
        "class C { static class X {} interface F<A extends X, B extends A> { void run(A a, B b); } interface I<T> {} void run(X x, Object y) {} Object f() { return (F<?,?> & I<?>) «this::run»; } }",
        "type/invalid-functional-ground",
    );
}

#[test]
fn captured_generic_members_are_not_concrete_types() {
    error(
        "class Outer<E> { class Inner { E get() { return null; } } void f(Outer<?>.Inner x) { E e = «x.get()»; } }",
        "type/incompatible-assignment",
    );
    error(
        "class Box<X extends Box<?,?>, T extends X> { T value; Box<X,T> same; static class A extends Box<A,A> {} static class B extends Box<B,B> {} void f(Box<?,?> b) { b.value.same = «new Box<B,B>()»; } }",
        "type/incompatible-assignment",
    );
}

#[test]
fn nested_parameterized_arrays() {
    pass(
        "class C { class Outer<A> { class Inner<B> {} } void f(Outer<Integer>.Inner<Long>[] x) { Object y = (Outer<? extends Number>.Inner<Long>[]) x; } }",
    );
    error(
        "class C { class Outer<A> { class Inner<B> {} } void f(Outer<Integer>.Inner<Long>[] x) { Object y = (Outer<? super Number>.Inner<Long>[]) «x»; } }",
        "type/inconvertible-cast",
    );
}

#[test]
fn unchecked_cast_warning_obeys_lint_configuration() {
    let source = "class Box<T> { void f(Object x) { Box<String> a = (Box<String>) x; Box<?> b = (Box<?>) x; } }";
    let run = |options: &[&str]| {
        let mut host = AnalysisHost::default();
        let view = CompilationView {
            compiler_options: options.iter().map(|s| (*s).to_owned()).collect(),
            ..CompilationView::default()
        };
        let module = host.add_module(view);
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        host.snapshot().session().check_file(file).diagnostics
    };
    assert!(
        !run(&[])
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-cast")
    );
    let warnings = run(&["-Xlint:unchecked"]);
    assert_eq!(
        warnings
            .iter()
            .filter(|d| d.code.as_str() == "type/unchecked-cast" && d.severity == Severity::Warning)
            .count(),
        1,
        "{warnings:?}"
    );
    let errors = run(&["-Xlint:unchecked", "-Werror"]);
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_str() == "type/unchecked-cast" && d.severity == Severity::Error),
        "{errors:?}"
    );
}

#[test]
fn intersection_cast_warns_only_for_unchecked_bounds() {
    let source = "class C { interface P<T> {} interface Q<T> {} void f(P<String> p) { Object a = (P<String> & Cloneable) p; Object b = (P<String> & Cloneable & Q<String>) p; } }";
    let mut host = AnalysisHost::default();
    let view = CompilationView {
        compiler_options: vec!["-Xlint:unchecked".into()],
        ..CompilationView::default()
    };
    let module = host.add_module(view);
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let diagnostics = host.snapshot().session().check_file(file).diagnostics;
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "type/unchecked-cast" && d.severity == Severity::Warning)
            .count(),
        1,
        "{diagnostics:?}"
    );
}

#[test]
fn equality_and_unary_operators() {
    pass("class C { boolean f(int i, Long l, Object o, String s) { return i == l || o == s; } }");
    error(
        "class C { boolean f(Float f, Integer i) { return «f == i»; } }",
        "type/incomparable-types",
    );
    error(
        "class C { boolean f(int i) { return «!i»; } }",
        "type/invalid-operand",
    );
    error(
        "class C { double f(double d) { return «~d»; } }",
        "type/invalid-operand",
    );
}

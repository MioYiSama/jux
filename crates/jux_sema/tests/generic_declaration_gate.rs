//! Declaration-site generics, Java method erasure and inherited signatures.

mod common;
use common::{error, error_with_parse_status, pass};

#[test]
fn erasure_is_distinct_from_overriding() {
    pass(
        "class List<T> {} class A { void f(List<String> a){} } class C extends A { void f(List x){} }",
    );
    pass("class List<T> {} class A { void f(List<String>... x){} void f(List<Integer> x){} }");
    pass(
        "class Box<T> { <X extends Number> X f(X n){return n;} } class B extends Box<String> { <U extends Number> U f(U n){return n;} }",
    );
    error(
        "class A<T> { void m(T x){} void «m»(Object o){} }",
        "semantic/name-clash",
    );
    error(
        "class A<T> { void m(T x){} } class B extends A<String> { void «m»(Object o){} }",
        "semantic/name-clash",
    );
    error(
        "class A { static void f(String s){} } class B extends A { static <X extends String> void «f»(X x){} }",
        "semantic/name-clash",
    );
    error(
        "class List<T> {} interface A<X>{void m(List<X> a);} interface B extends A<String>{void «m»(List<Integer> x);}",
        "semantic/name-clash",
    );
}

#[test]
fn inherited_conflicts_require_a_common_override() {
    pass(
        "interface A { A f(); } interface B { B f(); } class C { public D f(){return null;} } class D extends C implements A,B {}",
    );
    pass(
        "interface A { default int f(){return 1;} } interface B extends A { default int f(){return 2;} } class C implements A,B {}",
    );
    pass(
        "interface A { default int f(){return 1;} } interface B { int f(); } class C implements A,B { public int f(){ return 2; } }",
    );
    error(
        "interface A { default int f(){return 1;} } interface B { int f(); } abstract class «C» implements A,B {}",
        "semantic/conflicting-defaults",
    );
    error(
        "interface A { int f(); } interface B { long f(); } interface «C» extends A,B {}",
        "semantic/inherited-return-conflict",
    );
    error(
        "class List<T> {} interface A { void f(List<String> x); } interface B<X> { void f(List<X> x); } interface «C» extends A,B<Integer> {}",
        "semantic/name-clash",
    );
}

#[test]
fn parameter_bounds_and_class_literals() {
    // The parser rejects `void` parameter types before semantic checks run; the
    // semantic diagnostic must still be emitted at the exact token range.
    error_with_parse_status(
        "class A { void f(«void» a){} }",
        "semantic/void-parameter",
        false,
    );
    error(
        "class A { void f(«final» A this){} }",
        "semantic/receiver-modifier",
    );
    pass("class A<T extends Comparable<T>> { Class<?> c=String[].class; }");
    pass(
        "class Outer { class Inner {} } class Test<X extends Outer> { class Derived extends X.Inner { Derived(Outer o) { o.super(); } } }",
    );
    pass(
        "class A {} class B extends A {} interface I {} interface J {} class C<W extends B & J, T extends W> {} class Use { C<? extends A, ? extends I> value; }",
    );
    pass("abstract class Test {} class Use { void f() { record Test(int x) {} new Test(1); } }");
    error("class A<T, «T»> {}", "semantic/duplicate-type-parameter");
    error(
        "class A<«T» extends U,U extends T> {}",
        "semantic/cyclic-type-bound",
    );
    error(
        "class A<T, U extends T & «Runnable»> {}",
        "semantic/type-variable-intersection",
    );
    error(
        "interface I<T> {} class A implements I<A>, «I<A>» {}",
        "semantic/repeated-interface",
    );
    error(
        "class A<T> { Class<?> c=«T»[].class; }",
        "semantic/type-variable-class-literal",
    );
    error(
        "class A<T> { T make(){return new «T»();} }",
        "semantic/type-variable-as-class",
    );
    error(
        "class A<T> { «T».Missing value; }",
        "semantic/type-variable-as-class",
    );
    error(
        "class A<T> {static class Inner{}} class B { A<String>.«Inner» x; }",
        "semantic/static-member-of-parameterized-type",
    );
    error(
        "class A<T>{} class B { Object value = new A<«?»>(); }",
        "semantic/wildcard-construction",
    );
}

#[test]
fn generic_type_uses_and_creation() {
    pass(
        "class Box<T> {} class C { Box<String> a; Box<?>[] b = new Box<?>[1]; Box<String> c = new Box<>(); }",
    );
    pass("class A<T> { class B<U> {} } class C { A<String>.B<Integer> a; A.B b; }");
    pass("abstract class A {} class C { A a = new A() {}; }");
    error(
        "class Box<T> {} class C { Box«<String, Integer>» b; }",
        "semantic/type-argument-arity",
    );
    // Bare primitive type arguments are rejected by the parser as non-reference
    // types; the semantic check must still report at the argument's range.
    error_with_parse_status(
        "class Box<T> {} class C { Box<«int»> b; }",
        "semantic/primitive-type-argument",
        false,
    );
    pass(
        "class Base {} class Derived extends Base {} class Box<T extends Base> {} class C { Box<Derived> b; }",
    );
    error(
        "class Base {} class Other {} class Box<T extends Base> {} class C { Box<«Other»> b; }",
        "semantic/type-argument-bound",
    );
    error(
        "class A {} class C { A a = new A«<>»(); }",
        "semantic/type-argument-arity",
    );
    error(
        "class A<T> { class B<U> {} } class C { A<String>.«B» b; }",
        "semantic/raw-inner-of-parameterized-type",
    );
    error(
        "class A<T> { class B<U> {} } class C { A.«B»<String> b; }",
        "semantic/parameterized-inner-of-raw-type",
    );
    error(
        "class C<T> { Object a = new «T»[1]; }",
        "semantic/generic-array-creation",
    );
    error(
        "class Box<T> {} class C { Object a = new «Box<String>»[1]; }",
        "semantic/generic-array-creation",
    );
    error(
        "abstract class A {} class C { A a = new «A»(); }",
        "semantic/abstract-instantiation",
    );
    error(
        "enum E { X } class C { E e = new «E»(); }",
        "semantic/enum-instantiation",
    );
}

#[test]
fn generic_bounds_and_diamond_context() {
    pass("interface I<T> {} class A implements I<String> {} class C<T extends A & I<String>> {}");
    error(
        "class C<T extends String & «Comparable<C>»> {}",
        "semantic/conflicting-parameterized-bounds",
    );
    error(
        "interface I<T> {} class A implements I<String> {} class C<T extends A & «I<Integer>»> {}",
        "semantic/conflicting-parameterized-bounds",
    );
    error(
        "class C { interface A<T> { T f(); } interface B<T> { T f(); } interface X<T «extends A<?> & B<?>»> {} }",
        "semantic/inherited-return-conflict",
    );
    pass(
        "class C { interface A<T> { T f(); } interface B<T> { T f(); } interface X<T extends A<String> & B<String>> {} }",
    );
    pass("class A {} class B extends A {} class Pair<X,Y extends X> {} class C { Pair<A,B> p; }");
    error(
        "class A {} class B {} class Pair<X,Y extends X> {} class C { Pair<A,«B»> p; }",
        "semantic/type-argument-bound",
    );
    error(
        "class Box<T extends Number> {} class C { Box<«? super String»> b; }",
        "semantic/type-argument-bound",
    );
    error(
        "class Box<T extends Number> {} class C { Box<«? extends String»> b; }",
        "semantic/type-argument-bound",
    );
    error(
        "class Parent<T> {} class Child<T extends Number> extends Parent<T> {} class C { Parent<«String»> x = new Child<>(); }",
        "semantic/type-argument-bound",
    );
    error(
        "class Box<T extends Number> { Box(T t) {} } class C { Object x = new Box<>(«\"bad\"»); }",
        "semantic/diamond-inference-bound",
    );
    error(
        "class C«<T>» extends Exception {}",
        "semantic/generic-throwable",
    );
    pass(
        "class G<T> { void run() {} } class C { G<String> g = new G<>() { void run() {} private void local() {} }; }",
    );
    error(
        "class G<T> {} class C { G<String> g = new G<>() { void «local»() {} }; }",
        "semantic/diamond-anonymous-method",
    );
    error(
        "class G<T> { G(T x) {} } class C { G<? extends Number> a = null; G<?> b = new G<>(«a») {}; }",
        "semantic/diamond-nondenotable-type",
    );
}

#[test]
fn nested_generic_scopes_and_anonymous_diamond() {
    pass("class A<T> { static class E extends Exception {} }");
    error(
        "class A<T> { class «E» extends Exception {} }",
        "semantic/generic-throwable",
    );
    error(
        "interface I<T> {} class A<T> { static class S implements I<«T»> {} }",
        "semantic/static-type-parameter",
    );
    pass("interface I<T> {} class A<T> { class S implements I<T> {} }");
    error(
        "class A<T> { class B {} static class S { «B» value; } }",
        "semantic/static-inner-type",
    );
    error(
        "class C { class A<T> { class B<U> {} } A<String>.«B» b; }",
        "semantic/raw-inner-of-parameterized-type",
    );
    error(
        "class A<T> { class B<U> {} Object x = new A() { «B»<String> b; }; }",
        "semantic/parameterized-inner-of-raw-type",
    );
    pass("class A<T> { class B<U> {} Object x = new A<String>() { B<String> b; }; }");
    error(
        "class G<T extends B<T>> {} class B<T> {} class C { G<?> g = «new G<>() {}»; }",
        "semantic/diamond-nondenotable-type",
    );
    error(
        "class G<T> { private class P {} void f(G<P> p) {} } class C { void f() { new G<C>().f(«new G<>() {}»); } }",
        "semantic/diamond-inaccessible-type",
    );
    error(
        "class G<T> { private static class P {} G(P... p) {} } class C { Object x = «new G<>() {}»; }",
        "semantic/diamond-inaccessible-varargs",
    );
    error(
        "class C { void f() { class Box<T extends Number> { Box(T t) {} } Box<?> b = new Box<>(«\"bad\"»); } }",
        "semantic/diamond-inference-bound",
    );
    error(
        "class C { static class P<T> {} static class Q<T extends Number> extends P<T> {} P<«String»> p = new Q<>(); }",
        "semantic/type-argument-bound",
    );
    error(
        "class N<T extends Number> {} class C<Y extends Number> { static class Y {} class D<S extends N<«Y»>> {} }",
        "semantic/type-argument-bound",
    );
    error(
        "class C<T extends Runnable & Cloneable> { class A<X> {} void f() { «new C<>().new A<>() {}»; } }",
        "semantic/diamond-nondenotable-type",
    );
}

#[test]
fn jvm_dimension_limit() {
    pass(&format!("class A {{ int{} x; }}", "[]".repeat(255)));
    pass(&format!(
        "class A {{ int{} f()[] {{ return null; }} }}",
        "[]".repeat(254)
    ));
    error(
        &format!(
            "class A {{ int{} «f»()[] {{ return null; }} }}",
            "[]".repeat(255)
        ),
        "semantic/array-dimension-limit",
    );
    error(
        &format!("class A {{ int{} x[«]»; }}", "[]".repeat(255)),
        "semantic/array-dimension-limit",
    );
    error(
        &format!("class A {{ int{}[«]» x; }}", "[]".repeat(255)),
        "semantic/array-dimension-limit",
    );
    error(
        &format!("class A {{ Object x=«new» int[1]{}; }}", "[]".repeat(255)),
        "semantic/array-dimension-limit",
    );
}

#[test]
fn generic_bounds_resolve_actual_types_and_parameterized_names() {
    pass(
        "class Box<T extends Number> {} class C { Box<Integer> a; Box<java.lang.Integer> b; Box<? extends Integer> c; Box<?> d; }",
    );
    pass(
        "interface Collection<T> {} interface List<T> extends Collection<T> {} class Box<T extends Collection> {} class C { Box<List<String>> b; }",
    );
    pass("class Box<T extends Object> {} class C { Box<Number[]> a; Box<String[]> b; }");
    error(
        "class Box<T extends Number> {} class C { Box<«String»> b; }",
        "semantic/type-argument-bound",
    );
    error(
        "class Box<T extends Number> {} class C { Box<«Number[]»> b; }",
        "semantic/type-argument-bound",
    );
    error(
        "interface Collection<T> {} class Other {} class Box<T extends Collection> {} class C { Box<«Other»> b; }",
        "semantic/type-argument-bound",
    );
}

#[test]
fn nested_type_parameter_bounds_are_substituted() {
    pass(
        "import java.util.Set; class Outer<T extends java.util.ArrayList<T> & Runnable> { class Inner1<E extends T, U extends Set<? super E>> {} class Inner2 extends Inner1<T, Set<T>> {} }",
    );
    pass(
        "class Pair<X, Y extends java.util.List<X>> {} class C { Pair<String, java.util.List<String>> p; }",
    );
    pass(
        "class Box<T> {} class Pair<X, Y extends Box<X>> {} class C { Pair<String, Box<String>> p; }",
    );
    pass(
        "class Other {} class Box<T> {} class Pair<X, Y extends Box<X>> {} class C { Pair<?, Other> p; }",
    );
    pass(
        "class Other {} class Box<T> {} class Pair<X, Y extends Box<X>> {} class C { Pair<? super String, Other> p; }",
    );
    error(
        "class Other {} class Box<T> {} class Pair<X, Y extends Box<X>> {} class C { Pair<String, «Other»> p; }",
        "semantic/type-argument-bound",
    );
    error(
        "class Entry {} class Other {} class Pair<E, U extends Entry> {} class C { Pair<String, «Other»> p; }",
        "semantic/type-argument-bound",
    );
    error(
        "class Outer { static class E {} } class Other {} class Pair<E, U extends Outer.E> {} class C { Pair<String, «Other»> p; }",
        "semantic/type-argument-bound",
    );
}

#[test]
fn invalid_generic_bound_is_reported_once() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let source = "class Box<T extends Number> {} class C { Box<String> b; }";
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let count = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "semantic/type-argument-bound")
        .count();
    assert_eq!(count, 1, "{:?}", report.diagnostics);
}

#[test]
fn generic_bounds_use_resolved_identities() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    pass(
        "class Box<T extends CharSequence> {} class C { Box<String> a; Box<java.lang.String> b; }",
    );
    pass("class Box<T extends Number> {} class C { Box<p.String> a; }");
    pass(
        "package p; interface Mark {} class String implements Mark {} class Box<T extends Mark> {} class C { Box<String> b; }",
    );
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    host.add_file(
        module,
        "p/Number.java".into(),
        Arc::from("package p; public class Number {}"),
    );
    let source = "import p.Number; class E extends Number {} class Box<T extends java.lang.Number> {} class C { Box<E> b; }";
    let file = host.add_file(module, "Use.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let hits: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "semantic/type-argument-bound")
        .collect();
    assert_eq!(hits.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(&source[hits[0].primary_span.range.to_usize_range()], "E");
}

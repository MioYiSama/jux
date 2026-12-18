//! Types and method signatures are interpreted at their lexical declaration sites.
mod common;
use common::{error, pass};

#[test]
fn nested_sibling_signatures() {
    error(
        "class O { interface A{void f(java.util.List<String> a);} interface B extends A{void «f»(java.util.List<Integer> b);} }",
        "semantic/name-clash",
    );
    pass(
        "class O { interface A<T>{T f();} static class B implements A<String>{public String f(){return null;}} }",
    );
    error(
        "class O { interface I{void f();} class A{public void f() throws Exception{}} class «B» extends A implements I{} }",
        "semantic/incompatible-override-throws",
    );
    error(
        "class O { abstract class A<T>{abstract int f(T a); abstract long f(String s);} abstract class «B» extends A<String>{} }",
        "semantic/inherited-signature-clash",
    );
}

#[test]
fn explicit_witness_selects_method_and_constructor() {
    pass(
        "class C {<A>C(A a){} <T>T f(T t){return t;} void g(){String s=this.<String>f(\"s\");new <String>C(s);} }",
    );
    error(
        "class C {<T>void f(T t){} void g(){«this.<Integer>f(\"s\")»;} }",
        "type/no-applicable-overload",
    );
    error(
        "class C {<T>C(T t){} void g(){«new <Integer>C(\"x\")»;} }",
        "type/no-applicable-constructor",
    );
    error(
        "class A {<T>A(T t){}} class B extends A {B(){«<Integer>super(\"x\");»}}",
        "type/no-applicable-constructor",
    );
}

#[test]
fn declarator_dimensions_trivia_and_iteration_scope() {
    pass(
        "class A {int[] a; void m(){final int x[][]=null; /* note */ int i=0;for(int a:a){int y=a;}int[] b=a;} }",
    );
    error(
        "class C { void m(){for(int x:«x»){} } }",
        "type/unresolved-variable",
    );
    error(
        "class C { static int x; int i=«(C)».x; }",
        "type/parenthesized-name",
    );
    pass("class C { int i; int f(C C){return (C).i;} }");
}

#[test]
fn integer_literal_limits() {
    pass("class C { long a=-9223372036854775808L; int b=-2147483648; int c=0xffffffff; }");
    error(
        "class C { int i=«2147483648»; }",
        "semantic/integer-too-large",
    );
    error(
        "class C { long l=-«9223372036854775809L»; }",
        "semantic/integer-too-large",
    );
}

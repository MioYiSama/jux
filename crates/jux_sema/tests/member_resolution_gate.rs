//! End-to-end name lookup, contextual conversions, and navigation in the same snapshot.

use jux_base::{FileId, Utf8Offset};
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, NavigationTarget};
use jux_syntax::ast::{AstNode, Expr};
use std::sync::Arc;

fn project(files: &[(&str, &str)]) -> (AnalysisHost, Vec<FileId>) {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let ids = files
        .iter()
        .map(|(path, source)| host.add_file(module, (*path).into(), Arc::from(*source)))
        .collect();
    (host, ids)
}
fn check(text: &str, expected: &[(&str, &str)]) {
    let (host, ids) = project(&[("Example.java", text)]);
    let report = host.snapshot().session().check_file(ids[0]);
    assert!(report.parse.ok(), "{text}: {:?}", report.parse.errors());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| {
            (
                d.code.as_str(),
                d.primary_span.range.slice(text).expect("UTF-8 range"),
            )
        })
        .collect();
    assert_eq!(actual, expected, "{text}: {:?}", report.diagnostics);
}

#[test]
fn inherited_and_static_imported_methods_retain_their_declaration_site() {
    let base = "package p; public class Base<T> { public T value; public T get(){ return value; } public int get(int n){ return n; } public static int size(){return 1;} }";
    let middle = "package p; public class Middle<X> extends Base<X> {}";
    let child = "package q; import p.Middle; public class Child extends Middle<String> { public String get(String s){return s;} }";
    let usage = "package q; import static p.Base.size; class Use { void test(Child c){ String s=c.get(); String t=c.value; int n=c.get(12); int x=size(); } }";
    let (host, ids) = project(&[
        ("p/Base.java", base),
        ("p/Middle.java", middle),
        ("q/Child.java", child),
        ("q/Use.java", usage),
    ]);
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let file = ids[3];
    let report = session.check_file(file);
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        report.diagnostics
    );
    for (spelling, ty, member) in [
        ("c.get()", "String", "get"),
        ("c.value", "String", "value"),
        ("c.get(12)", "int", "get"),
        ("size()", "int", "size"),
    ] {
        let expr = report
            .parse
            .syntax()
            .descendants()
            .filter_map(Expr::cast)
            .find(|e| e.syntax().text_range().slice(usage) == Some(spelling))
            .expect("expression");
        assert_eq!(
            session.type_of_expr(file, &expr).as_deref(),
            Some(ty),
            "{spelling}"
        );
        let cursor = usage.find(spelling).expect("usage") + spelling.find(member).expect("member");
        let targets = session.goto_definition(
            file,
            Utf8Offset::try_from_usize(cursor).expect("small source"),
        );
        let [NavigationTarget::Source { file: owner, range }] = targets.as_slice() else {
            panic!("{spelling}: {targets:?}")
        };
        assert_eq!(*owner, ids[0]);
        assert_eq!(range.slice(base), Some(member));
        if spelling == "c.get(12)" {
            assert_eq!(
                range.start().as_usize(),
                base.find("get(int").expect("overload")
            );
        }
    }
}

#[test]
fn constructors_capture_and_inherited_sam() {
    check(
        "interface Parent<T> { default T value() { return null; } } class Example implements Parent<String> { String good() { return Parent.super.value(); } Integer bad() { return Parent.super.value(); } }",
        &[("type/incompatible-assignment", "Parent.super.value()")],
    );
    check(
        "class A { A(String s){} } class Example { void f(){ new A(1); } }",
        &[("type/no-applicable-constructor", "new A(1)")],
    );
    check(
        "class Box<T>{ Box(T x) {} T get(){return null;} } class Example { int f(){var box=new Box<>(\"a\"); return box.get();} }",
        &[("type/incompatible-assignment", "box.get()")],
    );
    check(
        "class Box<T> { void put(T t){} T get(){return null;} } class Example{ void f(Box<? extends Number> a,Box<? super Integer> b){ Number n=a.get(); a.put(null); b.put(1); a.put(1); } }",
        &[("type/no-applicable-overload", "a.put(1)")],
    );
    check(
        "interface Parent<T>{ T convert(T x); } interface Fn extends Parent<String>{} class Example { void f(){ Fn func=x->42; } }",
        &[("type/incompatible-assignment", "42")],
    );
    check(
        "interface I<T>{void save(T x);} abstract class B<X> implements I<X> {} class Example extends B<String> { void save(String x){} }",
        &[("semantic/weaker-access", "save")],
    );
}

#[test]
fn poly_constructors_and_method_references_preserve_caller_variables() {
    check(
        "@interface Mark { int value(); } interface Factory<@Mark(1) T> { T make(int value); } class Example { Example(int value) {} Factory<Example> good = Example::new; Factory<String> bad = Example::new; }",
        &[("type/incompatible-method-reference", "Example::new")],
    );
    check(
        "interface Factory<A,B> { B make(A a); } class Example { Example(String s){} Factory<String,Example> ok=Example::new; Factory<int[],Example> bad=Example::new; }",
        &[("type/incompatible-method-reference", "Example::new")],
    );
    check(
        "interface F<A,B> { B run(A a); } class Example<T> { T convert(String x) {return null;} F<String,T> make(){return this::convert;} }",
        &[],
    );
    check(
        "class Box<T>{Box(T x) {}} class Pair<T>{Pair(Box<T> x){}} class Example { static <T> T empty(){return null;} Pair<String> x=new Pair<>(new Box<>(empty())); }",
        &[],
    );
    check(
        "class Example { void take(int i){} void f(){ new Object() { void run() { take(3L); } }; } }",
        &[("type/no-applicable-overload", "take(3L)")],
    );
}

#[test]
fn protected_receiver_is_checked_in_the_callers_package() {
    let base = "package p; public class A { protected int f(){return 1;} protected int field; }";
    let child = "package q; import p.A; class B extends A { int g(B b,A a){ int x=b.f(); int y=super.f(); int z=a.field; return a.f(); } }";
    let (host, ids) = project(&[("p/A.java", base), ("q/B.java", child)]);
    let report = host.snapshot().session().check_file(ids[1]);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.as_str(), d.primary_span.range.slice(child)))
        .collect();
    assert_eq!(
        errors,
        [
            ("type/inaccessible-field", Some("a.field")),
            ("type/inaccessible-method", Some("a.f()"))
        ]
    );
}

#[test]
fn protected_access_from_nested_subclass_context() {
    let base = "package p; public class A { protected int f(){return 1;} protected static int s(){return 1;} }";
    let child = "package q; import p.A; class B extends A { class Inner { int ok(B b){ return f()+s()+b.f()+B.this.f(); } int bad(A a){ return a.f(); } } }";
    let (host, ids) = project(&[("p/A.java", base), ("q/B.java", child)]);
    let report = host.snapshot().session().check_file(ids[1]);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.as_str(), d.primary_span.range.slice(child)))
        .collect();
    assert_eq!(errors, [("type/inaccessible-method", Some("a.f()"))]);
}

#[test]
fn accessible_inherited_interface_field_wins_over_inaccessible_field() {
    let base = "package p; class A { protected int value; } interface I { int value = 1; } public class B extends A implements I {}";
    let child =
        "package q; class C extends p.B { int x = p.B.value; int bad(p.B b) { return b.value; } }";
    let (host, ids) = project(&[("p/B.java", base), ("q/C.java", child)]);
    let report = host.snapshot().session().check_file(ids[1]);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn inaccessible_method_result_type_cannot_be_used_as_receiver() {
    let base = "package p; class Hidden { public void f() {} } public class A { public Hidden get() { return null; } public A visible() { return this; } }";
    let child = "package q; class B extends p.A { void test() { get().f(); visible().get(); } }";
    let (host, ids) = project(&[("p/A.java", base), ("q/B.java", child)]);
    let report = host.snapshot().session().check_file(ids[1]);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.as_str(), d.primary_span.range.slice(child)))
        .collect();
    assert_eq!(errors, [("semantic/inaccessible-type", Some("f"))]);
}

#[test]
fn scoped_nullness_and_contextual_unboxing() {
    let example = "package p; class Example { @NullUnmarked String ok(){return null;} String bad(){return null;} int number(@Nullable Integer n){return n;} int safe(@Nullable Object o){ if(o instanceof String s) return s.length(); return 0; } }";
    let (host, ids) = project(&[
        (
            "p/package-info.java",
            "@org.jspecify.annotations.NullMarked package p;",
        ),
        ("p/Example.java", example),
    ]);
    let report = host.snapshot().session().check_file(ids[1]);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.as_str(), d.primary_span.range.start().as_usize()))
        .collect();
    assert_eq!(
        errors,
        [
            (
                "nullness/nullable-assignment",
                example.rfind("null").expect("null literal")
            ),
            (
                "nullness/nullable-dereference",
                example.find("n;}").expect("unboxing")
            )
        ]
    );
}

#[test]
fn numeric_array_and_checked_exception_contexts() {
    check(
        "class Example { int m(){ return 1 + 2L; } }",
        &[("type/incompatible-assignment", "1 + 2L")],
    );
    check(
        "class Example { int m(){ int[] a=new int[3]; return a[2L]; } }",
        &[("type/invalid-array-index", "2L")],
    );
    check(
        "class Example { int m(){ String[] s=new String[2]; return s[0]; } }",
        &[("type/incompatible-assignment", "s[0]")],
    );
    check(
        "class Example { void f() { Exception e = new Exception(); throw e; } }",
        &[("type/unhandled-exception", "e")],
    );
    check(
        "class A { A(int i) throws Exception {} } class Example { void f(){ new A(1); } }",
        &[("type/unhandled-exception", "new A(1)")],
    );
}

//! Mandatory, non-waivable examples. Negative cases match both code and exact UTF-8 extent.

use jux_base::{PlatformApiMode, ReleaseTarget};
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};
use std::sync::Arc;

fn analyze(text: &str, view: CompilationView) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let module = host.add_module(view);
    let file = host.add_file(module, "Example.java".into(), Arc::from(text));
    host.snapshot().session().check_file(file)
}

fn pass(text: &str) {
    let report = analyze(text, CompilationView::default());
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{text}: {:?}",
        report.diagnostics
    );
}

fn error(text: &str, code: &str) {
    let (prefix, rest) = text.split_once('«').expect("marked start");
    let (token, suffix) = rest.split_once('»').expect("marked end");
    let source = format!("{prefix}{token}{suffix}");
    let report = analyze(&source, CompilationView::default());
    assert!(
        report.parse.ok(),
        "unexpected syntax error in {source}: {:?}",
        report.parse.errors()
    );
    let expected = prefix.len()..prefix.len() + token.len();
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error
                && d.code.as_str() == code
                && d.primary_span.range.to_usize_range() == expected),
        "{text}: expected {code} at {expected:?}, got {:?}",
        report.diagnostics
    );
}

#[test]
fn long_left_associative_chains_preserve_the_final_type() {
    let expression = "1+".repeat(2048) + "1";
    error(
        &format!("class Example {{ boolean f() {{ return «{expression}»; }} }}"),
        "type/incompatible-assignment",
    );
}

#[test]
fn conversions_overloads_and_poly_expressions() {
    pass(
        "class Example { interface Fn<T> { T f(T n); } void run(){ Fn<Fn<String>> nested = x -> y -> y; } }",
    );
    error(
        "class Example { interface Fn<T> { T f(T n); } void run(){ Fn<Integer> f = «(int n) -> n»; } }",
        "type/incompatible-lambda",
    );
    error(
        "class Example { interface Fn { String f(); } void run(){ Fn f = () -> «1»; } }",
        "type/incompatible-assignment",
    );
    pass("class Example { <T> T make(){return null;} String s(){return make();} }");
    error(
        "interface F { int apply(int n); } class Example { static String wrong(int x){ return null; } void run(){ F f = «Example::wrong»; } }",
        "type/incompatible-method-reference",
    );
    error(
        "class Example { <T> T id(T value){return value;} String run(){return «id(1)»;} }",
        "type/incompatible-assignment",
    );
    error(
        "class Example { void f(String s){} void g(){ «f(1)»; } }",
        "type/no-applicable-overload",
    );
    pass(
        "class Example { boolean test(Object o,int n){return o instanceof String && n>2;} String cast(Object o){return (String)o;} }",
    );
    pass("class Example { long f(int x) { return x; } Object box() { return 42; } }");
    error(
        "class Example { int f() { return «true»; } }",
        "type/incompatible-assignment",
    );
    pass(
        "class Example { int f(long n){return 1;} String f(Integer n){return null;} String f(int... ns){return null;} int choose(){return f(1);} }",
    );
    error(
        "class Example { void f(String a) {} void f(Integer a) {} void g() { «f(null)»; } }",
        "type/ambiguous-call",
    );
    pass(
        "interface Fn { int apply(int n); } class Example { static int twice(int n){return n+n;} int go(Fn f){return f.apply(1);} void run(){go(x -> x + 1); go(Example::twice);} }",
    );
    pass(
        "class Example<T extends Comparable<T>> { <U> U identity(U u) { return u; } void run(boolean b) { var value = identity(b ? \"a\" : \"b\"); } }",
    );
    pass(
        "class Box<T> {} class Example { void f(Box<? extends Number> b){ Box<?> any=b; Box<String> s=new Box<>(); } }",
    );
}

#[test]
fn java_features_and_pattern_coverage() {
    pass(
        "record Pair(int a, int b) {} class Example { int f(Pair p) { return switch (p) { case Pair(int a, int b) -> a+b; }; } }",
    );
    pass(
        "sealed interface Shape permits Circle, Square {} record Circle(int r) implements Shape {} final class Square implements Shape {} class Example { int f(Shape s) { return switch(s){ case Circle c -> 1; case Square q -> 2; }; } }",
    );
    error(
        "enum E { A, B } class Example { int f(E e) { return «switch(e) { case A -> 1; }»; } }",
        "type/non-exhaustive-switch",
    );
    error(
        "class Example { int f(Object o) { return switch(o){ case Object v -> 1; case «String s» -> 2; }; } }",
        "type/dominated-pattern",
    );
    pass("import module java.base; void main() { var message = \"hello\"; IO.println(message); }");
    pass("class Example { final int x; Example(int n) { this.x = n; super(); } }");
    error(
        "class Example { Example() { Object leak = «this»; super(); } }",
        "semantic/constructor-prologue",
    );
    error(
        "sealed class Base permits Good {} final class Good extends Base {} final class «Bad» extends Base {}",
        "semantic/not-permitted",
    );
    error(
        "class Base { final void run(){} } class Sub extends Base { void «run»(){} }",
        "semantic/override-final",
    );
}

#[test]
fn varargs_checks_nullability_of_every_expanded_argument() {
    error(
        "@NullMarked class Example { void take(String... xs) {} \
         void f(@Nullable String x) { take(\"a\", «x»); } }",
        "nullness/nullable-assignment",
    );
    pass(
        "@NullMarked class Example { void take(String... xs) {} \
         void f() { take(\"a\", \"b\"); } }",
    );
}

#[test]
fn null_flow_assignment_and_checked_exceptions() {
    pass(
        "@NullMarked class Example { void f(@Nullable String text) { if(text!=null) text.length(); } }",
    );
    error(
        "// 中文 🚀\n@NullMarked class Example { void f(@Nullable String text) { «text».length(); } }",
        "nullness/nullable-dereference",
    );
    error(
        "@NullMarked class Example { String f() { return «null»; } }",
        "nullness/nullable-assignment",
    );
    error(
        "class Example { int f() { int x; return «x»; } }",
        "type/unassigned-variable",
    );
    error(
        "class Example { final int «x»; Example(boolean flag){ if(flag) x=1; } }",
        "type/unassigned-final-field",
    );
    error(
        "class Example { void f() { throw new «Exception»(); } }",
        "type/unhandled-exception",
    );
    pass(
        "class Example { void f() { try { throw new java.io.IOException(); } catch(java.io.IOException | IllegalStateException ex) {} } }",
    );
}

#[test]
fn documentation_and_static_imports_are_semantic_uses() {
    let report = analyze(
        include_str!("../../../tests/conformance/mandatory/References.java"),
        CompilationView::default(),
    );
    assert_eq!(
        report
            .imports
            .iter()
            .map(|i| i.safe_to_remove)
            .collect::<Vec<_>>(),
        [false, false, false, false, true]
    );
}

#[test]
fn platform_release_and_source_target_have_different_apis() {
    let Some(home) = std::env::var_os("JAVA_HOME").map(std::path::PathBuf::from) else {
        return;
    };
    let metadata = std::fs::read_to_string(home.join("release")).expect("JDK metadata");
    let version = metadata
        .lines()
        .find_map(|l| l.strip_prefix("JAVA_VERSION=\""))
        .and_then(|v| v.split(['.', '"', '-']).next())
        .and_then(|s| s.parse::<u16>().ok())
        .expect("JDK version");
    if !(21..=25).contains(&version) {
        return;
    }
    let host = ReleaseTarget::try_new(version).expect("host");
    let source =
        "import java.util.SequencedCollection; class Example { SequencedCollection<String> c; }";
    for (release, mode, visible) in [
        (
            ReleaseTarget::JAVA_8,
            PlatformApiMode::HistoricalRelease(ReleaseTarget::JAVA_8),
            false,
        ),
        (
            ReleaseTarget::JAVA_21,
            PlatformApiMode::for_release(host, ReleaseTarget::JAVA_21).expect("Java 21"),
            true,
        ),
        (
            ReleaseTarget::JAVA_8,
            PlatformApiMode::SourceTargetOnly {
                source: ReleaseTarget::JAVA_8,
                target: ReleaseTarget::JAVA_8,
            },
            true,
        ),
    ] {
        let report = analyze(
            source,
            CompilationView {
                release,
                source_level: release,
                mode,
                host_release: Some(host),
                jdk_home: Some(home.clone()),
                complete: true,
                ..CompilationView::default()
            },
        );
        let errors: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert_eq!(errors.is_empty(), visible, "{mode:?}: {errors:?}");
        if !visible {
            assert_eq!(errors[0].code.as_str(), "semantic/unresolved-import");
            assert_eq!(
                errors[0].primary_span.range.slice(source),
                Some("import java.util.SequencedCollection;")
            );
        }
    }
}

#[test]
fn named_modules_respect_qualified_exports() {
    let mut host = AnalysisHost::default();
    let api = host.add_module(CompilationView {
        module_id: "lib".into(),
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        api,
        "lib/module-info.java".into(),
        Arc::from("module lib { exports api to client; }"),
    );
    host.add_file(
        api,
        "lib/api/Public.java".into(),
        Arc::from("package api; public class Public {}"),
    );
    host.add_file(
        api,
        "lib/hidden/Secret.java".into(),
        Arc::from("package hidden; public class Secret {}"),
    );
    let client = host.add_module(CompilationView {
        module_id: "client".into(),
        dependencies: vec!["lib".into()],
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        client,
        "client/module-info.java".into(),
        Arc::from("module client { requires lib; }"),
    );
    let source = "import api.Public; import hidden.Secret; class User { Public p; Secret s; }";
    let file = host.add_file(client, "client/User.java".into(), Arc::from(source));
    let report = host.snapshot().session().check_file(file);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code.as_str(), "semantic/unresolved-import");
    assert_eq!(
        errors[0].primary_span.range.slice(source),
        Some("import hidden.Secret;")
    );
}

#[test]
fn direct_source_visibility_does_not_follow_dependency_edges() {
    let mut host = AnalysisHost::default();
    let module_c = host.add_module(CompilationView {
        module_id: "c".into(),
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        module_c,
        "c/C.java".into(),
        Arc::from("package c; public class C {}"),
    );
    let module_b = host.add_module(CompilationView {
        module_id: "b".into(),
        dependencies: vec!["c".into()],
        complete: true,
        ..CompilationView::default()
    });
    let b_file = host.add_file(
        module_b,
        "b/B.java".into(),
        Arc::from("package b; import c.C; class B { C c; }"),
    );
    let transitive = host.add_module(CompilationView {
        module_id: "transitive".into(),
        dependencies: vec!["b".into()],
        complete: true,
        ..CompilationView::default()
    });
    let direct = host.add_module(CompilationView {
        module_id: "direct".into(),
        dependencies: vec!["b".into()],
        source_visibility: jux_sema::SourceVisibility::Direct,
        complete: true,
        ..CompilationView::default()
    });
    let listed = host.add_module(CompilationView {
        module_id: "listed".into(),
        dependencies: vec!["b".into(), "c".into()],
        source_visibility: jux_sema::SourceVisibility::Direct,
        complete: true,
        ..CompilationView::default()
    });
    let source = Arc::from("import c.C; class User { C c; }");
    let transitive_file = host.add_file(
        transitive,
        "transitive/User.java".into(),
        Arc::clone(&source),
    );
    let direct_file = host.add_file(direct, "direct/User.java".into(), Arc::clone(&source));
    let listed_file = host.add_file(listed, "listed/User.java".into(), source);
    let snapshot = host.snapshot();
    let session = snapshot.session();
    for (file, unresolved) in [
        (transitive_file, false),
        (b_file, false),
        (direct_file, true),
        (listed_file, false),
    ] {
        let report = session.check_file(file);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "semantic/unresolved-import"),
            unresolved,
            "{:?}",
            report.diagnostics
        );
    }
}

#[test]
fn array_initializers_require_a_target_array_type() {
    pass("class Example { void f() { int[] values = {1, 2}; } }");
    error(
        "class Example { void f() { var y = «{}»; } }",
        "type/missing-target",
    );
    error(
        "class Example { void f() { int y = «{1}»; } }",
        "type/incompatible-assignment",
    );
}

#[test]
fn strict_and_incomplete_compilation_views() {
    let text = "import third.party.Widget; class Example { Widget widget; }";
    pass(text);
    let strict = CompilationView {
        complete: true,
        ..CompilationView::default()
    };
    let report = analyze(text, strict);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "semantic/unresolved-import"
                && d.primary_span
                    .range
                    .slice(text)
                    .is_some_and(|s| s.contains("Widget"))),
        "{:?}",
        report.diagnostics
    );
    let text = "record Example(int n) {}";
    let report = analyze(
        text,
        CompilationView {
            source_level: ReleaseTarget::JAVA_8,
            mode: PlatformApiMode::HistoricalRelease(ReleaseTarget::JAVA_8),
            ..CompilationView::default()
        },
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "semantic/unsupported-feature"
                && d.primary_span.range.slice(text) == Some("record"))
    );
}

//! Import scopes and inherited static member lookup.

mod common;
use common::{error, pass};

#[test]
fn unnamed_package_types_cannot_be_imported() {
    error(
        "import Dummy«;» class Dummy {}",
        "semantic/unresolved-import",
    );
    pass("package p; import p.Dummy; class Dummy {}");
}

#[test]
fn single_static_and_ordinary_type_imports_conflict() {
    error(
        "package p; import static p.A.X; «import p.B.X;» class A { static class X {} } class B { static class X {} }",
        "semantic/conflicting-import",
    );
    error(
        "package p; import p.B.X; «import static p.A.X;» class A { static class X {} } class B { static class X {} }",
        "semantic/conflicting-import",
    );
    pass("package p; import p.A.X; import static p.A.X; class A { static class X {} }");
}

#[test]
fn inherited_member_types_resolve_through_subclass_and_static_import() {
    pass(
        "package p; import static p.Child.*; class Base { interface I {} } class Child extends Base {} class Use implements I { Child.I value; }",
    );
}

#[test]
fn on_demand_import_requires_the_package_itself() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let view = host.add_module(CompilationView {
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        view,
        "C.java".into(),
        Arc::from("package parent.child; public class C {}"),
    );
    host.add_file(
        view,
        "package-info.java".into(),
        Arc::from("package empty;"),
    );
    let file = host.add_file(
        view,
        "Example.java".into(),
        Arc::from("import parent.*; import parent.child.*; import empty.*; class Example {}"),
    );
    let report = host.snapshot().session().check_file(file);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "semantic/unresolved-import")
        .collect();
    assert_eq!(errors.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(errors[0].primary_span.range.to_usize_range(), 0..6);
}

#[test]
fn legacy_sources_observe_parent_packages_of_source_packages() {
    use jux_base::ReleaseTarget;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let view = host.add_module(CompilationView {
        source_level: ReleaseTarget::JAVA_8,
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        view,
        "C.java".into(),
        Arc::from("package parent.child; class C {}"),
    );
    let file = host.add_file(
        view,
        "Use.java".into(),
        Arc::from("import parent.*; class Use {}"),
    );
    let report = host.snapshot().session().check_file(file);
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() != "semantic/unresolved-import"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn on_demand_type_ambiguity_is_reported_at_expression_receiver() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let view = host.add_module(CompilationView::default());
    host.add_file(
        view,
        "A.java".into(),
        Arc::from("package a; public class Shared { public static void f() {} }"),
    );
    host.add_file(
        view,
        "B.java".into(),
        Arc::from("package b; public class Shared { public static void f() {} }"),
    );
    let file = host.add_file(
        view,
        "Use.java".into(),
        Arc::from("import a.*; import b.*; class Use { void f() { Shared.f(); } }"),
    );
    let report = host.snapshot().session().check_file(file);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "semantic/ambiguous-type"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn distinct_static_fields_are_ambiguous() {
    error(
        "package p; import static p.A.*; import static p.B.*; import static p.A.*; interface A { int K = 1; } interface B { int K = 2; } class X { int x = «K»; }",
        "semantic/ambiguous-member",
    );
}

#[test]
fn duplicate_paths_to_one_declaration_are_not_ambiguous() {
    pass(
        "package p; import static p.A.*; import static p.B.*; interface A { int K = 1; } interface B extends A {} class X { int x = K; }",
    );
}

#[test]
fn inherited_fields_from_unrelated_parents_are_ambiguous() {
    error(
        "class X { interface A { int n = 0; } static class B { static int n; } static class C extends B implements A {} int x = C.«n»; }",
        "semantic/ambiguous-member",
    );
}

#[test]
fn identical_imported_methods_are_ambiguous() {
    error(
        "package p; import static p.A.f; import static p.B.f; class A { static void f(int x) {} } class B { static void f(int x) {} } class X { void x() { «f»(1); } }",
        "semantic/ambiguous-member",
    );
}

#[test]
fn a_local_variable_shadows_imported_fields() {
    pass(
        "package p; import static p.A.*; import static p.B.*; interface A { int n = 1; } interface B { int n = 2; } class X { void x() { int n = 3; int y = n; } }",
    );
}

#[test]
fn member_types_are_not_in_scope_in_their_owners_header() {
    error(
        "class X<T extends «Y»> { static class Y {} }",
        "semantic/unresolved-type",
    );
    error(
        "class P { interface I {} } class X extends P implements «I» {}",
        "semantic/unresolved-type",
    );
    pass("class Outer { static class Y {} class X<T extends Y> {} }");
}

#[test]
fn inaccessible_type_import_does_not_extend_scope_into_header() {
    error(
        "package p; import p.X.N.*; class X { static class N<T extends «I»> { private static class I {} } }",
        "semantic/unresolved-type",
    );
}

#[test]
fn package_name_does_not_conflict_with_its_own_type() {
    use jux_diagnostics::Severity;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let view = host.add_module(CompilationView {
        complete: true,
        ..CompilationView::default()
    });
    let file = host.add_file(
        view,
        "Example.java".into(),
        Arc::from("package Example; class Example {}"),
    );
    let report = host.snapshot().session().check_file(file);
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn on_demand_type_import_must_be_canonical() {
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;
    let mut host = AnalysisHost::default();
    let view = host.add_module(CompilationView {
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        view,
        "A.java".into(),
        Arc::from("package q; public class A {}"),
    );
    let file = host.add_file(
        view,
        "Example.java".into(),
        Arc::from("import q.*; import A.*; class Example {}"),
    );
    let report = host.snapshot().session().check_file(file);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "semantic/unresolved-import"),
        "{:?}",
        report.diagnostics
    );
}

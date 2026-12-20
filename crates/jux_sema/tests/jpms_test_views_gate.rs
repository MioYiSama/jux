//! JPMS readability and patched-module visibility under modular test views.

use std::sync::Arc;

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};

fn error_count(report: &FileSemanticReport) -> usize {
    report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .count()
}

fn add_reads_unnamed(options: Vec<String>) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let classpath = host.add_module(CompilationView {
        module_id: "classpath".into(),
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        classpath,
        "/classpath/junit/Assert.java".into(),
        Arc::from("package junit; public class Assert { public static void ok() {} }"),
    );
    let tests = host.add_module(CompilationView {
        module_id: "app.test".into(),
        dependencies: vec!["classpath".into()],
        compiler_options: options,
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        tests,
        "/tests/module-info.java".into(),
        Arc::from("module app.test {}"),
    );
    let file = host.add_file(
        tests,
        "/tests/use/Use.java".into(),
        Arc::from("package use; import junit.Assert; class Use { void f() { Assert.ok(); } }"),
    );
    host.snapshot().session().check_file(file)
}

#[test]
fn add_reads_all_unnamed_enables_classpath_imports_from_modular_tests() {
    let hidden = add_reads_unnamed(Vec::new());
    assert!(
        error_count(&hidden) > 0,
        "without --add-reads, unnamed test classpath must be hidden: {:?}",
        hidden.diagnostics
    );
    let visible = add_reads_unnamed(vec!["--add-reads=app.test=ALL-UNNAMED".into()]);
    assert_eq!(
        error_count(&visible),
        0,
        "--add-reads=app.test=ALL-UNNAMED should allow junit.Assert: {:?}",
        visible.diagnostics
    );
}

fn add_reads_named(options: Vec<String>) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let lib = host.add_module(CompilationView {
        module_id: "lib".into(),
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        lib,
        "/lib/module-info.java".into(),
        Arc::from("module lib { exports api; }"),
    );
    host.add_file(
        lib,
        "/lib/api/Api.java".into(),
        Arc::from("package api; public class Api { public static int value() { return 1; } }"),
    );
    let app = host.add_module(CompilationView {
        module_id: "app".into(),
        dependencies: vec!["lib".into()],
        compiler_options: options,
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        app,
        "/app/module-info.java".into(),
        Arc::from("module app {}"),
    );
    let file = host.add_file(
        app,
        "/app/app/Use.java".into(),
        Arc::from("package app; import api.Api; class Use { int x = Api.value(); }"),
    );
    host.snapshot().session().check_file(file)
}

#[test]
fn add_reads_named_module_grants_readability_for_exported_package() {
    let hidden = add_reads_named(Vec::new());
    assert!(
        error_count(&hidden) > 0,
        "without --add-reads, app must not read exported lib package: {:?}",
        hidden.diagnostics
    );
    let visible = add_reads_named(vec!["--add-reads=app=lib".into()]);
    assert_eq!(
        error_count(&visible),
        0,
        "--add-reads=app=lib should allow api.Api: {:?}",
        visible.diagnostics
    );
}

fn patch_module(options: Vec<String>) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let lib = host.add_module(CompilationView {
        module_id: "lib".into(),
        complete: true,
        ..CompilationView::default()
    });
    host.add_file(
        lib,
        "/lib/module-info.java".into(),
        Arc::from("module lib {}"),
    );
    host.add_file(
        lib,
        "/lib/internal/Secret.java".into(),
        Arc::from(
            "package internal; public class Secret { public static int value() { return 2; } }",
        ),
    );
    // Test sources compiled into the unnamed module with --patch-module=lib=...
    // act as a patch of module `lib` without needing a test module-info.
    let tests = host.add_module(CompilationView {
        module_id: "lib.test".into(),
        dependencies: vec!["lib".into()],
        compiler_options: options,
        complete: true,
        ..CompilationView::default()
    });
    let file = host.add_file(
        tests,
        "/tests/internal/Use.java".into(),
        Arc::from("package internal; class Use { int x = Secret.value(); }"),
    );
    host.snapshot().session().check_file(file)
}

#[test]
fn patch_module_exposes_package_private_module_sources_to_test_view() {
    let hidden = patch_module(Vec::new());
    assert!(
        error_count(&hidden) > 0,
        "without --patch-module, internal package must be hidden: {:?}",
        hidden.diagnostics
    );
    let visible = patch_module(vec!["--patch-module=lib=src/test/java".into()]);
    assert_eq!(
        error_count(&visible),
        0,
        "--patch-module=lib=... should allow internal.Secret: {:?}",
        visible.diagnostics
    );
}

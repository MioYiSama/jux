//! Binary member resolution against isolated javac output directories.

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

fn analyze(library: &str, source: &str) -> FileSemanticReport {
    let dir = tempfile::tempdir().expect("create classpath directory");
    let java = dir.path().join("Library.java");
    std::fs::write(&java, library).expect("write binary fixture");
    let home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let javac = home
        .as_ref()
        .map_or_else(|| PathBuf::from("javac"), |p| p.join("bin/javac"));
    let output = Command::new(javac)
        .args(["-proc:none", "-d"])
        .arg(dir.path())
        .arg(&java)
        .output()
        .expect("run javac");
    assert!(
        output.status.success(),
        "javac: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        classpath: vec![dir.path().to_owned()],
        complete: true,
        ..CompilationView::default()
    });
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    host.snapshot().session().check_file(file)
}

fn errors(report: &FileSemanticReport) -> Vec<&str> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.as_str())
        .collect()
}

#[test]
fn covariant_bridge_is_not_an_overload() {
    let report = analyze(
        "package lib; interface Base { Object get(java.util.List<String> x); } public class Library implements Base { public String get(java.util.List<String> x) { return null; } }",
        "import lib.Library; class Example { String f(Library x) { return x.get(null); } }",
    );
    assert!(errors(&report).is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn bridge_with_erased_parameter_is_not_callable() {
    let report = analyze(
        "package lib; interface Base<T> { T get(T x); } public class Library implements Base<String> { public String get(String x) { return x; } }",
        "import lib.Library; class Example { void f(Library x) { x.get(new Object()); } }",
    );
    assert!(
        errors(&report).contains(&"type/no-applicable-overload"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn genuine_binary_overloads_remain_ambiguous() {
    let report = analyze(
        "package lib; public class Library { public void get(String x) {} public void get(Integer x) {} }",
        "import lib.Library; class Example { void f(Library x) { x.get(null); } }",
    );
    assert!(
        errors(&report).contains(&"type/ambiguous-call"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn inherited_generic_overrides_have_one_signature() {
    let report = analyze(
        "package lib; interface Base { <T extends Number> T get(T x); } public abstract class Library implements Base { public abstract <U extends Number> U get(U x); }",
        "import lib.Library; class Example { Integer f(Library x) { return x.get(1); } }",
    );
    assert!(errors(&report).is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn distinct_generic_bounds_remain_ambiguous() {
    let report = analyze(
        "package lib; public class Library { public <T extends java.io.Serializable> void get(T x) {} public <U extends Cloneable> void get(U x) {} }",
        "import lib.Library; class Example { void f(Library x) { x.get(null); } }",
    );
    assert!(
        errors(&report).contains(&"type/ambiguous-call"),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn class_path_in_the_unnamed_package_includes_inherited_member_types() {
    let report = analyze(
        "public class Library { protected static class Visible {} private static class Hidden {} public @interface Marker {} }",
        "class Example extends Library { @Marker Visible yes; Hidden no; }",
    );
    let messages: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(messages, ["cannot resolve type Hidden"]);
}

#[test]
fn nested_binary_owner_in_static_import() {
    let report = analyze(
        "package lib; public class Library { public enum Choice { FIRST } }",
        "import static lib.Library.Choice.FIRST; import lib.Library.*; class Example { Choice value = FIRST; }",
    );
    assert!(errors(&report).is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn imported_source_parameter_resolves_inherited_binary_member_type() {
    let dir = tempfile::tempdir().expect("create classpath directory");
    let fixtures = [
        (
            "Library.java",
            "package lib; public interface Library { interface Location {} }",
        ),
        (
            "Mid.java",
            "package lib; public class Mid implements Library {}",
        ),
        (
            "Open.java",
            "package lib; public enum Open implements Library.Location { A }",
        ),
    ];
    let paths: Vec<_> = fixtures
        .iter()
        .map(|(name, text)| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).expect("write binary fixture");
            path
        })
        .collect();
    let home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let javac = home
        .as_ref()
        .map_or_else(|| PathBuf::from("javac"), |p| p.join("bin/javac"));
    let output = Command::new(javac)
        .args(["-proc:none", "-d"])
        .arg(dir.path())
        .args(&paths)
        .output()
        .expect("run javac");
    assert!(
        output.status.success(),
        "javac: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        classpath: vec![dir.path().to_owned()],
        complete: true,
        ..CompilationView::default()
    });
    let mfm = host.add_file(
        module,
        "p/Mfm.java".into(),
        Arc::from(
            "package p; import lib.Mid; public class Mfm extends Mid { public void open(Location location) {} }",
        ),
    );
    let usage = host.add_file(
        module,
        "app/Use.java".into(),
        Arc::from(
            "package app; import p.Mfm; import lib.Open; class Use { void f(Mfm m) { m.open(Open.A); } }",
        ),
    );
    let same_file = host.add_file(
        module,
        "p/Same.java".into(),
        Arc::from(
            "package p; import lib.Mid; import lib.Open; class SameMfm extends Mid { void open(Location location) {} } class SameUse { void f(SameMfm m) { m.open(Open.A); } }",
        ),
    );
    let snapshot = host.snapshot();
    let session = snapshot.session();
    session.check_file(mfm);
    for file in [usage, same_file] {
        let report = session.check_file(file);
        assert!(errors(&report).is_empty(), "{:?}", report.diagnostics);
    }
}

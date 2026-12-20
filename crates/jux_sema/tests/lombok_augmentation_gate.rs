//! Java and Lombok members must be resolvable, not merely free of diagnostics.

use jux_base::Utf8Offset;
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport, NavigationTarget};
use jux_syntax::ast::{AstNode, CallExpr};
use std::sync::Arc;

fn analyze_lombok(source: &str) -> FileSemanticReport {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        lombok: true,
        ..CompilationView::default()
    });
    let file = host.add_file(module, "GenericLombok.java".into(), Arc::from(source));
    host.snapshot().session().check_file(file)
}

#[test]
fn spring_lombok_members_and_hierarchical_configuration() {
    let dir = tempfile::tempdir().expect("fixture");
    let src = dir.path().join("src");
    std::fs::create_dir(&src).expect("src");
    std::fs::write(
        dir.path().join("lombok.config"),
        "config.stopBubbling = true\nlombok.accessors.prefix += m\nlombok.log.fieldName = logger\n",
    )
    .expect("parent config");
    std::fs::write(src.join("lombok.config"), "lombok.accessors.chain = true\n")
        .expect("child config");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let source = include_str!("../../../tests/conformance/mandatory/Service.java");
    let file = host.add_file(module, src.join("Service.java"), Arc::from(source));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let report = session.check_file(file);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let class = session.class(file, "Service").expect("source class");
    let methods = &class.declaration.methods;
    for (name, ty) in [
        ("getName", "String"),
        ("setName", "Service"),
        ("isActive", "boolean"),
        ("hashCode", "int"),
        ("toString", "String"),
    ] {
        assert!(
            methods
                .iter()
                .any(|m| m.name == name && m.return_type == ty),
            "{name}: {methods:?}"
        );
    }
    assert!(
        class
            .declaration
            .fields
            .iter()
            .any(|f| f.name == "logger" && f.ty.ends_with("Logger"))
    );
    assert!(class.nested_types.iter().any(|t| {
        t.declaration
            .methods
            .iter()
            .any(|m| m.name == "build" && m.return_type == "Service")
    }));
    let call = report
        .parse
        .syntax()
        .descendants()
        .filter_map(CallExpr::cast)
        .find(|c| c.syntax().to_full_string().contains("getName"))
        .expect("getter call");
    assert!(session.resolve_call(file, &call).is_some());
}

#[test]
fn generic_lombok_builder_and_static_factory_infer_type_arguments() {
    let source = "\
import java.util.List;
import java.util.Map;
@Data @Builder class Page<T> {
    private T item;
    @Singular private List<Map<String, T>> records;
}
@Value(staticConstructor = \"of\") class Box<T> { private T value; }
class Use {
    void f() {
        Page<String> p = Page.<String>builder().item(\"ok\").record(Map.of(\"k\", \"v\")).build();
        String s = p.getItem();
        Box<String> box = Box.of(\"x\");
        String v = box.getValue();
    }
}";
    let report = analyze_lombok(source);
    assert!(report.parse.ok(), "{:?}", report.parse.errors());
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);

    let negative = source
        .replace("String s = p.getItem();", "Integer bad = p.getItem();")
        .replace(
            "Box<String> box = Box.of(\"x\");",
            "Box<Integer> box = Box.of(\"x\");",
        );
    let report = analyze_lombok(&negative);
    let mismatches: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| {
            d.severity == Severity::Error && d.code.as_str() == "type/incompatible-assignment"
        })
        .collect();
    assert!(
        mismatches
            .iter()
            .any(|d| d.message == "cannot assign String to Integer"),
        "{:?}",
        report.diagnostics
    );
    assert!(
        mismatches
            .iter()
            .any(|d| d.message == "cannot assign Box<String> to Box<Integer>"),
        "{:?}",
        report.diagnostics
    );

    let wrong_argument = source.replace(
        "Page.<String>builder().item(\"ok\")",
        "Page.<String>builder().item(42)",
    );
    let report = analyze_lombok(&wrong_argument);
    assert!(
        report.diagnostics.iter().any(|d| {
            d.severity == Severity::Error
                && d.code.as_str() == "type/no-applicable-overload"
                && d.message.contains("item")
        }),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn record_accessor_navigates_to_its_component() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "record Point(int x) { int twice() { return x() * 2; } }";
    let file = host.add_file(module, "Point.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let offset = Utf8Offset::try_from_usize(text.find("x()").expect("accessor")).expect("offset");
    let targets = session.goto_definition(file, offset);
    let [NavigationTarget::Source { range, .. }] = targets.as_slice() else {
        panic!("wrong target {targets:?}")
    };
    assert_eq!(range.start().as_usize(), text.find('x').expect("component"));
}

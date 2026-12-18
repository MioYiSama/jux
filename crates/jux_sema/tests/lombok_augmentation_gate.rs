//! Java and Lombok members must be resolvable, not merely free of diagnostics.

use jux_base::Utf8Offset;
use jux_sema::{AnalysisHost, CompilationView, NavigationTarget};
use jux_syntax::ast::{AstNode, CallExpr};
use std::sync::Arc;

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

//! Cursor queries and document lifecycle preserve snapshot identities.

use std::sync::Arc;

use jux_base::Utf8Offset;
use jux_sema::{AnalysisHost, CompilationView, NavigationTarget};

fn offset(text: &str, needle: &str) -> Utf8Offset {
    Utf8Offset::try_from_usize(text.find(needle).expect("fixture marker")).expect("offset")
}

#[test]
fn removed_file_can_be_registered_again_without_stale_declarations() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Editor.java".into(), Arc::from("class Old {}"));
    {
        let snapshot = host.snapshot();
        assert_eq!(snapshot.session().decl_shape(file).types[0].name, "Old");
    }
    host.remove_file(file);
    {
        let snapshot = host.snapshot();
        assert!(!snapshot.session().files().any(|id| id == file));
    }
    let restored = host.add_file(module, "Editor.java".into(), Arc::from("class New {}"));
    let snapshot = host.snapshot();
    assert_eq!(restored, file);
    assert_eq!(snapshot.session().decl_shape(file).types[0].name, "New");
}

#[test]
fn declarations_resolve_and_local_shadowing_does_not_resolve_as_field() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "class Example { int value; int f(int value) { return value; } }";
    let file = host.add_file(module, "Example.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let declaration = session
        .symbol_at(file, offset(text, "value;"))
        .expect("field declaration");
    assert!(matches!(declaration.target, NavigationTarget::Source { file: id, .. } if id == file));
    assert!(session.symbol_at(file, offset(text, "value) ")).is_none());
    assert!(session.symbol_at(file, offset(text, "value; }")).is_none());
}

#[test]
fn field_references_follow_receiver_type_and_unresolved_receivers_do_not_guess() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "class A { int value; } class B { int value; int f(A a, Missing m) { return a.value + m.value; } }";
    let file = host.add_file(module, "A.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let use_offset =
        Utf8Offset::try_from_usize(text.find("a.value").expect("resolved reference") + 2)
            .expect("offset");
    let resolved = session.symbol_at(file, use_offset).expect("resolved field");
    let NavigationTarget::Source { range, .. } = resolved.target else {
        panic!("expected source field")
    };
    assert_eq!(
        range.start().as_usize(),
        text.find("value").expect("field declaration")
    );
    let unresolved =
        Utf8Offset::try_from_usize(text.find("m.value").expect("unresolved reference") + 2)
            .expect("offset");
    assert!(session.symbol_at(file, unresolved).is_none());
}

#[test]
fn expected_types_follow_argument_and_assignment_slots() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text =
        "class A { void take(String s) {} void f() { String x = null; x = null; take(x); } }";
    let file = host.add_file(module, "A.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    for marker in ["null; x", "null; take", "x); }"] {
        assert_eq!(
            session
                .body_facts(file, offset(text, marker))
                .and_then(|facts| facts.expected_type)
                .as_deref(),
            Some("String"),
            "{marker}"
        );
    }
}

#[test]
fn source_override_families_include_siblings_and_same_package_methods() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "class Base { public void run() {} void hidden() {} } class Left extends Base { public void run() {} void hidden() {} } class Right extends Base { public void run() {} }";
    let file = host.add_file(module, "Base.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let map = session.source_map(file);
    let family = session
        .override_family(file, map.method_spans[1][0].name_range)
        .expect("public family");
    assert_eq!(family.len(), 3);
    assert!(session.overrides(file, 1, 0, file, 0, 0));
    assert!(
        session
            .override_family(file, map.method_spans[0][1].name_range)
            .is_some_and(|family| family.len() == 2)
    );
}

#[test]
fn closing_overlay_restores_disk_content() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("Editor.java");
    std::fs::write(&path, "class Disk {} ").expect("disk source");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, path, Arc::from("class Overlay {}"));
    host.set_disk_or_overlay(file).expect("restore disk");
    let snapshot = host.snapshot();
    assert_eq!(snapshot.session().decl_shape(file).types[0].name, "Disk");
}

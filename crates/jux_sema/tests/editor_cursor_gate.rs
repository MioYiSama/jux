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

#[test]
fn enum_constants_resolve_at_declarations_and_references() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "enum Color { RED, GREEN }\nclass Example {\n    Color c = Color.RED;\n    int f() {\n        switch (c) {\n            case RED: return 1;\n            case Color.GREEN: return 2;\n            default: return 0;\n        }\n    }\n}\n";
    let file = host.add_file(module, "Color.java".into(), Arc::from(text));
    {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let declaration = text.find("RED").expect("enum declaration");
        let usage = text.find("Color.RED").expect("qualified usage") + "Color.".len();
        let case_red = text.find("case RED").expect("unqualified case") + "case ".len();
        let case_green =
            text.find("case Color.GREEN").expect("qualified case") + "case Color.".len();
        for offset in [declaration, usage, case_red, case_green] {
            let offset = Utf8Offset::try_from_usize(offset + 1).expect("offset");
            let resolution = session
                .symbol_at(file, offset)
                .expect("enum constant resolves");
            let NavigationTarget::Source { range, .. } = resolution.target else {
                panic!("expected source enum constant")
            };
            let expected = if offset.as_usize() == case_green + 1 {
                text.find("GREEN").expect("GREEN declaration")
            } else {
                declaration
            };
            assert_eq!(range.start().as_usize(), expected);
        }
    }

    let unqualified = "enum Direction { NORTH, SOUTH; Direction self() { return NORTH; } }";
    let file = host.add_file(module, "Direction.java".into(), Arc::from(unqualified));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let usage = Utf8Offset::try_from_usize(
        unqualified.find("return NORTH").expect("unqualified use") + "return ".len() + 1,
    )
    .expect("offset");
    let resolution = session
        .symbol_at(file, usage)
        .expect("unqualified enum constant resolves");
    let NavigationTarget::Source { range, .. } = resolution.target else {
        panic!("expected source enum constant")
    };
    assert_eq!(
        range.start().as_usize(),
        unqualified.find("NORTH").expect("enum declaration")
    );
}

#[test]
fn source_enum_constants_resolve_through_static_imports() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    host.add_file(
        module,
        "Mode.java".into(),
        Arc::from("package p; public enum Mode { ON, OFF }"),
    );
    let text = "package p; import static p.Mode.ON; class Use { Mode m = ON; }";
    let file = host.add_file(module, "Use.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let offset = Utf8Offset::try_from_usize(
        text.find("= ON").expect("static import usage") + "= ".len() + 1,
    )
    .expect("offset");
    let resolution = session
        .symbol_at(file, offset)
        .expect("static-imported enum constant resolves");
    let NavigationTarget::Source { file: target, .. } = resolution.target else {
        panic!("expected source enum constant");
    };
    assert_ne!(target, file);
}

#[test]
fn annotation_arguments_resolve_source_enum_constants() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "enum Level { LOW, HIGH }\n@interface Pick { Level value(); }\nclass Example {\n    @Pick(Level.HIGH) Level field;\n    void f() {\n        @Pick(Level.LOW) Level local = Level.LOW;\n    }\n}\n";
    let file = host.add_file(module, "Level.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    for (marker, declaration) in [("@Pick(Level.HIGH)", "HIGH"), ("@Pick(Level.LOW)", "LOW")] {
        let start = text.find(marker).expect("annotation fixture");
        let offset = Utf8Offset::try_from_usize(
            start + text[start..].rfind(declaration).expect("enum constant"),
        )
        .expect("offset");
        let resolution = session
            .symbol_at(file, offset)
            .expect("annotation enum constant resolves");
        let NavigationTarget::Source { range, .. } = resolution.target else {
            panic!("expected source enum constant");
        };
        assert_eq!(
            range.start().as_usize(),
            text.find(declaration).expect("enum declaration")
        );
    }
}

#[test]
fn type_parameters_resolve_declarations_and_uses() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "class Box<T> {\n    T value;\n    <U> U id(U input) { return input; }\n}\nclass Bounded<T extends Comparable<T>> {}\nclass Ctor { <V> Ctor(V input) {} }\n";
    let file = host.add_file(module, "Box.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let t_decl = text.find("Box<T>").expect("class parameter") + "Box<".len();
    let t_field = text.find("T value").expect("field type");
    let u_decl = text.find("<U>").expect("method parameter") + 1;
    let u_return = text.find("U id").expect("method return type");
    let u_param = text.find("(U input)").expect("method parameter type") + 1;
    let bound_decl = text.find("T extends").expect("bounded parameter");
    let bound_use = text.find("Comparable<T>").expect("parameter bound") + "Comparable<".len();
    let ctor_decl = text.find("<V>").expect("constructor parameter") + 1;
    let ctor_use = text.find("(V input)").expect("constructor parameter type") + 1;
    for (offset, expected, label) in [
        (t_decl, t_decl, "class declaration"),
        (t_field, t_decl, "field type"),
        (u_decl, u_decl, "method declaration"),
        (u_return, u_decl, "method return type"),
        (u_param, u_decl, "method parameter type"),
        (bound_decl, bound_decl, "bounded declaration"),
        (bound_use, bound_decl, "bound reference"),
        (ctor_decl, ctor_decl, "constructor declaration"),
        (ctor_use, ctor_decl, "constructor parameter type"),
    ] {
        let offset = Utf8Offset::try_from_usize(offset).expect("offset");
        let resolution = session
            .symbol_at(file, offset)
            .unwrap_or_else(|| panic!("{label} resolves"));
        let NavigationTarget::Source { range, .. } = resolution.target else {
            panic!("expected source type parameter for {label}");
        };
        assert_eq!(range.start().as_usize(), expected, "{label}");
    }
}

#[test]
fn static_method_qualifiers_resolve_to_their_class_declarations() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let text = "package p; class Helper { static int value() { return 1; } } class Example { int f() { return Helper.value() + p.Helper.value(); } }";
    let file = host.add_file(module, "Example.java".into(), Arc::from(text));
    {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let use_offset =
            Utf8Offset::try_from_usize(text.rfind("Helper").expect("static qualifier"))
                .expect("offset");
        let resolution = session
            .symbol_at(file, use_offset)
            .expect("static qualifier resolves");
        let NavigationTarget::Source { range, .. } = resolution.target else {
            panic!("expected source class")
        };
        assert_eq!(
            range.start().as_usize(),
            text.find("Helper").expect("class declaration")
        );
    }

    let nested = "class Outer { static class Inner { static void run() {} } } class Use { void f() { Outer.Inner.run(); } }";
    let file = host.add_file(module, "Nested.java".into(), Arc::from(nested));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    for (needle, declaration) in [("Outer.Inner", "class Outer"), ("Inner.run", "class Inner")] {
        let offset = Utf8Offset::try_from_usize(nested.find(needle).expect("nested static call"))
            .expect("offset");
        let offset = if needle == "Inner.run" {
            Utf8Offset::new(offset.as_u32() + 1)
        } else {
            offset
        };
        let resolution = session
            .symbol_at(file, offset)
            .expect("nested qualifier resolves");
        let NavigationTarget::Source { range, .. } = resolution.target else {
            panic!("expected source class for {needle}")
        };
        assert_eq!(
            range.start().as_usize(),
            nested.find(declaration).expect("class declaration") + "class ".len()
        );
    }
}

fn cursor_locals(text: &str, needle: &str) -> Vec<(String, String)> {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    snapshot
        .session()
        .body_facts(file, offset(text, needle))
        .expect("cursor context")
        .locals
}

#[test]
fn for_init_local_visible_inside_loop_not_after() {
    let text = "class A { void f() { for (int i = 0; i < 1; i++) { i = 1; } i = 2; } }";
    let inside = cursor_locals(text, "i = 1;");
    assert!(
        inside.iter().any(|(name, ty)| name == "i" && ty == "int"),
        "{inside:?}"
    );
    let outside = cursor_locals(text, "i = 2;");
    assert!(!outside.iter().any(|(name, _)| name == "i"), "{outside:?}");
}

#[test]
fn catch_param_visible_in_catch_body_not_after() {
    let text =
        "class A { void f() { try { } catch (RuntimeException e) { e.toString(); } int x = 0; } }";
    let inside = cursor_locals(text, "e.toString");
    assert!(
        inside
            .iter()
            .any(|(name, ty)| name == "e" && ty == "RuntimeException"),
        "{inside:?}"
    );
    let outside = cursor_locals(text, "int x");
    assert!(!outside.iter().any(|(name, _)| name == "e"), "{outside:?}");
}

#[test]
fn lambda_param_visible_in_lambda_body_not_after() {
    let text = "class A { void f() { java.util.function.IntUnaryOperator f = (int x) -> x + 1; int y = 0; } }";
    let inside = cursor_locals(text, "x + 1");
    assert!(
        inside.iter().any(|(name, ty)| name == "x" && ty == "int"),
        "{inside:?}"
    );
    let outside = cursor_locals(text, "int y");
    assert!(!outside.iter().any(|(name, _)| name == "x"), "{outside:?}");

    // Untyped lambda parameter inference is not exposed by BodyInferenceResult,
    // so it is omitted rather than fabricated with a placeholder type.
    let untyped = "class A { void f() { java.util.function.IntUnaryOperator g = x -> x; } }";
    let body = Utf8Offset::try_from_usize(
        untyped.find("-> x").expect("untyped lambda body") + "-> ".len(),
    )
    .expect("offset");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(untyped));
    let snapshot = host.snapshot();
    let locals = snapshot
        .session()
        .body_facts(file, body)
        .expect("cursor context")
        .locals;
    assert!(!locals.iter().any(|(name, _)| name == "x"), "{locals:?}");
}

#[test]
fn block_local_does_not_escape_cursor_locals() {
    let text = "class A { void f() { { int block = 0; block++; } block = 1; } }";
    let inside = cursor_locals(text, "block++;");
    assert!(
        inside
            .iter()
            .any(|(name, ty)| name == "block" && ty == "int"),
        "{inside:?}"
    );
    let outside = cursor_locals(text, "block = 1");
    assert!(
        !outside.iter().any(|(name, _)| name == "block"),
        "{outside:?}"
    );
}

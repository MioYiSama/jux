//! Receiver inference for bound and unbound method references.

use std::sync::Arc;

use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};

fn errors(source: &str) -> Vec<String> {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, "Example.java".into(), Arc::from(source));
    host.snapshot()
        .session()
        .check_file(file)
        .diagnostics
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| diagnostic.code.as_str().to_owned())
        .collect()
}

#[test]
fn reference_receivers_include_nested_references_and_arrays() {
    let source = r"
        class Example {
            interface Factory { Example make(); }
            interface Copier { Object copy(int[] a); }
            interface IntFactory { int make(); }
            class Outer { class Inner { int value() { return 1; } } }
            void nested() { IntFactory f = new Outer().new Inner()::value; }
            static void test() {
                Factory f = ((Factory) Example::new)::make;
                Copier c = int[]::clone;
            }
        }
    ";
    let diagnostics = errors(source);
    assert!(
        !diagnostics
            .iter()
            .any(|code| code.contains("method-reference")),
        "{diagnostics:?}"
    );
}

#[test]
fn intersection_receiver_and_generic_descriptor_keep_all_bounds() {
    let source = r"
        class Example {
            interface A { void a(); }
            interface B { void b(); }
            interface Action { void run(); }
            interface Generic { <T extends Object & A> void apply(T value); }
            static <T extends A> void accept(T value) {}
            void test(Object value) {
                Action action = ((A & B) value)::b;
                Generic generic = Example::accept;
            }
        }
    ";
    let diagnostics = errors(source);
    assert!(
        !diagnostics
            .iter()
            .any(|code| code.contains("method-reference")),
        "{diagnostics:?}"
    );
}

#[test]
fn array_clone_reference_rejects_wrong_parameter_and_result() {
    let source = r"
        class Example {
            interface BadArg { Object copy(String a); }
            interface BadResult { String copy(int[] a); }
            BadArg a = int[]::clone;
            BadResult b = int[]::clone;
        }
    ";
    let diagnostics = errors(source);
    assert_eq!(
        diagnostics
            .iter()
            .filter(|code| *code == "type/incompatible-method-reference")
            .count(),
        2,
        "{diagnostics:?}"
    );
}

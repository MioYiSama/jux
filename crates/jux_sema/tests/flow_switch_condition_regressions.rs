//! Definite assignment on boolean switch result paths.

mod common;

use common::{error, pass};

#[test]
fn switch_boolean_results_preserve_definite_assignment() {
    pass(
        "class C { void f(int n) { int x; if (switch (n) { case 0: yield (x = 1) == 1; default: yield false; } && x == 1) {} } }",
    );
    pass(
        "class C { void f(int n) { int x; if (switch (n) { case 0 -> (x = 1) == 1; default -> false; } && x == 1) {} } }",
    );
    error(
        "class C { void f(int n) { int x; if (switch (n) { case 0 -> (x = 1) == 1; default -> true; } && «x» == 1) {} } }",
        "type/unassigned-variable",
    );
}

#[test]
fn enhanced_exhaustive_switch_cannot_complete_without_a_break() {
    pass(
        "class C { int f(Object o) { switch (o) { case String s -> { return 1; } case Object x -> { return 2; } } } }",
    );
    error(
        "class C { enum E { A, B } int f(E e) «{ switch (e) { case A: return 1; case B: return 2; } }» }",
        "type/missing-return",
    );
}

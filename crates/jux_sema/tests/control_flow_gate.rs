//! Definite assignment and abrupt control flow.

mod common;
use common::{error, pass};

#[test]
fn constants_resources_and_captures() {
    pass("class Example { void f() { for (final boolean b; (b = true) && false; ); } }");
    pass("class Example { void f() { final int i; while (true) if (false) i = 1; } }");
    pass("class Example { void f() { int x; if (false) { int y = x; } } }");
    pass("class Example { static int map(int x) { return x; } void f() { int map = map(1); } }");
    pass(
        "interface F { int get(); } class Example { F f(boolean b) { int x; if (b) x = 1; else x = 2; return () -> x; } }",
    );
    error(
        "interface F { int get(); } class Example { F f(boolean b) { int x; if (b) x = 1; return () -> «x»; } }",
        "type/unassigned-variable",
    );
    error(
        "interface F { int get(); } class Example { F f() { int x = 1; x = 2; return () -> «x»; } }",
        "type/not-effectively-final",
    );
    error(
        "interface F { int get(); } class Example { F f(int x) { F r = () -> «x»; x++; return r; } }",
        "type/not-effectively-final",
    );
    error(
        "interface F { int get(); } class Example { F f() { int x; return () -> «x» = 1; } }",
        "type/not-effectively-final",
    );
    error(
        "class Example { void f() { int x; new Object() { int get() { return «x»; } }; } }",
        "type/unassigned-variable",
    );
    error(
        "class Example implements AutoCloseable { public void close() {} void f() { Example x; try («x») {} } }",
        "type/unassigned-variable",
    );
    error(
        "class Example implements AutoCloseable { public void close() {} void f(Example x) { try («x») {} x = null; } }",
        "type/not-effectively-final",
    );
}

#[test]
fn conditional_boolean_facts_and_assertion_failures() {
    pass(
        "class Example { void f(boolean t, boolean f) { boolean b; if ((t && (b = t)) ? t : t && (b = f)) { boolean x = b; } } }",
    );
    pass(
        "class Example { void f(boolean t, boolean f) { boolean b; if ((t || (b = f)) ? t && (b = t) : f) { boolean x = b; } } }",
    );
    pass(
        "class Example { void f(boolean t, boolean f) { boolean b; if ((t && (b = t)) ? f : t || (b = f)) {} else { boolean x = b; } } }",
    );
    pass(
        "class Example { void f(boolean t, boolean f) { boolean b; if ((t || (b = f)) ? f || (b = f) : t) {} else { boolean x = b; } } }",
    );
    pass("class Example { void f(boolean b) { final int x; assert b : x = 1; x = 2; } }");
    pass(
        "class Example { void f() { int x; if (true | false) {} else { int y = x; } if (true & true) {} else { int y = x; } if (true ^ false) {} else { int y = x; } } }",
    );
    error(
        "class Example { void f(boolean b) { final int x; assert (x = 1) > 0; «x» = 2; } }",
        "type/reassigned-final",
    );
    error(
        "class Example { void f(boolean t, boolean f) { boolean b; if ((t && (b = f)) == (f || (b = t))) { boolean x = «b»; } } }",
        "type/unassigned-variable",
    );
    error(
        "class Example { void f(boolean t, boolean f) { boolean b; if ((t && (b = f)) ? t : f) {} else { boolean x = «b»; } } }",
        "type/unassigned-variable",
    );
    error(
        "class Example { void f(boolean t) { int x; if (t | true) {} else { int y = «x»; } } }",
        "type/unassigned-variable",
    );
}

#[test]
fn boolean_equality_and_compound_assignment_do_not_preserve_branch_facts() {
    for (condition, read_in_else) in [
        ("(t && (b = r)) == (r || (b = false))", false),
        ("(r || (b = t)) == (t && (b = true))", false),
        ("(t && (b = r)) == (t && (b = t))", true),
        ("(r || (b = r)) == (r || (b = t))", true),
        ("(t && (b = r)) != (t && (b = t))", false),
        ("(r || (b = r)) != (r || (b = t))", false),
        ("(t && (b = r)) != (r || (b = false))", true),
        ("(r || (b = t)) != (t && (b = true))", true),
    ] {
        let branches = if read_in_else {
            "{} else { boolean x = «b»; }"
        } else {
            "{ boolean x = «b»; }"
        };
        error(
            &format!(
                "class Example {{ void f(boolean t, boolean r) {{ boolean b; if ({condition}) {branches} }} }}"
            ),
            "type/unassigned-variable",
        );
    }
    error(
        "class Example { void f(boolean[] a) { int j; if (a[1] &= a[0] && (j = -1) < 0) { int x = «j»; } } }",
        "type/unassigned-variable",
    );
    error(
        "class Example { void f(boolean[] a) { int j; if (a[1] |= a[0] || (j = -1) > 0) {} else { int x = «j»; } } }",
        "type/unassigned-variable",
    );
}

#[test]
fn lexical_scope_and_jump_boundaries() {
    pass(
        "interface F { void run(); } class Example { void f(int x) { { int y = 0; } { int y = 1; } F r = () -> { while (true) { break; } }; } }",
    );
    error(
        "class Example { void f(int x) { { int «x = 1»; } } }",
        "type/duplicate-local",
    );
    error(
        "interface F { void run(int x); } class Example { void f(int x) { F r = «x» -> {}; } }",
        "type/duplicate-local",
    );
    error(
        "interface F { void run(); } class Example { void f() { while (true) { F r = () -> { «break;» }; break; } } }",
        "type/invalid-jump",
    );
    error(
        "class Example { void f() { «continue;» } }",
        "type/invalid-jump",
    );
    error(
        "interface F { void run(); } class Example { void f() { outer: while (true) { F r = () -> { «break outer;» }; break; } } }",
        "type/invalid-jump",
    );
}

#[test]
fn labels_must_be_unique_only_within_their_scope() {
    pass("class Example { void f() { label: {} label: {} } }");
    error(
        "class Example { void f() { label: { «label: {}» } } }",
        "type/duplicate-label",
    );
}

#[test]
fn switch_labels_observe_definite_assignment() {
    pass(
        "class Example { void f(int n) { final int x = 1; switch (n) { case x: break; default: break; } } }",
    );
    error(
        "class Example { void f(int n) { switch (n) { case 0: final int x = 1; break; case «x»: break; } } }",
        "type/unassigned-variable",
    );
}

#[test]
fn lambda_bodies_have_independent_reachability() {
    pass(
        "interface F { void run(); } class Example { F f() { return () -> { while (true) { break; } int x = 1; }; } }",
    );
    error(
        "interface F { void run(); } interface G { F get(); } class Example { G g = () -> () -> { while (true); «int x = 1;» }; }",
        "type/unreachable-statement",
    );
    error(
        "interface F { void run(); } class Example { F f() { return () -> { return; «int x = 1;» }; } }",
        "type/unreachable-statement",
    );
}

#[test]
fn integral_constant_loop_conditions() {
    pass(
        r"
        class ConstantInfiniteWhile {
            int test1() { while (false | true) {} }
            int test2() { while (true & true) {} }
            int test3() { while (false ^ true) {} }
            int test4() { while (false == false) {} }
            int test5() { while (1 != 0) {} }
            int test6() { while (1 + 2 > 0) {} }
            int test7() { while (true ? true : false) {} }
            int overflow() { while (2147483647 + 1 < 0) {} }
            int promotion() { while (2147483647 + 1L > 0) {} }
            int hexadecimal() { while (0xffffffff == -1) {} }
            int division() { while ((-7 / 2 == -3) && (-7 % 2 == -1)) {} }
            int shifts() { while ((-1 >>> 1 == 2147483647) && (1 << 32L == 1)) {} }
        }
    ",
    );
    error(
        "class Example { int f(int n) «{ while (n != 0) {} }» }",
        "type/missing-return",
    );
    error(
        "class Example { int f() «{ while (2147483647 + 1 > 0) {} }» }",
        "type/missing-return",
    );
}

#[test]
fn return_shape_and_completion() {
    pass("class Example { int f(boolean b) { if (b) return 1; else return 2; } }");
    pass("class Example { int f() { while (true) {} } }");
    error(
        "class Example { int f() «{ int x = 0; }» }",
        "type/missing-return",
    );
    error(
        "class Example { int f() { «return;» } }",
        "type/invalid-return",
    );
    error(
        "class Example { void f() { «return 1;» } }",
        "type/invalid-return",
    );
}

#[test]
fn final_parameters_are_never_assignable() {
    pass("class Example { void f(final int x) { int y = x; } }");
    error(
        "class Example { void f(final int x) { if (false) «x» = 1; } }",
        "type/reassigned-final",
    );
    error(
        "class Example { void f() { try {} catch (final RuntimeException e) { if (false) «e» = null; } } }",
        "type/reassigned-final",
    );
}

#[test]
fn assignment_on_all_paths_and_early_exit() {
    pass("class Example { int f(boolean b) { int x; if (b) x = 1; else x = 2; return x; } }");
    pass("class Example { int f(boolean b) { int x; if (b) return 0; else x = 2; return x; } }");
    pass("class Example { int f(boolean b) { int x; if (b && (x = 1) > 0) return x; return 0; } }");
    error(
        "class Example { int f(boolean b) { int x; if (b) x = 1; return «x»; } }",
        "type/unassigned-variable",
    );
    error(
        "class Example { int f() { int x; return «x»; } }",
        "type/unassigned-variable",
    );
}

#[test]
fn final_locals_and_loop_back_edges() {
    pass("class Example { int f(boolean b) { final int x; if (b) x = 1; else x = 2; return x; } }");
    error(
        "class Example { void f() { final int x = 1; «x» = 2; } }",
        "type/reassigned-final",
    );
    error(
        "class Example { void f(boolean b) { final int x; while (b) { «x» = 1; } } }",
        "type/reassigned-final",
    );
    error(
        "class Example { int f(boolean b) { int x; while (b) { x = 1; } return «x»; } }",
        "type/unassigned-variable",
    );
    pass("class Example { int f() { int x; do { x = 1; } while (false); return x; } }");
}

#[test]
fn abrupt_completion_and_scopes() {
    pass("class Example { int f() { int x; while (true) { x = 1; break; } return x; } }");
    pass("class Example { int f() { int x = 1; { int y; y = 2; } return x; } }");
    error(
        "class Example { void f() { return; «int x = 1;» } }",
        "type/unreachable-statement",
    );
    pass(
        "class Example { int f(int n) { int x; switch(n) { case 0: x = 1; break; default: x = 2; } return x; } }",
    );
    pass("class Example { int f() { int x; try { x = 1; } finally { int y = 2; } return x; } }");
    pass(
        "class Example { int f() { int x; while (true) { try { break; } finally { x = 1; } } return x; } }",
    );
    pass("class Example { int f() { try { return 1; } finally { int y = 2; } } }");
    pass(
        "class Example { void f(RuntimeException e) { try { throw e; } finally { int x = 1; } } }",
    );
    pass(
        "class Example { int f(RuntimeException e) { int x; try { throw e; } catch (RuntimeException ex) { x = 1; } finally { int y = 2; } return x; } }",
    );
    pass(
        "class Example { int f(int n) { int x; int y = switch (n) { case 0 -> { x = 1; yield 2; } default -> { x = 3; yield 4; } }; return x + y; } }",
    );
    error(
        "class Example { int f(int n) { int x; int y = switch (n) { case 0 -> { x = 1; yield 2; } default -> 4; }; return «x» + y; } }",
        "type/unassigned-variable",
    );
}

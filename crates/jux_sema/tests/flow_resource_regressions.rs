//! Resource variable scope and precise exception flow.

mod common;

use common::{error, pass};

#[test]
fn resource_scope_allows_members_of_nested_classes() {
    pass(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R r = new R()) { class Inner { int r; void f() { r = 1; } } } } }",
    );
    error(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R r = new R()) { int «r» = 1; } } }",
        "type/duplicate-resource",
    );
}

#[test]
fn switch_initializer_does_not_assign_its_field_early() {
    pass("class C { final int x = switch (0) { case 0 -> 1; default -> 2; }; }");
    error(
        "class C { final int x = 1; C() { «this.x» = 2; } }",
        "type/reassigned-final-field",
    );
}

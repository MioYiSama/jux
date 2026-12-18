//! Declaration and constructor-flow regression cases.

mod common;
use common::{error, pass};

#[test]
fn generic_throws_follow_the_selected_invocation() {
    error(
        "class Problem extends Exception {} class Example { <T extends Exception> T read() throws T { return null; } void f() { Problem p = «read()»; } }",
        "type/unhandled-exception",
    );
    pass(
        "class Problem extends Exception {} class Example { <T extends Exception> T read() throws T { return null; } void f() throws Problem { Problem p = read(); } }",
    );
    error(
        "interface Action<T extends Exception> { void run() throws T; } class Example { <T extends Exception> void execute(Action<T> op) throws T {} void f(){ «execute(() -> { throw new Exception(); })»; } }",
        "type/unhandled-exception",
    );
}

#[test]
fn inferred_lambda_exception_bounds() {
    pass(
        "class E extends Exception {} interface A<T extends Throwable> { void run() throws T; } class C { <T extends Throwable> void invoke(A<T> a) throws T {} void f(A<E> a) throws E { invoke(() -> { try { a.run(); } catch (Throwable e) { throw e; } }); } }",
    );
    pass(
        "class E extends Exception {} interface A<T extends Throwable> { void run() throws T; } class C { static <T extends Throwable> Object nested(A<T> a) { return null; } static void fail() throws E {} static void f() { nested(() -> fail()); } }",
    );
    error(
        "class E extends Exception {} interface A<T extends java.io.IOException> { void run() throws T; } class C { static <T extends java.io.IOException> void invoke(A<T> a) {} static void f() { invoke(() -> { throw new «E»(); }); } }",
        "type/unhandled-exception",
    );
}

#[test]
fn constructor_returns_and_finally() {
    pass("class Example { final int x; Example(boolean b) { if (b) { x = 1; return; } x = 2; } }");
    pass(
        "class Example { final int x; Example(boolean b) { try { if (b) return; } finally { x = 1; } } }",
    );
    error(
        "class Example { final int x; Example(boolean b) { if (b) «return;» x = 1; } }",
        "type/unassigned-final-field",
    );
    pass(
        "class Example { final int x; Example(boolean b) { if (b) this.x = 1; else this.x = 2; } }",
    );
    error(
        "class Example { final int x; Example() { this.x = 1; «this.x» = 2; } }",
        "type/reassigned-final-field",
    );
    error(
        "class Example { final int x = 1; Example() { «this.x» = 2; } }",
        "type/reassigned-final-field",
    );
}

#[test]
fn checked_catches_and_abrupt_finally() {
    pass(
        "class E extends Exception {} class C { void f() throws E {} void g() { try { f(); } catch (E e) { f(); } finally { return; } } }",
    );
    error(
        "class E extends Exception {} class C { void f() { try {} catch («E» e) {} } }",
        "type/unreachable-catch",
    );
    pass(
        "class E extends Exception {} class C { void f() throws E {} void g() { try { f(); } catch (E e) {} } }",
    );
    pass("class C { void f() { try {} catch (Exception e) {} } }");
    error(
        "class A extends Exception {} class B extends Exception {} class C { void f() { try { if (true) throw new A(); else throw new B(); } catch (A | B e) { «e» = new A(); } } }",
        "type/reassigned-final-variable",
    );
}

#[test]
fn resource_close_exceptions_and_duplicate_names() {
    error(
        "class E extends Exception {} class R implements AutoCloseable { public void close() throws E {} } class C { void f() { try («R r = new R()») {} } }",
        "type/unhandled-exception",
    );
    pass(
        "class E extends Exception {} class R implements AutoCloseable { public void close() throws E {} } class C { void f() throws E { try (R r = new R()) {} } }",
    );
    error(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R r = new R(); R «r» = new R()) {} } }",
        "type/duplicate-resource",
    );
}

#[test]
fn resource_type_and_scope_rules() {
    error(
        "class C { void f() { try («Object» x = new Object()) {} } }",
        "type/not-auto-closeable",
    );
    error(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R x = new R()) { «x» = new R(); } } }",
        "type/reassigned-final-variable",
    );
    error(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R x = new R()) {} finally { «x».close(); } } }",
        "name/unresolved",
    );
    pass(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try (R x = new R()) {} finally { R x = new R(); x.close(); } } }",
    );
    error(
        "class R implements AutoCloseable { public void close() {} } class C { void f() { try («new R()») {} } }",
        "type/invalid-resource-expression",
    );
}

#[test]
fn multicatch_alternatives_and_nested_finally() {
    error(
        "class A extends Exception {} class B extends A {} class C { void f() { try { throw new B(); } catch (A | «B» e) {} } }",
        "type/related-multicatch",
    );
    error(
        "class C { void f() { try {} catch («String» e) {} } }",
        "type/invalid-catch-type",
    );
    error(
        "class E extends Exception {} class C { void f() { try { try { throw new E(); } finally { return; } } catch («E» e) {} } }",
        "type/unreachable-catch",
    );
}

#[test]
fn checked_exceptions_in_initializers() {
    error(
        "class E extends Exception {} class C { static int f() throws E { return 1; } int x = «f()»; }",
        "type/unhandled-exception",
    );
    pass(
        "class E extends Exception {} class C { static int f() throws E { return 1; } int x = f(); C() throws E {} }",
    );
    error(
        "class E extends Exception {} class C { static int f() throws E { return 1; } int x = «f()»; C() throws E {} C(int i) {} }",
        "type/unhandled-exception",
    );
}

#[test]
fn final_fields_across_expression_and_loop_flow() {
    pass("class C { final int a,b,c; C() { a = b = c = 1; } }");
    pass("class C { final int x; C() { for (int i = 0; i < 3; i++) {} x = 1; } }");
    pass(
        "class C { static { Object a = new Object() { Object b = c; }; } static final Object c = new Object(); }",
    );
    error(
        "class C { final int x; int y; C() { y = «this.x»; x = 1; } }",
        "type/unassigned-final-field",
    );
    error(
        "class C { final Runnable x; final Runnable y = () -> System.out.println(«x»); C() { x = () -> {}; } }",
        "type/unassigned-final-field",
    );
    error(
        "class C { final int x; C() { Runnable r = () -> «x» = 1; x = 2; } }",
        "type/reassigned-final-field",
    );
}

#[test]
fn switch_labels_and_exception_paths() {
    error(
        "class C { void f() { switch (1) { case 0: final int i = 3; break; case «i»: break; } } }",
        "type/unassigned-local",
    );
    pass("class C { void f() { final int i = 3; switch (1) { case 0: break; case i: break; } } }");
    error(
        "class E extends Exception {} interface F { void run() throws E; } class C { void f() { try { new F() { public void run() throws E {} }; } catch («E» e) {} } }",
        "type/unreachable-catch",
    );
}

#[test]
fn checked_exceptions_in_lambda_and_enum() {
    error(
        "enum E { «ONE»; E() throws Exception {} }",
        "type/unhandled-exception",
    );
    error(
        "class E extends Exception {} interface Action { void run(); } class C { void f() { Action a = () -> { throw new «E»(); }; } }",
        "type/unhandled-exception",
    );
    pass(
        "class E extends Exception {} interface Action { void run() throws E; } class C { void f() { Action a = () -> { throw new E(); }; } }",
    );
}

#[test]
fn static_field_error_at_initial_constructor_exit() {
    use jux_base::ReleaseTarget;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::sync::Arc;

    let source = "class C { static final int x; C() { throw new RuntimeException(); } }";
    for (release, position) in [
        (
            ReleaseTarget::JAVA_17,
            source.find("} }").expect("constructor closing brace"),
        ),
        (
            ReleaseTarget::JAVA_21,
            source.find("x;").expect("field name"),
        ),
        (
            ReleaseTarget::JAVA_25,
            source.find("x;").expect("field name"),
        ),
    ] {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            host_release: Some(release),
            ..CompilationView::default()
        });
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let report = host.snapshot().session().check_file(file);
        let diagnostic = report
            .diagnostics
            .iter()
            .find(|d| d.code.as_str() == "type/unassigned-final-field")
            .expect("blank static final field must be diagnosed");
        assert_eq!(
            diagnostic.primary_span.range.to_usize_range(),
            position..position + 1,
            "host {release:?}"
        );
    }
    pass(
        "class C { final int x; C(boolean b) { if (b) throw new RuntimeException(); else x = 1; System.out.println(x); } }",
    );
}

#[test]
fn initializer_order_and_constructor_exits() {
    pass("class C { final int x; { x = 1; } C() {} }");
    pass(
        "class C { final int x; C(boolean b) { label: try { if (b) break label; else return; } finally { x = 1; } } }",
    );
    error(
        "class C { static final int x; { «x» = 1; } }",
        "type/reassigned-final-field",
    );
    pass("class C { static final int x; static { x = 1; } }");
    pass("class C { static final int x = 1; { int x = 0; x = 2; } }");
    error(
        "class C { final int x; { x = 1; } C() { «x» = 2; } }",
        "type/reassigned-final-field",
    );
    error(
        "class C { final int x; final Object o = new Object() { int y = «x»; }; { x = 1; } }",
        "type/unassigned-final-field",
    );
}

#[test]
fn final_field_assignment_on_any_path() {
    error(
        "class C { final int x; C(boolean b) { if (b) x = 1; «x» = 2; } }",
        "type/reassigned-final-field",
    );
    pass("class C { final int x; C(boolean b) { if (b) x = 1; else x = 2; } }");
}

#[test]
fn interface_and_protected_access() {
    pass("interface I { void f(); } class Example implements I { public void f() {} }");
    error(
        "interface I { void f(); } class Example implements I { void «f»() {} }",
        "semantic/weaker-access",
    );
    error(
        "class A { protected void f() {} } class Example extends A { void «f»() {} }",
        "semantic/weaker-access",
    );
    error(
        "interface I<T> { void f(T x); } class Example implements I<String> { void «f»(String x) {} }",
        "semantic/weaker-access",
    );
    error(
        "class A { int f() { return 0; } } class Example extends A { boolean «f»() { return true; } }",
        "semantic/incompatible-override-return",
    );
    pass(
        "class A {} class B extends A {} class C { A f() { return null; } } class Example extends C { B f() { return null; } }",
    );
    error(
        "class A {} class B {} class C { A f() { return null; } } class Example extends C { B «f»() { return null; } }",
        "semantic/incompatible-override-return",
    );
}

#[test]
fn sealed_subclass_requires_modifier() {
    pass("sealed class A permits B {} final class B extends A {}");
    error(
        "sealed class A permits B {} class «B» extends A {}",
        "semantic/sealed-subclass-modifier",
    );
}

#[test]
fn inherited_exception_intersection_and_precise_rethrow() {
    pass(
        "class E1 extends Exception {} class E2 extends Exception {} class E3 extends Exception {} class E4 extends E1 {} interface I1 { void f() throws E1, E2; } interface I2 { void f() throws E3, E4; } interface I3 extends I1, I2 {} class Example { void f(I3 x) { try { x.f(); } catch (E4 e) {} } }",
    );
    pass(
        "class E1 extends Exception {} class E2 extends E1 {} interface I1<T extends Exception> { void f() throws T; } interface I2<T extends Exception> { void f() throws T; } interface I3 extends I1<E1>, I2<E2> {} class Example { void f(I3 x) { try { x.f(); } catch (E2 e) {} } }",
    );
    pass(
        "class Example { static class A extends Exception {} static class B extends A {} static class C extends A {} void f(boolean b) throws B, C { try { if (b) throw new B(); else throw new C(); } catch (Exception e) { throw e; } } }",
    );
    error(
        "class E1 extends Exception {} class E2 extends E1 {} interface I1 { void f() throws E1; } interface I2 { void f() throws E2; } interface I3 extends I1, I2 {} class Example { void f(I3 x) { «x.f()»; } }",
        "type/unhandled-exception",
    );
    pass(
        "class E1 extends Exception {} class E2 extends Exception {} class Example { void f(boolean b) throws E1, E2 { try { if (b) throw new E1(); else throw new E2(); } catch (Exception e) { throw e; } } }",
    );
    error(
        "class E1 extends Exception {} class E2 extends Exception {} class Example { void f(boolean b) throws E1 { try { if (b) throw new E1(); else throw new E2(); } catch (Exception e) { throw «e»; } } }",
        "type/unhandled-exception",
    );
}

#[test]
fn local_default_constructor_checked_super() {
    error(
        "class E extends Exception {} class A { A() throws E {} } class C { void f() throws E { class «Local» extends A {} } }",
        "type/unhandled-exception",
    );
    pass(
        "class E extends Exception {} class A { A() throws E {} } class C { void f() throws E { class Local extends A { Local() throws E {} } new A() {}; } }",
    );
    pass("class A { A() {} } class C { void f() { class Local extends A {} } }");
}

#[test]
fn inherited_parameterized_method_exception_intersection() {
    pass(
        "class E extends Exception {} class F extends E {} interface A { void f(String x) throws E; } interface B { void f(String x) throws F; } interface AB extends A, B {} class C { void m(AB x) { try { x.f(\"\"); } catch (F e) {} } }",
    );
    error(
        "class E extends Exception {} class F extends E {} interface A { void f(String x) throws E; } interface B { void f(String x) throws F; } interface AB extends A, B {} class C { void m(AB x) { «x.f(\"\")»; } }",
        "type/unhandled-exception",
    );
}

#[test]
fn unchecked_exception_catches_are_reachable() {
    pass("class C { void f() { try {} catch (IllegalArgumentException e) {} } }");
    pass("class E extends RuntimeException {} class C { void f() { try {} catch (E e) {} } }");
    pass("class E extends Error {} class C { void f() { try {} catch (E e) {} } }");
    error(
        "class E extends Exception {} class C { void f() { try {} catch («E» e) {} } }",
        "type/unreachable-catch",
    );
}

#[test]
fn checked_exception_parameter() {
    pass("class Example { void f(Exception e) throws Exception { throw e; } }");
    error(
        "class Example { void f(Exception e) { throw «e»; } }",
        "type/unhandled-exception",
    );
    pass(
        "class A extends Exception {} class B extends Exception {} class Example { void f() throws Exception { try { if (System.nanoTime() == 0) throw new A(); else throw new B(); } catch (A | B e) { throw e; } } }",
    );
    error(
        "class A extends Exception {} class B extends Exception {} class Example { void f() { try { if (System.nanoTime() == 0) throw new A(); else throw new B(); } catch (A | B e) { throw «e»; } } }",
        "type/unhandled-exception",
    );
}

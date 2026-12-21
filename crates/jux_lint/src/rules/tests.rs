use crate::{
    config::{LintConfig, RuleSetting},
    engine::{LintEngine, LintSession},
    rule::RuleLevel,
};
use jux_base::FileId;

fn has(code: &str, source: &str) -> bool {
    let mut config = LintConfig::default();
    config.rules.insert(
        code.to_owned(),
        RuleSetting::Options {
            level: RuleLevel::Warn,
            max: Some(1),
        },
    );
    LintEngine::new(&config)
        .lint(&mut LintSession::new(), FileId::new(0), source)
        .iter()
        .any(|diagnostic| diagnostic.code.as_str() == code)
}

#[test]
fn modifier_order_handles_contextual_keywords_and_unfixable_trivia() {
    let engine = LintEngine::new(&LintConfig::default());
    for (source, has_fix) in [
        ("interface A { default public void f() {} }", true),
        ("@Ann abstract public class A {}", false),
        ("abstract /* comment */ public class A {}", false),
    ] {
        let diagnostics = engine.lint(&mut LintSession::new(), FileId::new(0), source);
        let diagnostic = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code.as_str() == "style/modifier-order")
            .unwrap_or_else(|| panic!("missing modifier-order diagnostic for {source:?}"));
        assert_eq!(!diagnostic.fixes.is_empty(), has_fix, "input {source:?}");
    }
    for source in [
        "interface A { public default void f() {} }",
        "public value class A {}",
        "public abstract sealed class A {}",
    ] {
        assert!(!has("style/modifier-order", source), "input {source:?}");
    }
}

#[test]
fn import_kind_and_path_are_distinct() {
    let code = "style/duplicate-import";
    assert!(!has(
        code,
        "import static p.Tools.*; import staticp.Tools.*; class A {}"
    ));
    assert!(!has(
        code,
        "import module java.base; import modulejava.base; class A {}"
    ));
    assert!(has(code, "import p.Tools; import p . Tools; class A {}"));
    assert!(has(
        "style/same-package-import",
        "package staticp; import staticp.Tools; class A {}"
    ));
    assert!(has(
        "style/same-package-import",
        "package modulejava; import modulejava.Tools; class A {}"
    ));
}

#[test]
fn finally_jump_resolves_target() {
    let cases = [
        (
            false,
            "class A { void f() { try {} finally { while (true) { break; } } } }",
        ),
        (
            false,
            "class A { void f() { try {} finally { while (true) { continue; } } } }",
        ),
        (
            false,
            "class A { void f(int[] xs) { try {} finally { for (int x : xs) { break; } } } }",
        ),
        (
            false,
            "class A { void f() { try {} finally { do { continue; } while (true); } } }",
        ),
        (
            false,
            "class A { void f(int x) { try {} finally { switch (x) { default: break; } } } }",
        ),
        (
            false,
            "class A { void f() { try {} finally { local: { break local; } } } }",
        ),
        (
            false,
            "class A { void f() { try {} finally { local: while (true) { continue local; } } } }",
        ),
        (
            true,
            "class A { void f() { while (true) { try {} finally { break; } } } }",
        ),
        (
            true,
            "class A { void f() { for (;;) { try {} finally { continue; } } } }",
        ),
        (
            true,
            "class A { void f(int x) { switch (x) { default: try {} finally { break; } } } }",
        ),
        (
            true,
            "class A { void f() { outer: { try {} finally { break outer; } } } }",
        ),
        (
            true,
            "class A { void f(int x) { while (true) { try {} finally { switch (x) { default: continue; } } } } }",
        ),
        (
            true,
            "class A { void f() { try {} finally { while (true) { try {} finally { break; } } } } }",
        ),
        (
            false,
            "class A { void f() { try {} finally { Runnable r = () -> { while (true) { break; } }; } } }",
        ),
        (
            false,
            "class A { void f() { try {} finally { class B { void g() { while (true) { break; } } } } } }",
        ),
        (
            false,
            r"class A { void f() { try {} finally { loop: while (true) { continue l\u006fop; } } } }",
        ),
        (
            true,
            r"class A { void f() { loop: while (true) { try {} finally { continue l\u006fop; } } } }",
        ),
        (
            false,
            r"class A { void f() { try {} finally { l\u006fop: while (true) { continue loop; } } } }",
        ),
        (
            true,
            r"class A { void f() { l\u006fop: while (true) { try {} finally { continue loop; } } } }",
        ),
    ];
    for (expected, source) in cases {
        assert_eq!(
            has("correctness/jump-in-finally", source),
            expected,
            "{source}"
        );
    }
    assert!(has(
        "correctness/return-in-finally",
        "class A { int f() { try { return 1; } finally { return 2; } } }"
    ));
    assert!(has(
        "correctness/throw-in-finally",
        "class A { void f() { try {} finally { throw new RuntimeException(); } } }"
    ));
}

#[test]
fn repeated_nested_if_is_not_an_else_if() {
    assert!(!has(
        "correctness/duplicate-branch-condition",
        "class A { void f(boolean x) { if (x) if (x) {} } }",
    ));
    assert!(has(
        "correctness/duplicate-branch-condition",
        "class A { void f(boolean x) { if (x) {} else if (x) {} } }",
    ));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the rule fixture table is kept together"
)]
fn every_rule_has_positive_and_negative_examples() {
    let cases = [
        (
            "correctness/self-assignment",
            "class A { void f(int x) { x = x; } }",
            "class A { void f(int x, int y) { x = y; } }",
        ),
        (
            "correctness/self-comparison",
            "class A { boolean f(int x) { return x == x; } }",
            "class A { boolean f(int x, int y) { return x == y; } }",
        ),
        (
            "correctness/float-nan-comparison",
            "class A { boolean f(double x) { return x == Double.NaN; } }",
            "class A { boolean f(double x) { return Double.isNaN(x); } }",
        ),
        (
            "correctness/return-in-finally",
            "class A { int f() { try { return 1; } finally { return 2; } } }",
            "class A { int f() { try { return 1; } finally { g(); } } void g() {} }",
        ),
        (
            "correctness/throw-in-finally",
            "class A { void f() { try {} finally { throw new RuntimeException(); } } }",
            "class A { void f() { throw new RuntimeException(); } }",
        ),
        (
            "correctness/jump-in-finally",
            "class A { void f() { while(true) { try {} finally { break; } } } }",
            "class A { void f() { while(true) { break; } } }",
        ),
        (
            "correctness/division-by-zero-literal",
            "class A { int f(int x) { return x / 0; } }",
            "class A { double f(double x) { return x / 0.0; } }",
        ),
        (
            "correctness/string-literal-equality",
            "class A { boolean f(String x) { return x == \"x\"; } }",
            "class A { boolean f(String x) { return \"x\".equals(x); } }",
        ),
        (
            "correctness/duplicate-branch-condition",
            "class A { boolean f(boolean x) { return x && x; } }",
            "class A { boolean f(boolean x, boolean y) { return x && y; } }",
        ),
        (
            "correctness/impossible-shift-amount",
            "class A { long f(long x) { return x << 64; } }",
            "class A { long f(long x) { return x << 63; } }",
        ),
        (
            "correctness/instantiating-boxed-primitive",
            "class A { Object f() { return new Integer(1); } }",
            "class A { Object f() { return Integer.valueOf(1); } }",
        ),
        (
            "suspicious/empty-catch-block",
            "class A { void f() { try {} catch (Exception e) {} } }",
            "class A { void f() { try {} catch (Exception ignored) {} } }",
        ),
        (
            "suspicious/switch-fallthrough",
            "class A { void f(int x) { switch(x) { case 1: x++; case 2: break; } } }",
            "class A { void f(int x) { switch(x) { case 1: break; case 2: break; } } }",
        ),
        (
            "suspicious/missing-switch-default",
            "class A { void f(int x) { switch(x) { case 1: break; } } }",
            "class A { void f(int x) { switch(x) { default: break; } } }",
        ),
        (
            "suspicious/default-not-last",
            "class A { void f(int x) { switch(x) { default: break; case 1: break; } } }",
            "class A { void f(int x) { switch(x) { case 1: break; default: break; } } }",
        ),
        (
            "suspicious/missing-control-braces",
            "class A { void f(boolean x) { if(x) f(x); } }",
            "class A { void f(boolean x) { if(x) { f(x); } } }",
        ),
        (
            "suspicious/confusing-octal-literal",
            "class A { int x = 012; }",
            "class A { int x = 12; }",
        ),
        (
            "suspicious/lowercase-long-suffix",
            "class A { long x = 123l; }",
            "class A { long x = 123L; }",
        ),
        (
            "suspicious/assignment-in-condition",
            "class A { void f(boolean x) { if(x = true) {} } }",
            "class A { void f(boolean x) { if(x == true) {} } }",
        ),
        (
            "suspicious/empty-control-body",
            "class A { void f(boolean x) { while(x); } }",
            "class A { void f(boolean x) { while(x) {} } }",
        ),
        (
            "suspicious/equals-without-hashcode",
            "class A { public boolean equals(Object x) { return true; } }",
            "class A { public boolean equals(Object x) { return true; } public int hashCode() { return 1; } }",
        ),
        (
            "suspicious/finalize-declaration",
            "class A { protected void finalize() {} }",
            "class A { void finalize(int x) {} }",
        ),
        (
            "suspicious/double-brace-initialization",
            "class A { Object f() { return new Object() {{ foo(); }}; } void foo() {} }",
            "class A { Object f() { return new Object(); } }",
        ),
        (
            "style/duplicate-import",
            "import java.util.List; import java.util.List; class A {}",
            "import java.util.List; import java.util.Map; class A {}",
        ),
        (
            "style/java-lang-import",
            "import java.lang.String; class A {}",
            "import java.lang.reflect.Method; class A {}",
        ),
        (
            "style/same-package-import",
            "package p; import p.A; class B {}",
            "package p; import p.q.A; class B {}",
        ),
        (
            "style/redundant-modifier",
            "interface A { public abstract void f(); }",
            "class A { public void f() {} }",
        ),
        (
            "style/modifier-order",
            "class A { static public void f() {} }",
            "class A { public static void f() {} }",
        ),
        (
            "style/c-style-array-declarator",
            "class A { String x[]; }",
            "class A { String[] x; }",
        ),
        (
            "style/unnecessary-semicolon",
            "class A { ; }",
            "class A { void f() {} }",
        ),
        (
            "style/explicit-diamond-type-args",
            "class A { java.util.List<String> x = new java.util.ArrayList<String>(); }",
            "class A { java.util.List<String> x = new java.util.ArrayList<>(); }",
        ),
        (
            "style/redundant-boolean-literal",
            "class A { boolean f(boolean x) { return x == true; } }",
            "class A { boolean f(boolean x) { return x; } }",
        ),
        (
            "style/multiple-variable-declarations",
            "class A { int a, b; }",
            "class A { int a; int b; }",
        ),
        (
            "style/one-top-level-type",
            "class A {} class B {}",
            "class A {}",
        ),
        (
            "style/type-naming-convention",
            "class lower {}",
            "class Upper {}",
        ),
        (
            "style/member-and-local-naming-convention",
            "class A { int BadName; }",
            "class A { int goodName; }",
        ),
        (
            "complexity/cyclomatic-complexity",
            "class A { void f(boolean x) { if(x) {} } }",
            "class A { void f() {} }",
        ),
        (
            "complexity/too-many-parameters",
            "class A { void f(int a, int b) {} }",
            "class A { void f(int a) {} }",
        ),
        (
            "complexity/deep-nesting",
            "class A { void f(boolean x) { if(x) { while(x) {} } } }",
            "class A { void f(boolean x) { if(x) {} } }",
        ),
        (
            "complexity/method-too-long",
            "class A {\nvoid f() {\n}\n}",
            "class A { void f() {} }",
        ),
        (
            "restriction/avoid-star-import",
            "import java.util.*; class A {}",
            "import java.util.List; class A {}",
        ),
        (
            "restriction/no-system-print",
            "class A { void f() { System.out.println(1); } }",
            "class A { void f() { log.println(1); } Object log; }",
        ),
    ];
    for (code, positive, negative) in cases {
        assert!(has(code, positive), "{code} did not detect {positive}");
        assert!(
            !has(code, negative),
            "{code} unexpectedly detected {negative}"
        );
    }
}

#[test]
fn all_caps_names_require_constant_fields() {
    let code = "style/member-and-local-naming-convention";
    for source in [
        "class A { void FOO() {} }",
        "class A { int X = 1; }",
        "class A { static int X = 1; }",
        "class A { final int X = 1; }",
        "class A { void f() { int X = 1; } }",
        "class A { void f(int X) {} }",
    ] {
        assert!(has(code, source), "{source}");
    }
    for source in [
        "class A { void foo() {} }",
        "class A { int x = 1; }",
        "class A { static final int MAX = 1; }",
        "class A { static final int MAX = 1, MIN = 0; }",
        "class A { final static String DEFAULT_NAME = \"x\"; }",
    ] {
        assert!(!has(code, source), "{source}");
    }
    assert!(has("style/type-naming-convention", "class lower {}"));
    assert!(!has("style/type-naming-convention", "class Upper {}"));
}

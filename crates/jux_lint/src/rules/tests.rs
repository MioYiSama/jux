use crate::{
    check_file_diagnostics,
    config::{ConfigError, LintConfig, RuleSetting},
    engine::{LintEngine, LintSession},
    rule::{LintPreset, RuleCategory, RuleLevel, RuleTier, rules},
};
use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_diagnostics::{Diagnostic, FileSpan, Severity};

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

const SYNTAX_RULE_CASES: &[(&str, &str, &str)] = &[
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
        "class A { int f() { return 1 / 0; } }",
        "class A { double f(double x) { return x / 0; } }",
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

#[test]
fn every_rule_has_positive_and_negative_examples() {
    for &(code, positive, negative) in SYNTAX_RULE_CASES {
        assert!(has(code, positive), "{code} did not detect {positive}");
        assert!(
            !has(code, negative),
            "{code} unexpectedly detected {negative}"
        );
    }
}

#[test]
fn rule_metadata_codes_are_unique_and_defaults_are_selectable() {
    let mut codes = std::collections::BTreeSet::new();
    let mut default_levels = Vec::new();
    for meta in rules() {
        assert!(
            codes.insert(meta.code),
            "duplicate rule code: {}",
            meta.code
        );
        assert_ne!(
            meta.default_level,
            RuleLevel::Allow,
            "{} must not default to allow",
            meta.code
        );
        if !default_levels.contains(&meta.default_level) {
            default_levels.push(meta.default_level);
        }
        let mut selected = LintConfig::default();
        selected.select.push(meta.code.to_owned());
        selected.validate().expect("rule code is a valid selector");
        assert_eq!(
            selected.level(meta),
            meta.default_level,
            "selecting {} must use its default level",
            meta.code
        );
        let mut ignored = LintConfig::default();
        ignored.ignore.push(meta.code.to_owned());
        assert_eq!(ignored.level(meta), RuleLevel::Allow);
        let expected = meta
            .min_preset
            .filter(|preset| *preset <= LintPreset::default())
            .map_or(RuleLevel::Allow, |_| meta.default_level);
        assert_eq!(
            LintConfig::default().level(meta),
            expected,
            "{} in the default preset",
            meta.code
        );
    }
    assert!(default_levels.contains(&RuleLevel::Error));
    assert!(default_levels.contains(&RuleLevel::Warn));

    let mut fixtures = std::collections::BTreeSet::new();
    for &(code, _, _) in SYNTAX_RULE_CASES {
        assert!(fixtures.insert(code), "duplicate fixture for {code}");
        assert!(
            rules()
                .iter()
                .any(|meta| meta.code == code && meta.tier == RuleTier::Syntax),
            "fixture is not a known syntax rule: {code}"
        );
    }
    for meta in rules().iter().filter(|meta| meta.tier == RuleTier::Syntax) {
        assert!(
            fixtures.contains(meta.code),
            "missing positive/negative fixture for {}",
            meta.code
        );
    }
}

#[test]
fn strict_unused_rules_have_expected_registry_metadata() {
    let default = LintConfig::default();
    let strict = LintConfig {
        preset: LintPreset::Strict,
        ..LintConfig::default()
    };
    for (code, summary) in [
        ("style/unused-local", "Unused local variable"),
        (
            "style/unused-method",
            "Unused private or package-private method",
        ),
    ] {
        let meta = rules()
            .iter()
            .find(|meta| meta.code == code)
            .unwrap_or_else(|| panic!("missing rule metadata for {code}"));
        assert_eq!(meta.tier, RuleTier::Semantic, "{code}");
        assert_eq!(meta.category, RuleCategory::Style, "{code}");
        assert_eq!(meta.default_level, RuleLevel::Warn, "{code}");
        assert_eq!(meta.min_preset, Some(LintPreset::Strict), "{code}");
        assert_eq!(meta.summary, summary, "{code}");
        assert_eq!(default.level(meta), RuleLevel::Allow, "{code}");
        assert_eq!(strict.level(meta), RuleLevel::Warn, "{code}");
    }
    assert_eq!(rules().len(), 56, "full rule registry count");
}

#[test]
fn default_levels_emit_with_matching_severity() {
    for meta in rules().iter().filter(|meta| meta.tier == RuleTier::Syntax) {
        let (_, positive, _) = SYNTAX_RULE_CASES
            .iter()
            .find(|(code, _, _)| *code == meta.code)
            .unwrap_or_else(|| panic!("missing fixture for {}", meta.code));
        let mut config = LintConfig::default();
        config.rules.insert(
            meta.code.to_owned(),
            RuleSetting::Options {
                level: meta.default_level,
                max: Some(1),
            },
        );
        let Some(diagnostic) = LintEngine::new(&config)
            .lint(&mut LintSession::new(), FileId::new(0), positive)
            .into_iter()
            .find(|diagnostic| diagnostic.code.as_str() == meta.code)
        else {
            panic!("{} fixture did not emit", meta.code);
        };
        let severity = diagnostic.severity;
        let expected = match meta.default_level {
            RuleLevel::Allow | RuleLevel::Info => Severity::Info,
            RuleLevel::Warn => Severity::Warning,
            RuleLevel::Error => Severity::Error,
        };
        assert_eq!(severity, expected, "{} default level", meta.code);
    }
}

#[test]
fn complexity_threshold_uses_default_custom_and_rejects_zero() {
    let code = "complexity/too-many-parameters";
    let source = "class A { void f(int a, int b, int c) {} }";
    let mut config = LintConfig::default();
    config.select.push(code.to_owned());
    config.validate().expect("default threshold is valid");
    assert!(
        !LintEngine::new(&config)
            .lint(&mut LintSession::new(), FileId::new(0), source)
            .iter()
            .any(|diagnostic| diagnostic.code.as_str() == code),
        "default threshold accepts three parameters"
    );
    let mut boundary = config.clone();
    boundary.rules.insert(
        code.to_owned(),
        RuleSetting::Options {
            level: RuleLevel::Warn,
            max: Some(3),
        },
    );
    boundary.validate().expect("boundary threshold is valid");
    assert!(
        !LintEngine::new(&boundary)
            .lint(&mut LintSession::new(), FileId::new(0), source)
            .iter()
            .any(|diagnostic| diagnostic.code.as_str() == code),
        "threshold is exceeded only above max"
    );
    let mut custom = config.clone();
    custom.rules.insert(
        code.to_owned(),
        RuleSetting::Options {
            level: RuleLevel::Warn,
            max: Some(2),
        },
    );
    custom.validate().expect("custom threshold is valid");
    let diagnostics =
        LintEngine::new(&custom).lint(&mut LintSession::new(), FileId::new(0), source);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_str() == code
                && diagnostic.message == "3 parameters exceeds 2"),
        "{diagnostics:?}"
    );
    let mut zero = config;
    zero.rules.insert(
        code.to_owned(),
        RuleSetting::Options {
            level: RuleLevel::Warn,
            max: Some(0),
        },
    );
    assert!(matches!(
        zero.validate(),
        Err(ConfigError::InvalidThreshold(rule)) if rule == code
    ));
    let error = LintConfig::from_toml(
        "[lint]\nselect = ['complexity/too-many-parameters']\n[lint.rules]\n'complexity/too-many-parameters' = { level = 'warn', max = 0 }\n",
    )
    .expect_err("max zero must be rejected");
    assert!(matches!(error, ConfigError::InvalidThreshold(_)), "{error}");
}

#[test]
fn semantic_tier_diagnostics_are_filtered_once() {
    let source = "class A { boolean f(int x) { return x == x; } }";
    let file_id = FileId::new(0);
    let report = jux_sema::FileSemanticReport {
        file_id,
        parse: jux_syntax::parse(source, jux_syntax::ParseMode::Full),
        diagnostics: vec![Diagnostic::new(
            "correctness/ignored-return-value",
            Severity::Warning,
            "ignored value",
            FileSpan::new(file_id, Utf8Range::empty(Utf8Offset::ZERO)),
        )],
        imports: Vec::new(),
        equals_hashcode_satisfied: Vec::new(),
    };
    let engine = LintEngine::new(&LintConfig::default());
    let syntax = engine.lint_with_semantic(&report, source, file_id);
    assert_eq!(
        syntax
            .iter()
            .filter(|diagnostic| diagnostic.code.as_str() == "correctness/self-comparison")
            .count(),
        1
    );
    assert_eq!(
        syntax
            .iter()
            .filter(|diagnostic| diagnostic.code.as_str() == "correctness/ignored-return-value")
            .count(),
        0,
        "syntax pass must not emit semantic rule codes"
    );
    let combined = check_file_diagnostics(&report, source, &engine);
    assert_eq!(
        combined
            .iter()
            .filter(|diagnostic| diagnostic.code.as_str() == "correctness/self-comparison")
            .count(),
        1
    );
    assert_eq!(
        combined
            .iter()
            .filter(|diagnostic| diagnostic.code.as_str() == "correctness/ignored-return-value")
            .count(),
        1,
        "semantic diagnostics are recomputed once, not duplicated from the report"
    );
}

#[test]
fn division_by_zero_requires_proven_integer_operands() {
    let code = "correctness/division-by-zero-literal";
    for source in [
        "class A { int f() { return 1 / 0; } }",
        "class A { int f(int x) { return (int) x / 0; } }",
        "class A { long f(long x) { return (long) x / 0; } }",
        "class A { int f() { return 1 / 0x0; } }",
        "class A { int f() { return 1 / 0_0; } }",
        "class A { int f() { return 1 / -0; } }",
        "class A { int f() { return 1 / +0; } }",
        "class A { int f() { return 1 % 0; } }",
        "class A { int f() { return (1 + 2) / 0; } }",
    ] {
        assert!(has(code, source), "{source}");
    }
    for source in [
        "class A { double f(double x) { return x / 0; } }",
        // Identifier operands have unknown syntax-only types, so even declarations
        // that look integral are left to the semantic tier.
        "class A { int f(int x) { return x / 0; } }",
        "class A { long f(long x) { return x / 0; } }",
        "class A { int f(int x) { return x / 0.0; } }",
        "class A { int f() { return 1.0 / 0; } }",
        "class A { int f(int x) { return (double) x / 0; } }",
        "class A { int f(int x) { return x / (0.0); } }",
    ] {
        assert!(!has(code, source), "{source}");
    }
}

#[test]
fn self_comparison_excludes_nan_not_equal_idiom() {
    let code = "correctness/self-comparison";
    for source in [
        "class A { boolean f(int x) { return x == x; } }",
        "class A { boolean f(double x) { return x == x; } }",
        "class A { boolean f(int x) { return x < x; } }",
        "class A { boolean f(int x) { return x <= x; } }",
        "class A { boolean f(String s) { return s == s; } }",
        "class A { boolean f(Object o) { return o.equals(o); } }",
    ] {
        assert!(has(code, source), "{source}");
    }
    for source in [
        // `x != x` is the canonical NaN test; without semantic types the syntax
        // rule conservatively skips `!=` self-comparisons for every operand type.
        "class A { boolean f(int x) { return x != x; } }",
        "class A { boolean f(double x) { return x != x; } }",
        "class A { boolean f(boolean b) { return b != b; } }",
        "class A { boolean f(String s) { return s != s; } }",
        "class A { boolean f(int x, int y) { return x != y; } }",
        "class A { boolean f(int x, int y) { return x == y; } }",
        "class A { boolean f(Object o, Object p) { return o.equals(p); } }",
    ] {
        assert!(!has(code, source), "{source}");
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

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn boolean_literal_comparisons_simplify_without_rewriting_user_parentheses() {
    use crate::{FixPolicy, FixResult};

    fn fix(source: &str, policy: FixPolicy) -> FixResult {
        let config = LintConfig {
            preset: crate::LintPreset::Minimal,
            select: vec!["style/redundant-boolean-literal".into()],
            ..LintConfig::default()
        };
        let engine = LintEngine::new(&config);
        engine.fix(&mut LintSession::new(), FileId::new(0), source, policy)
    }

    let cases = [
        (
            "class A { boolean f(boolean flag) { return flag == true; } }",
            "class A { boolean f(boolean flag) { return flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return true == flag; } }",
            "class A { boolean f(boolean flag) { return flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return flag == false; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return false == flag; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return flag != true; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return true != flag; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return flag != false; } }",
            "class A { boolean f(boolean flag) { return flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return false != flag; } }",
            "class A { boolean f(boolean flag) { return flag; } }",
        ),
        (
            "class A { boolean f(boolean a, boolean b) { return a == true || b == false; } }",
            "class A { boolean f(boolean a, boolean b) { return a || !b; } }",
        ),
        (
            "class A { boolean f(boolean a, boolean b) { return (a && b) == false; } }",
            "class A { boolean f(boolean a, boolean b) { return !(a && b); } }",
        ),
        (
            "class A { boolean f(boolean a, boolean b) { return (a && b) == true; } }",
            "class A { boolean f(boolean a, boolean b) { return a && b; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return !flag == true; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { return (flag) == false; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean b = (arr.length == 2) == true; }",
            "class A { boolean b = arr.length == 2; }",
        ),
        (
            "class A { boolean b = (arr.length == 2) == false; }",
            "class A { boolean b = !(arr.length == 2); }",
        ),
        (
            "class A { boolean f(boolean a, boolean c) { return (a || c) == true && c; } }",
            "class A { boolean f(boolean a, boolean c) { return (a || c) && c; } }",
        ),
        (
            "class A { boolean f(boolean a, boolean c) { return c && (a || c) == true; } }",
            "class A { boolean f(boolean a, boolean c) { return c && (a || c); } }",
        ),
        (
            "class A { boolean f(boolean a, int x, int y) { return a && (x == y) == true; } }",
            "class A { boolean f(boolean a, int x, int y) { return a && x == y; } }",
        ),
        (
            "class A {\n    boolean b = (arr.length == 2) == true; // keep\n}\n",
            "class A {\n    boolean b = arr.length == 2; // keep\n}\n",
        ),
        (
            "class A { boolean f(boolean flag) { if (flag == true) {} return flag; } }",
            "class A { boolean f(boolean flag) { if (flag) {} return flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { if (flag == false) {} return flag; } }",
            "class A { boolean f(boolean flag) { if (!flag) {} return flag; } }",
        ),
        (
            "class A { boolean flag; boolean f() { return this.flag == true; } }",
            "class A { boolean flag; boolean f() { return this.flag; } }",
        ),
        (
            "class A { boolean g() { return g(); } boolean f() { return g() == true; } }",
            "class A { boolean g() { return g(); } boolean f() { return g(); } }",
        ),
    ];
    for (source, expected) in cases {
        let fixed = fix(source, FixPolicy::IncludeUnsafe);
        assert_eq!(fixed.source, expected, "source {source:?}");
        assert!(
            !fixed
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "style/redundant-boolean-literal"),
            "source {source:?}"
        );
        assert_eq!(
            fix(&fixed.source, FixPolicy::IncludeUnsafe).source,
            expected,
            "second fix for {source:?}"
        );
    }

    let source = "class A { boolean f(boolean flag) { return flag == true; } }";
    let safe = fix(source, FixPolicy::SafeOnly);
    assert_eq!(safe.source, source);
    assert!(
        safe.diagnostics
            .iter()
            .any(|d| d.code.as_str() == "style/redundant-boolean-literal")
    );

    for comments in [
        "class A { boolean f(boolean flag) { return flag /* keep */ == true; } }",
        "class A { boolean b = (arr.length /* keep */ == 2) == true; }",
        "class A { boolean f(boolean flag) { if (flag /* keep */) return true; else return false; } }",
    ] {
        let result = fix(comments, FixPolicy::IncludeUnsafe);
        assert_eq!(result.source, comments);
        assert!(result.diagnostics.iter().any(|d| {
            d.code.as_str() == "style/redundant-boolean-literal" && d.fixes.is_empty()
        }));
    }
}

#[test]
fn boolean_return_simplifies_with_direct_returns_and_shared_negation() {
    use crate::{FixPolicy, FixResult};

    fn fix(source: &str, policy: FixPolicy) -> FixResult {
        let config = LintConfig {
            preset: crate::LintPreset::Minimal,
            select: vec!["style/redundant-boolean-literal".into()],
            ..LintConfig::default()
        };
        let engine = LintEngine::new(&config);
        engine.fix(&mut LintSession::new(), FileId::new(0), source, policy)
    }

    let cases = [
        (
            "class A { boolean f(boolean flag) { if (flag) return true; else return false; } }",
            "class A { boolean f(boolean flag) { return flag; } }",
        ),
        (
            "class A { boolean f(boolean flag) { if (flag) return false; else return true; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
        (
            "class A { boolean f(boolean a, boolean b) { if (a && b) return false; else return true; } }",
            "class A { boolean f(boolean a, boolean b) { return !(a && b); } }",
        ),
        (
            "class A { boolean f(boolean a, boolean b) { if (a && b) return true; else return false; } }",
            "class A { boolean f(boolean a, boolean b) { return a && b; } }",
        ),
        (
            "class A { boolean f(boolean flag) { if ((flag)) return false; else return true; } }",
            "class A { boolean f(boolean flag) { return !flag; } }",
        ),
    ];
    for (source, expected) in cases {
        let fixed = fix(source, FixPolicy::IncludeUnsafe);
        assert_eq!(fixed.source, expected, "source {source:?}");
        assert!(
            !fixed
                .diagnostics
                .iter()
                .any(|d| d.code.as_str() == "style/redundant-boolean-literal"),
            "source {source:?}"
        );
        assert_eq!(
            fix(&fixed.source, FixPolicy::IncludeUnsafe).source,
            expected,
            "second fix for {source:?}"
        );
    }

    let source =
        "class A { boolean f(boolean flag) { if (flag) return false; else return true; } }";
    let safe = fix(source, FixPolicy::SafeOnly);
    assert_eq!(safe.source, source);
    assert!(
        safe.diagnostics
            .iter()
            .any(|d| d.code.as_str() == "style/redundant-boolean-literal")
    );
}

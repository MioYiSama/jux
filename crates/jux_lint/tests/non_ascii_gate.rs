//! UTF-8 source offsets and guarded fixes remain correct across multibyte text.

use jux_base::FileId;
use jux_lint::{FixPolicy, LintConfig, LintEngine, LintSession};

#[test]
fn fixes_preserve_non_ascii_source() {
    let source = "// 中文 😀\nimport java.lang.String;\nimport java.lang.String;\nclass Café { long n = 123l; }\n";
    let engine = LintEngine::new(&LintConfig::default());
    let mut session = LintSession::new();
    let result = engine.fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly);
    assert!(result.source.starts_with("// 中文 😀\n"));
    assert!(result.source.contains("123L"));
    assert_eq!(result.source.matches("import java.lang.String;").count(), 1);

    let unsafe_result = engine.fix(
        &mut session,
        FileId::new(1),
        &result.source,
        FixPolicy::IncludeUnsafe,
    );
    assert!(unsafe_result.source.starts_with("// 中文 😀\n"));
    assert!(unsafe_result.source.contains("123L"));
    assert!(!unsafe_result.source.contains("import java.lang.String;"));
}

#[test]
fn safe_fixes_keep_imports_that_can_affect_name_resolution() {
    let source = "package example;\nimport java.lang.String;\nimport example.Widget;\nclass String {}\nclass Café { String text; Widget widget; }\n";
    let engine = LintEngine::new(&LintConfig::default());
    let mut session = LintSession::new();
    let result = engine.fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly);
    assert!(result.source.contains("import java.lang.String;"));
    assert!(result.source.contains("import example.Widget;"));
}

#[test]
fn unsafe_fixes_do_not_discard_embedded_comments() {
    let cases = [
        "import java./*keep*/lang.String;\nclass A {}",
        "package p;\nimport p./*keep*/A;\nclass B {}",
        "class A { Object x = new /*keep*/ Integer(1); }",
        "class A { boolean f(double x) { return x /*keep*/ == Double.NaN; } }",
        "class A { boolean f(String x) { return x /*keep*/ == \"x\"; } }",
        "class A { boolean f(boolean x) { return x /*keep*/ == true; } }",
        "class A { java.util.List<String> x = new java.util.ArrayList</*keep*/String>(); }",
    ];
    let engine = LintEngine::new(&LintConfig::default());
    for source in cases {
        let result = engine.fix(
            &mut LintSession::new(),
            FileId::new(1),
            source,
            FixPolicy::IncludeUnsafe,
        );
        assert!(
            result.source.contains("/*keep*/"),
            "comment lost from {source:?}: {:?}",
            result.source
        );
    }
}

//! Fix convergence and syntax protection through the public API.

use jux_base::FileId;
use jux_lint::{FixPolicy, LintConfig, LintEngine, LintSession};
use jux_syntax::{ParseMode, parse};

#[test]
fn modifier_order_preserves_all_tokens() {
    let cases = [
        (
            "abstract public sealed class Base {} final class Child extends Base {}",
            "public abstract sealed class Base {} final class Child extends Base {}",
        ),
        (
            "sealed class Base permits Child {} abstract non-sealed public class Child extends Base {}",
            "sealed class Base permits Child {} public abstract non-sealed class Child extends Base {}",
        ),
    ];
    let engine = LintEngine::new(&LintConfig::default());
    let mut session = LintSession::new();
    for (source, expected) in cases {
        let result = engine.fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly);
        assert_eq!(result.source, expected, "input {source:?}");
        let second = engine.fix(
            &mut session,
            FileId::new(1),
            &result.source,
            FixPolicy::SafeOnly,
        );
        assert_eq!(second.source, result.source, "input {source:?}");
    }
}

#[test]
fn duplicate_import_keeps_distinct_kinds() {
    let engine = LintEngine::new(&LintConfig::default());
    let mut session = LintSession::new();
    for imports in [
        "import static p.Tools.*;\nimport staticp.Tools.*;",
        "import staticp.Tools.*;\nimport static p.Tools.*;",
        "import module java.base;\nimport modulejava.base;",
        "import p.Tools;\nimport static p.Tools;",
        "import p.Tools;\nimport p.*;",
    ] {
        let source = format!("{imports}\nclass A {{}}\n");
        let diagnostics = engine.lint(&mut session, FileId::new(1), &source);
        assert!(
            !diagnostics
                .iter()
                .any(|d| d.code.as_str() == "style/duplicate-import"),
            "{source}"
        );
        let result = engine.fix(&mut session, FileId::new(1), &source, FixPolicy::SafeOnly);
        assert_eq!(result.source, source);
        let second = engine.fix(
            &mut session,
            FileId::new(1),
            &result.source,
            FixPolicy::SafeOnly,
        );
        assert_eq!(second.source, result.source);
    }
    let source = "import p.Tools;\nimport p . Tools;\nclass A {}\n";
    let result = engine.fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly);
    assert_eq!(result.source, "import p.Tools;\nclass A {}\n");
    let second = engine.fix(
        &mut session,
        FileId::new(1),
        &result.source,
        FixPolicy::SafeOnly,
    );
    assert_eq!(second.source, result.source);
    let source = "import p.Tools;\nimport p /* keep */ . Tools;\nclass A {}\n";
    let diagnostics = engine.lint(&mut session, FileId::new(1), source);
    let duplicate = diagnostics
        .iter()
        .find(|d| d.code.as_str() == "style/duplicate-import")
        .expect("duplicate diagnostic");
    assert_eq!(duplicate.fixes.len(), 0, "duplicate must not offer a fix");
    assert_eq!(
        engine
            .fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly)
            .source,
        source
    );
}

#[test]
fn duplicate_import_removal_drops_own_line_comment_and_preserves_others() {
    let engine = LintEngine::new(&LintConfig::default());
    let mut session = LintSession::new();
    let cases = [
        (
            "import java.util.Map;\nimport java.util.Map; // duplicate import\nclass A {}\n",
            "import java.util.Map;\nclass A {}\n",
        ),
        (
            "import java.util.Map;\r\nimport java.util.Map; // duplicate import\r\nclass A {}\r\n",
            "import java.util.Map;\r\nclass A {}\r\n",
        ),
        (
            "import java.util.Map; // duplicate import\nimport java.util.Map;\nclass A {}\n",
            "import java.util.Map; // duplicate import\nclass A {}\n",
        ),
        (
            "// header\nimport java.util.Map;\n// keep\nimport java.util.Map; // duplicate import\n// tail\nclass A {}\n",
            "// header\nimport java.util.Map;\n// keep\n// tail\nclass A {}\n",
        ),
        (
            "/* keep */ import java.util.Map;\n/* keep */ import java.util.Map; // duplicate import\nclass A {}\n",
            "/* keep */ import java.util.Map;\n/* keep */\nclass A {}\n",
        ),
        (
            "import java.util.Map; import java.util.Map; // duplicate import\nclass A {}\n",
            "import java.util.Map;\nclass A {}\n",
        ),
        (
            "import java.util.Map;\n    import java.util.Map; // duplicate import\nclass A {}\n",
            "import java.util.Map;\nclass A {}\n",
        ),
        (
            "import java.util.Map;\nimport java.util.Map; // duplicate import",
            "import java.util.Map;\n",
        ),
        (
            "import java.util.Map;\nimport java.util.Map; // first duplicate\nimport java.util.Map; // second duplicate\nclass A {}\n",
            "import java.util.Map;\nclass A {}\n",
        ),
        (
            "import java.util.Map;\n\n// keep\nimport java.util.Map; // duplicate import\n\nclass A {}\n",
            "import java.util.Map;\n\n// keep\n\nclass A {}\n",
        ),
    ];
    for (source, expected) in cases {
        let result = engine.fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly);
        assert_eq!(result.source, expected, "source {source:?}");
        let second = engine.fix(
            &mut session,
            FileId::new(1),
            &result.source,
            FixPolicy::SafeOnly,
        );
        assert_eq!(second.source, expected, "second fix for {source:?}");
    }
}

#[test]
fn safe_fixes_converge_without_degrading_syntax() {
    let source = "import java.lang.String;\nclass A { long a = 1l; long b = 2l; }\n";
    let engine = LintEngine::new(&LintConfig::default());
    let mut session = LintSession::new();
    let result = engine.fix(&mut session, FileId::new(1), source, FixPolicy::SafeOnly);
    assert!(
        parse(&result.source, ParseMode::Full).errors().len()
            <= parse(source, ParseMode::Full).errors().len()
    );
    let second = engine.fix(
        &mut session,
        FileId::new(1),
        &result.source,
        FixPolicy::SafeOnly,
    );
    assert_eq!(second.source, result.source);
    assert!(result.source.contains("1L"));
    assert!(result.source.contains("2L"));
}

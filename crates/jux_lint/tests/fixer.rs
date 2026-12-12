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

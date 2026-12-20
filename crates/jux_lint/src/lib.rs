//! Single-file Java syntax linting, suppression, and guarded automatic fixes.

mod config;
mod context;
mod engine;
mod fixer;
mod rule;
mod rules;
mod suppression;
mod tier2;

pub use config::{ConfigError, LintConfig, RuleSetting};
pub use engine::{LintEngine, LintSession};
pub use fixer::{FixPolicy, FixResult};
pub use rule::{LintPreset, RuleCategory, RuleLevel, RuleMeta, RuleTier, rules};
pub use tier2::lint_semantic;

/// Merges compiler, syntax lint, and semantic lint diagnostics for one file.
pub fn check_file_diagnostics(
    report: &jux_sema::FileSemanticReport,
    source: &str,
    engine: &LintEngine,
) -> Vec<jux_diagnostics::Diagnostic> {
    let mut diagnostics: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            !rules().iter().any(|rule| {
                rule.code == diagnostic.code.as_str() && rule.tier == RuleTier::Semantic
            })
        })
        .cloned()
        .collect();
    diagnostics.extend(engine.lint_with_semantic(report, source, report.file_id));
    diagnostics.extend(lint_semantic(report, source, engine.config()));
    diagnostics
        .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
    diagnostics
}

//! Single-file Java syntax linting, suppression, and guarded automatic fixes.

mod config;
mod context;
mod engine;
mod fixer;
mod rule;
mod rules;
mod suppression;
mod tier2;

use jux_base::{FileId, Utf8Range};
use jux_diagnostics::{Applicability, CodeFix, Diagnostic, FileSpan, Severity};
use rustc_hash::FxHashMap;

pub use config::{ConfigError, LintConfig, RuleSetting};
pub use engine::{LintEngine, LintSession};
pub use fixer::{FixPolicy, FixResult};
pub use rule::{LintPreset, RuleCategory, RuleLevel, RuleMeta, RuleTier, rules};
pub use tier2::lint_semantic;

/// How widely semantic usage checks search for uses of declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsageScope {
    /// Search only the analyzed file.
    File,
    /// Search every source registered in the project snapshot.
    Project,
}

/// Computes compiler, syntax lint, and semantic diagnostics for one session file.
///
/// Strict unused-code rules are evaluated only when enabled and the source parsed.
///
/// # Panics
/// `file` must belong to the revision behind `session`.
pub fn check_session_diagnostics(
    session: &jux_sema::AnalysisSession<'_>,
    file: FileId,
    engine: &LintEngine,
    scope: UsageScope,
) -> Vec<Diagnostic> {
    let source = session.text(file);
    let mut report = session.check_file(file);
    if report.parse.ok() {
        if rule_enabled(engine, "style/unused-local") {
            for range in jux_sema::locals::unused_locals(session, file) {
                let name = range
                    .slice(source)
                    .expect("unused local range lies within session source");
                report.diagnostics.push(Diagnostic::new(
                    "style/unused-local",
                    Severity::Warning,
                    format!("unused local variable {name}"),
                    FileSpan::new(file, range),
                ));
            }
        }
        if rule_enabled(engine, "style/unused-method") {
            let project = matches!(scope, UsageScope::Project);
            for range in jux_sema::usage::unused_methods(session, file, project) {
                let name = range
                    .slice(source)
                    .expect("unused method range lies within session source");
                report.diagnostics.push(Diagnostic::new(
                    "style/unused-method",
                    Severity::Warning,
                    format!(
                        "unused method {name}: no calls found in the current project; reflection may still invoke this method"
                    ),
                    FileSpan::new(file, range),
                ));
            }
        }
    }
    check_file_diagnostics(&report, source, engine)
}

fn rule_enabled(engine: &LintEngine, code: &str) -> bool {
    rules()
        .iter()
        .find(|meta| meta.code == code)
        .is_some_and(|meta| engine.config().level(meta) != RuleLevel::Allow)
}

/// Merges compiler, syntax lint, and semantic lint diagnostics for one file.
pub fn check_file_diagnostics(
    report: &jux_sema::FileSemanticReport,
    source: &str,
    engine: &LintEngine,
) -> Vec<Diagnostic> {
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
    let syntax = engine.lint_with_semantic(report, source, report.file_id);
    let semantic = lint_semantic(report, source, engine.config());
    diagnostics.extend(merge_import_diagnostics(syntax, semantic));
    diagnostics
        .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
    diagnostics
}

fn merge_import_diagnostics(
    mut syntax: Vec<Diagnostic>,
    semantic: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let key = |diagnostic: &Diagnostic| {
        (
            diagnostic.primary_span.file_id,
            diagnostic.primary_span.range,
        )
    };
    let mut specific: FxHashMap<(FileId, Utf8Range), Vec<usize>> = FxHashMap::default();
    for (index, diagnostic) in syntax.iter().enumerate() {
        if matches!(
            diagnostic.code.as_str(),
            "style/same-package-import" | "style/java-lang-import"
        ) {
            specific.entry(key(diagnostic)).or_default().push(index);
        }
    }
    let mut kept_semantic = Vec::with_capacity(semantic.len());
    for diagnostic in semantic {
        if diagnostic.code.as_str() != "style/unused-import" {
            kept_semantic.push(diagnostic);
            continue;
        }
        let Some(indices) = specific.get(&key(&diagnostic)) else {
            kept_semantic.push(diagnostic);
            continue;
        };
        let safe_delete = diagnostic.fixes.iter().find(|fix| is_safe_delete(fix));
        for &index in indices {
            let target = &mut syntax[index];
            target.severity = more_severe(target.severity, diagnostic.severity);
            if let Some(fix) = safe_delete {
                target
                    .fixes
                    .retain(|existing| existing.applicability != Applicability::Unsafe);
                if !target.fixes.contains(fix) {
                    target.fixes.push(fix.clone());
                }
            }
        }
    }
    syntax.extend(kept_semantic);
    syntax
}

fn is_safe_delete(fix: &CodeFix) -> bool {
    fix.applicability == Applicability::Safe
        && !fix.edits.is_empty()
        && fix
            .edits
            .iter()
            .all(|edit| edit.edit.replacement.is_empty())
}

fn more_severe(a: Severity, b: Severity) -> Severity {
    // Severity declares Error first, so the lesser value is the higher severity.
    a.min(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jux_sema::{AnalysisHost, CompilationView, FileSemanticReport};
    use std::{path::PathBuf, sync::Arc};

    fn analyze(source: &str) -> (String, FileSemanticReport) {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(
            module,
            PathBuf::from("/workspace/Demo.java"),
            Arc::from(source),
        );
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let report = session.check_file(file);
        (source.to_owned(), report)
    }

    fn strict_diagnostics<'a>(diagnostics: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_str() == code)
            .collect()
    }

    #[test]
    fn merged_import_diagnostic_keeps_specific_rule_and_safe_delete() {
        for (source, specific) in [
            (
                "package org.demo;\nimport org.demo.App;\nclass Demo {}\n",
                "style/same-package-import",
            ),
            (
                "import java.lang.String;\nclass Demo {}\n",
                "style/java-lang-import",
            ),
        ] {
            let (source, report) = analyze(source);
            let engine = LintEngine::new(&LintConfig::default());
            let diagnostics = check_file_diagnostics(&report, &source, &engine);
            assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:?}");
            let diagnostic = &diagnostics[0];
            assert_eq!(diagnostic.code.as_str(), specific);
            assert_eq!(diagnostic.severity, Severity::Warning);
            assert_eq!(
                diagnostic.fixes.len(),
                1,
                "{specific}: {:?}",
                diagnostic.fixes
            );
            let fix = &diagnostic.fixes[0];
            assert_eq!(fix.applicability, Applicability::Safe);
            assert_eq!(fix.title, "Remove unused import");
            assert!(
                fix.edits
                    .iter()
                    .all(|edit| edit.edit.replacement.is_empty())
            );
        }
    }

    #[test]
    fn import_merge_respects_severity_disable_and_suppression() {
        let (source, report) = analyze("package org.demo;\nimport org.demo.App;\nclass Demo {}\n");

        let mut config = LintConfig::default();
        config.rules.insert(
            "style/unused-import".to_owned(),
            RuleSetting::Level(RuleLevel::Error),
        );
        let diagnostics = check_file_diagnostics(&report, &source, &LintEngine::new(&config));
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code.as_str(), "style/same-package-import");
        assert_eq!(diagnostics[0].severity, Severity::Error);
        assert!(
            diagnostics[0]
                .fixes
                .iter()
                .all(|fix| fix.applicability == Applicability::Safe)
        );

        let mut config = LintConfig::default();
        config.rules.insert(
            "style/same-package-import".to_owned(),
            RuleSetting::Level(RuleLevel::Error),
        );
        let diagnostics = check_file_diagnostics(&report, &source, &LintEngine::new(&config));
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].severity, Severity::Error);

        let mut config = LintConfig::default();
        config.ignore.push("style/same-package-import".to_owned());
        let diagnostics = check_file_diagnostics(&report, &source, &LintEngine::new(&config));
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code.as_str(), "style/unused-import");
        assert!(
            diagnostics[0]
                .fixes
                .iter()
                .any(|fix| fix.applicability == Applicability::Safe)
        );

        let mut config = LintConfig::default();
        config.ignore.push("style/unused-import".to_owned());
        let diagnostics = check_file_diagnostics(&report, &source, &LintEngine::new(&config));
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code.as_str(), "style/same-package-import");
        assert!(
            diagnostics[0]
                .fixes
                .iter()
                .any(|fix| fix.applicability == Applicability::Unsafe)
        );
        assert!(
            diagnostics[0]
                .fixes
                .iter()
                .all(|fix| fix.applicability != Applicability::Safe)
        );

        let suppressed = "package org.demo;\n// jux-ignore: style/same-package-import\nimport org.demo.App;\nclass Demo {}\n";
        let (suppressed, suppressed_report) = analyze(suppressed);
        let diagnostics = check_file_diagnostics(
            &suppressed_report,
            &suppressed,
            &LintEngine::new(&LintConfig::default()),
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code.as_str(), "style/unused-import");
        assert!(
            diagnostics[0]
                .fixes
                .iter()
                .any(|fix| fix.applicability == Applicability::Safe)
        );

        let suppressed_unused = "package org.demo;\n// jux-ignore: style/unused-import\nimport org.demo.App;\nclass Demo {}\n";
        let (suppressed_unused, suppressed_report) = analyze(suppressed_unused);
        let diagnostics = check_file_diagnostics(
            &suppressed_report,
            &suppressed_unused,
            &LintEngine::new(&LintConfig::default()),
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code.as_str(), "style/same-package-import");
        assert!(
            diagnostics[0]
                .fixes
                .iter()
                .all(|fix| fix.applicability == Applicability::Unsafe)
        );
    }

    #[test]
    fn import_merge_leaves_duplicate_import_diagnostics_adjacent() {
        let source = "import java.util.List;\nimport java.util.List;\nclass Demo {}\n";
        let (source, report) = analyze(source);
        let diagnostics =
            check_file_diagnostics(&report, &source, &LintEngine::new(&LintConfig::default()));
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_str() == "style/duplicate-import"),
            "{diagnostics:?}"
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_str() == "style/unused-import"),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn session_strict_unused_rules_respect_enablement_and_scope() {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            complete: true,
            ..CompilationView::default()
        });
        let source = "class A { public void run() { int unusedLocal = 0; } private void hidden() {} void packageVisible() {} }";
        let file = host.add_file(
            module,
            PathBuf::from("/workspace/A.java"),
            Arc::from(source),
        );
        let snapshot = host.snapshot();
        let session = snapshot.session();

        let default = LintEngine::new(&LintConfig::default());
        let diagnostics = check_session_diagnostics(&session, file, &default, UsageScope::Project);
        assert!(
            strict_diagnostics(&diagnostics, "style/unused-local").is_empty()
                && strict_diagnostics(&diagnostics, "style/unused-method").is_empty(),
            "strict rules are disabled by default: {diagnostics:?}"
        );

        let strict_config = LintConfig {
            preset: LintPreset::Strict,
            ..LintConfig::default()
        };
        let strict = LintEngine::new(&strict_config);
        let diagnostics = check_session_diagnostics(&session, file, &strict, UsageScope::Project);
        let local = strict_diagnostics(&diagnostics, "style/unused-local");
        assert_eq!(local.len(), 1, "{diagnostics:?}");
        assert_eq!(
            &source[local[0].primary_span.range.to_usize_range()],
            "unusedLocal"
        );
        assert!(
            local[0].message.contains("unusedLocal"),
            "{:?}",
            local[0].message
        );
        assert_eq!(local[0].fixes.len(), 0);
        let mut methods = strict_diagnostics(&diagnostics, "style/unused-method");
        methods.sort_by_key(|diagnostic| diagnostic.primary_span.range);
        assert_eq!(methods.len(), 2, "{diagnostics:?}");
        let names: Vec<_> = methods
            .iter()
            .map(|diagnostic| &source[diagnostic.primary_span.range.to_usize_range()])
            .collect();
        assert_eq!(names, ["hidden", "packageVisible"]);
        assert!(methods.iter().all(|diagnostic| diagnostic.fixes.is_empty()
            && diagnostic.message.contains("current project")
            && diagnostic.message.contains("reflection")));
        for (diagnostic, name) in methods.iter().zip(names.iter()) {
            assert!(
                diagnostic.message.contains(name),
                "message must name {name}: {:?}",
                diagnostic.message
            );
        }

        let file_scope = check_session_diagnostics(&session, file, &strict, UsageScope::File);
        assert_eq!(
            strict_diagnostics(&file_scope, "style/unused-local").len(),
            1,
            "{file_scope:?}"
        );
        let file_methods = strict_diagnostics(&file_scope, "style/unused-method");
        assert_eq!(file_methods.len(), 1, "{file_scope:?}");
        assert_eq!(
            &source[file_methods[0].primary_span.range.to_usize_range()],
            "hidden"
        );

        let mut local_only = LintConfig::default();
        local_only.select.push("style/unused-local".to_owned());
        let local_engine = LintEngine::new(&local_only);
        let diagnostics =
            check_session_diagnostics(&session, file, &local_engine, UsageScope::Project);
        assert_eq!(
            strict_diagnostics(&diagnostics, "style/unused-local").len(),
            1,
            "{diagnostics:?}"
        );
        assert_eq!(
            strict_diagnostics(&diagnostics, "style/unused-method").len(),
            0
        );

        let mut disabled = strict_config;
        disabled.rules.insert(
            "style/unused-method".to_owned(),
            RuleSetting::Level(RuleLevel::Allow),
        );
        let disabled = LintEngine::new(&disabled);
        let diagnostics = check_session_diagnostics(&session, file, &disabled, UsageScope::Project);
        assert_eq!(
            strict_diagnostics(&diagnostics, "style/unused-local").len(),
            1,
            "{diagnostics:?}"
        );
        assert_eq!(
            strict_diagnostics(&diagnostics, "style/unused-method").len(),
            0
        );
    }
}

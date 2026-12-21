//! Semantic lint filtering and import fixes.

use crate::{
    config::LintConfig,
    rule::{RuleLevel, RuleTier, rules},
    suppression::SuppressionIndex,
};
use jux_base::{Utf8Offset, Utf8Range};
use jux_diagnostics::{CodeFix, Diagnostic, FileSpan, FileTextEdit, Severity, TextEdit};
use jux_sema::FileSemanticReport;

/// Filters semantic findings through the lint configuration and suppression directives.
///
/// Compiler diagnostics are not included. The report and source must describe the same file revision.
pub fn lint_semantic(
    report: &FileSemanticReport,
    source: &str,
    config: &LintConfig,
) -> Vec<Diagnostic> {
    let root = report.parse.syntax();
    let (suppression, mut errors) = SuppressionIndex::new(&root, source, !report.parse.ok());
    errors.extend(report.parse.errors().iter().map(|error| error.range));
    errors.sort_unstable();
    let mut merged: Vec<Utf8Range> = Vec::new();
    for range in errors {
        if let Some(last) = merged.last_mut()
            && range.start() <= last.end()
        {
            *last = Utf8Range::new(last.start(), last.end().max(range.end()));
        } else {
            merged.push(range);
        }
    }
    let mut diagnostics = Vec::new();
    for diagnostic in &report.diagnostics {
        let Some(meta) = rules()
            .iter()
            .find(|meta| meta.tier == RuleTier::Semantic && meta.code == diagnostic.code.as_str())
        else {
            continue;
        };
        let level = config.level(meta);
        if level == RuleLevel::Allow
            || crate::context::intersects_error(&merged, diagnostic.primary_span.range)
            || suppression.suppresses(diagnostic.primary_span.range.start().as_usize(), meta)
        {
            continue;
        }
        let mut diagnostic = diagnostic.clone();
        diagnostic.fixes.retain(|fix| {
            !fix.edits
                .iter()
                .any(|edit| crate::context::intersects_error(&merged, edit.edit.range))
        });
        diagnostic.severity = if meta.code == "nullness/nullable-dereference"
            && !config.rules.contains_key(meta.code)
        {
            diagnostic.severity
        } else {
            severity(level)
        };
        diagnostics.push(diagnostic);
    }
    let Some(meta) = rules()
        .iter()
        .find(|meta| meta.code == "style/unused-import")
    else {
        return diagnostics;
    };
    let level = config.level(meta);
    if level != RuleLevel::Allow {
        for import in &report.imports {
            if !import.unused
                || crate::context::intersects_error(&merged, import.range)
                || suppression.suppresses(import.range.start().as_usize(), meta)
            {
                continue;
            }
            let mut diagnostic = Diagnostic::new(
                meta.code,
                severity(level),
                "unused import",
                FileSpan::new(report.file_id, import.range),
            );
            let range = deletion_range(source, import.range);
            if import.safe_to_remove && !crate::context::intersects_error(&merged, range) {
                diagnostic.fixes.push(CodeFix::safe(
                    "Remove unused import",
                    vec![FileTextEdit::new(report.file_id, TextEdit::delete(range))],
                ));
            }
            diagnostics.push(diagnostic);
        }
    }
    diagnostics
        .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
    diagnostics
}

fn severity(level: RuleLevel) -> Severity {
    match level {
        RuleLevel::Allow | RuleLevel::Info => Severity::Info,
        RuleLevel::Warn => Severity::Warning,
        RuleLevel::Error => Severity::Error,
    }
}

fn deletion_range(source: &str, range: Utf8Range) -> Utf8Range {
    let start = range.start().as_usize();
    let end = range.end().as_usize();
    let Some(before) = source.get(..start) else {
        return range;
    };
    let Some(after) = source.get(end..) else {
        return range;
    };
    let line_start = before.rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let line_end = after.find(['\n', '\r']).map_or(source.len(), |i| end + i);
    if !source[line_start..start].trim().is_empty() || !source[end..line_end].trim().is_empty() {
        return range;
    }
    let mut next = line_end;
    if source.as_bytes().get(next) == Some(&b'\r') {
        next += 1;
    }
    if source.as_bytes().get(next) == Some(&b'\n') {
        next += 1;
    }
    match (
        Utf8Offset::try_from_usize(line_start),
        Utf8Offset::try_from_usize(next),
    ) {
        (Ok(start), Ok(end)) => Utf8Range::new(start, end),
        _ => range,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_findings_respect_config_and_suppression() {
        let source = "class A {\n// jux-ignore: correctness/ignored-return-value\nvoid f() {}\nvoid g() {}\n}";
        let file_id = jux_base::FileId::new(0);
        let diagnostic = |name: &str| {
            let start = source.find(name).expect("method exists");
            let range = Utf8Range::new(
                Utf8Offset::try_from_usize(start).expect("small test"),
                Utf8Offset::try_from_usize(start + name.len()).expect("small test"),
            );
            Diagnostic::new(
                "correctness/ignored-return-value",
                Severity::Warning,
                "ignored value",
                FileSpan::new(file_id, range),
            )
        };
        let report = FileSemanticReport {
            file_id,
            parse: jux_syntax::parse(source, jux_syntax::ParseMode::Full),
            diagnostics: vec![diagnostic("f()"), diagnostic("g()")],
            imports: Vec::new(),
            equals_hashcode_satisfied: Vec::new(),
        };
        let mut config = LintConfig::default();
        let findings = lint_semantic(&report, source, &config);
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].primary_span.range.start().as_usize(),
            source.find("g()").expect("method exists")
        );
        config.ignore.push("correctness".to_owned());
        assert_eq!(
            lint_semantic(&report, source, &config),
            [] as [jux_diagnostics::Diagnostic; 0]
        );
    }

    #[test]
    fn semantic_keeps_import_rules() {
        let source = "package p; import java.lang.String; import p.A; class B { String s; A a; }";
        let file_id = jux_base::FileId::new(0);
        let engine = crate::LintEngine::new(&LintConfig::default());
        let report = FileSemanticReport {
            file_id,
            parse: jux_syntax::parse(source, jux_syntax::ParseMode::Full),
            diagnostics: Vec::new(),
            imports: Vec::new(),
            equals_hashcode_satisfied: Vec::new(),
        };
        let diagnostics = engine.lint_with_semantic(&report, source, file_id);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.as_str() == "style/java-lang-import")
        );
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.as_str() == "style/same-package-import")
        );
    }

    #[test]
    fn syntax_equals_survives_when_semantic_rule_disabled() {
        let source = "class A { public boolean equals(Object other) { return true; } }";
        let file_id = jux_base::FileId::new(0);
        let report = FileSemanticReport {
            file_id,
            parse: jux_syntax::parse(source, jux_syntax::ParseMode::Full),
            diagnostics: vec![Diagnostic::new(
                "correctness/equals-hashcode-mismatch",
                Severity::Warning,
                "missing hashCode",
                FileSpan::new(file_id, Utf8Range::empty(Utf8Offset::ZERO)),
            )],
            imports: Vec::new(),
            equals_hashcode_satisfied: Vec::new(),
        };
        let default = crate::LintEngine::new(&LintConfig::default());
        assert!(
            !default
                .lint_with_semantic(&report, source, file_id)
                .iter()
                .any(|d| d.code.as_str() == "suspicious/equals-without-hashcode")
        );
        let mut config = LintConfig::default();
        config.rules.insert(
            "correctness/equals-hashcode-mismatch".to_owned(),
            crate::RuleSetting::Level(crate::RuleLevel::Allow),
        );
        let disabled = crate::LintEngine::new(&config);
        assert!(
            disabled
                .lint_with_semantic(&report, source, file_id)
                .iter()
                .any(|d| d.code.as_str() == "suspicious/equals-without-hashcode")
        );
    }

    #[test]
    fn semantic_equals_does_not_duplicate_syntax_rule() {
        let source = "class A { public boolean equals(Object other) { return true; } }";
        let file_id = jux_base::FileId::new(0);
        let engine = crate::LintEngine::new(&LintConfig::default());
        let syntax = engine.lint(&mut crate::LintSession::new(), file_id, source);
        assert!(
            syntax
                .iter()
                .any(|d| d.code.as_str() == "suspicious/equals-without-hashcode")
        );
        let report = FileSemanticReport {
            file_id,
            parse: jux_syntax::parse(source, jux_syntax::ParseMode::Full),
            diagnostics: vec![Diagnostic::new(
                "correctness/equals-hashcode-mismatch",
                Severity::Warning,
                "missing hashCode",
                FileSpan::new(file_id, Utf8Range::empty(Utf8Offset::ZERO)),
            )],
            imports: Vec::new(),
            equals_hashcode_satisfied: Vec::new(),
        };
        assert!(
            !engine
                .lint_with_semantic(&report, source, file_id)
                .iter()
                .any(|d| d.code.as_str() == "suspicious/equals-without-hashcode")
        );
        assert!(
            lint_semantic(&report, source, &LintConfig::default())
                .iter()
                .any(|d| d.code.as_str() == "correctness/equals-hashcode-mismatch")
        );
    }

    #[test]
    fn deletion_preserves_adjacent_code_and_comments() {
        for (source, expected) in [
            (
                "// 中文\r\n  import p.Foo;\r\nclass A {}",
                "// 中文\r\nclass A {}",
            ),
            ("import p.Foo; // keep\nclass A {}", " // keep\nclass A {}"),
            ("import p.Foo; class A {}", " class A {}"),
        ] {
            let start = source.find("import").expect("test import");
            let end = start + "import p.Foo;".len();
            let range = Utf8Range::new(
                Utf8Offset::try_from_usize(start).expect("small test"),
                Utf8Offset::try_from_usize(end).expect("small test"),
            );
            let actual = jux_diagnostics::apply_text_edits(
                source,
                &[TextEdit::delete(deletion_range(source, range))],
            )
            .expect("valid edit");
            assert_eq!(actual, expected, "source {source:?}");
        }
    }
}

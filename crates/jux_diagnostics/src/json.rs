use serde_json::json;

use crate::{Applicability, Diagnostic, FileSpan, Severity, SourceLookup, structured};

/// Renders diagnostics as a versioned, deterministic JSON document.
///
/// Coordinates are one-based; unavailable source locations are represented by null.
/// `checked_files` is the number of successfully checked input files.
#[must_use]
pub fn render_diagnostics_json(
    diagnostics: &[Diagnostic],
    sources: &dyn SourceLookup,
    tool_version: &str,
    checked_files: usize,
) -> String {
    let count = |severity| {
        diagnostics
            .iter()
            .filter(|d| d.severity == severity)
            .count()
    };
    let entries: Vec<_> = diagnostics.iter().map(|d| {
        let related: Vec<_> = d.related.iter().map(|r| json!({
            "span": structured::span(r.span, sources), "message": r.message,
        })).collect();
        let fixes: Vec<_> = d.fixes.iter().map(|fix| {
            let applicability = match fix.applicability {
                Applicability::Safe => "safe",
                Applicability::Unsafe => "unsafe",
                Applicability::DisplayOnly => "display_only",
            };
            let edits: Vec<_> = fix.edits.iter().map(|edit| json!({
                "span": structured::span(FileSpan::new(edit.file_id, edit.edit.range), sources),
                "replacement": edit.edit.replacement,
            })).collect();
            json!({"title": fix.title, "applicability": applicability, "edits": edits})
        }).collect();
        json!({"code": d.code.as_str(), "severity": d.severity.as_str(), "message": d.message,
            "primary_span": structured::span(d.primary_span, sources), "primary_label": d.primary_label,
            "related": related, "notes": d.notes, "fixes": fixes})
    }).collect();
    json!({"schema_version": 1, "tool_version": tool_version,
        "summary": {"checked_files": checked_files, "total": diagnostics.len(), "error": count(Severity::Error),
            "warning": count(Severity::Warning), "info": count(Severity::Info), "hint": count(Severity::Hint)},
        "diagnostics": entries}).to_string()
}

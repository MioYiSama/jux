use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::{Diagnostic, FileSpan, Severity, SourceLookup, structured};

/// Stable rule metadata included in the SARIF tool driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuleDescriptor<'a> {
    /// Stable diagnostic code.
    pub code: &'a str,
    /// Short human-readable rule description.
    pub summary: &'a str,
}

fn physical(span: FileSpan, sources: &dyn SourceLookup) -> Option<Value> {
    let view = sources.source(span.file_id)?;
    let region = structured::region(view, span.range)?;
    Some(json!({"artifactLocation": {"uri": structured::uri(view.path)}, "region": region}))
}

/// Renders diagnostics as a SARIF 2.1.0 log with UTF-16 columns and UTF-8 byte ranges.
///
/// Locations without available source text or valid boundaries are omitted rather than guessed.
#[must_use]
pub fn render_diagnostics_sarif(
    diagnostics: &[Diagnostic],
    sources: &dyn SourceLookup,
    rules: &[RuleDescriptor<'_>],
    tool_version: &str,
) -> String {
    let descriptors: Vec<_> = rules
        .iter()
        .map(|r| json!({"id": r.code, "shortDescription": {"text": r.summary}}))
        .collect();
    let results: Vec<_> = diagnostics.iter().map(|d| {
        let level = match d.severity {
            Severity::Error => "error", Severity::Warning => "warning",
            Severity::Info | Severity::Hint => "note",
        };
        let locations: Vec<_> = physical(d.primary_span, sources).map(|p| json!({"physicalLocation": p})).into_iter().collect();
        let related: Vec<_> = d.related.iter().enumerate().filter_map(|(id, r)| {
            physical(r.span, sources).map(|p| json!({"id": id + 1, "message": {"text": r.message}, "physicalLocation": p}))
        }).collect();
        let fixes: Vec<_> = d.fixes.iter().filter_map(|fix| {
            let mut files: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for edit in &fix.edits {
                let view = sources.source(edit.file_id)?;
                let region = structured::region(view, edit.edit.range)?;
                files.entry(structured::uri(view.path)).or_default().push(json!({
                    "deletedRegion": region, "insertedContent": {"text": edit.edit.replacement}
                }));
            }
            if files.is_empty() { return None; }
            let changes: Vec<_> = files.into_iter().map(|(uri, replacements)| json!({
                "artifactLocation": {"uri": uri}, "replacements": replacements
            })).collect();
            Some(json!({"description": {"text": fix.title}, "artifactChanges": changes}))
        }).collect();
        let mut result = json!({"ruleId": d.code.as_str(), "level": level, "message": {"text": d.message}});
        if !locations.is_empty() { result["locations"] = json!(locations); }
        if !related.is_empty() { result["relatedLocations"] = json!(related); }
        if !fixes.is_empty() { result["fixes"] = json!(fixes); }
        result
    }).collect();
    json!({"$schema": "https://json.schemastore.org/sarif-2.1.0.json", "version": "2.1.0",
        "runs": [{"tool": {"driver": {"name": "jux", "version": tool_version, "rules": descriptors}},
            "columnKind": "utf16CodeUnits", "results": results}]}).to_string()
}

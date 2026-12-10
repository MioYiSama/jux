use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::{Diagnostic, Severity, SourceLookup};

fn escape(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}' => {
                out.push(ch);
            }
            _ => {}
        }
    }
}

/// Renders diagnostics grouped by path as Checkstyle XML.
///
/// Diagnostics whose source or position is unavailable cannot be represented and are omitted.
#[must_use]
pub fn render_diagnostics_checkstyle_xml(
    diagnostics: &[Diagnostic],
    sources: &dyn SourceLookup,
) -> String {
    let mut files: BTreeMap<&str, Vec<(&Diagnostic, u32, u32)>> = BTreeMap::new();
    for diagnostic in diagnostics {
        let Some(view) = sources.source(diagnostic.primary_span.file_id) else {
            continue;
        };
        let Some(pos) = view
            .line_index
            .utf8_to_lsp(diagnostic.primary_span.range.start())
        else {
            continue;
        };
        files
            .entry(view.path)
            .or_default()
            .push((diagnostic, pos.line, pos.utf16_col));
    }
    let mut out =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<checkstyle version=\"10.0\">\n");
    for (path, entries) in files {
        out.push_str("  <file name=\"");
        escape(&mut out, path);
        out.push_str("\">\n");
        for (diagnostic, line, column) in entries {
            let severity = match diagnostic.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info | Severity::Hint => "info",
            };
            write!(
                out,
                "    <error line=\"{}\" column=\"{}\" severity=\"{severity}\" message=\"",
                u64::from(line) + 1,
                u64::from(column) + 1
            )
            .expect("writing to a String cannot fail");
            escape(&mut out, &diagnostic.message);
            out.push_str("\" source=\"jux.");
            escape(&mut out, diagnostic.code.as_str());
            out.push_str("\"/>\n");
        }
        out.push_str("  </file>\n");
    }
    out.push_str("</checkstyle>\n");
    out
}

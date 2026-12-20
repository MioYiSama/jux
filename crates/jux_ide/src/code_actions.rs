//! Diagnostic quick fixes and conservative import organization.

use jux_base::{FileId, Utf8Range};
use jux_diagnostics::{Applicability, Diagnostic};
use jux_fmt::{FormatOptions, format_source_checked};
use jux_syntax::SyntaxKind;

use crate::{Context, Edit};

/// An executable action and its edits grouped by source file.
#[derive(Debug, Clone)]
pub struct Action {
    /// User-facing action title.
    pub title: String,
    /// LSP action kind.
    pub kind: &'static str,
    /// Whether the fix is safe for automatic application.
    pub preferred: bool,
    /// File-specific edits, in original source coordinates.
    pub edits: Vec<(FileId, Edit)>,
}

/// Converts every executable diagnostic fix intersecting the selection.
pub fn quick_fixes(file: FileId, selection: Utf8Range, diagnostics: &[Diagnostic]) -> Vec<Action> {
    diagnostics
        .iter()
        .filter(|diagnostic| {
            let range = diagnostic.primary_span.range;
            diagnostic.primary_span.file_id == file
                && range.start() <= selection.end()
                && selection.start() <= range.end()
        })
        .flat_map(|diagnostic| diagnostic.fixes.iter())
        .filter_map(|fix| {
            let preferred = match fix.applicability {
                Applicability::Safe => true,
                Applicability::Unsafe => false,
                _ => return None,
            };
            Some(Action {
                title: fix.title.clone(),
                kind: "quickfix",
                preferred,
                edits: fix
                    .edits
                    .iter()
                    .map(|edit| {
                        (
                            edit.file_id,
                            Edit {
                                range: edit.edit.range,
                                text: edit.edit.replacement.clone(),
                            },
                        )
                    })
                    .collect(),
            })
        })
        .collect()
}

/// Removes semantically proven unused imports and applies formatter import ordering.
/// Returns no action for syntax errors or when the imports require no changes.
pub fn organize_imports(ctx: &Context<'_>, options: &FormatOptions) -> Option<Action> {
    let report = ctx.session.check_file(ctx.file);
    if !report.parse.ok() {
        return None;
    }
    let source = ctx.session.text(ctx.file);
    let imports: Vec<_> = report
        .parse
        .syntax()
        .children()
        .filter(|node| node.kind() == SyntaxKind::ImportDecl)
        .collect();
    let start = imports.first()?.text_range().start();
    let end = imports.last()?.text_range().end();
    let original = source.get(start.as_usize()..end.as_usize())?;
    let mut rewritten = original.to_owned();
    for fact in report
        .imports
        .iter()
        .rev()
        .filter(|fact| fact.unused && fact.safe_to_remove)
    {
        let a = fact
            .range
            .start()
            .as_usize()
            .checked_sub(start.as_usize())?;
        let b = fact.range.end().as_usize().checked_sub(start.as_usize())?;
        if a > b
            || b > rewritten.len()
            || !rewritten.is_char_boundary(a)
            || !rewritten.is_char_boundary(b)
        {
            return None;
        }
        rewritten.replace_range(a..b, "");
    }
    let formatted = format_source_checked(&rewritten, options).ok()?.output;
    let replacement = formatted.trim_matches(['\r', '\n']).to_owned();
    if replacement == original {
        return None;
    }
    Some(Action {
        title: "Organize imports".into(),
        kind: "source.organizeImports",
        preferred: false,
        edits: vec![(
            ctx.file,
            Edit {
                range: Utf8Range::new(start, end),
                text: replacement,
            },
        )],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jux_base::Utf8Offset;
    use jux_diagnostics::{CodeFix, FileSpan, FileTextEdit, Severity, TextEdit};

    #[test]
    fn quick_fixes_preserve_safety_and_ignore_display_only() {
        let file = FileId::new(0);
        let range = Utf8Range::new(Utf8Offset::new(1), Utf8Offset::new(2));
        let mut diagnostic = Diagnostic::new(
            "test",
            Severity::Warning,
            "problem",
            FileSpan::new(file, range),
        );
        let edit = FileTextEdit::new(file, TextEdit::replace(range, "x"));
        diagnostic.fixes = vec![
            CodeFix::new("safe", Applicability::Safe, vec![edit.clone()]),
            CodeFix::new("unsafe", Applicability::Unsafe, vec![edit.clone()]),
            CodeFix::new("display", Applicability::DisplayOnly, vec![edit]),
        ];
        let actions = quick_fixes(file, Utf8Range::empty(Utf8Offset::new(1)), &[diagnostic]);
        assert_eq!(actions.len(), 2);
        assert!(actions[0].preferred);
        assert!(!actions[1].preferred);
        assert_eq!(actions[0].edits[0].1.text, "x");
    }
}

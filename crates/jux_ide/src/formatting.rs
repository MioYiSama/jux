//! Formatting edits in UTF-8 source coordinates.

use jux_base::{Utf8Offset, Utf8Range};
use jux_fmt::{FormatOptions, FormatSession};
use jux_syntax::SyntaxKind;

use crate::{Context, Edit};

fn offset(n: usize) -> Option<Utf8Offset> {
    Utf8Offset::try_from_usize(n).ok()
}

/// Computes non-overlapping line-based edits from a formatter result.
pub fn diff(source: &str, formatted: &str) -> Vec<Edit> {
    let diff = similar::TextDiff::from_lines(source, formatted);
    let mut result = Vec::new();
    let mut old = 0usize;
    let mut start = None;
    let mut replacement = String::new();
    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Equal => {
                if let Some(begin) = start.take()
                    && let (Some(a), Some(b)) = (offset(begin), offset(old))
                {
                    result.push(Edit {
                        range: Utf8Range::new(a, b),
                        text: std::mem::take(&mut replacement),
                    });
                }
                old += change.value().len();
            }
            similar::ChangeTag::Delete => {
                start.get_or_insert(old);
                old += change.value().len();
            }
            similar::ChangeTag::Insert => {
                start.get_or_insert(old);
                replacement.push_str(change.value());
            }
        }
    }
    if let Some(begin) = start
        && let (Some(a), Some(b)) = (offset(begin), offset(old))
    {
        result.push(Edit {
            range: Utf8Range::new(a, b),
            text: replacement,
        });
    }
    for edit in &mut result {
        let begin = edit.range.start().as_usize();
        let end = edit.range.end().as_usize();
        let original = &source[begin..end];
        let mut prefix = 0;
        for (left, right) in original.chars().zip(edit.text.chars()) {
            if left != right {
                break;
            }
            prefix += left.len_utf8();
        }
        let mut suffix = 0;
        for (left, right) in original[prefix..]
            .chars()
            .rev()
            .zip(edit.text[prefix..].chars().rev())
        {
            if left != right {
                break;
            }
            suffix += left.len_utf8();
        }
        if let (Some(start), Some(finish)) = (offset(begin + prefix), offset(end - suffix)) {
            edit.range = Utf8Range::new(start, finish);
            edit.text = edit.text[prefix..edit.text.len() - suffix].to_owned();
        }
    }
    result
}

/// Formats a whole document using the configured formatter.
pub fn format(ctx: &Context<'_>, options: &FormatOptions) -> Vec<Edit> {
    let source = ctx.session.text(ctx.file);
    let formatted = FormatSession::new().format(source, options);
    diff(source, &formatted.output)
}

fn boundary(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::ClassDecl
            | SyntaxKind::InterfaceDecl
            | SyntaxKind::EnumDecl
            | SyntaxKind::RecordDecl
            | SyntaxKind::AnnotationDecl
            | SyntaxKind::MethodDecl
            | SyntaxKind::ConstructorDecl
            | SyntaxKind::FieldDecl
            | SyntaxKind::LocalVarDeclStmt
            | SyntaxKind::ExprStmt
            | SyntaxKind::ReturnStmt
            | SyntaxKind::ThrowStmt
            | SyntaxKind::IfStmt
            | SyntaxKind::ForStmt
            | SyntaxKind::EnhancedForStmt
            | SyntaxKind::WhileStmt
            | SyntaxKind::DoWhileStmt
            | SyntaxKind::TryStmt
            | SyntaxKind::SwitchStmt
            | SyntaxKind::Block
    )
}

/// Formats the smallest enclosing statement or declaration without editing outside it.
pub fn format_range(ctx: &Context<'_>, range: Utf8Range, options: &FormatOptions) -> Vec<Edit> {
    let source = ctx.session.text(ctx.file);
    let parse = ctx.session.parse(ctx.file);
    let Some(node) = parse
        .syntax()
        .descendants()
        .filter(|node| {
            let r = node.text_range();
            boundary(node.kind()) && r.start() <= range.start() && r.end() >= range.end()
        })
        .min_by_key(|node| node.text_range().len())
    else {
        return Vec::new();
    };
    let target = node.full_range();
    let formatted = FormatSession::new().format(source, options);
    diff(source, &formatted.output)
        .into_iter()
        .filter(|edit| edit.range.start() >= target.start() && edit.range.end() <= target.end())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_diff_reconstructs_output() {
        let source = "a\nunchanged\nβ\n";
        let output = "A\nunchanged\nβ!\n";
        let edits = diff(source, output);
        let mut actual = source.to_owned();
        for edit in edits.iter().rev() {
            actual.replace_range(
                edit.range.start().as_usize()..edit.range.end().as_usize(),
                &edit.text,
            );
        }
        assert_eq!(actual, output);
    }
}

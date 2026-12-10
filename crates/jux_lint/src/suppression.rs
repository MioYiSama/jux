//! Comment and annotation suppression indexing.

use crate::rule::RuleMeta;
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

#[derive(Debug)]
struct Entry {
    start: usize,
    end: usize,
    names: Vec<String>,
}
#[derive(Debug, Default)]
pub(crate) struct SuppressionIndex {
    entries: Vec<Entry>,
}

fn line_start(source: &str, offset: usize) -> usize {
    source[..offset].rfind(['\r', '\n']).map_or(0, |i| i + 1)
}
fn line_end(source: &str, offset: usize) -> usize {
    source[offset..]
        .find(['\r', '\n'])
        .map_or(source.len(), |i| offset + i + 1)
}
fn names(text: &str) -> Vec<String> {
    text.split_once(':').map_or_else(Vec::new, |(_, rest)| {
        rest.split("--")
            .next()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    })
}
fn scope(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::ClassDecl
            | SyntaxKind::InterfaceDecl
            | SyntaxKind::EnumDecl
            | SyntaxKind::RecordDecl
            | SyntaxKind::AnnotationDecl
            | SyntaxKind::MethodDecl
            | SyntaxKind::ConstructorDecl
            | SyntaxKind::CompactConstructorDecl
            | SyntaxKind::FieldDecl
            | SyntaxKind::LocalVarDeclStmt
            | SyntaxKind::Param
            | SyntaxKind::RecordComponent
            | SyntaxKind::AnnotationElemDecl
    )
}
fn annotation_values(node: &SyntaxNode) -> Vec<String> {
    use SyntaxKind::{Comma, Eq, LBrace, LParen, RBrace, RParen, StringLiteral};

    let mut tokens = node
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token);
    let mut name = String::new();
    for token in tokens.by_ref() {
        if token.kind() == LParen {
            break;
        }
        name.push_str(token.text());
    }
    if !matches!(
        name.as_str(),
        "@SuppressWarnings" | "@java.lang.SuppressWarnings"
    ) {
        return Vec::new();
    }
    let args: Vec<_> = tokens.collect();
    let [args @ .., closing] = &args[..] else {
        return Vec::new();
    };
    if closing.kind() != RParen {
        return Vec::new();
    }
    let args = match args {
        [name, eq, tail @ ..] if name.text() == "value" && eq.kind() == Eq => tail,
        _ => args,
    };
    let values = match args {
        [value] if value.kind() == StringLiteral => args,
        [open, values @ .., close] if open.kind() == LBrace && close.kind() == RBrace => values,
        _ => return Vec::new(),
    };
    let mut names = Vec::new();
    for (index, token) in values.iter().enumerate() {
        if index % 2 == 0 && token.kind() == StringLiteral {
            names.push(token.text().trim_matches('"').to_owned());
        } else if index % 2 == 0 || token.kind() != Comma {
            return Vec::new();
        }
    }
    names
}

impl SuppressionIndex {
    pub(crate) fn new(
        root: &SyntaxNode,
        source: &str,
        collect_errors: bool,
    ) -> (Self, Vec<jux_base::Utf8Range>) {
        let scan_comments = source.contains("jux-ignore");
        let scan_annotations = source.contains("SuppressWarnings");
        if !collect_errors && !scan_comments && !scan_annotations {
            return (Self::default(), Vec::new());
        }
        let mut error_ranges = Vec::new();
        let mut entries = Vec::new();
        let mut comments = Vec::new();
        let mut token_starts = Vec::new();
        for element in root.descendants_with_tokens() {
            match element {
                SyntaxElement::Token(token) if scan_comments => {
                    if !token.text().is_empty() {
                        token_starts.push(token.text_range().start().as_usize());
                    }
                    for trivia in token
                        .leading_trivia()
                        .into_iter()
                        .chain(token.trailing_trivia())
                    {
                        if trivia.kind() == SyntaxKind::LineComment
                            && trivia.text().contains("jux-ignore")
                        {
                            comments.push((
                                trivia.range().start().as_usize(),
                                trivia.text().to_owned(),
                            ));
                        }
                    }
                }
                SyntaxElement::Node(node) if collect_errors && node.kind() == SyntaxKind::Error => {
                    error_ranges.push(node.full_range());
                }
                SyntaxElement::Node(node)
                    if scan_annotations && node.kind() == SyntaxKind::Annotation =>
                {
                    let values = annotation_values(&node);
                    if !values.is_empty()
                        && let Some(parent) = node.ancestors().skip(1).find(|n| scope(n.kind()))
                    {
                        let range = parent.full_range();
                        entries.push(Entry {
                            start: range.start().as_usize(),
                            end: range.end().as_usize(),
                            names: values,
                        });
                    }
                }
                _ => {}
            }
        }
        Self::comment_entries(source, &token_starts, comments, &mut entries);
        (Self { entries }, error_ranges)
    }

    fn comment_entries(
        source: &str,
        token_starts: &[usize],
        mut comments: Vec<(usize, String)>,
        entries: &mut Vec<Entry>,
    ) {
        comments.sort_by_key(|(offset, _)| *offset);
        let mut open: Vec<(usize, Vec<String>)> = Vec::new();
        for (offset, text) in comments {
            let directive = text.trim_start_matches('/').trim_start();
            if let Some(rest) = directive.strip_prefix("jux-ignore-start") {
                if rest.is_empty() || rest.starts_with(':') || rest.starts_with(' ') {
                    open.push((offset, names(rest)));
                }
            } else if let Some(rest) = directive.strip_prefix("jux-ignore-end") {
                if (rest.is_empty() || rest.starts_with(':') || rest.starts_with(' '))
                    && let Some((start, list)) = open.pop()
                {
                    entries.push(Entry {
                        start,
                        end: line_end(source, offset),
                        names: list,
                    });
                }
            } else if let Some(rest) = directive.strip_prefix("jux-ignore") {
                if !(rest.is_empty() || rest.starts_with(':') || rest.starts_with(' ')) {
                    continue;
                }
                let start = line_start(source, offset);
                let first_on_line = token_starts.partition_point(|&pos| pos < start);
                let has_code = token_starts
                    .get(first_on_line)
                    .is_some_and(|&pos| pos < offset);
                let target = if has_code {
                    Some(start)
                } else {
                    token_starts
                        .get(token_starts.partition_point(|&pos| pos <= offset))
                        .map(|&pos| line_start(source, pos))
                };
                if let Some(start) = target {
                    entries.push(Entry {
                        start,
                        end: line_end(source, start),
                        names: names(rest),
                    });
                }
            }
        }
        for (start, list) in open {
            entries.push(Entry {
                start,
                end: source.len().saturating_add(1),
                names: list,
            });
        }
    }

    pub(crate) fn suppresses(&self, offset: usize, meta: &RuleMeta) -> bool {
        self.entries.iter().any(|entry| {
            entry.start <= offset
                && offset < entry.end
                && (entry.names.is_empty()
                    || entry.names.iter().any(|name| {
                        name == "all"
                            || name == meta.code
                            || name.strip_prefix("jux:") == Some(meta.code)
                            || meta.javac_lint_aliases.contains(&name.as_str())
                            || meta.checkstyle_aliases.iter().any(|alias| {
                                name == alias || name.strip_prefix("checkstyle:") == Some(*alias)
                            })
                    }))
        })
    }
}

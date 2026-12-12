//! Full-fidelity comment accounting (`CommentsTracker`) and `@formatter:off` protection zones.
//!
//! Every lexical comment (`//`, `///`, `/* ... */`, `/** ... */`) in the CST is
//! registered up front by its exact [`Utf8Range`]. As formatting progresses, each
//! comment is marked consumed once; at completion, [`CommentsTracker::verify_all_formatted`]
//! verifies the zero-comment-loss invariant.

use jux_base::{Utf8Offset, Utf8Range};
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, SyntaxTrivia};
use rustc_hash::FxHashMap;
use thiserror::Error;

/// Error returned if any comment in the input CST was not accounted for during formatting.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("formatter dropped {count} comment(s): {ranges:?}")]
pub struct UnformattedCommentsError {
    /// Number of unformatted comments.
    pub count: usize,
    /// Source ranges of the dropped comments.
    pub ranges: Vec<Utf8Range>,
}

/// A single comment trivia piece extracted from the CST.
#[derive(Debug, Clone)]
pub struct TrackedComment {
    /// Comment [`SyntaxKind`] (`LineComment`, `MarkdownDocComment`, `BlockComment`, `DocComment`).
    pub kind: SyntaxKind,
    /// Exact UTF-8 byte range in the source file.
    pub range: Utf8Range,
    /// Number of blank lines immediately preceding this comment in its trivia list.
    pub has_blank_line_before: bool,
    /// Whether this comment was already emitted (or covered by a verbatim region).
    pub formatted: bool,
}

/// A contiguous byte range protected by `// @formatter:off` ... `// @formatter:on`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectedRegion {
    /// Exact byte range from start of the `@formatter:off` comment to end of the
    /// matching `@formatter:on` comment, or EOF if unclosed. An unclosed
    /// region includes all trailing whitespace and line endings verbatim.
    pub range: Utf8Range,
}

/// Tracks every comment in a parsed Java CST and enforces zero-comment-loss accounting.
#[derive(Debug)]
pub struct CommentsTracker {
    comments: Vec<TrackedComment>,
    by_start: FxHashMap<Utf8Offset, usize>,
    protected_regions: Vec<ProtectedRegion>,
    unclosed_start: Option<Utf8Offset>,
}

impl CommentsTracker {
    /// Scans `root` and indexes all comment trivia pieces and `@formatter:off`/`@formatter:on`
    /// protection zones.
    pub fn collect(root: &SyntaxNode) -> Self {
        let mut comments = Vec::new();
        let mut by_start = FxHashMap::default();
        let mut protected_regions = Vec::new();
        let mut active_off_start: Option<Utf8Offset> = None;

        for elem in root.descendants_with_tokens() {
            let SyntaxElement::Token(tok) = elem else {
                continue;
            };
            collect_from_trivia(
                &tok.leading_trivia(),
                &mut comments,
                &mut by_start,
                &mut protected_regions,
                &mut active_off_start,
            );
            collect_from_trivia(
                &tok.trailing_trivia(),
                &mut comments,
                &mut by_start,
                &mut protected_regions,
                &mut active_off_start,
            );
        }

        if let Some(off_start) = active_off_start {
            protected_regions.push(ProtectedRegion {
                range: Utf8Range::new(off_start, root.full_range().end()),
            });
        }

        Self {
            comments,
            by_start,
            protected_regions,
            unclosed_start: active_off_start,
        }
    }

    /// Returns the opening offset of the region extending unclosed to EOF, if any.
    pub(crate) fn unclosed_start(&self) -> Option<Utf8Offset> {
        self.unclosed_start
    }

    /// Returns total number of comments tracked in this file.
    #[inline]
    pub fn total_count(&self) -> usize {
        self.comments.len()
    }

    /// Returns all discovered `@formatter:off` ... `@formatter:on` protection zones.
    #[inline]
    pub fn protected_regions(&self) -> &[ProtectedRegion] {
        &self.protected_regions
    }

    /// Returns `true` if `range` is completely inside or overlaps a `@formatter:off` zone.
    pub fn is_protected(&self, range: Utf8Range) -> bool {
        self.protected_regions
            .iter()
            .any(|region| range.start() < region.range.end() && region.range.start() < range.end())
    }

    /// Returns the protected region covering `offset`, if any.
    pub fn protected_region_at(&self, offset: Utf8Offset) -> Option<ProtectedRegion> {
        self.protected_regions
            .iter()
            .copied()
            .find(|r| r.range.start() <= offset && offset < r.range.end())
    }

    /// Returns `true` if the comment starting at `start` has not yet been formatted.
    #[inline]
    pub fn is_unformatted(&self, start: Utf8Offset) -> bool {
        self.by_start
            .get(&start)
            .is_some_and(|&idx| !self.comments[idx].formatted)
    }

    /// Marks the comment starting at `start` as formatted.
    ///
    /// Returns `true` if the comment was previously unformatted, or `false` if it was
    /// already marked formatted.
    pub fn mark_formatted(&mut self, start: Utf8Offset) -> bool {
        if let Some(&idx) = self.by_start.get(&start) {
            let was_unformatted = !self.comments[idx].formatted;
            self.comments[idx].formatted = true;
            was_unformatted
        } else {
            false
        }
    }

    /// Marks every comment whose byte range overlaps `range` as formatted
    /// (used when emitting `ERROR` subtrees or `@formatter:off` zones verbatim).
    pub fn mark_range_formatted(&mut self, range: Utf8Range) {
        for comment in &mut self.comments {
            if comment.range.start() >= range.start() && comment.range.end() <= range.end() {
                comment.formatted = true;
            }
        }
    }

    /// Returns `true` if `token` has any unformatted leading comments.
    pub fn has_unformatted_leading_comments(&self, token: &SyntaxToken) -> bool {
        token
            .leading_trivia()
            .iter()
            .any(|t| t.kind().is_comment() && self.is_unformatted(t.range().start()))
    }

    /// Returns `true` if `token` has any unformatted trailing comments.
    pub fn has_unformatted_trailing_comments(&self, token: &SyntaxToken) -> bool {
        token
            .trailing_trivia()
            .iter()
            .any(|t| t.kind().is_comment() && self.is_unformatted(t.range().start()))
    }

    /// Verifies that every comment in the CST has been formatted.
    ///
    /// # Errors
    /// Returns [`UnformattedCommentsError`] listing the ranges of any unformatted comments.
    pub fn verify_all_formatted(&self) -> Result<(), UnformattedCommentsError> {
        let missing: Vec<Utf8Range> = self
            .comments
            .iter()
            .filter(|c| !c.formatted)
            .map(|c| c.range)
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(UnformattedCommentsError {
                count: missing.len(),
                ranges: missing,
            })
        }
    }
}

fn collect_from_trivia(
    trivia: &[SyntaxTrivia],
    comments: &mut Vec<TrackedComment>,
    by_start: &mut FxHashMap<Utf8Offset, usize>,
    protected_regions: &mut Vec<ProtectedRegion>,
    active_off_start: &mut Option<Utf8Offset>,
) {
    let mut consecutive_newlines = 0usize;
    for piece in trivia {
        match piece.kind() {
            SyntaxKind::Newline => {
                consecutive_newlines += 1;
            }
            SyntaxKind::Whitespace => {}
            k if k.is_comment() => {
                let range = piece.range();
                let idx = comments.len();
                by_start.insert(range.start(), idx);
                comments.push(TrackedComment {
                    kind: k,
                    range,
                    has_blank_line_before: consecutive_newlines >= 2,
                    formatted: false,
                });

                let text = piece.text();
                if is_formatter_off(text) && active_off_start.is_none() {
                    *active_off_start = Some(range.start());
                } else if is_formatter_on(text)
                    && let Some(off_start) = active_off_start.take()
                {
                    protected_regions.push(ProtectedRegion {
                        range: Utf8Range::new(off_start, range.end()),
                    });
                }

                consecutive_newlines = 0;
            }
            _ => {
                consecutive_newlines = 0;
            }
        }
    }
}

/// Returns `true` if a comment text enables `@formatter:off` protection.
pub fn is_formatter_off(comment_text: &str) -> bool {
    comment_text.contains("@formatter:off")
}

/// Returns `true` if a comment text ends `@formatter:off` protection.
pub fn is_formatter_on(comment_text: &str) -> bool {
    comment_text.contains("@formatter:on")
}

/// Returns `true` if the leading trivia of `token` contains at least one blank line
/// (two or more consecutive newlines) before the first comment or token.
pub fn has_leading_blank_line(token: &SyntaxToken) -> bool {
    let mut newlines = 0usize;
    for piece in token.leading_trivia() {
        match piece.kind() {
            SyntaxKind::Newline => {
                newlines += 1;
                if newlines >= 2 {
                    return true;
                }
            }
            SyntaxKind::Whitespace => {}
            _ => return false,
        }
    }
    false
}

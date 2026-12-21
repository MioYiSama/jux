//! [`RedGreenSink`] for building full-fidelity [`GreenNode`] trees with Roslyn-style
//! leading and trailing trivia attachment.

use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_diagnostics::{Diagnostic, DiagnosticCode, FileSpan, Severity};
use jux_lexer::{Token, TokenKind};

use crate::event::TreeSink;
use crate::green::{GreenChild, GreenNode, GreenToken, GreenTrivia, NodeCache};
use crate::kind::SyntaxKind;

/// A syntax error produced during lexing or parsing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SyntaxError {
    /// Lowercase, concise diagnostic message.
    pub message: String,
    /// Exact UTF-8 byte range in the source file.
    pub range: Utf8Range,
}

impl SyntaxError {
    /// Creates a new [`SyntaxError`].
    pub fn new(message: impl Into<String>, range: Utf8Range) -> Self {
        Self {
            message: message.into(),
            range,
        }
    }

    /// Converts this syntax error into a unified [`Diagnostic`].
    pub fn to_diagnostic(&self, file: FileId) -> Diagnostic {
        Diagnostic::new(
            DiagnosticCode::new("JUX0001"),
            Severity::Error,
            self.message.clone(),
            FileSpan::new(file, self.range),
        )
    }
}

/// Tree sink that builds an immutable [`GreenNode`] with exact Roslyn-style
/// leading and trailing trivia attachment.
///
/// Trivia rules:
/// - Trivia following a token on the **same line**, up to and including the first
///   line terminator (`\r\n`, `\n`, `\r`), is attached as `trailing_trivia` of
///   that token.
/// - Trivia after that line terminator (indentation, blank lines, subsequent
///   comments and Javadoc) is attached as `leading_trivia` of the next token.
/// - Any remaining trivia before end-of-file is attached as `leading_trivia` of
///   the trailing [`SyntaxKind::Eof`] token, guaranteeing `to_full_string() == src`.
pub struct RedGreenSink<'src, 'cache> {
    src: &'src str,
    raw_tokens: &'src [Token],
    raw_pos: usize,
    byte_pos: usize,
    cache: &'cache mut NodeCache,
    /// Stack of `(node_kind, children)`.
    stack: Vec<(SyntaxKind, Vec<GreenChild>)>,
    /// Trivia buffered to attach as `leading_trivia` on the next emitted token.
    pending_leading: Vec<GreenTrivia>,
    /// Syntax errors collected during parsing.
    errors: Vec<SyntaxError>,
}

impl<'src, 'cache> RedGreenSink<'src, 'cache> {
    /// Creates a new [`RedGreenSink`] over the raw lexer output for `src`.
    pub fn new(src: &'src str, raw_tokens: &'src [Token], cache: &'cache mut NodeCache) -> Self {
        let mut sink = Self {
            src,
            raw_tokens,
            raw_pos: 0,
            byte_pos: 0,
            cache,
            stack: Vec::with_capacity(16),
            pending_leading: Vec::new(),
            errors: Vec::new(),
        };
        // Collect any leading trivia before the very first non-trivia token.
        sink.collect_leading_trivia();
        sink
    }

    /// Finishes building the tree, attaching any leftover EOF trivia onto a
    /// synthetic [`SyntaxKind::Eof`] token inside the root node.
    pub fn finish(mut self) -> (GreenNode, Vec<SyntaxError>) {
        // Consume any remaining raw tokens (should only happen if parser exited early).
        while self.raw_pos < self.raw_tokens.len() {
            let tok = self.raw_tokens[self.raw_pos];
            let text = self.bump_raw_slice(tok.len as usize);
            if tok.kind.is_trivia() {
                let piece = self.cache.trivia(SyntaxKind::from(tok.kind), text);
                self.pending_leading.push(piece);
            } else {
                let leading = std::mem::take(&mut self.pending_leading);
                let trailing = self.collect_trailing_trivia();
                let green = self
                    .cache
                    .token(SyntaxKind::from(tok.kind), text, leading, trailing);
                self.push_child(GreenChild::Token(green));
                self.collect_leading_trivia();
            }
        }

        // Emit trailing EOF token carrying any remaining trailing file trivia.
        let eof_leading = std::mem::take(&mut self.pending_leading);
        let eof_token = self
            .cache
            .token(SyntaxKind::Eof, "", eof_leading, Vec::new());

        while self.stack.len() > 1 {
            self.finish_node();
        }

        if let Some((root_kind, mut children)) = self.stack.pop() {
            children.push(GreenChild::Token(eof_token));
            (GreenNode::new(root_kind, children), self.errors)
        } else {
            (
                GreenNode::new(
                    SyntaxKind::CompilationUnit,
                    vec![GreenChild::Token(eof_token)],
                ),
                self.errors,
            )
        }
    }

    #[inline]
    fn bump_raw_slice(&mut self, len: usize) -> &'src str {
        let start = self.byte_pos;
        let end = start + len;
        self.byte_pos = end;
        self.raw_pos += 1;
        &self.src[start..end]
    }

    fn collect_leading_trivia(&mut self) {
        while let Some(&tok) = self.raw_tokens.get(self.raw_pos) {
            if !tok.kind.is_trivia() {
                break;
            }
            let text = self.bump_raw_slice(tok.len as usize);
            let piece = self.cache.trivia(SyntaxKind::from(tok.kind), text);
            self.pending_leading.push(piece);
        }
    }

    fn collect_trailing_trivia(&mut self) -> Vec<GreenTrivia> {
        let mut trailing = Vec::new();
        while let Some(&tok) = self.raw_tokens.get(self.raw_pos) {
            if !tok.kind.is_trivia() {
                break;
            }
            let is_newline = tok.kind == TokenKind::Newline;
            let text = self.bump_raw_slice(tok.len as usize);
            let piece = self.cache.trivia(SyntaxKind::from(tok.kind), text);
            trailing.push(piece);
            if is_newline {
                // Roslyn rule: trailing trivia ends immediately after the first newline.
                break;
            }
        }
        trailing
    }

    #[inline]
    fn push_child(&mut self, child: GreenChild) {
        if let Some((_, children)) = self.stack.last_mut() {
            children.push(child);
        } else {
            self.stack.push((SyntaxKind::CompilationUnit, vec![child]));
        }
    }

    /// Reports the next token, or the point where the input ended.
    fn current_error_range(&self) -> Utf8Range {
        let start = Utf8Offset::new(u32::try_from(self.byte_pos).unwrap_or(u32::MAX));
        let len = self.raw_tokens.get(self.raw_pos).map_or(0, |t| t.len);
        Utf8Range::new(start, Utf8Offset::new(start.as_u32().saturating_add(len)))
    }
}

impl TreeSink for RedGreenSink<'_, '_> {
    fn start_node(&mut self, kind: SyntaxKind) {
        self.stack.push((kind, Vec::new()));
    }

    fn token(&mut self, kind: SyntaxKind, n_raw_tokens: u8) {
        let count = usize::from(n_raw_tokens);
        if count == 0 {
            return;
        }

        let leading = std::mem::take(&mut self.pending_leading);

        let text_start = self.byte_pos;
        let mut consumed = 0usize;
        while consumed < count && self.raw_pos < self.raw_tokens.len() {
            let tok = self.raw_tokens[self.raw_pos];
            self.byte_pos += tok.len as usize;
            self.raw_pos += 1;
            if !tok.kind.is_trivia() {
                consumed += 1;
            }
        }
        let text = &self.src[text_start..self.byte_pos];

        let trailing = self.collect_trailing_trivia();
        let green = self.cache.token(kind, text, leading, trailing);
        self.push_child(GreenChild::Token(green));
        self.collect_leading_trivia();
    }

    fn lazy_block_content(&mut self, n_raw_tokens: usize) {
        // Attach any leading trivia accumulated before the interior tokens directly
        // into the contiguous raw content slice so zero bytes are lost or split.
        // Note: `{` already consumed its own trailing trivia; `pending_leading` holds
        // any trivia starting on the next line inside `{ ... }`.
        let leading = std::mem::take(&mut self.pending_leading);
        let start = self.byte_pos;
        let target_raw = (self.raw_pos + n_raw_tokens).min(self.raw_tokens.len());
        while self.raw_pos < target_raw {
            self.byte_pos += self.raw_tokens[self.raw_pos].len as usize;
            self.raw_pos += 1;
        }
        let text = &self.src[start..self.byte_pos];
        if !text.is_empty() || !leading.is_empty() {
            let green =
                GreenToken::with_trivia(SyntaxKind::LazyBlockContent, text, leading, Vec::new());
            self.push_child(GreenChild::Token(green));
        }
        self.collect_leading_trivia();
    }

    fn finish_node(&mut self) {
        if self.stack.len() > 1
            && let Some((kind, children)) = self.stack.pop()
        {
            let node = GreenNode::new(kind, children);
            if let Some((_, parent_children)) = self.stack.last_mut() {
                parent_children.push(GreenChild::Node(node));
            }
        }
    }

    fn error(&mut self, message: String) {
        let range = self.current_error_range();
        self.errors.push(SyntaxError::new(message, range));
    }

    fn error_at(&mut self, message: String, offset: u32) {
        self.errors.push(SyntaxError::new(
            message,
            Utf8Range::empty(Utf8Offset::new(offset)),
        ));
    }

    fn error_range(&mut self, message: String, start: u32, end: u32) {
        if let Ok(range) = Utf8Range::try_new(Utf8Offset::new(start), Utf8Offset::new(end)) {
            self.errors.push(SyntaxError::new(message, range));
        } else {
            self.errors.push(SyntaxError::new(
                message,
                Utf8Range::empty(Utf8Offset::new(start)),
            ));
        }
    }
}

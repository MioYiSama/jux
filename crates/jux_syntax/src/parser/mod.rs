//! Hand-written recursive-descent + Pratt parser with bounded memoized lookahead,
//! Chameleon `LAZY_BLOCK` support, and multi-layer error recovery.

mod decl;
mod expr;
mod stmt;
mod ty;

use std::borrow::Cow;

use jux_base::{Utf8Offset, Utf8Range};
use jux_lexer::{Token, TokenKind, decode_unicode_escapes, tokenize, tokenize_for_parser};
use rustc_hash::FxHashMap;

use crate::event::{Event, TreeSink, process_events};
use crate::green::{GreenNode, NodeCache};
use crate::kind::SyntaxKind;
use crate::red::SyntaxNode;
use crate::sink::{RedGreenSink, SyntaxError};

/// Maximum recursion depth for expression/statement/type nesting to prevent
/// stack overflows on adversarial or fuzzed inputs.
const MAX_PARSE_DEPTH: u16 = 256;

/// Maximum lookahead nesting depth for speculative generic/cast/lambda probes.
const MAX_LOOKAHEAD_DEPTH: u16 = 64;

/// Controls whether method, constructor, and initializer bodies are parsed eagerly
/// or deferred into Chameleon [`SyntaxKind::LazyBlock`] nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ParseMode {
    /// Parse every block and expression eagerly (used by `jux fmt` and Tier 1 `jux lint`).
    #[default]
    Full,
    /// Defer method, constructor, and initializer bodies into [`SyntaxKind::LazyBlock`]
    /// nodes via fast brace matching (used by `jux lsp` and `jux check` skeleton pass).
    Chameleon,
}

/// The result of parsing Java source text into a full-fidelity Red-Green CST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parse {
    green: GreenNode,
    errors: Vec<SyntaxError>,
}

impl Parse {
    /// Returns the root [`SyntaxNode`] (Red tree view) anchored at offset `0`.
    #[inline]
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    /// Returns a reference to the immutable root [`GreenNode`].
    #[inline]
    pub fn green(&self) -> &GreenNode {
        &self.green
    }

    /// Consumes `self` and returns the root [`GreenNode`].
    #[inline]
    pub fn into_green(self) -> GreenNode {
        self.green
    }

    /// Returns all lexical and syntax errors recorded during parsing.
    #[inline]
    pub fn errors(&self) -> &[SyntaxError] {
        &self.errors
    }

    /// Returns `true` if parsing succeeded with zero errors.
    #[inline]
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns the typed [`crate::ast::SourceFile`] root view, if applicable.
    pub fn tree(&self) -> Option<crate::ast::SourceFile> {
        crate::ast::AstNode::cast(self.syntax())
    }

    /// Expands deferred blocks, preserving unaffected green nodes and rebasing block diagnostics.
    ///
    /// # Panics
    /// Panics if the callback returns diagnostics outside the UTF-8 coordinate space.
    #[must_use]
    pub fn expand_blocks(&self, mut expand: impl FnMut(&SyntaxNode) -> Parse) -> Parse {
        fn expand_node(
            node: &SyntaxNode,
            expand: &mut impl FnMut(&SyntaxNode) -> Parse,
            errors: &mut Vec<SyntaxError>,
        ) -> GreenNode {
            // Flat infix chains may have arbitrarily deep green spines. Never
            // descend through unaffected expressions just to copy their children.
            if !node.green().has_lazy_block() {
                return node.green().clone();
            }
            if node.kind() == SyntaxKind::LazyBlock {
                let parsed = expand(node);
                let base = node.full_range().start();
                for error in rebase_errors(parsed.errors, base)
                    .expect("block diagnostics must fit within the source coordinate space")
                {
                    if !errors.contains(&error) {
                        errors.push(error);
                    }
                }
                return parsed.green;
            }
            let mut changed = false;
            let children = node
                .children_with_tokens()
                .map(|element| match element {
                    crate::red::SyntaxElement::Node(child) => {
                        let green = expand_node(&child, expand, errors);
                        changed |= !green.ptr_eq(child.green());
                        crate::green::GreenChild::Node(green)
                    }
                    crate::red::SyntaxElement::Token(token) => {
                        crate::green::GreenChild::Token(token.green().clone())
                    }
                })
                .collect();
            if changed {
                GreenNode::new(node.kind(), children)
            } else {
                node.green().clone()
            }
        }
        let mut errors = self.errors.clone();
        let green = expand_node(&self.syntax(), &mut expand, &mut errors);
        Parse { green, errors }
    }

    /// Incrementally reparses a single method, constructor, or initializer block in `O(depth)` time.
    ///
    /// Returns `Some(Parse)` with file-relative [`SyntaxError`] coordinates when:
    /// - `self` has no prior errors (already-broken inputs fall back to a full reparse),
    /// - `target_block` is a [`SyntaxKind::Block`] or [`SyntaxKind::LazyBlock`] whose root
    ///   [`GreenNode`] matches `self.green()` by pointer identity,
    /// - `new_block_text` (including leading/trailing trivia matching `target_block`) forms a
    ///   single balanced `{ ... }` block, and
    /// - rebased error byte offsets do not overflow `u32`.
    ///
    /// Returns `None` when incremental reparsing does not apply. Callers must treat `None` as a
    /// request to reparse the updated **whole** source using the caller's [`ParseMode`]; `None`
    /// never means the edit has no diagnostics.
    #[must_use]
    pub fn reparse_block(
        &self,
        target_block: &SyntaxNode,
        new_block_text: &str,
        cache: &mut NodeCache,
    ) -> Option<Parse> {
        if !self.errors.is_empty() {
            return None;
        }
        if !matches!(
            target_block.kind(),
            SyntaxKind::Block | SyntaxKind::LazyBlock
        ) {
            return None;
        }
        let target_root = target_block.ancestors().last()?;
        if !target_root.green().ptr_eq(&self.green) {
            return None;
        }
        if !is_single_balanced_block(new_block_text) {
            return None;
        }

        let block_start = target_block.full_range().start();
        let block_parse = parse_block_text_with_cache(new_block_text, cache);
        let errors = rebase_errors(block_parse.errors, block_start)?;
        let new_root_green = target_block.replace_with(block_parse.green);
        Some(Parse {
            green: new_root_green,
            errors,
        })
    }
}

fn rebase_errors(errors: Vec<SyntaxError>, base: Utf8Offset) -> Option<Vec<SyntaxError>> {
    let mut rebased = Vec::with_capacity(errors.len());
    for err in errors {
        let start = base.checked_add(err.range.start())?;
        let end = base.checked_add(err.range.end())?;
        let range = Utf8Range::try_new(start, end).ok()?;
        rebased.push(SyntaxError::new(err.message, range));
    }
    Some(rebased)
}

/// Parses Java 8–25 source text into a full-fidelity CST using a fresh bounded [`NodeCache`].
pub fn parse(src: &str, mode: ParseMode) -> Parse {
    let mut cache = NodeCache::new();
    parse_with_cache(src, mode, &mut cache)
}

/// Parses Java 8–25 source text reusing a caller-provided bounded [`NodeCache`].
pub fn parse_with_cache(src: &str, mode: ParseMode, cache: &mut NodeCache) -> Parse {
    let _span = jux_base::trace::span_with_arg("parse", "parse", || format!("bytes={}", src.len()));
    let (raw_tokens, non_trivia, lexical_errors) = prepare_tokens(src);
    let mut parser = Parser::new(src, &raw_tokens, &non_trivia, mode);
    parser.parse_source_file();
    let events = with_lexical_error_events(parser.finish(), lexical_errors);

    let mut sink = RedGreenSink::new(src, &raw_tokens, cache);
    process_events(events, &mut sink);
    let (green, errors) = sink.finish();
    Parse { green, errors }
}

/// Parses Java 8–25 source text and streams parser [`Event`]s directly into a custom [`TreeSink`].
///
/// Lexical diagnostics (unterminated literals/comments, malformed escapes, unexpected
/// characters) are emitted as [`Event::ErrorRange`] events before parser events, so sinks
/// overriding [`TreeSink::error_range`] observe the same ranges as [`parse_with_cache`].
pub fn parse_into_sink(src: &str, mode: ParseMode, sink: &mut dyn TreeSink) {
    let _span = jux_base::trace::span("parse", "parse_into_sink");
    let (raw_tokens, non_trivia, lexical_errors) = prepare_tokens(src);
    let mut parser = Parser::new(src, &raw_tokens, &non_trivia, mode);
    parser.parse_source_file();
    let events = with_lexical_error_events(parser.finish(), lexical_errors);
    process_events(events, sink);
}

/// Prepends exact-range lexical diagnostics to the parser event stream.
fn with_lexical_error_events(events: Vec<Event>, lexical_errors: Vec<SyntaxError>) -> Vec<Event> {
    if lexical_errors.is_empty() {
        return events;
    }
    let mut all = Vec::with_capacity(lexical_errors.len() + events.len());
    all.extend(lexical_errors.into_iter().map(|error| Event::ErrorRange {
        message: error.message,
        start: error.range.start().as_u32(),
        end: error.range.end().as_u32(),
    }));
    all.extend(events);
    all
}

/// Inflates a Chameleon [`SyntaxKind::LazyBlock`] node into a fully parsed
/// [`SyntaxKind::Block`] CST.
///
/// Reuses the exact raw source text of `lazy_block` (`to_full_string()`) so the
/// resulting `Block` preserves every leading/trailing trivia byte verbatim.
pub fn inflate_lazy_block(lazy_block: &SyntaxNode) -> Parse {
    let mut cache = NodeCache::new();
    inflate_lazy_block_with_cache(lazy_block, &mut cache)
}

/// Inflates a Chameleon [`SyntaxKind::LazyBlock`] reusing a caller-provided [`NodeCache`].
pub fn inflate_lazy_block_with_cache(lazy_block: &SyntaxNode, cache: &mut NodeCache) -> Parse {
    let text = lazy_block.to_full_string();
    parse_block_text_with_cache(&text, cache)
}

/// Parses a standalone `{ ... }` block string into a [`SyntaxKind::Block`] [`Parse`].
pub fn parse_block_text_with_cache(block_text: &str, cache: &mut NodeCache) -> Parse {
    let _span = jux_base::trace::span("parse", "parse_block");
    let (raw_tokens, non_trivia, lexical_errors) = prepare_tokens(block_text);
    let mut parser = Parser::new(block_text, &raw_tokens, &non_trivia, ParseMode::Full);
    parser.parse_standalone_block();
    let events = with_lexical_error_events(parser.finish(), lexical_errors);

    let mut sink = RedGreenSink::new(block_text, &raw_tokens, cache);
    process_events(events, &mut sink);
    let (green, errors) = sink.finish();
    // Strip trailing empty EOF token if it carries no trivia so spliced block nodes stay clean.
    let green = strip_empty_eof_from_block(green);
    Parse { green, errors }
}

fn strip_empty_eof_from_block(green: GreenNode) -> GreenNode {
    if let Some(crate::green::GreenChild::Token(last)) = green.children().last()
        && last.kind() == SyntaxKind::Eof
        && last.full_len() == 0
    {
        let mut children = green.children().to_vec();
        children.pop();
        return GreenNode::new(green.kind(), children);
    }
    green
}

/// Checks via fast lexical scan whether `text` consists of exactly one balanced
/// `{ ... }` block (ignoring braces inside strings, text blocks, chars, and comments).
fn is_single_balanced_block(text: &str) -> bool {
    let tokens = tokenize(text);
    let mut non_trivia = tokens.into_iter().filter(|t| !t.kind.is_trivia());
    let Some(first) = non_trivia.next() else {
        return false;
    };
    if first.kind != TokenKind::LBrace {
        return false;
    }
    let mut depth = 1u32;
    let mut closed = false;
    for tok in non_trivia {
        if closed {
            // Extra non-trivia tokens after the closing `}` invalidate block-local reparse.
            return false;
        }
        match tok.kind {
            TokenKind::LBrace => depth += 1,
            TokenKind::RBrace => {
                depth -= 1;
                if depth == 0 {
                    closed = true;
                }
            }
            _ => {}
        }
    }
    closed && depth == 0
}

#[derive(Debug, Clone, Copy)]
pub(super) struct NonTriviaToken {
    pub(super) kind: SyntaxKind,
    pub(super) raw_idx: usize,
    pub(super) start: u32,
    pub(super) len: u32,
    pub(super) has_unicode_escape: bool,
}

fn text_block_escape_error(text: &str, base: u32) -> Option<Utf8Range> {
    let mut chars = text.char_indices();
    while let Some((_, ch)) = chars.next() {
        if ch != '\\' {
            continue;
        }
        let (index, escaped) = chars.next()?;
        if !matches!(
            escaped,
            'b' | 't' | 'n' | 'f' | 'r' | 's' | '"' | '\'' | '\\' | '0'..='7' | '\r' | '\n'
        ) {
            let start = base.saturating_add(u32::try_from(index).ok()?);
            let end = start.saturating_add(u32::try_from(escaped.len_utf8()).ok()?);
            return Some(Utf8Range::new(Utf8Offset::new(start), Utf8Offset::new(end)));
        }
    }
    None
}

/// Tokenizes `src` via [`tokenize_for_parser`] (so `>>`, `>>>`, `>=`, `>>=`, and `>>>=`
/// are decomposed into atomic `>` / `=` tokens with exact original-source byte spans even
/// under JLS §3.3 Unicode escapes), builds aligned `raw_tokens` and `non_trivia` streams,
/// and records lexical diagnostics.
fn prepare_tokens(src: &str) -> (Vec<Token>, Vec<NonTriviaToken>, Vec<SyntaxError>) {
    let raw_tokens = tokenize_for_parser(src);
    let mut non_trivia = Vec::with_capacity(raw_tokens.len() / 2 + 8);
    let mut errors = Vec::new();
    let mut byte_pos = 0u32;

    for (raw_idx, &tok) in raw_tokens.iter().enumerate() {
        let start = byte_pos;
        let end = byte_pos.saturating_add(tok.len);
        byte_pos = end;
        let range = Utf8Range::new(Utf8Offset::new(start), Utf8Offset::new(end));

        if tok.has_malformed_unicode_escape() {
            errors.push(SyntaxError::new("malformed unicode escape sequence", range));
        }
        if tok.is_unterminated() {
            let msg = match tok.kind {
                TokenKind::StringLiteral => "unterminated string literal",
                TokenKind::TextBlockLiteral => "unterminated text block literal",
                TokenKind::CharLiteral => "unterminated character literal",
                TokenKind::BlockComment | TokenKind::DocComment => "unterminated block comment",
                _ => "unterminated token",
            };
            errors.push(SyntaxError::new(msg, range));
        }
        if tok.is_malformed_literal()
            && !tok.is_unterminated()
            && !tok.has_malformed_unicode_escape()
        {
            let range = if tok.kind == TokenKind::TextBlockLiteral && !tok.has_unicode_escape() {
                text_block_escape_error(&src[start as usize..end as usize], start).unwrap_or(range)
            } else {
                range
            };
            errors.push(SyntaxError::new("malformed literal", range));
        }
        if tok.kind == TokenKind::Error {
            errors.push(SyntaxError::new("unexpected character", range));
        }

        if !tok.kind.is_trivia() {
            non_trivia.push(NonTriviaToken {
                kind: SyntaxKind::from(tok.kind),
                raw_idx,
                start,
                len: tok.len,
                has_unicode_escape: tok.has_unicode_escape(),
            });
        }
    }

    (raw_tokens, non_trivia, errors)
}

/// Active marker representing an in-progress composite CST node.
#[derive(Debug)]
pub(super) struct Marker {
    pos: usize,
    completed: bool,
}

impl Marker {
    fn new(pos: usize) -> Self {
        Self {
            pos,
            completed: false,
        }
    }

    /// Completes this node with `kind`, emitting [`Event::FinishNode`].
    pub(super) fn complete(mut self, p: &mut Parser<'_>, kind: SyntaxKind) -> CompletedMarker {
        self.completed = true;
        if let Event::StartNode {
            kind: ref mut slot, ..
        } = p.events[self.pos]
        {
            *slot = kind;
        }
        p.events.push(Event::FinishNode);
        CompletedMarker { pos: self.pos }
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        debug_assert!(
            self.completed || std::thread::panicking(),
            "Parser Marker must be completed or abandoned"
        );
    }
}

/// Handle to a completed CST node that can be retroactively wrapped by a parent
/// node (e.g. for left-recursive binary/postfix expressions).
#[derive(Debug, Clone, Copy)]
pub(super) struct CompletedMarker {
    pos: usize,
}

impl CompletedMarker {
    fn kind(self, p: &Parser<'_>) -> SyntaxKind {
        match p.events[self.pos] {
            Event::StartNode { kind, .. } => kind,
            _ => unreachable!("completed marker starts a node"),
        }
    }

    /// Opens a new parent node that retroactively starts before `self`.
    pub(super) fn precede(self, p: &mut Parser<'_>) -> Marker {
        let new_pos = p.events.len();
        p.events.push(Event::StartNode {
            kind: SyntaxKind::Error,
            forward_parent: None,
        });
        if let Event::StartNode {
            ref mut forward_parent,
            ..
        } = p.events[self.pos]
        {
            *forward_parent = Some(new_pos - self.pos);
        }
        Marker::new(new_pos)
    }
}

/// Hand-written recursive-descent + Pratt parser state.
pub(super) struct Parser<'src> {
    src: &'src str,
    raw_tokens: &'src [Token],
    tokens: &'src [NonTriviaToken],
    pos: usize,
    mode: ParseMode,
    events: Vec<Event>,
    depth: u16,
    /// Memoized results of `< ... >` generic type-argument probes indexed by token position.
    generic_arg_cache: FxHashMap<usize, bool>,
    /// Memoized results of `(...) ->` lambda probes indexed by token position.
    lambda_cache: FxHashMap<usize, bool>,
    /// Memoized results of `(Type)` cast probes indexed by token position.
    cast_cache: FxHashMap<usize, bool>,
}

impl<'src> Parser<'src> {
    fn new(
        src: &'src str,
        raw_tokens: &'src [Token],
        tokens: &'src [NonTriviaToken],
        mode: ParseMode,
    ) -> Self {
        Self {
            src,
            raw_tokens,
            tokens,
            pos: 0,
            mode,
            events: Vec::with_capacity(tokens.len() * 2 + 16),
            depth: 0,
            generic_arg_cache: FxHashMap::default(),
            lambda_cache: FxHashMap::default(),
            cast_cache: FxHashMap::default(),
        }
    }

    fn finish(self) -> Vec<Event> {
        self.events
    }

    #[inline]
    pub(super) fn mode(&self) -> ParseMode {
        self.mode
    }

    #[inline]
    pub(super) fn pos(&self) -> usize {
        self.pos
    }

    #[inline]
    pub(super) fn is_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    #[inline]
    pub(super) fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    #[inline]
    pub(super) fn nth(&self, offset: usize) -> SyntaxKind {
        self.tokens
            .get(self.pos + offset)
            .map_or(SyntaxKind::Eof, |t| t.kind)
    }

    #[inline]
    pub(super) fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    #[inline]
    pub(super) fn kind_at(&self, index: usize) -> SyntaxKind {
        self.tokens.get(index).map_or(SyntaxKind::Eof, |t| t.kind)
    }

    /// Returns the decoded text of the non-trivia token at `index`.
    ///
    /// Zero-allocation fast path when the token has no `\uXXXX` escapes.
    #[inline]
    pub(super) fn text_at(&self, index: usize) -> Cow<'src, str> {
        let Some(tok) = self.tokens.get(index) else {
            return Cow::Borrowed("");
        };
        let slice = &self.src[tok.start as usize..(tok.start + tok.len) as usize];
        if tok.has_unicode_escape {
            decode_unicode_escapes(slice)
        } else {
            Cow::Borrowed(slice)
        }
    }

    /// Returns `true` if the token at `self.pos + offset` is an `Ident` matching `kw`.
    #[inline]
    pub(super) fn nth_contextual_kw(&self, offset: usize, kw: &str) -> bool {
        let idx = self.pos + offset;
        self.kind_at(idx) == SyntaxKind::Ident && self.text_at(idx) == kw
    }

    /// Returns `true` if the current token is an `Ident` matching `kw`.
    #[inline]
    pub(super) fn at_contextual_kw(&self, kw: &str) -> bool {
        self.nth_contextual_kw(0, kw)
    }

    /// Returns `true` if two consecutive non-trivia tokens `a` and `b` (`b == a + 1`)
    /// have zero trivia tokens between them in the original source.
    #[inline]
    pub(super) fn is_adjacent(&self, a: usize, b: usize) -> bool {
        match (self.tokens.get(a), self.tokens.get(b)) {
            (Some(ta), Some(tb)) => ta.raw_idx + 1 == tb.raw_idx,
            _ => false,
        }
    }

    /// Returns `true` if the current position is contextual `non-sealed` (`non` + `-` + `sealed`
    /// with no intervening trivia).
    #[inline]
    pub(super) fn at_non_sealed(&self) -> bool {
        self.at_non_sealed_at(self.pos)
    }

    #[inline]
    pub(super) fn at_non_sealed_at(&self, idx: usize) -> bool {
        self.kind_at(idx) == SyntaxKind::Ident
            && self.kind_at(idx + 1) == SyntaxKind::Minus
            && self.kind_at(idx + 2) == SyntaxKind::Ident
            && self.is_adjacent(idx, idx + 1)
            && self.is_adjacent(idx + 1, idx + 2)
            && self.text_at(idx) == "non"
            && self.text_at(idx + 2) == "sealed"
    }

    /// Checks whether current token can be consumed as a Java identifier (plain `Ident`
    /// only—contextual keywords are already `Ident`).
    #[inline]
    pub(super) fn at_ident(&self) -> bool {
        self.at(SyntaxKind::Ident)
    }

    /// Starts a new CST node.
    #[inline]
    pub(super) fn start(&mut self) -> Marker {
        let pos = self.events.len();
        self.events.push(Event::StartNode {
            kind: SyntaxKind::Error,
            forward_parent: None,
        });
        Marker::new(pos)
    }

    /// Consumes the current token as-is.
    #[inline]
    pub(super) fn bump(&mut self) {
        if self.is_eof() {
            return;
        }
        let kind = self.current();
        self.events.push(Event::Token {
            kind,
            n_raw_tokens: 1,
        });
        self.pos += 1;
    }

    /// Consumes the current token, remapping its [`SyntaxKind`] (used for promoting
    /// contextual keywords such as `record`, `sealed`, `var`, `yield`, `when`, `module`).
    #[inline]
    pub(super) fn bump_remap(&mut self, kind: SyntaxKind) {
        if self.is_eof() {
            return;
        }
        self.events.push(Event::Token {
            kind,
            n_raw_tokens: 1,
        });
        self.pos += 1;
    }

    /// Consumes `count` consecutive non-trivia tokens as a single CST token of `kind`
    /// (used for `non-sealed`, `>>`, `>>>`, `>=`, `>>=`, `>>>=`).
    #[inline]
    pub(super) fn bump_compound(&mut self, kind: SyntaxKind, count: u8) {
        let n = usize::from(count);
        if self.pos + n > self.tokens.len() {
            return;
        }
        self.events.push(Event::Token {
            kind,
            n_raw_tokens: count,
        });
        self.pos += n;
    }

    /// Consumes the current token if it matches `kind`, returning `true` if consumed.
    #[inline]
    pub(super) fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes `kind` or records a syntax error if missing.
    pub(super) fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            return true;
        }
        if kind == SyntaxKind::RBrace
            && self.is_eof()
            && self
                .pos
                .checked_sub(1)
                .and_then(|i| self.tokens.get(i))
                .is_some_and(|t| t.kind == SyntaxKind::LBrace)
        {
            self.error_after_previous("expected RBrace");
        } else {
            self.error(format!("expected {kind:?}"));
        }
        false
    }

    /// Consumes a contextual keyword if present and remaps it to `kind`.
    #[inline]
    pub(super) fn eat_contextual_kw(&mut self, kw: &str, kind: SyntaxKind) -> bool {
        if self.at_contextual_kw(kw) {
            self.bump_remap(kind);
            true
        } else {
            false
        }
    }

    /// Records a syntax error at the current position without consuming tokens.
    pub(super) fn error(&mut self, message: impl Into<String>) {
        self.events.push(Event::Error {
            message: message.into(),
        });
    }

    /// Records a missing-token error immediately after the preceding token.
    pub(super) fn error_after_previous(&mut self, message: impl Into<String>) {
        let offset = self
            .pos
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map_or(0, |token| token.start.saturating_add(token.len));
        self.events.push(Event::ErrorAt {
            message: message.into(),
            offset,
        });
    }

    /// Wraps the current unexpected token in an [`SyntaxKind::Error`] node and records
    /// an error message, guaranteeing monotonic forward progress.
    pub(super) fn error_and_bump(&mut self, message: impl Into<String>) {
        let m = self.start();
        self.error(message);
        if !self.is_eof() {
            self.bump();
        }
        m.complete(self, SyntaxKind::Error);
    }

    /// Reports a missing required type at the current token when `marker` is `None`.
    pub(super) fn expect_type(&mut self, marker: Option<CompletedMarker>, context: &str) {
        if marker.is_none() {
            self.error(format!("expected type after {context}"));
        }
    }

    /// Checks whether recursion depth is still within safe limits.
    #[inline]
    pub(super) fn can_recurse(&self) -> bool {
        self.depth < MAX_PARSE_DEPTH
    }

    /// Executes `f` with incremented recursion depth, recovering cleanly if depth
    /// exceeds [`MAX_PARSE_DEPTH`].
    #[inline]
    pub(super) fn with_depth<T>(&mut self, fallback: T, f: impl FnOnce(&mut Self) -> T) -> T {
        self.with_depth_or_else(|_| fallback, f)
    }

    /// Executes `f` with incremented recursion depth, or records the nesting error and
    /// invokes `on_exhausted` lazily if depth exceeds [`MAX_PARSE_DEPTH`].
    #[inline]
    pub(super) fn with_depth_or_else<T>(
        &mut self,
        on_exhausted: impl FnOnce(&mut Self) -> T,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if !self.can_recurse() {
            self.error("maximum nesting depth exceeded");
            return on_exhausted(self);
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    /// Consumes a balanced `open`..`close` group iteratively using normal token events,
    /// stopping at the matching `close`, EOF, or an unmatched outer closing delimiter.
    pub(super) fn consume_balanced_group(&mut self, open: SyntaxKind, close: SyntaxKind) {
        if !self.eat(open) {
            if !self.is_eof() {
                self.bump();
            }
            return;
        }

        let mut stack = vec![close];
        while !self.is_eof() {
            match self.current() {
                SyntaxKind::LParen => {
                    stack.push(SyntaxKind::RParen);
                    self.bump();
                }
                SyntaxKind::LBrace => {
                    stack.push(SyntaxKind::RBrace);
                    self.bump();
                }
                SyntaxKind::LBracket => {
                    stack.push(SyntaxKind::RBracket);
                    self.bump();
                }
                tok @ (SyntaxKind::RParen | SyntaxKind::RBrace | SyntaxKind::RBracket) => {
                    let Some(pos) = stack.iter().rposition(|&k| k == tok) else {
                        // Leave unmatched outer closing delimiters for the enclosing caller.
                        break;
                    };
                    stack.truncate(pos);
                    self.bump();
                    if stack.is_empty() {
                        break;
                    }
                }
                _ => self.bump(),
            }
        }
    }

    /// Wraps a balanced `open`..`close` group in an [`SyntaxKind::Error`] node.
    pub(super) fn recover_balanced_group(
        &mut self,
        open: SyntaxKind,
        close: SyntaxKind,
    ) -> CompletedMarker {
        let m = self.start();
        self.consume_balanced_group(open, close);
        m.complete(self, SyntaxKind::Error)
    }

    /// Emits a Chameleon `LazyBlockContent` event spanning from the current non-trivia
    /// token up to (but excluding) the matching closing `}` token (or EOF).
    pub(super) fn bump_lazy_block_interior(&mut self) {
        if self.is_eof() || self.at(SyntaxKind::RBrace) {
            return;
        }

        let start_raw = self.tokens[self.pos].raw_idx;
        let mut depth = 1u32;
        let mut scan = self.pos;

        while scan < self.tokens.len() {
            match self.tokens[scan].kind {
                SyntaxKind::LBrace => depth += 1,
                SyntaxKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            scan += 1;
        }

        let end_raw = if scan < self.tokens.len() {
            self.tokens[scan].raw_idx
        } else {
            self.raw_tokens.len()
        };

        let n_raw_tokens = end_raw.saturating_sub(start_raw);
        if n_raw_tokens > 0 {
            self.events.push(Event::LazyBlockContent { n_raw_tokens });
        }
        self.pos = scan;
    }

    /// Checks whether the current token starts a declaration modifier or annotation.
    #[inline]
    pub(super) fn at_modifier(&self) -> bool {
        self.at_modifier_at(self.pos)
    }

    #[inline]
    pub(super) fn at_modifier_at(&self, idx: usize) -> bool {
        match self.kind_at(idx) {
            SyntaxKind::PublicKw
            | SyntaxKind::ProtectedKw
            | SyntaxKind::PrivateKw
            | SyntaxKind::AbstractKw
            | SyntaxKind::StaticKw
            | SyntaxKind::FinalKw
            | SyntaxKind::StrictfpKw
            | SyntaxKind::TransientKw
            | SyntaxKind::VolatileKw
            | SyntaxKind::SynchronizedKw
            | SyntaxKind::NativeKw
            | SyntaxKind::DefaultKw => true,
            // `@` starts an annotation unless followed by `interface` (`@interface` declaration).
            SyntaxKind::At => self.kind_at(idx + 1) != SyntaxKind::InterfaceKw,
            SyntaxKind::Ident => {
                if self.at_non_sealed_at(idx) {
                    return true;
                }
                let text = self.text_at(idx);
                if text == "sealed" {
                    return self.is_followed_by_type_decl_or_modifier(idx + 1);
                }
                if text == "value" {
                    // Contextual `value` modifier (Valhalla-ready) only before `class`/`record`/modifier.
                    return matches!(self.kind_at(idx + 1), SyntaxKind::ClassKw)
                        || (self.kind_at(idx + 1) == SyntaxKind::Ident
                            && self.text_at(idx + 1) == "record");
                }
                false
            }
            _ => false,
        }
    }

    fn is_followed_by_type_decl_or_modifier(&self, idx: usize) -> bool {
        matches!(
            self.kind_at(idx),
            SyntaxKind::ClassKw
                | SyntaxKind::InterfaceKw
                | SyntaxKind::EnumKw
                | SyntaxKind::PublicKw
                | SyntaxKind::ProtectedKw
                | SyntaxKind::PrivateKw
                | SyntaxKind::AbstractKw
                | SyntaxKind::StaticKw
                | SyntaxKind::FinalKw
                | SyntaxKind::StrictfpKw
                | SyntaxKind::At
        ) || (self.kind_at(idx) == SyntaxKind::Ident && self.text_at(idx) == "record")
    }

    /// Returns `true` if `idx` starts a type declaration keyword (`class`, `interface`,
    /// `@interface`, `enum`, or contextual `record`).
    #[inline]
    pub(super) fn at_type_decl_kw_at(&self, idx: usize) -> bool {
        match self.kind_at(idx) {
            SyntaxKind::ClassKw | SyntaxKind::InterfaceKw | SyntaxKind::EnumKw => true,
            SyntaxKind::At => self.kind_at(idx + 1) == SyntaxKind::InterfaceKw,
            SyntaxKind::Ident => {
                // `record Name(` or `record Name<...>`
                self.text_at(idx) == "record"
                    && self.kind_at(idx + 1) == SyntaxKind::Ident
                    && matches!(self.kind_at(idx + 2), SyntaxKind::LParen | SyntaxKind::Lt)
            }
            _ => false,
        }
    }

    #[inline]
    pub(super) fn at_type_decl_kw(&self) -> bool {
        self.at_type_decl_kw_at(self.pos)
    }

    /// Recovery check: tokens that clearly begin a new class/interface/record member.
    #[inline]
    pub(super) fn at_member_recovery(&self) -> bool {
        self.is_eof()
            || matches!(
                self.current(),
                SyntaxKind::RBrace
                    | SyntaxKind::Semi
                    | SyntaxKind::PublicKw
                    | SyntaxKind::ProtectedKw
                    | SyntaxKind::PrivateKw
                    | SyntaxKind::StaticKw
                    | SyntaxKind::AbstractKw
                    | SyntaxKind::FinalKw
                    | SyntaxKind::ClassKw
                    | SyntaxKind::InterfaceKw
                    | SyntaxKind::EnumKw
                    | SyntaxKind::At
            )
            || self.at_type_decl_kw()
    }

    /// Recovery check: tokens that clearly begin a new statement or end a block.
    #[inline]
    pub(super) fn at_stmt_recovery(&self) -> bool {
        self.is_eof()
            || matches!(
                self.current(),
                SyntaxKind::RBrace
                    | SyntaxKind::Semi
                    | SyntaxKind::IfKw
                    | SyntaxKind::ForKw
                    | SyntaxKind::WhileKw
                    | SyntaxKind::DoKw
                    | SyntaxKind::SwitchKw
                    | SyntaxKind::TryKw
                    | SyntaxKind::ReturnKw
                    | SyntaxKind::ThrowKw
                    | SyntaxKind::BreakKw
                    | SyntaxKind::ContinueKw
                    | SyntaxKind::AssertKw
                    | SyntaxKind::SynchronizedKw
                    | SyntaxKind::CaseKw
                    | SyntaxKind::DefaultKw
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{AstNode, MemberDecl, SourceFile, TypeDecl};

    fn parse_with_budget(src: &str, remaining_budget: u16) -> (Parse, u16, u16) {
        let initial_depth = MAX_PARSE_DEPTH - remaining_budget;
        let (raw_tokens, non_trivia, mut errors) = prepare_tokens(src);
        let mut parser = Parser::new(src, &raw_tokens, &non_trivia, ParseMode::Full);
        parser.depth = initial_depth;
        parser.parse_source_file();
        let exit_depth = parser.depth;
        let events = parser.finish();

        let mut node_balance = 0isize;
        for event in &events {
            match event {
                Event::StartNode { .. } => node_balance += 1,
                Event::FinishNode => {
                    node_balance -= 1;
                    assert!(node_balance >= 0, "unbalanced FinishNode in event stream");
                }
                _ => {}
            }
        }
        assert_eq!(node_balance, 0, "unclosed StartNode in event stream");

        let mut cache = NodeCache::new();
        let mut sink = RedGreenSink::new(src, &raw_tokens, &mut cache);
        process_events(events, &mut sink);
        let (green, parse_errors) = sink.finish();
        errors.extend(parse_errors);
        (Parse { green, errors }, initial_depth, exit_depth)
    }

    fn assert_has_nesting_error(parsed: &Parse, src: &str) {
        assert!(
            parsed
                .errors()
                .iter()
                .any(|err| err.message == "maximum nesting depth exceeded"),
            "expected nesting depth diagnostic for {src:?}, got {:?}",
            parsed.errors()
        );
    }

    fn first_class_member_names(parsed: &Parse) -> (Option<String>, Vec<String>) {
        let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
            return (None, Vec::new());
        };
        let Some(TypeDecl::Class(cls)) = cu.type_decls().next() else {
            return (None, Vec::new());
        };
        let class_name = cls.name().map(|t| t.text().to_owned());
        let Some(body) = cls.body() else {
            return (class_name, Vec::new());
        };
        let member_names = body
            .members()
            .filter_map(|member| match member {
                MemberDecl::Method(md) => md.name().map(|t| t.text().to_owned()),
                MemberDecl::Field(fd) => fd
                    .syntax()
                    .descendants()
                    .find(|n| n.kind() == SyntaxKind::VarDeclarator)
                    .and_then(|n| n.first_token())
                    .map(|t| t.text().to_owned()),
                _ => None,
            })
            .collect();
        (class_name, member_names)
    }

    #[test]
    fn initializer_budget_exhausts_nested_array_initializer() {
        let src =
            "class C {\n    int[][] a = { { 1, 2 }, { 3, 4 } };\n    int afterRecovery = 5;\n}\n";
        let (parsed, initial_depth, exit_depth) = parse_with_budget(src, 2);

        assert_eq!(exit_depth, initial_depth);
        assert_eq!(parsed.syntax().to_full_string(), src);
        assert_has_nesting_error(&parsed, src);

        let (class_name, member_names) = first_class_member_names(&parsed);
        assert_eq!(class_name.as_deref(), Some("C"));
        assert!(
            member_names.contains(&"afterRecovery".to_owned()),
            "expected member after exhausted initializer, got {member_names:?}"
        );
    }

    #[test]
    fn initializer_budget_exhausts_nested_annotation() {
        let member_src = "class C {\n    @Outer(@Inner(1))\n    int annotated = 1;\n    int afterRecovery = 2;\n}\n";
        let (parsed_member, init_m, exit_m) = parse_with_budget(member_src, 2);
        assert_eq!(exit_m, init_m);
        assert_eq!(parsed_member.syntax().to_full_string(), member_src);
        assert_has_nesting_error(&parsed_member, member_src);
        let (_, member_names) = first_class_member_names(&parsed_member);
        assert!(
            member_names.contains(&"annotated".to_owned())
                && member_names.contains(&"afterRecovery".to_owned()),
            "expected members after exhausted annotation, got {member_names:?}"
        );

        let top_src =
            "@pkg.Outer(@pkg.Inner(\"x\"))\nclass AfterTopAnn {\n    int afterMember;\n}\n";
        let (parsed_top, init_t, exit_t) = parse_with_budget(top_src, 1);
        assert_eq!(exit_t, init_t);
        assert_eq!(parsed_top.syntax().to_full_string(), top_src);
        assert_has_nesting_error(&parsed_top, top_src);
        let (class_name, _) = first_class_member_names(&parsed_top);
        assert_eq!(class_name.as_deref(), Some("AfterTopAnn"));
    }

    #[test]
    fn initializer_budget_exhausts_annotation_array_value() {
        let ann_elem_src =
            "@Outer({ @Inner(1), @Inner(2) })\nclass AfterAnnArray {\n    int afterMember;\n}\n";
        let (parsed_ann, init_a, exit_a) = parse_with_budget(ann_elem_src, 2);
        assert_eq!(exit_a, init_a);
        assert_eq!(parsed_ann.syntax().to_full_string(), ann_elem_src);
        assert_has_nesting_error(&parsed_ann, ann_elem_src);
        let (class_a, members_a) = first_class_member_names(&parsed_ann);
        assert_eq!(class_a.as_deref(), Some("AfterAnnArray"));
        assert!(
            members_a.contains(&"afterMember".to_owned()),
            "expected member after annotation array recovery, got {members_a:?}"
        );

        let nested_array_src =
            "@Outer({ { 1, 2 }, { 3 } })\nclass AfterNestedAnnArray {\n    int afterMember;\n}\n";
        let (parsed_arr, init_n, exit_n) = parse_with_budget(nested_array_src, 2);
        assert_eq!(exit_n, init_n);
        assert_eq!(parsed_arr.syntax().to_full_string(), nested_array_src);
        assert_has_nesting_error(&parsed_arr, nested_array_src);
        let (class_n, members_n) = first_class_member_names(&parsed_arr);
        assert_eq!(class_n.as_deref(), Some("AfterNestedAnnArray"));
        assert!(
            members_n.contains(&"afterMember".to_owned()),
            "expected member after nested annotation array recovery, got {members_n:?}"
        );
    }

    #[test]
    fn initializer_budget_exhausts_unfinished_group_at_eof() {
        let cases = [
            ("class C { int[][] a = { { 1, 2", 2u16),
            ("class C { @Outer(@Inner(1, 2", 2u16),
            ("class C { @Outer({ 1, 2", 2u16),
            ("class C { int[][] a = { { 1, 2 }; int m = 0;", 2u16),
        ];

        for (src, budget) in cases {
            let (parsed, initial_depth, exit_depth) = parse_with_budget(src, budget);
            assert_eq!(exit_depth, initial_depth, "depth leaked on {src:?}");
            assert_eq!(parsed.syntax().to_full_string(), src);
            assert_has_nesting_error(&parsed, src);
        }
    }

    #[test]
    fn initializer_budget_preserves_enclosing_delimiters_on_malformed_inner_group() {
        let src = "class C {\n    @Outer({ 1, 2 )\n    int afterMember = 1;\n}\n";
        let (parsed, initial_depth, exit_depth) = parse_with_budget(src, 2);

        assert_eq!(exit_depth, initial_depth);
        assert_eq!(parsed.syntax().to_full_string(), src);
        assert_has_nesting_error(&parsed, src);

        let (class_name, member_names) = first_class_member_names(&parsed);
        assert_eq!(class_name.as_deref(), Some("C"));
        assert!(
            member_names.contains(&"afterMember".to_owned()),
            "expected member after delimiter-preserving recovery, got {member_names:?}"
        );
    }

    #[test]
    fn rebase_errors_returns_none_on_offset_overflow() {
        let local = vec![SyntaxError::new(
            "expected Semi",
            Utf8Range::new(Utf8Offset::new(1), Utf8Offset::new(2)),
        )];
        assert!(rebase_errors(local, Utf8Offset::new(u32::MAX - 1)).is_none());
    }
}

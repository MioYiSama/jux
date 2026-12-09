//! Hand-written recursive-descent + Pratt parser with bounded memoized lookahead,
//! Chameleon `LAZY_BLOCK` support, and multi-layer error recovery.

mod decl;
mod expr;
mod stmt;
mod ty;

use std::borrow::Cow;

use jux_base::{Utf8Offset, Utf8Range};
use jux_lexer::{Token, TokenFlags, TokenKind, decode_unicode_escapes, tokenize};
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
}

/// Parses Java 8–25 source text into a full-fidelity CST using a fresh bounded [`NodeCache`].
pub fn parse(src: &str, mode: ParseMode) -> Parse {
    let mut cache = NodeCache::new();
    parse_with_cache(src, mode, &mut cache)
}

/// Parses Java 8–25 source text reusing a caller-provided bounded [`NodeCache`].
pub fn parse_with_cache(src: &str, mode: ParseMode, cache: &mut NodeCache) -> Parse {
    let (raw_tokens, non_trivia, mut errors) = prepare_tokens(src);
    let mut parser = Parser::new(src, &raw_tokens, &non_trivia, mode);
    parser.parse_source_file();
    let events = parser.finish();

    let mut sink = RedGreenSink::new(src, &raw_tokens, cache);
    process_events(events, &mut sink);
    let (green, parse_errors) = sink.finish();
    errors.extend(parse_errors);
    Parse { green, errors }
}

/// Parses Java 8–25 source text and streams parser [`Event`]s directly into a custom [`TreeSink`].
pub fn parse_into_sink(src: &str, mode: ParseMode, sink: &mut dyn TreeSink) {
    let (raw_tokens, non_trivia, _) = prepare_tokens(src);
    let mut parser = Parser::new(src, &raw_tokens, &non_trivia, mode);
    parser.parse_source_file();
    let events = parser.finish();
    process_events(events, sink);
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
    let (raw_tokens, non_trivia, mut errors) = prepare_tokens(block_text);
    let mut parser = Parser::new(block_text, &raw_tokens, &non_trivia, ParseMode::Full);
    parser.parse_standalone_block();
    let events = parser.finish();

    let mut sink = RedGreenSink::new(block_text, &raw_tokens, cache);
    process_events(events, &mut sink);
    let (green, parse_errors) = sink.finish();
    // Strip trailing empty EOF token if it carries no trivia so spliced block nodes stay clean.
    let green = strip_empty_eof_from_block(green);
    errors.extend(parse_errors);
    Parse { green, errors }
}

/// Incrementally reparses a single method/constructor/initializer block when its
/// edited text still has balanced outer `{ ... }` braces, splicing the new block
/// [`GreenNode`] along the ancestor spine up to the root in `O(depth)` time.
///
/// Returns `None` if `new_block_text` does not form a single balanced `{ ... }`
/// block (in which case callers should fall back to a full file reparse).
pub fn reparse_block(
    target_block: &SyntaxNode,
    new_block_text: &str,
    cache: &mut NodeCache,
) -> Option<Parse> {
    if !matches!(
        target_block.kind(),
        SyntaxKind::Block | SyntaxKind::LazyBlock
    ) {
        return None;
    }
    if !is_single_balanced_block(new_block_text) {
        return None;
    }

    let block_parse = parse_block_text_with_cache(new_block_text, cache);
    let new_root_green = target_block.replace_with(block_parse.green);
    Some(Parse {
        green: new_root_green,
        errors: block_parse.errors,
    })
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

/// Tokenizes `src`, splits `>>` / `>>>` / `>=` / `>>=` / `>>>=` into atomic `>` and `=`
/// tokens so nested generics (`Map<String, List<Integer>>`) close cleanly while
/// expressions glue adjacent `>` / `=` back into shift/comparison operators, and
/// records lexical diagnostics.
fn prepare_tokens(src: &str) -> (Vec<Token>, Vec<NonTriviaToken>, Vec<SyntaxError>) {
    let lexed = tokenize(src);
    let mut raw_tokens = Vec::with_capacity(lexed.len() + 8);
    let mut non_trivia = Vec::with_capacity(lexed.len() / 2 + 8);
    let mut errors = Vec::new();
    let mut byte_pos = 0u32;

    for tok in lexed {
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
        if tok.kind == TokenKind::Error {
            errors.push(SyntaxError::new("unexpected character", range));
        }

        // Decompose right-angle compound operators when they are plain ASCII (no \u escapes)
        // so nested generic closing brackets `>>` / `>>>` split cleanly without losing bytes.
        let can_split = !tok.has_unicode_escape();
        let split_kinds: &[TokenKind] = match tok.kind {
            TokenKind::Shr if can_split && tok.len == 2 => &[TokenKind::Gt, TokenKind::Gt],
            TokenKind::Ushr if can_split && tok.len == 3 => {
                &[TokenKind::Gt, TokenKind::Gt, TokenKind::Gt]
            }
            TokenKind::GtEq if can_split && tok.len == 2 => &[TokenKind::Gt, TokenKind::Eq],
            TokenKind::ShrEq if can_split && tok.len == 3 => {
                &[TokenKind::Gt, TokenKind::Gt, TokenKind::Eq]
            }
            TokenKind::UshrEq if can_split && tok.len == 4 => {
                &[TokenKind::Gt, TokenKind::Gt, TokenKind::Gt, TokenKind::Eq]
            }
            _ => &[],
        };

        if !split_kinds.is_empty() {
            for (i, &sub_kind) in split_kinds.iter().enumerate() {
                let raw_idx = raw_tokens.len();
                let sub_start = start + u32::try_from(i).unwrap_or(0);
                raw_tokens.push(Token::new(sub_kind, 1, TokenFlags::NONE));
                non_trivia.push(NonTriviaToken {
                    kind: SyntaxKind::from(sub_kind),
                    raw_idx,
                    start: sub_start,
                    len: 1,
                    has_unicode_escape: false,
                });
            }
            continue;
        }

        let raw_idx = raw_tokens.len();
        raw_tokens.push(tok);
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
        self.error(format!("expected {kind:?}"));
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

    /// Checks whether recursion depth is still within safe limits.
    #[inline]
    pub(super) fn can_recurse(&self) -> bool {
        self.depth < MAX_PARSE_DEPTH
    }

    /// Executes `f` with incremented recursion depth, recovering cleanly if depth
    /// exceeds [`MAX_PARSE_DEPTH`].
    #[inline]
    pub(super) fn with_depth<T>(&mut self, fallback: T, f: impl FnOnce(&mut Self) -> T) -> T {
        if !self.can_recurse() {
            self.error("maximum nesting depth exceeded");
            return fallback;
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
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

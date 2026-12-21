//! Decoupled parser [`Event`] stream and [`TreeSink`] consumer abstraction.
//!
//! Separating the recursive-descent parser from concrete tree construction lets
//! multiple consumers share one parser: [`crate::RedGreenSink`] builds full Red-Green
//! CSTs for LSP/Formatter, while future `jux_stub` can plug in a lightweight
//! `StubOnlySink` without allocating syntax trees.

use crate::kind::SyntaxKind;

/// A single structural event emitted by the parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Begins a composite node of `kind`.
    ///
    /// When `forward_parent` is `Some(delta)`, the event at `current_idx + delta`
    /// is a wrapper node that must start *before* this node (used for left-recursive
    /// expressions like binary ops, field access, and calls).
    StartNode {
        /// Kind of the composite node.
        kind: SyntaxKind,
        /// Relative forward offset to a wrapping parent `StartNode` event.
        forward_parent: Option<usize>,
    },
    /// Consumes `n_raw_tokens` non-trivia tokens as a single CST token of `kind`.
    ///
    /// `n_raw_tokens` is usually `1`, or `3` for contextual `non-sealed` (`non` + `-` + `sealed`).
    Token {
        /// Final (possibly contextually upgraded) token kind.
        kind: SyntaxKind,
        /// Number of consecutive non-trivia raw lexer tokens merged into this CST token.
        n_raw_tokens: u8,
    },
    /// Consumes `n_raw_tokens` raw lexer tokens (including interior trivia) verbatim
    /// as a single [`SyntaxKind::LazyBlockContent`] token inside a Chameleon block.
    LazyBlockContent {
        /// Exact count of raw lexer tokens inside `{ ... }`.
        n_raw_tokens: usize,
    },
    /// Finishes the most recently started composite node.
    FinishNode,
    /// Records a syntax error at the current source position.
    Error {
        /// Human-readable error message.
        message: String,
    },
    /// Records an error at an explicit byte offset in the parsed source.
    ErrorAt {
        /// Human-readable error message.
        message: String,
        /// Byte offset in the source text.
        offset: u32,
    },
    /// Records an error covering an explicit byte range in the parsed source.
    ErrorRange {
        /// Human-readable error message.
        message: String,
        /// Inclusive byte offset where the error starts.
        start: u32,
        /// Exclusive byte offset where the error ends.
        end: u32,
    },
    /// Placeholder event ignored during replay (used when resolving `forward_parent`
    /// chains or abandoning speculative markers).
    Tombstone,
}

/// Consumer of a parser [`Event`] stream.
pub trait TreeSink {
    /// Starts a composite node.
    fn start_node(&mut self, kind: SyntaxKind);

    /// Emits a leaf token consuming `n_raw_tokens` non-trivia tokens.
    fn token(&mut self, kind: SyntaxKind, n_raw_tokens: u8);

    /// Emits an unparsed Chameleon block body covering `n_raw_tokens` raw lexer tokens.
    fn lazy_block_content(&mut self, n_raw_tokens: usize);

    /// Finishes the current composite node.
    fn finish_node(&mut self);

    /// Records a syntax error at the sink's current position.
    fn error(&mut self, message: String);

    /// Records an error at a byte offset, if supported by the sink.
    fn error_at(&mut self, message: String, _offset: u32) {
        self.error(message);
    }

    /// Records an error covering a byte range, if supported by the sink.
    ///
    /// The default forwards the start offset to [`TreeSink::error_at`] so existing
    /// sinks still observe the diagnostic; sinks that track source ranges should
    /// override this method.
    fn error_range(&mut self, message: String, start: u32, _end: u32) {
        self.error_at(message, start);
    }
}

/// Replays a parser [`Event`] buffer into `sink`, resolving `forward_parent` chains.
///
/// # Panics
///
/// Panics if a `StartNode` event contains a malformed `forward_parent` offset that
/// does not point to another `StartNode` event.
pub fn process_events(mut events: Vec<Event>, sink: &mut dyn TreeSink) {
    let mut forward_parents = Vec::new();

    for i in 0..events.len() {
        match std::mem::replace(&mut events[i], Event::Tombstone) {
            Event::StartNode {
                kind,
                forward_parent,
            } => {
                forward_parents.clear();
                forward_parents.push(kind);
                let mut idx = i;
                let mut fp = forward_parent;
                while let Some(delta) = fp {
                    idx += delta;
                    match std::mem::replace(&mut events[idx], Event::Tombstone) {
                        Event::StartNode {
                            kind: parent_kind,
                            forward_parent: next_fp,
                        } => {
                            forward_parents.push(parent_kind);
                            fp = next_fp;
                        }
                        other => {
                            panic!("forward_parent pointed to non-StartNode event: {other:?}");
                        }
                    }
                }
                for parent_kind in forward_parents.drain(..).rev() {
                    sink.start_node(parent_kind);
                }
            }
            Event::Token { kind, n_raw_tokens } => sink.token(kind, n_raw_tokens),
            Event::LazyBlockContent { n_raw_tokens } => sink.lazy_block_content(n_raw_tokens),
            Event::FinishNode => sink.finish_node(),
            Event::Error { message } => sink.error(message),
            Event::ErrorAt { message, offset } => sink.error_at(message, offset),
            Event::ErrorRange {
                message,
                start,
                end,
            } => sink.error_range(message, start, end),
            Event::Tombstone => {}
        }
    }
}

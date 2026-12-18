//! Fault-tolerant Java 8–25 LTS parser, full-fidelity Red-Green CST, Chameleon
//! lazy blocks, and strongly typed AST views for `jux`.
//!
//! Architecture highlights:
//! - **Decoupled Event Stream**: Hand-written recursive-descent + Pratt expression
//!   parser with bounded memoized lookahead emits [`Event`]s consumed by any
//!   [`TreeSink`] ([`RedGreenSink`] for full CSTs, or custom lightweight sinks).
//! - **Full-Fidelity Red-Green CST**: Immutable [`GreenNode`]/[`GreenToken`] backed
//!   by `triomphe::Arc` (no weak refcount) and a strictly bounded [`NodeCache`]
//!   that prevents unbounded interner leaks in long-lived LSP sessions.
//! - **Roslyn-Style Trivia Attachment**: Same-line trailing comments and newlines
//!   attach to the preceding token's trailing trivia; subsequent indentation,
//!   comments, and Javadoc attach to the next token's leading trivia.
//! - **Chameleon `LAZY_BLOCK` & Block Reparse**: [`ParseMode::Chameleon`] skips
//!   method/constructor/initializer bodies via fast brace matching, supports
//!   on-demand [`inflate_lazy_block`], and enables O(depth) [`Parse::reparse_block`].
//! - **Lossless Round-Trip Invariant**: For every valid UTF-8 string `src`,
//!   `parse(src, mode).syntax().to_full_string() == src`.

pub mod ast;
mod event;
mod green;
mod kind;
mod parser;
mod ptr;
mod red;
mod sink;

pub use event::{Event, TreeSink, process_events};
pub use green::{GreenChild, GreenNode, GreenToken, GreenTrivia, NodeCache};
pub use kind::SyntaxKind;
pub use parser::{
    Parse, ParseMode, inflate_lazy_block, inflate_lazy_block_with_cache, parse,
    parse_block_text_with_cache, parse_into_sink, parse_with_cache,
};
pub use ptr::{AstPtr, SyntaxNodePtr};
pub use red::{
    DescendantsWithTokens, SyntaxElement, SyntaxElementChildren, SyntaxNode, SyntaxToken,
    SyntaxTrivia,
};
pub use sink::{RedGreenSink, SyntaxError};

#[cfg(test)]
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}

    assert_send_sync_static::<SyntaxKind>();
    assert_send_sync_static::<GreenTrivia>();
    assert_send_sync_static::<GreenToken>();
    assert_send_sync_static::<GreenChild>();
    assert_send_sync_static::<GreenNode>();
    assert_send_sync_static::<NodeCache>();
    assert_send_sync_static::<SyntaxTrivia>();
    assert_send_sync_static::<SyntaxToken>();
    assert_send_sync_static::<SyntaxNode>();
    assert_send_sync_static::<SyntaxElement>();
    assert_send_sync_static::<ParseMode>();
    assert_send_sync_static::<Parse>();
    assert_send_sync_static::<SyntaxError>();
    assert_send_sync_static::<Event>();
};

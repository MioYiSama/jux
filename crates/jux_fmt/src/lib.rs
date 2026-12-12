//! Zero-JVM, comment-preserving Java 8–25 code formatter built on a Wadler–Lindig Doc IR.
//!
//! # Architecture
//! - **Full-Fidelity CST Input**: Consumes `jux_syntax` Red-Green CSTs directly with zero JVM
//!   or project-model dependencies.
//! - **Arena-Allocated Doc IR**: Allocates all temporary [`Doc`] primitives in a reusable
//!   per-thread [`bumpalo::Bump`] arena (`Doc` is `Copy`, zero `Drop` overhead) and calls
//!   `reset()` between files.
//! - **Zero-Comment-Loss Accounting**: [`CommentsTracker`] registers every comment in the CST
//!   and verifies in debug/test builds (and via [`format_source_checked`]) that no comment
//!   was silently dropped.
//! - **Text Block Semantic Preservation**: Re-indents JLS §3.10.6 text blocks while preserving
//!   exact runtime `String` values (closing delimiter indent, `\s`, and `\` continuations).
//! - **Fault-Tolerant Recovery**: Preserves `ERROR` subtrees verbatim while formatting valid
//!   sibling code normally.

pub mod comments;
pub mod doc;
mod format;
pub mod options;
mod printer;
pub mod text_block;

use bumpalo::Bump;
use jux_syntax::{NodeCache, ParseMode, SyntaxNode, parse_with_cache};

pub use comments::{CommentsTracker, ProtectedRegion, UnformattedCommentsError};
pub use doc::{Doc, DocBuilder};
pub use options::{ConfigError, FormatOptions, ImportGroup, IndentStyle, LineEnding, StylePreset};
pub use text_block::{evaluate_text_block, reindent_text_block};

use crate::format::FormatContext;

/// Result of formatting a single Java source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedSource {
    /// Formatted UTF-8 Java source text.
    pub output: String,
    /// `true` if `output` differs byte-for-byte from the original input source.
    pub changed: bool,
    /// Total number of comments tracked and accounted for in the file.
    pub comment_count: usize,
    /// Number of syntax errors present in the parsed CST (error subtrees were kept verbatim).
    pub syntax_error_count: usize,
}

/// Reusable per-thread formatting session that recycles its [`bumpalo::Bump`] arena
/// and [`jux_syntax::NodeCache`] across files.
#[derive(Debug)]
pub struct FormatSession {
    arena: Bump,
    node_cache: NodeCache,
}

impl Default for FormatSession {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatSession {
    /// Creates a new [`FormatSession`] with a fresh arena and bounded node cache.
    pub fn new() -> Self {
        Self {
            arena: Bump::with_capacity(64 * 1024),
            node_cache: NodeCache::new(),
        }
    }

    /// Formats `src` using `options`, resetting the internal bump arena afterward for reuse.
    ///
    /// # Panics
    /// In debug builds (`cfg(debug_assertions)`), panics if any comment in the CST was not
    /// accounted for during formatting.
    pub fn format(&mut self, src: &str, options: &FormatOptions) -> FormattedSource {
        let parsed = parse_with_cache(src, ParseMode::Full, &mut self.node_cache);
        let syntax_error_count = parsed.errors().len();
        let root = parsed.syntax();
        let formatted = self.format_syntax_node(src, &root, options, syntax_error_count);
        self.arena.reset();
        formatted
    }

    fn format_syntax_node(
        &self,
        src: &str,
        root: &SyntaxNode,
        options: &FormatOptions,
        syntax_error_count: usize,
    ) -> FormattedSource {
        let builder = DocBuilder::new(&self.arena);
        let mut ctx = FormatContext::new(src, root, builder, options);
        let doc = ctx.format_root(root);

        #[cfg(debug_assertions)]
        if let Err(err) = ctx.comments.verify_all_formatted() {
            panic!("zero-comment-loss invariant violated: {err}");
        }

        let comment_count = ctx.comments.total_count();
        let line_ending = options.line_ending.resolve(src);
        let output = printer::print(doc, options, line_ending);
        let changed = output != src;

        FormattedSource {
            output,
            changed,
            comment_count,
            syntax_error_count,
        }
    }
}

/// Formats a Java source string using `options` (convenience one-shot wrapper around [`FormatSession`]).
///
/// For batch formatting across multiple files, prefer reusing a per-thread [`FormatSession`].
/// An unclosed `@formatter:off` region preserves every byte from its marker through EOF,
/// including trailing whitespace and line endings.
pub fn format_source(src: &str, options: &FormatOptions) -> FormattedSource {
    let mut session = FormatSession::new();
    session.format(src, options)
}

/// Formats a Java source string and returns an explicit error if any comment was dropped.
///
/// # Errors
/// Returns [`UnformattedCommentsError`] if any lexical comment in the CST was not formatted.
pub fn format_source_checked(
    src: &str,
    options: &FormatOptions,
) -> Result<FormattedSource, UnformattedCommentsError> {
    let arena = Bump::with_capacity(64 * 1024);
    let mut cache = NodeCache::new();
    let parsed = parse_with_cache(src, ParseMode::Full, &mut cache);
    let root = parsed.syntax();
    let builder = DocBuilder::new(&arena);
    let mut ctx = FormatContext::new(src, &root, builder, options);
    let doc = ctx.format_root(&root);
    ctx.comments.verify_all_formatted()?;
    let comment_count = ctx.comments.total_count();
    let line_ending = options.line_ending.resolve(src);
    let output = printer::print(doc, options, line_ending);
    let changed = output != src;

    Ok(FormattedSource {
        output,
        changed,
        comment_count,
        syntax_error_count: parsed.errors().len(),
    })
}

#[cfg(test)]
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}

    assert_send_sync_static::<StylePreset>();
    assert_send_sync_static::<IndentStyle>();
    assert_send_sync_static::<LineEnding>();
    assert_send_sync_static::<ImportGroup>();
    assert_send_sync_static::<FormatOptions>();
    assert_send_sync_static::<ConfigError>();
    assert_send_sync_static::<FormattedSource>();
    assert_send_sync_static::<ProtectedRegion>();
    assert_send_sync_static::<UnformattedCommentsError>();
};

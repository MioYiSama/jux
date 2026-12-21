//! Arena-allocated Wadler–Lindig Doc IR primitives.
//!
//! Every [`Doc`] node is `Copy` and contains only borrowed references into a
//! per-thread [`bumpalo::Bump`] arena or the input source text, eliminating
//! individual heap allocations and `Drop` overhead.

use bumpalo::Bump;

/// A Wadler–Lindig document IR primitive allocated in a [`Bump`] arena.
#[derive(Debug, Clone, Copy)]
pub enum Doc<'a> {
    /// Produces no output.
    Empty,
    /// Single-line text slice (must not contain raw newlines).
    Text(&'a str),
    /// Sequential concatenation of child docs.
    Concat(&'a [Doc<'a>]),
    /// Layout group: rendered flat if it fits on the current line and does not
    /// unconditionally break; otherwise rendered in break mode.
    Group {
        /// Inner document.
        content: &'a Doc<'a>,
        /// When `true`, forces this group into break mode immediately.
        should_expand: bool,
    },
    /// Increases block indentation level by one step for the inner document.
    Indent(&'a Doc<'a>),
    /// Increases indentation by continuation indent width for the inner document.
    ContinuationIndent(&'a Doc<'a>),
    /// Emits nothing in flat mode, or a newline + current indentation in break mode.
    SoftLine,
    /// Emits a single space in flat mode, or a newline + current indentation in break mode.
    SoftLineOrSpace,
    /// Always emits a newline + current indentation and breaks enclosing groups.
    HardLine,
    /// Starts a line only if the current line already contains non-whitespace text.
    LineStart,
    /// Always emits a blank line (two newlines) + current indentation and breaks enclosing groups.
    EmptyLine,
    /// Forces the immediately enclosing [`Doc::Group`] into break mode without emitting text.
    ExpandParent,
    /// Selects `flat` when printing in flat mode and `broken` in break mode.
    IfBreak {
        /// Document rendered in break mode.
        broken: &'a Doc<'a>,
        /// Document rendered in flat mode.
        flat: &'a Doc<'a>,
    },
    /// Greedy line-filling list of alternating `[content, separator, content, separator, ...]`.
    Fill(&'a [Doc<'a>]),
    /// Tries candidate variants in order and picks the first that fits within `line_width`,
    /// falling back to the last variant.
    BestFitting(&'a [Doc<'a>]),
    /// Defers rendering `content` until just before the next line break (or EOF).
    ///
    /// Used for self-terminated deferred suffixes (such as multiline `/* ... */`
    /// block comments) that do not require an extra line break when flushed mid-line.
    LineSuffix(&'a Doc<'a>),
    /// Defers rendering a line-terminating comment (`//` or `///`) until just before
    /// the next line break (or EOF).
    ///
    /// Unlike [`Doc::LineSuffix`], flushing this suffix before subsequent same-line
    /// source text (such as [`Doc::Verbatim`] or [`Doc::LineSuffixBoundary`]) emits a
    /// real line break and restores indentation so following code is never swallowed
    /// into the comment.
    LineCommentSuffix(&'a Doc<'a>),
    /// Flushes any pending [`Doc::LineSuffix`] entries before continuing.
    LineSuffixBoundary,
    /// Raw verbatim source text emitted without re-indentation (for `ERROR` subtrees
    /// and `// @formatter:off` protection zones).
    Verbatim(&'a str),
    /// Raw verbatim source text whose first line already carries its original
    /// indentation. When the current output line contains only the formatter's pending
    /// indentation, that prefix is replaced by the raw text's own leading indentation.
    VerbatimLine(&'a str),
    /// Unclosed protected source through EOF; rendering terminates after this slice.
    VerbatimEof(&'a str),
    /// Same as [`Doc::VerbatimEof`], keeping the first line's original indentation.
    VerbatimEofLine(&'a str),
    /// Java Text Block literal (`"""..."""`) re-indented at print time to match the
    /// current indentation while strictly preserving its JLS §3.10.6 runtime string value.
    TextBlock(&'a str),
}

impl Doc<'_> {
    /// Returns `true` if this doc is [`Doc::Empty`].
    #[inline]
    pub const fn is_empty(self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Returns `true` if this doc unconditionally forces a line break when printed
    /// inside a [`Doc::Group`] (iterative to avoid stack overflow on deeply nested docs).
    pub fn will_break(self) -> bool {
        let mut stack = vec![self];
        while let Some(doc) = stack.pop() {
            match doc {
                Self::HardLine
                | Self::LineStart
                | Self::EmptyLine
                | Self::ExpandParent
                | Self::LineCommentSuffix(_)
                | Self::Group {
                    should_expand: true,
                    ..
                }
                | Self::TextBlock(_)
                | Self::VerbatimEof(_)
                | Self::VerbatimEofLine(_) => return true,
                Self::Group { content, .. }
                | Self::Indent(content)
                | Self::ContinuationIndent(content)
                | Self::LineSuffix(content) => stack.push(*content),
                Self::Concat(parts) | Self::Fill(parts) => stack.extend(parts.iter().copied()),
                Self::IfBreak { flat, .. } => stack.push(*flat),
                Self::BestFitting(variants) => {
                    if let Some(&first) = variants.first() {
                        stack.push(first);
                    }
                }
                Self::Verbatim(s) | Self::VerbatimLine(s) => {
                    if s.contains('\n') || s.contains('\r') {
                        return true;
                    }
                }
                Self::Empty
                | Self::Text(_)
                | Self::SoftLine
                | Self::SoftLineOrSpace
                | Self::LineSuffixBoundary => {}
            }
        }
        false
    }
}

/// Arena-backed builder for constructing [`Doc`] trees without heap fragmentation.
#[derive(Clone, Copy)]
pub struct DocBuilder<'a> {
    arena: &'a Bump,
}

impl<'a> DocBuilder<'a> {
    /// Creates a new [`DocBuilder`] backed by `arena`.
    #[inline]
    pub const fn new(arena: &'a Bump) -> Self {
        Self { arena }
    }

    /// Returns the underlying arena reference.
    #[inline]
    pub const fn arena(self) -> &'a Bump {
        self.arena
    }

    /// Returns [`Doc::Empty`].
    #[inline]
    pub const fn empty(self) -> Doc<'a> {
        Doc::Empty
    }

    /// Wraps a borrowed single-line text slice.
    #[inline]
    pub const fn text(self, s: &'a str) -> Doc<'a> {
        if s.is_empty() {
            Doc::Empty
        } else {
            Doc::Text(s)
        }
    }

    /// Copies a string into the arena and returns [`Doc::Text`].
    #[inline]
    pub fn alloc_text(self, s: &str) -> Doc<'a> {
        if s.is_empty() {
            Doc::Empty
        } else {
            Doc::Text(self.arena.alloc_str(s))
        }
    }

    /// Returns a single ASCII space [`Doc::Text`].
    #[inline]
    pub const fn space(self) -> Doc<'a> {
        Doc::Text(" ")
    }

    /// Returns [`Doc::SoftLine`].
    #[inline]
    pub const fn soft_line(self) -> Doc<'a> {
        Doc::SoftLine
    }

    /// Returns [`Doc::SoftLineOrSpace`].
    #[inline]
    pub const fn soft_line_or_space(self) -> Doc<'a> {
        Doc::SoftLineOrSpace
    }

    /// Returns [`Doc::HardLine`].
    #[inline]
    pub const fn hard_line(self) -> Doc<'a> {
        Doc::HardLine
    }

    /// Returns [`Doc::EmptyLine`].
    #[inline]
    pub const fn empty_line(self) -> Doc<'a> {
        Doc::EmptyLine
    }

    /// Returns [`Doc::ExpandParent`].
    #[inline]
    pub const fn expand_parent(self) -> Doc<'a> {
        Doc::ExpandParent
    }

    /// Returns [`Doc::LineSuffixBoundary`].
    #[inline]
    pub const fn line_suffix_boundary(self) -> Doc<'a> {
        Doc::LineSuffixBoundary
    }

    /// Allocates a [`Doc::Concat`] from an iterator of docs, flattening trivial cases.
    pub fn concat(self, items: impl IntoIterator<Item = Doc<'a>>) -> Doc<'a> {
        let mut buf = bumpalo::collections::Vec::new_in(self.arena);
        for item in items {
            if !item.is_empty() {
                buf.push(item);
            }
        }
        match buf.len() {
            0 => Doc::Empty,
            1 => buf[0],
            _ => Doc::Concat(buf.into_bump_slice()),
        }
    }

    /// Allocates a [`Doc::Concat`] from a slice of docs.
    pub fn concat_slice(self, items: &[Doc<'a>]) -> Doc<'a> {
        self.concat(items.iter().copied())
    }

    /// Joins `items` with `sep` between consecutive non-empty items.
    pub fn join(self, sep: Doc<'a>, items: impl IntoIterator<Item = Doc<'a>>) -> Doc<'a> {
        let mut buf = bumpalo::collections::Vec::new_in(self.arena);
        let mut first = true;
        for item in items {
            if item.is_empty() {
                continue;
            }
            if !first && !sep.is_empty() {
                buf.push(sep);
            }
            buf.push(item);
            first = false;
        }
        match buf.len() {
            0 => Doc::Empty,
            1 => buf[0],
            _ => Doc::Concat(buf.into_bump_slice()),
        }
    }

    /// Wraps `content` in a [`Doc::Group`].
    #[inline]
    pub fn group(self, content: Doc<'a>) -> Doc<'a> {
        if content.is_empty() {
            return Doc::Empty;
        }
        Doc::Group {
            content: self.arena.alloc(content),
            should_expand: false,
        }
    }

    /// Wraps `content` in a [`Doc::Group`] forced into break mode.
    #[inline]
    pub fn group_expanded(self, content: Doc<'a>) -> Doc<'a> {
        if content.is_empty() {
            return Doc::Empty;
        }
        Doc::Group {
            content: self.arena.alloc(content),
            should_expand: true,
        }
    }

    /// Wraps `content` in one block indentation level.
    #[inline]
    pub fn indent(self, content: Doc<'a>) -> Doc<'a> {
        if content.is_empty() {
            return Doc::Empty;
        }
        Doc::Indent(self.arena.alloc(content))
    }

    /// Wraps `content` in one continuation indentation level.
    #[inline]
    pub fn continuation_indent(self, content: Doc<'a>) -> Doc<'a> {
        if content.is_empty() {
            return Doc::Empty;
        }
        Doc::ContinuationIndent(self.arena.alloc(content))
    }

    /// Builds an [`Doc::IfBreak`] conditional node.
    #[inline]
    pub fn if_break(self, broken: Doc<'a>, flat: Doc<'a>) -> Doc<'a> {
        Doc::IfBreak {
            broken: self.arena.alloc(broken),
            flat: self.arena.alloc(flat),
        }
    }

    /// Builds a greedy [`Doc::Fill`] node from alternating `[content, sep, ...]`.
    pub fn fill(self, parts: impl IntoIterator<Item = Doc<'a>>) -> Doc<'a> {
        let mut buf = bumpalo::collections::Vec::new_in(self.arena);
        buf.extend(parts);
        if buf.is_empty() {
            Doc::Empty
        } else {
            Doc::Fill(buf.into_bump_slice())
        }
    }

    /// Builds a [`Doc::BestFitting`] choice node from ordered candidate layouts.
    pub fn best_fitting(self, variants: impl IntoIterator<Item = Doc<'a>>) -> Doc<'a> {
        let mut buf = bumpalo::collections::Vec::new_in(self.arena);
        buf.extend(variants);
        match buf.len() {
            0 => Doc::Empty,
            1 => buf[0],
            _ => Doc::BestFitting(buf.into_bump_slice()),
        }
    }

    /// Defers `content` as a [`Doc::LineSuffix`].
    #[inline]
    pub fn line_suffix(self, content: Doc<'a>) -> Doc<'a> {
        if content.is_empty() {
            return Doc::Empty;
        }
        Doc::LineSuffix(self.arena.alloc(content))
    }

    /// Defers a line-terminating comment (`//` or `///`) as a [`Doc::LineCommentSuffix`].
    #[inline]
    pub fn line_comment_suffix(self, content: Doc<'a>) -> Doc<'a> {
        if content.is_empty() {
            return Doc::Empty;
        }
        Doc::LineCommentSuffix(self.arena.alloc(content))
    }

    /// Wraps a raw verbatim source slice.
    #[inline]
    pub const fn verbatim(self, s: &'a str) -> Doc<'a> {
        if s.is_empty() {
            Doc::Empty
        } else {
            Doc::Verbatim(s)
        }
    }

    /// Wraps a raw verbatim source slice that starts at a source line's indentation.
    #[inline]
    pub const fn verbatim_line(self, s: &'a str) -> Doc<'a> {
        if s.is_empty() {
            Doc::Empty
        } else {
            Doc::VerbatimLine(s)
        }
    }

    /// Wraps a raw Java Text Block literal for value-preserving re-indentation.
    #[inline]
    pub const fn text_block(self, raw: &'a str) -> Doc<'a> {
        Doc::TextBlock(raw)
    }
}

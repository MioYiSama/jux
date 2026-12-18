//! Positioned Red CST facade (`SyntaxNode`, `SyntaxToken`, `SyntaxTrivia`) built lazily
//! over [`GreenNode`] and [`GreenToken`].

use std::{borrow::Cow, fmt};

use jux_base::{Utf8Offset, Utf8Range};
use smol_str::SmolStr;
use triomphe::Arc;

use crate::green::{GreenChild, GreenNode, GreenToken};
use crate::kind::SyntaxKind;

/// A positioned piece of leading or trailing trivia attached to a [`SyntaxToken`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SyntaxTrivia {
    kind: SyntaxKind,
    text: SmolStr,
    range: Utf8Range,
}

impl SyntaxTrivia {
    /// Returns the trivia [`SyntaxKind`].
    #[inline]
    pub const fn kind(&self) -> SyntaxKind {
        self.kind
    }

    /// Returns the raw source text of this trivia piece.
    #[inline]
    pub fn text(&self) -> &str {
        self.text.as_str()
    }

    /// Returns the exact UTF-8 byte range of this trivia piece in the source file.
    #[inline]
    pub const fn range(&self) -> Utf8Range {
        self.range
    }
}

#[derive(Debug)]
struct SyntaxNodeData {
    green: GreenNode,
    parent: Option<(SyntaxNode, usize)>,
    offset: Utf8Offset,
}

/// A positioned composite CST node with parent links and absolute [`Utf8Range`] spans.
///
/// Cloning is O(1) (`triomphe::Arc` reference count increment).
#[derive(Clone)]
pub struct SyntaxNode(Arc<SyntaxNodeData>);

impl SyntaxNode {
    /// Creates a root [`SyntaxNode`] anchored at byte offset `0`.
    #[inline]
    pub fn new_root(green: GreenNode) -> Self {
        Self(Arc::new(SyntaxNodeData {
            green,
            parent: None,
            offset: Utf8Offset::ZERO,
        }))
    }

    #[inline]
    fn new_child(
        green: GreenNode,
        parent: Self,
        index_in_parent: usize,
        offset: Utf8Offset,
    ) -> Self {
        Self(Arc::new(SyntaxNodeData {
            green,
            parent: Some((parent, index_in_parent)),
            offset,
        }))
    }

    /// Returns the [`SyntaxKind`] of this node.
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        self.0.green.kind()
    }

    /// Returns the underlying immutable [`GreenNode`].
    #[inline]
    pub fn green(&self) -> &GreenNode {
        &self.0.green
    }

    /// Returns the full UTF-8 byte range including outer leading and trailing trivia.
    #[inline]
    pub fn full_range(&self) -> Utf8Range {
        let start = self.0.offset;
        let end = Utf8Offset::new(start.as_u32().saturating_add(self.0.green.full_len()));
        Utf8Range::new(start, end)
    }

    /// Returns the trimmed UTF-8 byte range excluding outer leading and trailing trivia.
    ///
    /// For nodes containing only trivia or no tokens, returns an empty range at the
    /// end of leading trivia (within `full_range()`).
    #[inline]
    pub fn text_range(&self) -> Utf8Range {
        let base = self.0.offset.as_u32();
        if !self.0.green.has_non_trivia_text() {
            let at = Utf8Offset::new(base);
            return Utf8Range::empty(at);
        }
        let start = base.saturating_add(self.0.green.leading_trivia_len());
        let full_end = base.saturating_add(self.0.green.full_len());
        let end = full_end
            .saturating_sub(self.0.green.trailing_trivia_len())
            .max(start);
        Utf8Range::new(Utf8Offset::new(start), Utf8Offset::new(end))
    }

    /// Returns the parent node, or `None` if this is the root.
    #[inline]
    pub fn parent(&self) -> Option<Self> {
        self.0.parent.as_ref().map(|(p, _)| p.clone())
    }

    /// Iterates over this node and all its ancestors up to the root.
    pub fn ancestors(&self) -> impl Iterator<Item = Self> {
        std::iter::successors(Some(self.clone()), Self::parent)
    }

    /// Iterates over all direct children (both composite nodes and leaf tokens).
    pub fn children_with_tokens(&self) -> SyntaxElementChildren {
        SyntaxElementChildren {
            parent: self.clone(),
            index: 0,
            offset: self.0.offset,
        }
    }

    /// Iterates over all direct composite child nodes (skipping tokens).
    pub fn children(&self) -> impl Iterator<Item = Self> + use<> {
        self.children_with_tokens()
            .filter_map(SyntaxElement::into_node)
    }

    /// Iterates over all direct leaf tokens (skipping composite child nodes).
    pub fn child_tokens(&self) -> impl Iterator<Item = SyntaxToken> {
        self.children_with_tokens()
            .filter_map(SyntaxElement::into_token)
    }

    /// Depth-first preorder iterator over this node and all descendant composite nodes.
    pub fn descendants(&self) -> impl Iterator<Item = Self> {
        self.descendants_with_tokens()
            .filter_map(SyntaxElement::into_node)
    }

    /// Depth-first preorder iterator over this node and all descendant nodes and tokens.
    pub fn descendants_with_tokens(&self) -> DescendantsWithTokens {
        DescendantsWithTokens {
            stack: vec![SyntaxElement::Node(self.clone())],
        }
    }

    /// Returns the first leaf token in this subtree, if any.
    pub fn first_token(&self) -> Option<SyntaxToken> {
        let mut current = self.clone();
        loop {
            let mut found = None;
            for elem in current.children_with_tokens() {
                match elem {
                    SyntaxElement::Token(tok) => return Some(tok),
                    SyntaxElement::Node(node) => {
                        if node.green().children().is_empty() {
                            continue;
                        }
                        found = Some(node);
                        break;
                    }
                }
            }
            current = found?;
        }
    }

    /// Returns the last non-EOF leaf token in this subtree (or the last token if only EOF).
    pub fn last_token(&self) -> Option<SyntaxToken> {
        self.descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .last()
    }

    /// Appends the full lossless source text of this subtree into `buf`.
    #[inline]
    pub fn write_full_text(&self, buf: &mut String) {
        self.0.green.write_full_text(buf);
    }

    /// Reconstructs the full lossless source text of this subtree (including all trivia).
    #[inline]
    pub fn to_full_string(&self) -> String {
        self.0.green.to_full_string()
    }

    /// Rebuilds the immutable [`GreenNode`] spine from this node up to the root,
    /// replacing `self` with `replacement`.
    ///
    /// Runs in `O(depth)` shallow node allocations, enabling sub-millisecond
    /// block-level incremental reparsing.
    #[must_use]
    pub fn replace_with(&self, replacement: GreenNode) -> GreenNode {
        let mut current_green = replacement;
        let mut cursor = self.clone();
        while let Some((parent, idx)) = cursor.0.parent.clone() {
            current_green = parent
                .green()
                .replace_child(idx, GreenChild::Node(current_green));
            cursor = parent;
        }
        current_green
    }
}

impl PartialEq for SyntaxNode {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0.offset == other.0.offset && self.0.green == other.0.green
    }
}

impl Eq for SyntaxNode {}

impl fmt::Debug for SyntaxNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}@{}", self.kind(), self.full_range())
    }
}

/// A positioned leaf token inside a [`SyntaxNode`].
#[derive(Clone, PartialEq, Eq)]
pub struct SyntaxToken {
    green: GreenToken,
    parent: SyntaxNode,
    offset: Utf8Offset,
}

impl SyntaxToken {
    /// Returns the token [`SyntaxKind`].
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        self.green.kind()
    }

    /// Returns the underlying immutable [`GreenToken`].
    #[inline]
    pub fn green(&self) -> &GreenToken {
        &self.green
    }

    /// Returns the immediate parent [`SyntaxNode`].
    #[inline]
    pub fn parent(&self) -> SyntaxNode {
        self.parent.clone()
    }

    /// Returns the token's own source text (excluding leading and trailing trivia).
    #[inline]
    pub fn text(&self) -> &str {
        self.green.text()
    }

    /// Returns an identifier's logical spelling after Java Unicode escape translation.
    pub fn identifier_text(&self) -> Option<Cow<'_, str>> {
        (self.kind() == SyntaxKind::Ident).then(|| jux_lexer::decode_unicode_escapes(self.text()))
    }

    /// Returns the full UTF-8 byte range including leading and trailing trivia.
    #[inline]
    pub fn full_range(&self) -> Utf8Range {
        let start = self.offset;
        let end = Utf8Offset::new(start.as_u32().saturating_add(self.green.full_len()));
        Utf8Range::new(start, end)
    }

    /// Returns the exact UTF-8 byte range of the token text itself (excluding trivia).
    #[inline]
    pub fn text_range(&self) -> Utf8Range {
        let start = self
            .offset
            .as_u32()
            .saturating_add(self.green.leading_len());
        let end = start.saturating_add(self.green.text_len());
        Utf8Range::new(Utf8Offset::new(start), Utf8Offset::new(end))
    }

    /// Returns all leading trivia pieces with their exact source ranges.
    pub fn leading_trivia(&self) -> Vec<SyntaxTrivia> {
        let mut cursor = self.offset.as_u32();
        self.green
            .leading_trivia()
            .iter()
            .map(|piece| {
                let start = Utf8Offset::new(cursor);
                cursor = cursor.saturating_add(piece.len());
                let end = Utf8Offset::new(cursor);
                SyntaxTrivia {
                    kind: piece.kind(),
                    text: piece.smol_text(),
                    range: Utf8Range::new(start, end),
                }
            })
            .collect()
    }

    /// Returns all trailing trivia pieces with their exact source ranges.
    pub fn trailing_trivia(&self) -> Vec<SyntaxTrivia> {
        let mut cursor = self
            .offset
            .as_u32()
            .saturating_add(self.green.leading_len())
            .saturating_add(self.green.text_len());
        self.green
            .trailing_trivia()
            .iter()
            .map(|piece| {
                let start = Utf8Offset::new(cursor);
                cursor = cursor.saturating_add(piece.len());
                let end = Utf8Offset::new(cursor);
                SyntaxTrivia {
                    kind: piece.kind(),
                    text: piece.smol_text(),
                    range: Utf8Range::new(start, end),
                }
            })
            .collect()
    }

    /// Reconstructs the full lossless source text of this token including trivia.
    #[inline]
    pub fn to_full_string(&self) -> String {
        self.green.to_full_string()
    }
}

impl fmt::Debug for SyntaxToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?}@{} {:?}",
            self.kind(),
            self.text_range(),
            self.text()
        )
    }
}

/// Either a composite [`SyntaxNode`] or a leaf [`SyntaxToken`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxElement {
    /// A composite syntax node.
    Node(SyntaxNode),
    /// A leaf syntax token.
    Token(SyntaxToken),
}

impl SyntaxElement {
    /// Returns the [`SyntaxKind`] of the node or token.
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        match self {
            Self::Node(n) => n.kind(),
            Self::Token(t) => t.kind(),
        }
    }

    /// Returns the full UTF-8 byte range including trivia.
    #[inline]
    pub fn full_range(&self) -> Utf8Range {
        match self {
            Self::Node(n) => n.full_range(),
            Self::Token(t) => t.full_range(),
        }
    }

    /// Returns the trimmed UTF-8 byte range excluding outer trivia.
    #[inline]
    pub fn text_range(&self) -> Utf8Range {
        match self {
            Self::Node(n) => n.text_range(),
            Self::Token(t) => t.text_range(),
        }
    }

    /// Converts this element into a [`SyntaxNode`], returning `None` for tokens.
    #[inline]
    pub fn into_node(self) -> Option<SyntaxNode> {
        match self {
            Self::Node(n) => Some(n),
            Self::Token(_) => None,
        }
    }

    /// Converts this element into a [`SyntaxToken`], returning `None` for nodes.
    #[inline]
    pub fn into_token(self) -> Option<SyntaxToken> {
        match self {
            Self::Node(_) => None,
            Self::Token(t) => Some(t),
        }
    }

    /// Borrows the inner [`SyntaxNode`] if this is a node.
    #[inline]
    pub const fn as_node(&self) -> Option<&SyntaxNode> {
        match self {
            Self::Node(n) => Some(n),
            Self::Token(_) => None,
        }
    }

    /// Borrows the inner [`SyntaxToken`] if this is a token.
    #[inline]
    pub const fn as_token(&self) -> Option<&SyntaxToken> {
        match self {
            Self::Node(_) => None,
            Self::Token(t) => Some(t),
        }
    }
}

/// Iterator over direct [`SyntaxElement`] children of a [`SyntaxNode`].
#[derive(Debug, Clone)]
pub struct SyntaxElementChildren {
    parent: SyntaxNode,
    index: usize,
    offset: Utf8Offset,
}

impl Iterator for SyntaxElementChildren {
    type Item = SyntaxElement;

    fn next(&mut self) -> Option<Self::Item> {
        let child = self.parent.green().children().get(self.index)?;
        let idx = self.index;
        let offset = self.offset;
        self.index += 1;
        self.offset = Utf8Offset::new(self.offset.as_u32().saturating_add(child.full_len()));

        Some(match child {
            GreenChild::Node(green) => SyntaxElement::Node(SyntaxNode::new_child(
                green.clone(),
                self.parent.clone(),
                idx,
                offset,
            )),
            GreenChild::Token(green) => SyntaxElement::Token(SyntaxToken {
                green: green.clone(),
                parent: self.parent.clone(),
                offset,
            }),
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self
            .parent
            .green()
            .children()
            .len()
            .saturating_sub(self.index);
        (rem, Some(rem))
    }
}

impl ExactSizeIterator for SyntaxElementChildren {}

/// Depth-first preorder iterator over all descendant [`SyntaxElement`]s.
#[derive(Debug)]
pub struct DescendantsWithTokens {
    stack: Vec<SyntaxElement>,
}

impl Iterator for DescendantsWithTokens {
    type Item = SyntaxElement;

    fn next(&mut self) -> Option<Self::Item> {
        let elem = self.stack.pop()?;
        if let SyntaxElement::Node(ref node) = elem {
            let children: Vec<_> = node.children_with_tokens().collect();
            self.stack.extend(children.into_iter().rev());
        }
        Some(elem)
    }
}

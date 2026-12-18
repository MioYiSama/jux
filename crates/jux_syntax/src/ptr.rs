//! Database-independent syntax anchors.

use std::marker::PhantomData;

use jux_base::{Utf8Offset, Utf8Range};

use crate::{SyntaxKind, SyntaxNode, ast::AstNode};

/// Identifies a node by kind and its full source range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SyntaxNodePtr {
    kind: SyntaxKind,
    range: Utf8Range,
}

impl SyntaxNodePtr {
    /// Creates an anchor for a node.
    pub fn new(node: &SyntaxNode) -> Self {
        Self {
            kind: node.kind(),
            range: node.full_range(),
        }
    }

    /// Returns the node kind.
    pub const fn kind(self) -> SyntaxKind {
        self.kind
    }

    /// Returns the full source range.
    pub const fn range(self) -> Utf8Range {
        self.range
    }

    /// Resolves this anchor within a tree.
    pub fn to_node(&self, root: &SyntaxNode) -> Option<SyntaxNode> {
        root.descendants()
            .find(|node| node.kind() == self.kind && node.full_range() == self.range)
    }

    /// Adds a base offset to the anchor coordinates.
    ///
    /// # Panics
    /// Panics if the rebased range exceeds the coordinate space.
    #[must_use]
    pub fn rebase(self, base_offset: Utf8Offset) -> Self {
        let start = self
            .range
            .start()
            .checked_add(base_offset)
            .expect("rebased start exceeds UTF-8 coordinate space");
        let end = self
            .range
            .end()
            .checked_add(base_offset)
            .expect("rebased end exceeds UTF-8 coordinate space");
        Self {
            kind: self.kind,
            range: Utf8Range::new(start, end),
        }
    }
}

/// Typed, database-independent syntax anchor.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct AstPtr<N: AstNode> {
    raw: SyntaxNodePtr,
    marker: PhantomData<fn() -> N>,
}

impl<N: AstNode> Copy for AstPtr<N> {}
impl<N: AstNode> Clone for AstPtr<N> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<N: AstNode> AstPtr<N> {
    /// Creates an anchor to a typed node.
    pub fn new(node: &N) -> Self {
        Self {
            raw: SyntaxNodePtr::new(node.syntax()),
            marker: PhantomData,
        }
    }
    /// Returns the untyped anchor.
    pub const fn syntax_node_ptr(self) -> SyntaxNodePtr {
        self.raw
    }
    /// Resolves this anchor within a tree.
    pub fn to_node(&self, root: &SyntaxNode) -> Option<N> {
        N::cast(self.raw.to_node(root)?)
    }
    /// Adds a base offset to the anchor coordinates.
    ///
    /// # Panics
    /// Panics if the rebased range exceeds the coordinate space.
    #[must_use]
    pub fn rebase(self, base_offset: Utf8Offset) -> Self {
        Self {
            raw: self.raw.rebase(base_offset),
            marker: PhantomData,
        }
    }
}

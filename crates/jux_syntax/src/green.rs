//! Immutable, structurally shared Green CST nodes, tokens, trivia, and bounded [`NodeCache`].
//!
//! Uses `triomphe::Arc` (omitting `Weak` refcounts to save 8 bytes per node/token)
//! and `smol_str::SmolStr` (inline up to 23 bytes, O(1) clone above) with a strictly
//! bounded [`NodeCache`] so long-lived LSP sessions never leak interned strings.

use std::fmt;

use rustc_hash::FxHashMap;
use smol_str::SmolStr;
use triomphe::Arc;

use crate::kind::SyntaxKind;

/// Maximum UTF-8 byte length of a trivia piece eligible for [`NodeCache`] deduplication.
const MAX_CACHED_TRIVIA_BYTES: usize = 64;

/// Maximum UTF-8 byte length of a trivia-free token eligible for [`NodeCache`] deduplication.
const MAX_CACHED_TOKEN_BYTES: usize = 24;

/// Hard upper bound on cached trivia pieces per [`NodeCache`].
const MAX_CACHED_TRIVIA_ENTRIES: usize = 1024;

/// Hard upper bound on cached tokens per [`NodeCache`].
const MAX_CACHED_TOKEN_ENTRIES: usize = 4096;

/// A single piece of lexical trivia (whitespace, newline, or comment) attached
/// as leading or trailing trivia of a [`GreenToken`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GreenTrivia {
    kind: SyntaxKind,
    text: SmolStr,
}

impl GreenTrivia {
    /// Creates a new [`GreenTrivia`] piece.
    #[inline]
    pub fn new(kind: SyntaxKind, text: impl Into<SmolStr>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }

    /// Returns the trivia kind.
    #[inline]
    pub const fn kind(&self) -> SyntaxKind {
        self.kind
    }

    /// Returns the raw source text of this trivia piece.
    #[inline]
    pub fn text(&self) -> &str {
        self.text.as_str()
    }

    /// Returns the cloned [`SmolStr`] text (O(1)).
    #[inline]
    pub fn smol_text(&self) -> SmolStr {
        self.text.clone()
    }

    /// Returns the UTF-8 byte length of this trivia piece.
    #[inline]
    pub fn len(&self) -> u32 {
        u32::try_from(self.text.len()).unwrap_or(u32::MAX)
    }

    /// Returns `true` if this trivia piece is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct GreenTokenData {
    kind: SyntaxKind,
    text: SmolStr,
    leading_trivia: Box<[GreenTrivia]>,
    trailing_trivia: Box<[GreenTrivia]>,
    leading_len: u32,
    text_len: u32,
    trailing_len: u32,
}

/// An immutable, position-independent CST leaf token carrying its Roslyn-style
/// leading and trailing trivia.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct GreenToken(Arc<GreenTokenData>);

impl GreenToken {
    /// Creates a [`GreenToken`] with explicit leading and trailing trivia.
    pub fn with_trivia(
        kind: SyntaxKind,
        text: impl Into<SmolStr>,
        leading_trivia: Vec<GreenTrivia>,
        trailing_trivia: Vec<GreenTrivia>,
    ) -> Self {
        let text = text.into();
        let leading_len: u32 = leading_trivia.iter().map(GreenTrivia::len).sum();
        let text_len = u32::try_from(text.len()).unwrap_or(u32::MAX);
        let trailing_len: u32 = trailing_trivia.iter().map(GreenTrivia::len).sum();
        Self(Arc::new(GreenTokenData {
            kind,
            text,
            leading_trivia: leading_trivia.into_boxed_slice(),
            trailing_trivia: trailing_trivia.into_boxed_slice(),
            leading_len,
            text_len,
            trailing_len,
        }))
    }

    /// Creates a trivia-free [`GreenToken`].
    #[inline]
    pub fn new(kind: SyntaxKind, text: impl Into<SmolStr>) -> Self {
        Self::with_trivia(kind, text, Vec::new(), Vec::new())
    }

    /// Returns the token kind.
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        self.0.kind
    }

    /// Returns the token's own text (excluding leading and trailing trivia).
    #[inline]
    pub fn text(&self) -> &str {
        self.0.text.as_str()
    }

    /// Returns the leading trivia pieces attached before this token.
    #[inline]
    pub fn leading_trivia(&self) -> &[GreenTrivia] {
        &self.0.leading_trivia
    }

    /// Returns the trailing trivia pieces attached after this token.
    #[inline]
    pub fn trailing_trivia(&self) -> &[GreenTrivia] {
        &self.0.trailing_trivia
    }

    /// Byte length of all leading trivia.
    #[inline]
    pub fn leading_len(&self) -> u32 {
        self.0.leading_len
    }

    /// Byte length of the token text itself (excluding trivia).
    #[inline]
    pub fn text_len(&self) -> u32 {
        self.0.text_len
    }

    /// Byte length of all trailing trivia.
    #[inline]
    pub fn trailing_len(&self) -> u32 {
        self.0.trailing_len
    }

    /// Total UTF-8 byte length including leading trivia, token text, and trailing trivia.
    #[inline]
    pub fn full_len(&self) -> u32 {
        self.0.leading_len + self.0.text_len + self.0.trailing_len
    }

    /// Appends the full lossless source text (leading trivia + text + trailing trivia) into `buf`.
    pub fn write_full_text(&self, buf: &mut String) {
        for trivia in &self.0.leading_trivia {
            buf.push_str(trivia.text());
        }
        buf.push_str(self.text());
        for trivia in &self.0.trailing_trivia {
            buf.push_str(trivia.text());
        }
    }

    /// Reconstructs the full lossless source text of this token including trivia.
    pub fn to_full_string(&self) -> String {
        let mut out = String::with_capacity(self.full_len() as usize);
        self.write_full_text(&mut out);
        out
    }

    /// Returns `true` if two `GreenToken` handles point to the exact same allocation.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for GreenToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GreenToken")
            .field("kind", &self.kind())
            .field("text", &self.text())
            .field("leading_len", &self.leading_len())
            .field("trailing_len", &self.trailing_len())
            .finish()
    }
}

/// A child of a [`GreenNode`]: either a nested [`GreenNode`] or a leaf [`GreenToken`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GreenChild {
    /// Composite child node.
    Node(GreenNode),
    /// Leaf token.
    Token(GreenToken),
}

impl GreenChild {
    /// Returns the syntax kind of this child.
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        match self {
            Self::Node(n) => n.kind(),
            Self::Token(t) => t.kind(),
        }
    }

    /// Returns the total byte length of this child including trivia.
    #[inline]
    pub fn full_len(&self) -> u32 {
        match self {
            Self::Node(n) => n.full_len(),
            Self::Token(t) => t.full_len(),
        }
    }

    /// Returns `true` if this child contains any non-trivia, non-EOF token text.
    #[inline]
    fn has_non_trivia_text(&self) -> bool {
        match self {
            Self::Node(n) => n.0.has_non_trivia_text,
            Self::Token(t) => t.text_len() > 0 && t.kind() != SyntaxKind::Eof,
        }
    }

    #[inline]
    fn leading_trivia_len(&self) -> u32 {
        match self {
            Self::Node(n) => n.leading_trivia_len(),
            Self::Token(t) => t.leading_len(),
        }
    }

    #[inline]
    fn trailing_trivia_len(&self) -> u32 {
        match self {
            Self::Node(n) => n.trailing_trivia_len(),
            Self::Token(t) => {
                if t.kind() == SyntaxKind::Eof {
                    t.full_len()
                } else {
                    t.trailing_len()
                }
            }
        }
    }

    /// Writes the full lossless text of this child into `buf`.
    pub fn write_full_text(&self, buf: &mut String) {
        match self {
            Self::Node(n) => n.write_full_text(buf),
            Self::Token(t) => t.write_full_text(buf),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct GreenNodeData {
    kind: SyntaxKind,
    full_len: u32,
    leading_trivia_len: u32,
    trailing_trivia_len: u32,
    has_non_trivia_text: bool,
    has_lazy_block: bool,
    children: Box<[GreenChild]>,
}

/// An immutable, position-independent composite CST node.
///
/// Stores only relative byte lengths and structural children—never parent
/// pointers or absolute file offsets—enabling O(1) structural sharing and
/// incremental block reparse.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct GreenNode(Arc<GreenNodeData>);

impl GreenNode {
    /// Builds a new [`GreenNode`] from its kind and children.
    pub fn new(kind: SyntaxKind, children: Vec<GreenChild>) -> Self {
        let full_len: u32 = children.iter().map(GreenChild::full_len).sum();

        let mut has_non_trivia_text = false;
        let mut leading_trivia_len = 0u32;
        for child in &children {
            if child.has_non_trivia_text() {
                leading_trivia_len += child.leading_trivia_len();
                has_non_trivia_text = true;
                break;
            }
            leading_trivia_len += child.full_len();
        }

        let mut trailing_trivia_len = 0u32;
        if has_non_trivia_text {
            for child in children.iter().rev() {
                if child.has_non_trivia_text() {
                    trailing_trivia_len += child.trailing_trivia_len();
                    break;
                }
                trailing_trivia_len += child.full_len();
            }
        }

        Self(Arc::new(GreenNodeData {
            kind,
            full_len,
            leading_trivia_len,
            trailing_trivia_len,
            has_non_trivia_text,
            has_lazy_block: kind == SyntaxKind::LazyBlock
                || children
                    .iter()
                    .any(|child| matches!(child, GreenChild::Node(node) if node.has_lazy_block())),
            children: children.into_boxed_slice(),
        }))
    }

    /// Returns the node's [`SyntaxKind`].
    #[inline]
    pub fn kind(&self) -> SyntaxKind {
        self.0.kind
    }

    /// Returns the total UTF-8 byte length of this subtree including all trivia.
    #[inline]
    pub fn full_len(&self) -> u32 {
        self.0.full_len
    }

    /// Returns the leading trivia byte length before the first non-trivia token
    /// in this subtree.
    #[inline]
    pub fn leading_trivia_len(&self) -> u32 {
        self.0.leading_trivia_len
    }

    /// Returns the trailing trivia byte length after the last non-trivia token
    /// in this subtree.
    #[inline]
    pub fn trailing_trivia_len(&self) -> u32 {
        self.0.trailing_trivia_len
    }

    /// Returns `true` if this subtree contains any non-trivia, non-EOF token text.
    #[inline]
    pub fn has_non_trivia_text(&self) -> bool {
        self.0.has_non_trivia_text
    }

    pub(crate) fn has_lazy_block(&self) -> bool {
        self.0.has_lazy_block
    }

    /// Returns the slice of direct children.
    #[inline]
    pub fn children(&self) -> &[GreenChild] {
        &self.0.children
    }

    /// Returns a new [`GreenNode`] identical to `self` except that the child at
    /// `index` is replaced with `new_child`.
    ///
    /// # Panics
    ///
    /// Panics if `index >= self.children().len()`.
    #[must_use]
    pub fn replace_child(&self, index: usize, new_child: GreenChild) -> Self {
        assert!(
            index < self.0.children.len(),
            "child index {index} out of bounds for node {:?} with {} children",
            self.kind(),
            self.0.children.len()
        );
        let mut children = self.0.children.to_vec();
        children[index] = new_child;
        Self::new(self.kind(), children)
    }

    /// Appends the full lossless source text of this subtree into `buf`.
    pub fn write_full_text(&self, buf: &mut String) {
        for child in &self.0.children {
            child.write_full_text(buf);
        }
    }

    /// Reconstructs the full lossless source text of this subtree.
    pub fn to_full_string(&self) -> String {
        let mut out = String::with_capacity(self.full_len() as usize);
        self.write_full_text(&mut out);
        out
    }

    /// Returns `true` if two `GreenNode` handles share the exact same allocation.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for GreenNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GreenNode")
            .field("kind", &self.kind())
            .field("full_len", &self.full_len())
            .field("children", &self.0.children.len())
            .finish()
    }
}

/// Bounded, per-parse / reusable cache that deduplicates frequent short trivia
/// pieces and trivia-free tokens (keywords, punctuation, short identifiers).
///
/// Strictly bounded in both entry length and entry count so long-lived LSP
/// sessions never suffer unbounded interner growth from ephemeral edits, large
/// string literals, text blocks, or comments.
#[derive(Debug, Default)]
pub struct NodeCache {
    trivia: FxHashMap<(SyntaxKind, SmolStr), GreenTrivia>,
    bare_tokens: FxHashMap<(SyntaxKind, SmolStr), GreenToken>,
}

impl NodeCache {
    /// Creates an empty bounded [`NodeCache`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a deduplicated [`GreenTrivia`] when eligible, or allocates a fresh one.
    pub fn trivia(&mut self, kind: SyntaxKind, text: &str) -> GreenTrivia {
        if text.len() <= MAX_CACHED_TRIVIA_BYTES {
            let key = (kind, SmolStr::new(text));
            if let Some(cached) = self.trivia.get(&key) {
                return cached.clone();
            }
            let piece = GreenTrivia::new(kind, key.1.clone());
            if self.trivia.len() < MAX_CACHED_TRIVIA_ENTRIES {
                self.trivia.insert(key, piece.clone());
            }
            return piece;
        }
        GreenTrivia::new(kind, text)
    }

    /// Returns a [`GreenToken`], deduplicating trivia-free short tokens within cache bounds.
    pub fn token(
        &mut self,
        kind: SyntaxKind,
        text: &str,
        leading: Vec<GreenTrivia>,
        trailing: Vec<GreenTrivia>,
    ) -> GreenToken {
        if leading.is_empty() && trailing.is_empty() && text.len() <= MAX_CACHED_TOKEN_BYTES {
            let key = (kind, SmolStr::new(text));
            if let Some(cached) = self.bare_tokens.get(&key) {
                return cached.clone();
            }
            let tok = GreenToken::new(kind, key.1.clone());
            if self.bare_tokens.len() < MAX_CACHED_TOKEN_ENTRIES {
                self.bare_tokens.insert(key, tok.clone());
            }
            return tok;
        }
        GreenToken::with_trivia(kind, text, leading, trailing)
    }

    /// Returns the number of cached trivia pieces.
    #[inline]
    pub fn trivia_len(&self) -> usize {
        self.trivia.len()
    }

    /// Returns the number of cached bare tokens.
    #[inline]
    pub fn token_len(&self) -> usize {
        self.bare_tokens.len()
    }
}

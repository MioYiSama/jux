//! Strongly typed text coordinate primitives.

use std::fmt;
use std::ops::Range;

use thiserror::Error;

/// Error returned when a `usize` offset exceeds `u32::MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("text offset {value} exceeds u32::MAX")]
pub struct TextOffsetOverflowError {
    /// The overflowing offset value.
    pub value: usize,
}

/// Error returned when constructing a text range with `start > end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid range: start ({start}) is greater than end ({end})")]
pub struct InvalidRangeError {
    /// Raw start offset.
    pub start: u32,
    /// Raw end offset.
    pub end: u32,
}

/// A 0-based UTF-8 byte offset into source text.
///
/// This is the canonical internal coordinate unit across `jux`'s lexer, syntax
/// tree, formatter, linter, and semantic engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(transparent)]
pub struct Utf8Offset(u32);

impl Utf8Offset {
    /// Offset `0` at the beginning of a source document.
    pub const ZERO: Self = Self(0);

    /// Creates a `Utf8Offset` from a raw `u32` byte offset.
    #[inline]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Creates a `Utf8Offset` from a `usize`, failing if it exceeds `u32::MAX`.
    ///
    /// # Errors
    ///
    /// Returns [`TextOffsetOverflowError`] if `value > u32::MAX as usize`.
    #[inline]
    pub fn try_from_usize(value: usize) -> Result<Self, TextOffsetOverflowError> {
        u32::try_from(value)
            .map(Self)
            .map_err(|_| TextOffsetOverflowError { value })
    }

    /// Returns the raw `u32` byte offset.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Returns the byte offset as a `usize`.
    #[inline]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Checked addition with another `Utf8Offset` delta.
    #[inline]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Checked subtraction of another `Utf8Offset`.
    #[inline]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
}

impl From<u32> for Utf8Offset {
    #[inline]
    fn from(value: u32) -> Self {
        Self(value)
    }
}

impl From<Utf8Offset> for u32 {
    #[inline]
    fn from(value: Utf8Offset) -> Self {
        value.0
    }
}

impl From<Utf8Offset> for usize {
    #[inline]
    fn from(value: Utf8Offset) -> Self {
        value.as_usize()
    }
}

impl TryFrom<usize> for Utf8Offset {
    type Error = TextOffsetOverflowError;

    #[inline]
    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Self::try_from_usize(value)
    }
}

impl fmt::Display for Utf8Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A half-open `[start, end)` range of UTF-8 byte offsets with `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Utf8Range {
    start: Utf8Offset,
    end: Utf8Offset,
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
#[serde(rename = "Utf8Range")]
struct Utf8RangeWire {
    start: Utf8Offset,
    end: Utf8Offset,
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Utf8Range {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Utf8RangeWire::deserialize(deserializer)?;
        Self::try_new(raw.start, raw.end).map_err(serde::de::Error::custom)
    }
}

impl Utf8Range {
    /// Creates a new `Utf8Range`, panicking if `start > end`.
    ///
    /// Prefer [`Self::try_new`] when offsets come from untrusted input.
    ///
    /// # Panics
    ///
    /// Panics if `start > end`.
    #[inline]
    pub fn new(start: Utf8Offset, end: Utf8Offset) -> Self {
        assert!(
            start <= end,
            "invalid Utf8Range: start ({start}) > end ({end})"
        );
        Self { start, end }
    }

    /// Creates a new `Utf8Range`, returning an error if `start > end`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidRangeError`] if `start > end`.
    #[inline]
    pub const fn try_new(start: Utf8Offset, end: Utf8Offset) -> Result<Self, InvalidRangeError> {
        if start.as_u32() > end.as_u32() {
            return Err(InvalidRangeError {
                start: start.as_u32(),
                end: end.as_u32(),
            });
        }
        Ok(Self { start, end })
    }

    /// Creates an empty range `[at, at)`.
    #[inline]
    pub const fn empty(at: Utf8Offset) -> Self {
        Self { start: at, end: at }
    }

    /// Returns the inclusive start offset.
    #[inline]
    pub const fn start(self) -> Utf8Offset {
        self.start
    }

    /// Returns the exclusive end offset.
    #[inline]
    pub const fn end(self) -> Utf8Offset {
        self.end
    }

    /// Returns the byte length of this range.
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.as_u32() - self.start.as_u32()
    }

    /// Returns `true` if `start == end`.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start.as_u32() == self.end.as_u32()
    }

    /// Returns `true` if `start <= offset && offset < end`.
    #[inline]
    pub const fn contains(self, offset: Utf8Offset) -> bool {
        self.start.as_u32() <= offset.as_u32() && offset.as_u32() < self.end.as_u32()
    }

    /// Returns `true` if `start <= offset && offset <= end`.
    #[inline]
    pub const fn contains_inclusive(self, offset: Utf8Offset) -> bool {
        self.start.as_u32() <= offset.as_u32() && offset.as_u32() <= self.end.as_u32()
    }

    /// Returns `true` if `other` is completely contained within `self`.
    #[inline]
    pub const fn contains_range(self, other: Self) -> bool {
        self.start.as_u32() <= other.start.as_u32() && other.end.as_u32() <= self.end.as_u32()
    }

    /// Returns the intersection of two ranges, or `None` if they do not overlap.
    #[inline]
    pub const fn intersect(self, other: Self) -> Option<Self> {
        let start = if self.start.as_u32() > other.start.as_u32() {
            self.start
        } else {
            other.start
        };
        let end = if self.end.as_u32() < other.end.as_u32() {
            self.end
        } else {
            other.end
        };
        if start.as_u32() <= end.as_u32() {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// Returns the smallest range that covers both `self` and `other`.
    #[inline]
    #[must_use]
    pub const fn cover(self, other: Self) -> Self {
        let start = if self.start.as_u32() < other.start.as_u32() {
            self.start
        } else {
            other.start
        };
        let end = if self.end.as_u32() > other.end.as_u32() {
            self.end
        } else {
            other.end
        };
        Self { start, end }
    }

    /// Converts this range into a standard `Range<usize>`.
    #[inline]
    pub const fn to_usize_range(self) -> Range<usize> {
        self.start.as_usize()..self.end.as_usize()
    }

    /// Safely slices `text` using this range, returning `None` if out of bounds
    /// or not aligned to UTF-8 character boundaries.
    #[inline]
    pub fn slice(self, text: &str) -> Option<&str> {
        text.get(self.to_usize_range())
    }
}

impl From<Utf8Range> for Range<usize> {
    #[inline]
    fn from(value: Utf8Range) -> Self {
        value.to_usize_range()
    }
}

impl fmt::Display for Utf8Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// A 0-based UTF-16 code unit offset into source text.
///
/// Used at the `jux-javacd` boundary for Java `CharSequence` /
/// `javax.tools.Diagnostic` positions before converting into [`Utf8Offset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(transparent)]
pub struct Utf16Offset(u32);

impl Utf16Offset {
    /// Offset `0` at the beginning of a source document.
    pub const ZERO: Self = Self(0);

    /// Creates a `Utf16Offset` from a raw `u32` code-unit offset.
    #[inline]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Creates a `Utf16Offset` from a `usize`, failing if it exceeds `u32::MAX`.
    ///
    /// # Errors
    ///
    /// Returns [`TextOffsetOverflowError`] if `value > u32::MAX as usize`.
    #[inline]
    pub fn try_from_usize(value: usize) -> Result<Self, TextOffsetOverflowError> {
        u32::try_from(value)
            .map(Self)
            .map_err(|_| TextOffsetOverflowError { value })
    }

    /// Returns the raw `u32` code-unit offset.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Returns the code-unit offset as a `usize`.
    #[inline]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Checked addition with another `Utf16Offset` delta.
    #[inline]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Checked subtraction of another `Utf16Offset`.
    #[inline]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
}

impl From<u32> for Utf16Offset {
    #[inline]
    fn from(value: u32) -> Self {
        Self(value)
    }
}

impl From<Utf16Offset> for u32 {
    #[inline]
    fn from(value: Utf16Offset) -> Self {
        value.0
    }
}

impl TryFrom<usize> for Utf16Offset {
    type Error = TextOffsetOverflowError;

    #[inline]
    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Self::try_from_usize(value)
    }
}

impl fmt::Display for Utf16Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A half-open `[start, end)` range of UTF-16 code unit offsets with `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Utf16Range {
    start: Utf16Offset,
    end: Utf16Offset,
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
#[serde(rename = "Utf16Range")]
struct Utf16RangeWire {
    start: Utf16Offset,
    end: Utf16Offset,
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Utf16Range {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Utf16RangeWire::deserialize(deserializer)?;
        Self::try_new(raw.start, raw.end).map_err(serde::de::Error::custom)
    }
}

impl Utf16Range {
    /// Creates a new `Utf16Range`, panicking if `start > end`.
    ///
    /// # Panics
    ///
    /// Panics if `start > end`.
    #[inline]
    pub fn new(start: Utf16Offset, end: Utf16Offset) -> Self {
        assert!(
            start <= end,
            "invalid Utf16Range: start ({start}) > end ({end})"
        );
        Self { start, end }
    }

    /// Creates a new `Utf16Range`, returning an error if `start > end`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidRangeError`] if `start > end`.
    #[inline]
    pub const fn try_new(start: Utf16Offset, end: Utf16Offset) -> Result<Self, InvalidRangeError> {
        if start.as_u32() > end.as_u32() {
            return Err(InvalidRangeError {
                start: start.as_u32(),
                end: end.as_u32(),
            });
        }
        Ok(Self { start, end })
    }

    /// Creates an empty range `[at, at)`.
    #[inline]
    pub const fn empty(at: Utf16Offset) -> Self {
        Self { start: at, end: at }
    }

    /// Returns the inclusive start offset.
    #[inline]
    pub const fn start(self) -> Utf16Offset {
        self.start
    }

    /// Returns the exclusive end offset.
    #[inline]
    pub const fn end(self) -> Utf16Offset {
        self.end
    }

    /// Returns the length in UTF-16 code units.
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.as_u32() - self.start.as_u32()
    }

    /// Returns `true` if `start == end`.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start.as_u32() == self.end.as_u32()
    }
}

impl fmt::Display for Utf16Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// A 0-based line and UTF-8 byte column pair within a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LineCol {
    /// 0-based line index.
    pub line: u32,
    /// 0-based UTF-8 byte column within `line`.
    pub col: u32,
}

impl LineCol {
    /// Creates a new `LineCol`.
    #[inline]
    pub const fn new(line: u32, col: u32) -> Self {
        Self { line, col }
    }
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line + 1, self.col + 1)
    }
}

/// A 0-based LSP position using UTF-16 code units for the column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LspPosition {
    /// 0-based line index.
    pub line: u32,
    /// 0-based UTF-16 code-unit column within `line`.
    pub utf16_col: u32,
}

impl LspPosition {
    /// Creates a new `LspPosition`.
    #[inline]
    pub const fn new(line: u32, utf16_col: u32) -> Self {
        Self { line, utf16_col }
    }
}

impl fmt::Display for LspPosition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line + 1, self.utf16_col + 1)
    }
}

/// A 0-based terminal display column width computed via Unicode East Asian Width.
///
/// Used exclusively during TTY diagnostic rendering and never written back to
/// source coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(transparent)]
pub struct DisplayCol(u32);

impl DisplayCol {
    /// Column `0` at the start of a rendered line.
    pub const ZERO: Self = Self(0);

    /// Creates a `DisplayCol` from a raw column count.
    #[inline]
    pub const fn new(col: u32) -> Self {
        Self(col)
    }

    /// Returns the raw 0-based column width.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Returns the 0-based column width as a `usize`.
    #[inline]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Returns the 1-based column number for human-readable display.
    #[inline]
    pub const fn one_based(self) -> u32 {
        self.0.saturating_add(1)
    }
}

impl fmt::Display for DisplayCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.one_based())
    }
}

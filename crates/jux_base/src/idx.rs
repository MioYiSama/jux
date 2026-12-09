//! Compact typed indices, contiguous arenas, and file identifiers.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::iter::FusedIterator;
use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

use thiserror::Error;

use crate::text::InvalidRangeError;

/// Error returned when converting a `usize` index exceeding `u32::MAX` into a
/// compact 32-bit index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("index {value} exceeds u32::MAX")]
pub struct IdxOverflowError {
    /// The overflowing index value.
    pub value: usize,
}

/// A compact, strongly typed 32-bit arena index.
///
/// `Idx<T>` uses a `PhantomData<fn() -> T>` marker so that it is always
/// `Copy`, `Eq`, `Ord`, `Hash`, `Send`, `Sync`, and `Unpin` regardless of the
/// traits implemented by `T`.
#[repr(transparent)]
pub struct Idx<T> {
    raw: u32,
    _marker: PhantomData<fn() -> T>,
}

impl<T> Idx<T> {
    /// Creates an `Idx<T>` from a raw `u32`.
    #[inline]
    pub const fn from_raw(raw: u32) -> Self {
        Self {
            raw,
            _marker: PhantomData,
        }
    }

    /// Creates an `Idx<T>` from a `usize`, failing if it exceeds `u32::MAX`.
    ///
    /// # Errors
    ///
    /// Returns [`IdxOverflowError`] if `value > u32::MAX as usize`.
    #[inline]
    pub fn try_from_usize(value: usize) -> Result<Self, IdxOverflowError> {
        u32::try_from(value)
            .map(Self::from_raw)
            .map_err(|_| IdxOverflowError { value })
    }

    /// Returns the underlying raw `u32`.
    #[inline]
    pub const fn into_raw(self) -> u32 {
        self.raw
    }

    /// Returns the index as a `usize` for slice indexing.
    #[inline]
    pub const fn as_usize(self) -> usize {
        self.raw as usize
    }
}

impl<T> Clone for Idx<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Idx<T> {}

impl<T> PartialEq for Idx<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl<T> Eq for Idx<T> {}

impl<T> PartialOrd for Idx<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Idx<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.raw.cmp(&other.raw)
    }
}

impl<T> Hash for Idx<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl<T> fmt::Debug for Idx<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Idx({})", self.raw)
    }
}

impl<T> fmt::Display for Idx<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.raw)
    }
}

impl<T> TryFrom<usize> for Idx<T> {
    type Error = IdxOverflowError;

    #[inline]
    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Self::try_from_usize(value)
    }
}

#[cfg(feature = "serde")]
impl<T> serde::Serialize for Idx<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.raw.serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, T> serde::Deserialize<'de> for Idx<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        u32::deserialize(deserializer).map(Self::from_raw)
    }
}

/// An opaque, compact identifier for a source file within a workspace or VFS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(transparent)]
pub struct FileId(u32);

impl FileId {
    /// Creates a `FileId` from a raw `u32`.
    #[inline]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying raw `u32`.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Returns the identifier as a `usize`.
    #[inline]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "file#{}", self.0)
    }
}

/// A compact 8-byte half-open `[start, end)` range of [`Idx<T>`] handles into
/// an [`Arena<T>`].
///
/// Storing an `IdxRange<T>` inside immutable IR nodes (such as `DeclShape`,
/// `BodyHir`, or `Type`) avoids per-node heap allocations while staying 8 bytes
/// wide instead of `Vec<T>`'s 24 bytes.
pub struct IdxRange<T> {
    start: Idx<T>,
    end: Idx<T>,
}

impl<T> IdxRange<T> {
    /// Creates a new `IdxRange<T>`, panicking if `start > end`.
    ///
    /// Prefer [`Self::try_new`] when indices come from untrusted input.
    ///
    /// # Panics
    ///
    /// Panics if `start > end`.
    #[inline]
    pub fn new(start: Idx<T>, end: Idx<T>) -> Self {
        assert!(
            start <= end,
            "invalid IdxRange: start ({start}) > end ({end})"
        );
        Self { start, end }
    }

    /// Creates a new `IdxRange<T>`, returning an error if `start > end`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidRangeError`] if `start > end`.
    #[inline]
    pub const fn try_new(start: Idx<T>, end: Idx<T>) -> Result<Self, InvalidRangeError> {
        if start.into_raw() > end.into_raw() {
            return Err(InvalidRangeError {
                start: start.into_raw(),
                end: end.into_raw(),
            });
        }
        Ok(Self { start, end })
    }

    /// Creates an empty range `[at, at)`.
    #[inline]
    pub const fn empty(at: Idx<T>) -> Self {
        Self { start: at, end: at }
    }

    /// Returns the inclusive start index.
    #[inline]
    pub const fn start(self) -> Idx<T> {
        self.start
    }

    /// Returns the exclusive end index.
    #[inline]
    pub const fn end(self) -> Idx<T> {
        self.end
    }

    /// Returns the number of elements covered by this range.
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.into_raw() - self.start.into_raw()
    }

    /// Returns `true` if `start == end`.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start.into_raw() == self.end.into_raw()
    }

    /// Returns `true` if `start <= idx && idx < end`.
    #[inline]
    pub const fn contains(self, idx: Idx<T>) -> bool {
        self.start.into_raw() <= idx.into_raw() && idx.into_raw() < self.end.into_raw()
    }

    /// Returns an iterator over every [`Idx<T>`] in `[start, end)`.
    #[inline]
    pub const fn iter(self) -> IdxRangeIter<T> {
        IdxRangeIter {
            start: self.start.into_raw(),
            end: self.end.into_raw(),
            _marker: PhantomData,
        }
    }
}

impl<T> Clone for IdxRange<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for IdxRange<T> {}

impl<T> PartialEq for IdxRange<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.start == other.start && self.end == other.end
    }
}

impl<T> Eq for IdxRange<T> {}

impl<T> PartialOrd for IdxRange<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for IdxRange<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.start
            .cmp(&other.start)
            .then_with(|| self.end.cmp(&other.end))
    }
}

impl<T> Hash for IdxRange<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.start.hash(state);
        self.end.hash(state);
    }
}

impl<T> fmt::Debug for IdxRange<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "IdxRange({}..{})",
            self.start.into_raw(),
            self.end.into_raw()
        )
    }
}

impl<T> fmt::Display for IdxRange<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

impl<T> IntoIterator for IdxRange<T> {
    type Item = Idx<T>;
    type IntoIter = IdxRangeIter<T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T> IntoIterator for &IdxRange<T> {
    type Item = Idx<T>;
    type IntoIter = IdxRangeIter<T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(feature = "serde")]
impl<T> serde::Serialize for IdxRange<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        (self.start.into_raw(), self.end.into_raw()).serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, T> serde::Deserialize<'de> for IdxRange<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let (start, end) = <(u32, u32)>::deserialize(deserializer)?;
        Self::try_new(Idx::from_raw(start), Idx::from_raw(end)).map_err(serde::de::Error::custom)
    }
}

/// Iterator over indices in an [`IdxRange<T>`].
pub struct IdxRangeIter<T> {
    start: u32,
    end: u32,
    _marker: PhantomData<fn() -> T>,
}

impl<T> Clone for IdxRangeIter<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            start: self.start,
            end: self.end,
            _marker: PhantomData,
        }
    }
}

impl<T> fmt::Debug for IdxRangeIter<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IdxRangeIter({}..{})", self.start, self.end)
    }
}

impl<T> Iterator for IdxRangeIter<T> {
    type Item = Idx<T>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.start < self.end {
            let idx = Idx::from_raw(self.start);
            self.start += 1;
            Some(idx)
        } else {
            None
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = (self.end - self.start) as usize;
        (len, Some(len))
    }
}

impl<T> DoubleEndedIterator for IdxRangeIter<T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.start < self.end {
            self.end -= 1;
            Some(Idx::from_raw(self.end))
        } else {
            None
        }
    }
}

impl<T> ExactSizeIterator for IdxRangeIter<T> {}

impl<T> FusedIterator for IdxRangeIter<T> {}

/// Contiguous, zero-`unsafe` typed arena indexed by [`Idx<T>`] and [`IdxRange<T>`].
#[derive(Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Arena<T> {
    data: Vec<T>,
}

impl<T> Arena<T> {
    /// Creates an empty `Arena<T>`.
    #[inline]
    pub const fn new() -> Self {
        Self { data: Vec::new() }
    }

    /// Creates an empty `Arena<T>` with preallocated capacity for `capacity` items.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Returns the number of elements stored in the arena.
    #[inline]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Returns `true` if the arena contains no elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Allocates `value` in the arena and returns its [`Idx<T>`], or fails if
    /// the arena has reached `u32::MAX` elements.
    ///
    /// # Errors
    ///
    /// Returns [`IdxOverflowError`] if the resulting index would exceed `u32::MAX`.
    #[inline]
    pub fn try_alloc(&mut self, value: T) -> Result<Idx<T>, IdxOverflowError> {
        let idx = Idx::try_from_usize(self.data.len())?;
        self.data.push(value);
        Ok(idx)
    }

    /// Allocates `value` in the arena and returns its [`Idx<T>`].
    ///
    /// # Panics
    ///
    /// Panics if the arena already contains more than `u32::MAX` elements.
    #[inline]
    pub fn alloc(&mut self, value: T) -> Idx<T> {
        self.try_alloc(value)
            .expect("arena element count exceeds u32::MAX")
    }

    /// Allocates a contiguous sequence of items from `iter` and returns their
    /// [`IdxRange<T>`], rolling back if the end index would exceed `u32::MAX`.
    ///
    /// # Errors
    ///
    /// Returns [`IdxOverflowError`] if the arena length after insertion would
    /// exceed `u32::MAX`.
    pub fn try_alloc_iter<I>(&mut self, iter: I) -> Result<IdxRange<T>, IdxOverflowError>
    where
        I: IntoIterator<Item = T>,
    {
        let orig_len = self.data.len();
        let start = Idx::try_from_usize(orig_len)?;
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        self.data.reserve(lower);
        for item in iter {
            if self.data.len() >= u32::MAX as usize {
                self.data.truncate(orig_len);
                return Err(IdxOverflowError {
                    value: self.data.len().saturating_add(1),
                });
            }
            self.data.push(item);
        }
        let end = match Idx::try_from_usize(self.data.len()) {
            Ok(end) => end,
            Err(err) => {
                self.data.truncate(orig_len);
                return Err(err);
            }
        };
        Ok(IdxRange::new(start, end))
    }

    /// Allocates a contiguous sequence of items from `iter` and returns their
    /// [`IdxRange<T>`].
    ///
    /// # Panics
    ///
    /// Panics if the arena length after insertion exceeds `u32::MAX`.
    pub fn alloc_iter<I>(&mut self, iter: I) -> IdxRange<T>
    where
        I: IntoIterator<Item = T>,
    {
        self.try_alloc_iter(iter)
            .expect("arena element count exceeds u32::MAX")
    }

    /// Returns a shared reference to the element at `idx`, if in bounds.
    #[inline]
    pub fn get(&self, idx: Idx<T>) -> Option<&T> {
        self.data.get(idx.as_usize())
    }

    /// Returns a mutable reference to the element at `idx`, if in bounds.
    #[inline]
    pub fn get_mut(&mut self, idx: Idx<T>) -> Option<&mut T> {
        self.data.get_mut(idx.as_usize())
    }

    /// Returns a shared slice for `range`, if within bounds.
    #[inline]
    pub fn get_range(&self, range: IdxRange<T>) -> Option<&[T]> {
        self.data
            .get(range.start().as_usize()..range.end().as_usize())
    }

    /// Returns a mutable slice for `range`, if within bounds.
    #[inline]
    pub fn get_range_mut(&mut self, range: IdxRange<T>) -> Option<&mut [T]> {
        self.data
            .get_mut(range.start().as_usize()..range.end().as_usize())
    }

    /// Returns all allocated elements as a contiguous slice.
    #[inline]
    pub fn values(&self) -> &[T] {
        &self.data
    }

    /// Iterates over `(Idx<T>, &T)` pairs in allocation order.
    #[inline]
    pub fn iter(&self) -> ArenaIter<'_, T> {
        ArenaIter {
            iter: self.data.iter(),
            front: 0,
            back: self.data.len(),
        }
    }

    /// Shrinks the underlying buffer capacity as much as possible.
    ///
    /// Useful after finishing construction of long-lived immutable arenas
    /// (such as `DeclShape` or `BodyHir`).
    #[inline]
    pub fn shrink_to_fit(&mut self) {
        self.data.shrink_to_fit();
    }
}

impl<T> Default for Arena<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for Arena<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.data.iter()).finish()
    }
}

impl<T> Index<Idx<T>> for Arena<T> {
    type Output = T;

    #[inline]
    fn index(&self, idx: Idx<T>) -> &Self::Output {
        &self.data[idx.as_usize()]
    }
}

impl<T> IndexMut<Idx<T>> for Arena<T> {
    #[inline]
    fn index_mut(&mut self, idx: Idx<T>) -> &mut Self::Output {
        &mut self.data[idx.as_usize()]
    }
}

impl<T> Index<IdxRange<T>> for Arena<T> {
    type Output = [T];

    #[inline]
    fn index(&self, range: IdxRange<T>) -> &Self::Output {
        &self.data[range.start().as_usize()..range.end().as_usize()]
    }
}

impl<T> IndexMut<IdxRange<T>> for Arena<T> {
    #[inline]
    fn index_mut(&mut self, range: IdxRange<T>) -> &mut Self::Output {
        &mut self.data[range.start().as_usize()..range.end().as_usize()]
    }
}

impl<'a, T> IntoIterator for &'a Arena<T> {
    type Item = (Idx<T>, &'a T);
    type IntoIter = ArenaIter<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Iterator over `(Idx<T>, &T)` entries in an [`Arena<T>`].
#[derive(Debug)]
pub struct ArenaIter<'a, T> {
    iter: std::slice::Iter<'a, T>,
    front: usize,
    back: usize,
}

impl<T> Clone for ArenaIter<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            iter: self.iter.clone(),
            front: self.front,
            back: self.back,
        }
    }
}

impl<'a, T> Iterator for ArenaIter<'a, T> {
    type Item = (Idx<T>, &'a T);

    #[inline]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Arena guarantees all allocated indices fit within u32"
    )]
    fn next(&mut self) -> Option<Self::Item> {
        let item = self.iter.next()?;
        let idx = Idx::from_raw(self.front as u32);
        self.front += 1;
        Some((idx, item))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<T> DoubleEndedIterator for ArenaIter<'_, T> {
    #[inline]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Arena guarantees all allocated indices fit within u32"
    )]
    fn next_back(&mut self) -> Option<Self::Item> {
        let item = self.iter.next_back()?;
        self.back -= 1;
        let idx = Idx::from_raw(self.back as u32);
        Some((idx, item))
    }
}

impl<T> ExactSizeIterator for ArenaIter<'_, T> {}

impl<T> FusedIterator for ArenaIter<'_, T> {}

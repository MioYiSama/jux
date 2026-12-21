//! Line index supporting bidirectional UTF-8, UTF-16, LSP, and display-column
//! coordinate conversion.

use thiserror::Error;
use unicode_width::UnicodeWidthStr;

use crate::text::{
    DisplayCol, LineCol, LspPosition, Utf8Offset, Utf8Range, Utf16Offset, Utf16Range,
};

/// Error returned when a source file exceeds `u32::MAX` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("source text length ({len} bytes) exceeds u32::MAX")]
pub struct TextTooLargeError {
    /// Length of the source text in UTF-8 bytes.
    pub len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineEntry {
    utf8_start: Utf8Offset,
    utf8_content_end: Utf8Offset,
    utf16_start: Utf16Offset,
    utf16_content_end: Utf16Offset,
    non_ascii_start: u32,
    non_ascii_end: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NonAsciiChar {
    utf8_col: u32,
    utf16_col: u32,
    utf8_len: u8,
    utf16_len: u8,
}

/// Precomputed line and character-encoding index for a source document.
///
/// Supports JLS §3.4 line terminators (`\n`, `\r\n`, and standalone `\r`) and
/// provides O(log N) bidirectional conversion between:
///
/// - [`Utf8Offset`] (canonical Rust byte offsets),
/// - [`Utf16Offset`] (Java `CharSequence` / `javax.tools.Diagnostic` offsets,
///   including surrogate pairs),
/// - [`LineCol`] (0-based line and UTF-8 byte column),
/// - [`LspPosition`] (0-based line and UTF-16 code-unit column), and
/// - [`DisplayCol`] (terminal Unicode display column width).
///
/// Pure-ASCII lines take a zero-allocation fast path without storing per-character
/// metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIndex {
    text_utf8_len: Utf8Offset,
    text_utf16_len: Utf16Offset,
    lines: Vec<LineEntry>,
    non_ascii_chars: Vec<NonAsciiChar>,
}

impl LineIndex {
    /// Validates that a source text length fits in `u32` bytes without
    /// allocating or reading the text.
    ///
    /// # Errors
    ///
    /// Returns [`TextTooLargeError`] if `len > u32::MAX as usize`.
    pub fn check_len(len: usize) -> Result<(), TextTooLargeError> {
        u32::try_from(len)
            .map(|_| ())
            .map_err(|_| TextTooLargeError { len })
    }

    /// Builds a `LineIndex` for `text`.
    ///
    /// # Panics
    ///
    /// Panics if `text.len()` exceeds `u32::MAX` (4 GiB). Use [`Self::try_new`]
    /// to handle arbitrarily large untrusted inputs fallibly.
    pub fn new(text: &str) -> Self {
        Self::try_new(text).expect("source text exceeds u32::MAX bytes")
    }

    /// Builds a `LineIndex` for `text`, returning an error if `text.len()`
    /// exceeds `u32::MAX`.
    ///
    /// # Errors
    ///
    /// Returns [`TextTooLargeError`] if `text.len() > u32::MAX as usize`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "text length is validated to fit in u32 before indexing"
    )]
    pub fn try_new(text: &str) -> Result<Self, TextTooLargeError> {
        let total_utf8 =
            u32::try_from(text.len()).map_err(|_| TextTooLargeError { len: text.len() })?;

        let mut lines = Vec::with_capacity(1);
        let mut non_ascii_chars = Vec::new();

        let bytes = text.as_bytes();
        let mut pos: usize = 0;
        let mut utf16_pos: u32 = 0;

        loop {
            let line_start = pos;
            let line_utf16_start = utf16_pos;
            let line_non_ascii_start = non_ascii_chars.len() as u32;

            // SIMD scan for the next JLS §3.4 line terminator (`\n` or `\r`).
            let rel_term = memchr::memchr2(b'\n', b'\r', &bytes[pos..]);
            let content_end = match rel_term {
                Some(rel) => pos + rel,
                None => bytes.len(),
            };

            let line_bytes = &bytes[line_start..content_end];
            if line_bytes.is_ascii() {
                // Fast path: pure-ASCII lines have identical UTF-8 and UTF-16 lengths.
                utf16_pos += line_bytes.len() as u32;
            } else {
                // Slow path: only decode characters on lines containing non-ASCII bytes.
                // `line_start` and `content_end` are ASCII terminator or slice boundaries,
                // so they are guaranteed valid UTF-8 character boundaries.
                let line_str = &text[line_start..content_end];
                for (rel_byte, ch) in line_str.char_indices() {
                    let utf8_len = ch.len_utf8() as u8;
                    let utf16_len = ch.len_utf16() as u8;
                    if !ch.is_ascii() {
                        non_ascii_chars.push(NonAsciiChar {
                            utf8_col: rel_byte as u32,
                            utf16_col: utf16_pos - line_utf16_start,
                            utf8_len,
                            utf16_len,
                        });
                    }
                    utf16_pos += u32::from(utf16_len);
                }
            }

            let non_ascii_end = non_ascii_chars.len() as u32;
            lines.push(LineEntry {
                utf8_start: Utf8Offset::new(line_start as u32),
                utf8_content_end: Utf8Offset::new(content_end as u32),
                utf16_start: Utf16Offset::new(line_utf16_start),
                utf16_content_end: Utf16Offset::new(utf16_pos),
                non_ascii_start: line_non_ascii_start,
                non_ascii_end,
            });

            match rel_term {
                None => {
                    pos = content_end;
                    break;
                }
                Some(_) => {
                    if bytes[content_end] == b'\r' && bytes.get(content_end + 1) == Some(&b'\n') {
                        pos = content_end + 2;
                        utf16_pos += 2;
                    } else {
                        pos = content_end + 1;
                        utf16_pos += 1;
                    }
                }
            }
        }

        debug_assert_eq!(pos as u32, total_utf8);

        Ok(Self {
            text_utf8_len: Utf8Offset::new(total_utf8),
            text_utf16_len: Utf16Offset::new(utf16_pos),
            lines,
            non_ascii_chars,
        })
    }

    /// Returns the total length of the indexed document in UTF-8 bytes.
    #[inline]
    pub const fn utf8_len(&self) -> Utf8Offset {
        self.text_utf8_len
    }

    /// Returns the total length of the indexed document in UTF-16 code units.
    #[inline]
    pub const fn utf16_len(&self) -> Utf16Offset {
        self.text_utf16_len
    }

    /// Returns the number of lines in the document (always at least 1).
    #[inline]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Returns the UTF-8 byte range of `line` excluding its trailing line terminator.
    pub fn line_range(&self, line: u32) -> Option<Utf8Range> {
        let entry = self.lines.get(line as usize)?;
        Some(Utf8Range::new(entry.utf8_start, entry.utf8_content_end))
    }

    /// Returns the UTF-8 byte range of `line` including its trailing line terminator.
    pub fn line_range_with_terminator(&self, line: u32) -> Option<Utf8Range> {
        let idx = line as usize;
        let entry = self.lines.get(idx)?;
        let end = self
            .lines
            .get(idx + 1)
            .map_or(self.text_utf8_len, |next| next.utf8_start);
        Some(Utf8Range::new(entry.utf8_start, end))
    }

    /// Converts a UTF-8 byte offset to a 0-based [`LineCol`].
    ///
    /// Returns `None` if `offset` exceeds the document length or does not lie
    /// on a valid UTF-8 character boundary.
    pub fn line_col(&self, offset: Utf8Offset) -> Option<LineCol> {
        let (line_idx, entry) = self.find_line_by_utf8(offset)?;
        let utf8_col = offset.as_u32() - entry.utf8_start.as_u32();
        // Verify character boundary on non-ASCII lines.
        let _ = self.utf8_col_to_utf16_col(entry, utf8_col)?;
        Some(LineCol::new(line_idx, utf8_col))
    }

    /// Converts a 0-based [`LineCol`] back into a [`Utf8Offset`].
    ///
    /// Returns `None` if `line_col` is out of bounds for its line or does not
    /// lie on a valid UTF-8 character boundary.
    pub fn offset_of_line_col(&self, line_col: LineCol) -> Option<Utf8Offset> {
        let idx = line_col.line as usize;
        let entry = *self.lines.get(idx)?;
        let max_col = self.max_valid_utf8_col(idx, entry);
        if line_col.col > max_col {
            return None;
        }
        // Verify character boundary on non-ASCII lines.
        let _ = self.utf8_col_to_utf16_col(entry, line_col.col)?;
        entry.utf8_start.checked_add(Utf8Offset::new(line_col.col))
    }

    /// Converts a document-wide [`Utf8Offset`] to a document-wide [`Utf16Offset`].
    ///
    /// Returns `None` if `offset` is out of bounds or falls inside a multi-byte
    /// UTF-8 character.
    pub fn utf8_to_utf16(&self, offset: Utf8Offset) -> Option<Utf16Offset> {
        let (_line_idx, entry) = self.find_line_by_utf8(offset)?;
        let utf8_col = offset.as_u32() - entry.utf8_start.as_u32();
        let utf16_col = self.utf8_col_to_utf16_col(entry, utf8_col)?;
        entry.utf16_start.checked_add(Utf16Offset::new(utf16_col))
    }

    /// Converts a document-wide [`Utf16Offset`] to a document-wide [`Utf8Offset`].
    ///
    /// Returns `None` if `offset` is out of bounds or points into the middle of
    /// a UTF-16 surrogate pair.
    pub fn utf16_to_utf8(&self, offset: Utf16Offset) -> Option<Utf8Offset> {
        let (_line_idx, entry) = self.find_line_by_utf16(offset)?;
        let utf16_col = offset.as_u32() - entry.utf16_start.as_u32();
        let utf8_col = self.utf16_col_to_utf8_col(entry, utf16_col)?;
        entry.utf8_start.checked_add(Utf8Offset::new(utf8_col))
    }

    /// Converts a [`Utf8Range`] to a [`Utf16Range`].
    pub fn utf8_range_to_utf16(&self, range: Utf8Range) -> Option<Utf16Range> {
        let start = self.utf8_to_utf16(range.start())?;
        let end = self.utf8_to_utf16(range.end())?;
        Utf16Range::try_new(start, end).ok()
    }

    /// Converts a [`Utf16Range`] to a [`Utf8Range`].
    pub fn utf16_range_to_utf8(&self, range: Utf16Range) -> Option<Utf8Range> {
        let start = self.utf16_to_utf8(range.start())?;
        let end = self.utf16_to_utf8(range.end())?;
        Utf8Range::try_new(start, end).ok()
    }

    /// Converts a [`Utf8Offset`] into a 0-based [`LspPosition`] (UTF-16 column).
    ///
    /// Returns `None` if `offset` is out of bounds or falls inside a multi-byte
    /// UTF-8 character.
    pub fn utf8_to_lsp(&self, offset: Utf8Offset) -> Option<LspPosition> {
        let (line_idx, entry) = self.find_line_by_utf8(offset)?;
        let utf8_col = offset.as_u32() - entry.utf8_start.as_u32();
        let utf16_col = self.utf8_col_to_utf16_col(entry, utf8_col)?;
        Some(LspPosition::new(line_idx, utf16_col))
    }

    /// Converts a 0-based [`LspPosition`] (UTF-16 column) into a [`Utf8Offset`].
    ///
    /// Returns `None` if `pos` is out of bounds or points into the middle of a
    /// UTF-16 surrogate pair.
    pub fn lsp_to_utf8(&self, pos: LspPosition) -> Option<Utf8Offset> {
        let idx = pos.line as usize;
        let entry = *self.lines.get(idx)?;
        let max_col = self.max_valid_utf16_col(idx, entry);
        if pos.utf16_col > max_col {
            return None;
        }
        let utf8_col = self.utf16_col_to_utf8_col(entry, pos.utf16_col)?;
        entry.utf8_start.checked_add(Utf8Offset::new(utf8_col))
    }

    /// Computes the terminal [`DisplayCol`] of `offset` on its line using a
    /// default tab width of 4 columns.
    ///
    /// Returns `None` if `offset` is out of bounds for `self` or `text`, or does
    /// not lie on a UTF-8 character boundary.
    pub fn display_col(&self, text: &str, offset: Utf8Offset) -> Option<DisplayCol> {
        self.display_col_with_tab_width(text, offset, 4)
    }

    /// Computes the terminal [`DisplayCol`] of `offset` on its line with an
    /// explicit tab-stop width.
    ///
    /// Returns `None` if `offset` is out of bounds for `self` or `text`, or does
    /// not lie on a UTF-8 character boundary.
    pub fn display_col_with_tab_width(
        &self,
        text: &str,
        offset: Utf8Offset,
        tab_width: u32,
    ) -> Option<DisplayCol> {
        let (_line_idx, entry) = self.find_line_by_utf8(offset)?;
        let prefix = text.get(entry.utf8_start.as_usize()..offset.as_usize())?;
        let mut col: u32 = 0;
        let effective_tab = tab_width.max(1);
        let mut run_start = 0;
        for (byte_idx, ch) in prefix.char_indices().filter(|(_, ch)| ch.is_control()) {
            let width = u32::try_from(prefix[run_start..byte_idx].width()).unwrap_or(u32::MAX);
            col = col.saturating_add(width);
            if ch == '\t' {
                col = col.saturating_add(effective_tab - (col % effective_tab));
            }
            run_start = byte_idx + ch.len_utf8();
        }
        let width = u32::try_from(prefix[run_start..].width()).unwrap_or(u32::MAX);
        col = col.saturating_add(width);
        Some(DisplayCol::new(col))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "line count cannot exceed text length which fits in u32"
    )]
    fn find_line_by_utf8(&self, offset: Utf8Offset) -> Option<(u32, LineEntry)> {
        if offset > self.text_utf8_len {
            return None;
        }
        let next_idx = self.lines.partition_point(|line| line.utf8_start <= offset);
        let idx = next_idx.checked_sub(1)?;
        Some((idx as u32, self.lines[idx]))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "line count cannot exceed text length which fits in u32"
    )]
    fn find_line_by_utf16(&self, offset: Utf16Offset) -> Option<(u32, LineEntry)> {
        if offset > self.text_utf16_len {
            return None;
        }
        let next_idx = self
            .lines
            .partition_point(|line| line.utf16_start <= offset);
        let idx = next_idx.checked_sub(1)?;
        Some((idx as u32, self.lines[idx]))
    }

    fn max_valid_utf8_col(&self, line_idx: usize, entry: LineEntry) -> u32 {
        match self.lines.get(line_idx + 1) {
            Some(next) => (next.utf8_start.as_u32() - entry.utf8_start.as_u32()) - 1,
            None => self.text_utf8_len.as_u32() - entry.utf8_start.as_u32(),
        }
    }

    fn max_valid_utf16_col(&self, line_idx: usize, entry: LineEntry) -> u32 {
        match self.lines.get(line_idx + 1) {
            Some(next) => (next.utf16_start.as_u32() - entry.utf16_start.as_u32()) - 1,
            None => self.text_utf16_len.as_u32() - entry.utf16_start.as_u32(),
        }
    }

    fn non_ascii_slice(&self, entry: LineEntry) -> &[NonAsciiChar] {
        &self.non_ascii_chars[entry.non_ascii_start as usize..entry.non_ascii_end as usize]
    }

    fn utf8_col_to_utf16_col(&self, entry: LineEntry, utf8_col: u32) -> Option<u32> {
        let non_ascii = self.non_ascii_slice(entry);
        if non_ascii.is_empty() {
            return Some(utf8_col);
        }

        let idx = non_ascii.partition_point(|c| c.utf8_col <= utf8_col);
        if idx == 0 {
            return Some(utf8_col);
        }

        let prev = non_ascii[idx - 1];
        if utf8_col == prev.utf8_col {
            return Some(prev.utf16_col);
        }
        let prev_utf8_end = prev.utf8_col + u32::from(prev.utf8_len);
        if utf8_col < prev_utf8_end {
            // Offset lands strictly inside a multi-byte UTF-8 sequence.
            return None;
        }
        let prev_utf16_end = prev.utf16_col + u32::from(prev.utf16_len);
        Some(prev_utf16_end + (utf8_col - prev_utf8_end))
    }

    fn utf16_col_to_utf8_col(&self, entry: LineEntry, utf16_col: u32) -> Option<u32> {
        let non_ascii = self.non_ascii_slice(entry);
        if non_ascii.is_empty() {
            return Some(utf16_col);
        }

        let idx = non_ascii.partition_point(|c| c.utf16_col <= utf16_col);
        if idx == 0 {
            return Some(utf16_col);
        }

        let prev = non_ascii[idx - 1];
        if utf16_col == prev.utf16_col {
            return Some(prev.utf8_col);
        }
        let prev_utf16_end = prev.utf16_col + u32::from(prev.utf16_len);
        if utf16_col < prev_utf16_end {
            // Offset points to the trailing surrogate of a UTF-16 surrogate pair.
            return None;
        }
        let prev_utf8_end = prev.utf8_col + u32::from(prev.utf8_len);
        Some(prev_utf8_end + (utf16_col - prev_utf16_end))
    }
}

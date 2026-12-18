//! JLS §3.3 Unicode escape (`\uXXXX`) fast-path detection and offset-preserving decoding.

use std::borrow::Cow;

use memchr::memchr_iter;

/// Returns `true` if `src` contains a backslash followed by `'u'`, meaning JLS §3.3
/// Unicode escape translation may be required.
///
/// Uses SIMD `memchr` so the 99.9%+ common case (no `\u`) runs at memory bandwidth
/// with zero heap allocation.
#[inline]
pub fn has_unicode_escape_candidate(src: &str) -> bool {
    let bytes = src.as_bytes();
    for pos in memchr_iter(b'\\', bytes) {
        if bytes.get(pos + 1) == Some(&b'u') {
            return true;
        }
    }
    false
}

/// Decoded representation of source text containing JLS §3.3 `\uXXXX` escapes,
/// along with a byte-offset mapping back into the original source string.
#[derive(Debug, Clone)]
pub(crate) struct DecodedSource {
    /// Decoded UTF-8 source fed into the standard byte scanner.
    pub(crate) text: String,
    /// For every character boundary byte index `i` in `text`, `orig_offset[i]`
    /// is the starting byte offset in the original source. Has length
    /// `text.len() + 1` with `orig_offset[text.len()] == original_src.len()`.
    orig_offset: Vec<u32>,
    /// Byte ranges in `decoded.text` that contained malformed `\u` escapes.
    malformed_decoded_positions: Vec<usize>,
}

impl DecodedSource {
    /// Decodes JLS §3.3 Unicode escapes in `src`, building an exact monotonic
    /// byte-offset mapping back to `src`.
    ///
    /// Per JLS §3.3:
    /// - Only an **odd** number of consecutive `\` characters introduces a
    ///   Unicode escape when followed by one or more `'u'` characters and
    ///   four hexadecimal digits.
    /// - Adjacent high/low UTF-16 surrogate escapes (`\uD800..\uDBFF` followed
    ///   by `\uDC00..\uDFFF`) are combined into a single Unicode scalar value.
    /// - Malformed `\u` escapes or lone surrogates never panic: the original
    ///   bytes are preserved and their decoded position is recorded so the
    ///   corresponding token is flagged with `TokenFlags::MALFORMED_UNICODE_ESCAPE`.
    pub(crate) fn decode(src: &str) -> Self {
        let bytes = src.as_bytes();
        let len = bytes.len();
        let mut text = String::with_capacity(len);
        // Reserve one slot per decoded byte plus final sentinel.
        let mut orig_offset = Vec::with_capacity(len + 1);
        let mut malformed_decoded_positions = Vec::new();

        let mut i = 0usize;
        let mut consecutive_backslashes = 0usize;
        let mut last_backslash_from_escape = false;

        while i < len {
            if bytes[i] == b'\\' {
                let eligible =
                    last_backslash_from_escape || consecutive_backslashes.is_multiple_of(2);
                if eligible && bytes.get(i + 1) == Some(&b'u') {
                    // JLS §3.3: eligible Unicode escape sequence: `\` + one or more `u` + 4 hex digits.
                    if let Some((unit, end_pos)) = parse_unicode_escape_unit(bytes, i) {
                        // Check for UTF-16 surrogate pair (`\uD800..\uDBFF` followed by `\uDC00..\uDFFF`).
                        if (0xD800..=0xDBFF).contains(&unit)
                            && let Some((low, pair_end)) = parse_unicode_escape_unit(bytes, end_pos)
                            && (0xDC00..=0xDFFF).contains(&low)
                        {
                            let code_point = 0x10000
                                + ((u32::from(unit) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            if let Some(ch) = char::from_u32(code_point) {
                                push_mapped_char(&mut text, &mut orig_offset, ch, i);
                                i = pair_end;
                                consecutive_backslashes = 0;
                                last_backslash_from_escape = false;
                                continue;
                            }
                        }

                        if let Some(ch) = char::from_u32(u32::from(unit)) {
                            push_mapped_char(&mut text, &mut orig_offset, ch, i);
                            i = end_pos;
                            if ch == '\\' {
                                consecutive_backslashes += 1;
                                last_backslash_from_escape = true;
                            } else {
                                consecutive_backslashes = 0;
                                last_backslash_from_escape = false;
                            }
                            continue;
                        }

                        // Lone UTF-16 surrogate (e.g. `'\uD835'` in Java `char` literals):
                        // valid in JLS §3.3 since Java `char` is a 16-bit UTF-16 code unit.
                        // Emit U+FFFD in the decoded UTF-8 scan buffer so the scanner sees
                        // a valid non-delimiter character while preserving exact original bytes.
                        push_mapped_char(&mut text, &mut orig_offset, '\u{FFFD}', i);
                        i = end_pos;
                        consecutive_backslashes = 0;
                        last_backslash_from_escape = false;
                        continue;
                    }

                    // Malformed `\u...` (fewer than 4 hex digits): preserve literal `\`
                    // and flag as malformed without losing any bytes.
                    malformed_decoded_positions.push(text.len());
                    push_mapped_byte(&mut text, &mut orig_offset, b'\\', i);
                    i += 1;
                    consecutive_backslashes += 1;
                    last_backslash_from_escape = false;
                    continue;
                }

                push_mapped_byte(&mut text, &mut orig_offset, b'\\', i);
                i += 1;
                consecutive_backslashes += 1;
                last_backslash_from_escape = false;
                continue;
            }

            consecutive_backslashes = 0;
            last_backslash_from_escape = false;
            // Fast copy for ASCII byte; full UTF-8 char otherwise.
            if bytes[i] < 0x80 {
                push_mapped_byte(&mut text, &mut orig_offset, bytes[i], i);
                i += 1;
            } else {
                let ch = src[i..].chars().next().expect("valid UTF-8 boundary");
                let ch_len = ch.len_utf8();
                push_mapped_char(&mut text, &mut orig_offset, ch, i);
                i += ch_len;
            }
        }

        // Final sentinel mapping end of decoded text to end of original source.
        orig_offset.push(u32::try_from(len).unwrap_or(u32::MAX));

        Self {
            text,
            orig_offset,
            malformed_decoded_positions,
        }
    }

    /// Maps a decoded byte offset `decoded_pos` (at a char boundary or `text.len()`)
    /// back to the corresponding UTF-8 byte offset in the original source.
    #[inline]
    pub(crate) fn map_offset(&self, decoded_pos: usize) -> u32 {
        self.orig_offset[decoded_pos]
    }

    /// Returns `true` if any malformed `\u` escape occurred inside `[start, end)`
    /// in the decoded text.
    #[inline]
    pub(crate) fn has_malformed_in(&self, start: usize, end: usize) -> bool {
        if self.malformed_decoded_positions.is_empty() {
            return false;
        }
        let idx = self
            .malformed_decoded_positions
            .partition_point(|&p| p < start);
        self.malformed_decoded_positions
            .get(idx)
            .is_some_and(|&p| p < end)
    }
}

/// Decodes JLS §3.3 `\uXXXX` Unicode escapes in `src`.
///
/// Returns `Cow::Borrowed(src)` with zero allocation when `src` contains no `\u`
/// escapes.
pub fn decode_unicode_escapes(src: &str) -> Cow<'_, str> {
    if !has_unicode_escape_candidate(src) {
        return Cow::Borrowed(src);
    }
    Cow::Owned(DecodedSource::decode(src).text)
}

#[inline]
fn parse_unicode_escape_unit(bytes: &[u8], start: usize) -> Option<(u16, usize)> {
    if bytes.get(start) != Some(&b'\\') || bytes.get(start + 1) != Some(&b'u') {
        return None;
    }
    let mut pos = start + 1;
    // JLS §3.3 permits one or more 'u' characters (e.g., `\uuuu0041`).
    while bytes.get(pos) == Some(&b'u') {
        pos += 1;
    }
    if pos + 4 > bytes.len() {
        return None;
    }
    let d0 = hex_digit(bytes[pos])?;
    let d1 = hex_digit(bytes[pos + 1])?;
    let d2 = hex_digit(bytes[pos + 2])?;
    let d3 = hex_digit(bytes[pos + 3])?;
    let value = (u16::from(d0) << 12) | (u16::from(d1) << 8) | (u16::from(d2) << 4) | u16::from(d3);
    Some((value, pos + 4))
}

#[inline]
const fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[inline]
fn push_mapped_byte(text: &mut String, orig_offset: &mut Vec<u32>, b: u8, orig_pos: usize) {
    text.push(char::from(b));
    orig_offset.push(u32::try_from(orig_pos).unwrap_or(u32::MAX));
}

#[inline]
fn push_mapped_char(text: &mut String, orig_offset: &mut Vec<u32>, ch: char, orig_pos: usize) {
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);
    text.push_str(encoded);
    let mapped = u32::try_from(orig_pos).unwrap_or(u32::MAX);
    for _ in 0..encoded.len() {
        orig_offset.push(mapped);
    }
}

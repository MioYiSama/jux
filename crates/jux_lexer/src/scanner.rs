//! Hand-written `[u8; 256]` lookup-table + `memchr` SIMD scanner for Java 8–25.

use jux_base::{Utf8Offset, Utf8Range};
use memchr::{memchr, memchr2, memchr3};

use crate::token_kind::TokenKind;
use crate::unicode_escape::{DecodedSource, has_unicode_escape_candidate};

/// Compact 1-byte bitflags attached to each [`Token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct TokenFlags(u8);

impl TokenFlags {
    /// No special lexical flags set.
    pub const NONE: Self = Self(0);
    /// The token contained one or more JLS §3.3 `\uXXXX` Unicode escapes in the original source.
    pub const HAS_UNICODE_ESCAPE: Self = Self(1 << 0);
    /// A literal or block comment reached line end or EOF without a closing delimiter.
    pub const UNTERMINATED: Self = Self(1 << 1);
    /// The token contained a malformed `\u` escape or lone surrogate escape.
    pub const MALFORMED_UNICODE_ESCAPE: Self = Self(1 << 2);
    /// The token is a syntactically malformed literal.
    pub const MALFORMED_LITERAL: Self = Self(1 << 3);

    /// Combines two flag sets.
    #[inline]
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `true` if all bits in `other` are set.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if no flags are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// A compact, zero-copy lexical token describing its kind, byte length in the
/// original UTF-8 source, and lexical flags.
///
/// Sized to 8 bytes so token streams stay dense in CPU caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token {
    /// Lexical kind of the token.
    pub kind: TokenKind,
    /// Exact UTF-8 byte length in the original source text.
    pub len: u32,
    /// Auxiliary lexical flags (e.g. Unicode escapes, unterminated literal).
    pub flags: TokenFlags,
}

impl Token {
    /// Creates a new [`Token`].
    #[inline]
    pub const fn new(kind: TokenKind, len: u32, flags: TokenFlags) -> Self {
        Self { kind, len, flags }
    }

    /// Returns `true` if this token contained any `\uXXXX` escape in original source.
    #[inline]
    pub const fn has_unicode_escape(self) -> bool {
        self.flags.contains(TokenFlags::HAS_UNICODE_ESCAPE)
    }

    /// Returns `true` if this token is an unterminated literal or block comment.
    #[inline]
    pub const fn is_unterminated(self) -> bool {
        self.flags.contains(TokenFlags::UNTERMINATED)
    }

    /// Returns `true` if this token contained a malformed `\u` escape.
    #[inline]
    pub const fn has_malformed_unicode_escape(self) -> bool {
        self.flags.contains(TokenFlags::MALFORMED_UNICODE_ESCAPE)
    }

    /// Returns `true` if this token is a syntactically malformed literal.
    #[inline]
    pub const fn is_malformed_literal(self) -> bool {
        self.flags.contains(TokenFlags::MALFORMED_LITERAL)
    }
}

/// A token paired with its absolute [`Utf8Range`] in the original source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpannedToken {
    /// The lexical token.
    pub token: Token,
    /// Byte range in the original UTF-8 source.
    pub range: Utf8Range,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    /// Standard Java lexical longest-match (`>>`, `>>>`, `>=`, `>>=`, `>>>=` stay single tokens).
    Standard,
    /// Parser-oriented stream that splits `>>`, `>>>`, `>=`, `>>=`, and `>>>=` into atomic
    /// `Gt` / `Eq` tokens with exact original-source lengths and per-atom escape flags.
    SplitRightAngle,
}

#[inline]
const fn split_right_angle_atoms(kind: TokenKind) -> Option<&'static [TokenKind]> {
    match kind {
        TokenKind::Shr => Some(&[TokenKind::Gt, TokenKind::Gt]),
        TokenKind::Ushr => Some(&[TokenKind::Gt, TokenKind::Gt, TokenKind::Gt]),
        TokenKind::GtEq => Some(&[TokenKind::Gt, TokenKind::Eq]),
        TokenKind::ShrEq => Some(&[TokenKind::Gt, TokenKind::Gt, TokenKind::Eq]),
        TokenKind::UshrEq => Some(&[TokenKind::Gt, TokenKind::Gt, TokenKind::Gt, TokenKind::Eq]),
        _ => None,
    }
}

/// Tokenizes `src` into a lossless sequence of [`Token`]s covering every byte
/// of `src` (`tokens.iter().map(|t| t.len as usize).sum::<usize>() == src.len()`).
///
/// Uses the zero-allocation fast path when `src` contains no `\u` sequences,
/// and seamlessly switches to JLS §3.3 Unicode escape decoding with exact
/// original-source byte mapping when `\u` is present.
pub fn tokenize(src: &str) -> Vec<Token> {
    tokenize_with_mode(src, ScanMode::Standard)
}

/// Tokenizes `src` for `jux_syntax` with the same lossless invariant and lexical
/// rules as [`tokenize`], except right-angle compound operators (`>>`, `>>>`, `>=`,
/// `>>=`, `>>>=`) are emitted as atomic [`TokenKind::Gt`] and [`TokenKind::Eq`]
/// tokens.
///
/// Each emitted atom preserves its exact UTF-8 byte length in `src` (even when
/// spelled with JLS §3.3 Unicode escapes such as `\u003e` or `\uuuu003d`) and
/// carries [`TokenFlags::HAS_UNICODE_ESCAPE`] only when that individual atom was
/// written with an escape sequence.
#[must_use]
pub fn tokenize_for_parser(src: &str) -> Vec<Token> {
    tokenize_with_mode(src, ScanMode::SplitRightAngle)
}

/// Tokenizes `src` and computes the absolute [`Utf8Range`] of every token.
pub fn tokenize_spanned(src: &str) -> Vec<SpannedToken> {
    let tokens = tokenize(src);
    let mut out = Vec::with_capacity(tokens.len());
    let mut offset = 0u32;
    for token in tokens {
        let start = Utf8Offset::new(offset);
        offset = offset.saturating_add(token.len);
        let end = Utf8Offset::new(offset);
        out.push(SpannedToken {
            token,
            range: Utf8Range::new(start, end),
        });
    }
    out
}

fn tokenize_with_mode(src: &str, mode: ScanMode) -> Vec<Token> {
    if src.is_empty() {
        return Vec::new();
    }

    if !has_unicode_escape_candidate(src) {
        return scan_fast(src, mode);
    }

    scan_with_unicode_escapes(src, mode)
}

fn scan_fast(src: &str, mode: ScanMode) -> Vec<Token> {
    // Heuristic: typical Java source averages ~4-5 bytes per token (including trivia).
    let mut tokens = Vec::with_capacity(src.len() / 4 + 8);
    let mut cursor = Cursor::new(src);
    while !cursor.is_eof() {
        let tok = cursor.next_token();
        if mode == ScanMode::SplitRightAngle
            && let Some(atoms) = split_right_angle_atoms(tok.kind)
        {
            debug_assert_eq!(tok.len as usize, atoms.len());
            for &atom in atoms {
                tokens.push(Token::new(atom, 1, tok.flags));
            }
        } else {
            tokens.push(tok);
        }
    }
    tokens
}

fn push_decoded_token(
    tokens: &mut Vec<Token>,
    src: &str,
    decoded: &DecodedSource,
    dec_start: usize,
    dec_end: usize,
    kind: TokenKind,
    base_flags: TokenFlags,
) {
    let orig_start = decoded.map_offset(dec_start);
    let orig_end = decoded.map_offset(dec_end);
    let orig_len = orig_end - orig_start;

    let mut flags = base_flags;
    // Detect if the original source slice differs from decoded slice (contained `\uXXXX`).
    let dec_slice = &decoded.text[dec_start..dec_end];
    let orig_slice = &src[orig_start as usize..orig_end as usize];
    if dec_slice != orig_slice {
        flags = flags.union(TokenFlags::HAS_UNICODE_ESCAPE);
    }
    if decoded.has_malformed_in(dec_start, dec_end) {
        flags = flags.union(TokenFlags::MALFORMED_UNICODE_ESCAPE);
    }

    // Guard against degenerate zero-length tokens (can only happen if a mapping
    // collapsed, which cannot occur because every decoded char maps to >=1 orig byte).
    if orig_len > 0 {
        tokens.push(Token::new(kind, orig_len, flags));
    }
}

fn scan_with_unicode_escapes(src: &str, mode: ScanMode) -> Vec<Token> {
    let decoded = DecodedSource::decode(src);
    let mut tokens = Vec::with_capacity(decoded.text.len() / 4 + 8);
    let mut cursor = Cursor::new(&decoded.text);

    while !cursor.is_eof() {
        let dec_start = cursor.pos;
        let tok = cursor.next_token();
        let dec_end = cursor.pos;

        if mode == ScanMode::SplitRightAngle
            && let Some(atoms) = split_right_angle_atoms(tok.kind)
        {
            debug_assert_eq!(dec_end - dec_start, atoms.len());
            for (i, &atom) in atoms.iter().enumerate() {
                let atom_start = dec_start + i;
                push_decoded_token(
                    &mut tokens,
                    src,
                    &decoded,
                    atom_start,
                    atom_start + 1,
                    atom,
                    tok.flags,
                );
            }
        } else {
            push_decoded_token(
                &mut tokens,
                src,
                &decoded,
                dec_start,
                dec_end,
                tok.kind,
                tok.flags,
            );
        }
    }

    tokens
}

/// First-byte dispatch classification for O(1) `[u8; 256]` lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum FirstByte {
    Whitespace,
    Lf,
    Cr,
    IdentStart,
    Digit,
    DoubleQuote,
    SingleQuote,
    Slash,
    Dot,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    At,
    Tilde,
    Question,
    Colon,
    Eq,
    Bang,
    Plus,
    Minus,
    Star,
    Percent,
    Amp,
    Pipe,
    Caret,
    Lt,
    Gt,
    NonAscii,
    Unknown,
}

const FIRST_BYTE_TABLE: [FirstByte; 256] = {
    let mut table = [FirstByte::Unknown; 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = match i {
            0x20 | 0x09 | 0x0C => FirstByte::Whitespace,
            0x0A => FirstByte::Lf,
            0x0D => FirstByte::Cr,
            0x61..=0x7A | 0x41..=0x5A | 0x5F | 0x24 => FirstByte::IdentStart,
            0x30..=0x39 => FirstByte::Digit,
            0x22 => FirstByte::DoubleQuote,
            0x27 => FirstByte::SingleQuote,
            0x2F => FirstByte::Slash,
            0x2E => FirstByte::Dot,
            0x28 => FirstByte::LParen,
            0x29 => FirstByte::RParen,
            0x7B => FirstByte::LBrace,
            0x7D => FirstByte::RBrace,
            0x5B => FirstByte::LBracket,
            0x5D => FirstByte::RBracket,
            0x3B => FirstByte::Semi,
            0x2C => FirstByte::Comma,
            0x40 => FirstByte::At,
            0x7E => FirstByte::Tilde,
            0x3F => FirstByte::Question,
            0x3A => FirstByte::Colon,
            0x3D => FirstByte::Eq,
            0x21 => FirstByte::Bang,
            0x2B => FirstByte::Plus,
            0x2D => FirstByte::Minus,
            0x2A => FirstByte::Star,
            0x25 => FirstByte::Percent,
            0x26 => FirstByte::Amp,
            0x7C => FirstByte::Pipe,
            0x5E => FirstByte::Caret,
            0x3C => FirstByte::Lt,
            0x3E => FirstByte::Gt,
            0x80..=0xFF => FirstByte::NonAscii,
            _ => FirstByte::Unknown,
        };
        i += 1;
    }
    table
};

/// Lookup table for ASCII identifier continuation bytes, including ignorable controls.
const ASCII_IDENT_CONT: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = matches!(
            i,
            0x00..=0x08 | 0x0E..=0x1B | 0x7F | 0x61..=0x7A | 0x41..=0x5A | 0x30..=0x39 | 0x5F | 0x24
        );
        i += 1;
    }
    table
};

struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    #[inline]
    const fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    #[inline]
    const fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    #[inline]
    fn remaining(&self) -> &'a [u8] {
        &self.bytes[self.pos..]
    }

    fn next_token(&mut self) -> Token {
        let start = self.pos;
        let first = self.bytes[start];
        let mut flags = TokenFlags::NONE;

        let class = FIRST_BYTE_TABLE[usize::from(first)];
        let kind = match class {
            FirstByte::Whitespace => self.scan_whitespace(),
            FirstByte::Lf => {
                self.pos += 1;
                TokenKind::Newline
            }
            FirstByte::Cr => {
                self.pos += 1;
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
                TokenKind::Newline
            }
            FirstByte::IdentStart => self.scan_ident_or_keyword(start),
            FirstByte::Digit => self.scan_number(start),
            FirstByte::DoubleQuote => self.scan_string_or_text_block(&mut flags),
            FirstByte::SingleQuote => self.scan_char_literal(&mut flags),
            FirstByte::Slash => self.scan_slash(&mut flags),
            FirstByte::Dot => self.scan_dot(start),
            FirstByte::NonAscii => self.scan_non_ascii(start),
            FirstByte::Unknown => {
                self.pos += 1;
                TokenKind::Error
            }
            other => self.scan_punct_or_operator(other),
        };

        if !flags.contains(TokenFlags::UNTERMINATED)
            && !valid_literal(kind, &self.src[start..self.pos])
        {
            flags = flags.union(TokenFlags::MALFORMED_LITERAL);
        }
        let len = u32::try_from(self.pos - start).unwrap_or(u32::MAX);
        Token::new(kind, len, flags)
    }

    #[inline]
    fn scan_punct_or_operator(&mut self, class: FirstByte) -> TokenKind {
        self.pos += 1;
        match class {
            FirstByte::LParen => TokenKind::LParen,
            FirstByte::RParen => TokenKind::RParen,
            FirstByte::LBrace => TokenKind::LBrace,
            FirstByte::RBrace => TokenKind::RBrace,
            FirstByte::LBracket => TokenKind::LBracket,
            FirstByte::RBracket => TokenKind::RBracket,
            FirstByte::Semi => TokenKind::Semi,
            FirstByte::Comma => TokenKind::Comma,
            FirstByte::At => TokenKind::At,
            FirstByte::Tilde => TokenKind::Tilde,
            FirstByte::Question => TokenKind::Question,
            FirstByte::Colon => self.eat_byte_or(b':', TokenKind::ColonColon, TokenKind::Colon),
            FirstByte::Eq => self.eat_byte_or(b'=', TokenKind::EqEq, TokenKind::Eq),
            FirstByte::Bang => self.eat_byte_or(b'=', TokenKind::BangEq, TokenKind::Bang),
            FirstByte::Star => self.eat_byte_or(b'=', TokenKind::StarEq, TokenKind::Star),
            FirstByte::Percent => self.eat_byte_or(b'=', TokenKind::PercentEq, TokenKind::Percent),
            FirstByte::Caret => self.eat_byte_or(b'=', TokenKind::CaretEq, TokenKind::Caret),
            FirstByte::Plus => match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    TokenKind::PlusPlus
                }
                Some(b'=') => {
                    self.pos += 1;
                    TokenKind::PlusEq
                }
                _ => TokenKind::Plus,
            },
            FirstByte::Minus => match self.peek() {
                Some(b'-') => {
                    self.pos += 1;
                    TokenKind::MinusMinus
                }
                Some(b'=') => {
                    self.pos += 1;
                    TokenKind::MinusEq
                }
                Some(b'>') => {
                    self.pos += 1;
                    TokenKind::Arrow
                }
                _ => TokenKind::Minus,
            },
            FirstByte::Amp => match self.peek() {
                Some(b'&') => {
                    self.pos += 1;
                    TokenKind::AmpAmp
                }
                Some(b'=') => {
                    self.pos += 1;
                    TokenKind::AmpEq
                }
                _ => TokenKind::Amp,
            },
            FirstByte::Pipe => match self.peek() {
                Some(b'|') => {
                    self.pos += 1;
                    TokenKind::PipePipe
                }
                Some(b'=') => {
                    self.pos += 1;
                    TokenKind::PipeEq
                }
                _ => TokenKind::Pipe,
            },
            FirstByte::Lt => self.scan_lt_rest(),
            FirstByte::Gt => self.scan_gt_rest(),
            _ => unreachable!("non-operator FirstByte handled in next_token"),
        }
    }

    #[inline]
    fn eat_byte_or(&mut self, expected: u8, matched: TokenKind, fallback: TokenKind) -> TokenKind {
        if self.peek() == Some(expected) {
            self.pos += 1;
            matched
        } else {
            fallback
        }
    }

    #[inline]
    fn scan_lt_rest(&mut self) -> TokenKind {
        match self.peek() {
            Some(b'=') => {
                self.pos += 1;
                TokenKind::LtEq
            }
            Some(b'<') => {
                self.pos += 1;
                self.eat_byte_or(b'=', TokenKind::ShlEq, TokenKind::Shl)
            }
            _ => TokenKind::Lt,
        }
    }

    #[inline]
    fn scan_gt_rest(&mut self) -> TokenKind {
        match self.peek() {
            Some(b'=') => {
                self.pos += 1;
                TokenKind::GtEq
            }
            Some(b'>') => {
                self.pos += 1;
                match self.peek() {
                    Some(b'=') => {
                        self.pos += 1;
                        TokenKind::ShrEq
                    }
                    Some(b'>') => {
                        self.pos += 1;
                        self.eat_byte_or(b'=', TokenKind::UshrEq, TokenKind::Ushr)
                    }
                    _ => TokenKind::Shr,
                }
            }
            _ => TokenKind::Gt,
        }
    }

    #[inline]
    fn scan_whitespace(&mut self) -> TokenKind {
        self.pos += 1;
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | 0x0C) {
                self.pos += 1;
            } else {
                break;
            }
        }
        TokenKind::Whitespace
    }

    fn scan_ident_or_keyword(&mut self, start: usize) -> TokenKind {
        self.pos += 1;
        let mut is_ascii = true;

        while let Some(b) = self.peek() {
            if ASCII_IDENT_CONT[usize::from(b)] {
                self.pos += 1;
            } else if b >= 0x80 {
                let ch = self.src[self.pos..]
                    .chars()
                    .next()
                    .expect("valid UTF-8 char boundary");
                if is_java_ident_part_unicode(ch) {
                    is_ascii = false;
                    self.pos += ch.len_utf8();
                } else {
                    break;
                }
            } else {
                break;
            }
        }

        if is_ascii {
            let ident_len = self.pos - start;
            // Longest reserved Java keyword is `synchronized` (12 bytes).
            if ident_len <= 12
                && let Some(kw) = TokenKind::from_keyword(&self.src[start..self.pos])
            {
                return kw;
            }
        }
        TokenKind::Ident
    }

    fn scan_non_ascii(&mut self, start: usize) -> TokenKind {
        let ch = self.src[start..]
            .chars()
            .next()
            .expect("valid UTF-8 char boundary");
        self.pos += ch.len_utf8();

        if is_java_ident_start_unicode(ch) {
            while let Some(b) = self.peek() {
                if ASCII_IDENT_CONT[usize::from(b)] {
                    self.pos += 1;
                } else if b >= 0x80 {
                    let next_ch = self.src[self.pos..]
                        .chars()
                        .next()
                        .expect("valid UTF-8 char boundary");
                    if is_java_ident_part_unicode(next_ch) {
                        self.pos += next_ch.len_utf8();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            return TokenKind::Ident;
        }

        TokenKind::Error
    }

    fn scan_dot(&mut self, start: usize) -> TokenKind {
        if self.peek_at(1).is_some_and(|b| b.is_ascii_digit()) {
            return self.scan_float_after_dot();
        }
        if self.peek_at(1) == Some(b'.') && self.peek_at(2) == Some(b'.') {
            self.pos = start + 3;
            return TokenKind::DotDotDot;
        }
        self.pos = start + 1;
        TokenKind::Dot
    }

    fn scan_number(&mut self, start: usize) -> TokenKind {
        if self.bytes[start] == b'0' {
            match self.peek_at(1) {
                Some(b'x' | b'X') => return self.scan_hex_number(),
                Some(b'b' | b'B') => return self.scan_binary_number(),
                _ => {}
            }
        }

        // Decimal or octal integer prefix (digits and underscores).
        self.eat_decimal_digits();

        let mut is_float = false;

        // Fractional part `.` (e.g. `1.0`, `1.`, `1.e5`, `1.f`).
        // Avoid consuming `...` or member access like `1.foo`? Wait: in Java `1.`
        // followed by non-`.` and non-ident-start (or followed by digit/e/E/f/F/d/D)
        // is a valid floating-point literal (JLS §3.10.2).
        if self.peek() == Some(b'.') {
            let after_dot = self.peek_at(1);
            let is_ellipsis = after_dot == Some(b'.') && self.peek_at(2) == Some(b'.');
            if !is_ellipsis {
                is_float = true;
                self.pos += 1;
                self.eat_decimal_digits();
            }
        }

        // Decimal exponent (`e` / `E` with optional `+`/`-`).
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.eat_decimal_digits();
        }

        // Type suffix (`f`/`F`/`d`/`D` for float, `l`/`L` for integer).
        match self.peek() {
            Some(b'f' | b'F' | b'd' | b'D') => {
                is_float = true;
                self.pos += 1;
            }
            Some(b'l' | b'L') if !is_float => {
                self.pos += 1;
            }
            _ => {}
        }

        if is_float {
            TokenKind::FloatLiteral
        } else {
            TokenKind::IntLiteral
        }
    }

    fn scan_float_after_dot(&mut self) -> TokenKind {
        self.pos += 1; // consume '.'
        self.eat_decimal_digits();
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.eat_decimal_digits();
        }
        if matches!(self.peek(), Some(b'f' | b'F' | b'd' | b'D')) {
            self.pos += 1;
        }
        TokenKind::FloatLiteral
    }

    fn scan_hex_number(&mut self) -> TokenKind {
        self.pos += 2; // consume `0x` / `0X`
        self.eat_hex_digits();

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            self.eat_hex_digits();
        }

        if matches!(self.peek(), Some(b'p' | b'P')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.eat_decimal_digits();
        }

        if is_float {
            if matches!(self.peek(), Some(b'f' | b'F' | b'd' | b'D')) {
                self.pos += 1;
            }
            TokenKind::FloatLiteral
        } else {
            if matches!(self.peek(), Some(b'l' | b'L')) {
                self.pos += 1;
            }
            TokenKind::IntLiteral
        }
    }

    fn scan_binary_number(&mut self) -> TokenKind {
        self.pos += 2; // consume `0b` / `0B`
        while let Some(b) = self.peek() {
            if matches!(b, b'0' | b'1' | b'_') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if matches!(self.peek(), Some(b'l' | b'L')) {
            self.pos += 1;
        }
        TokenKind::IntLiteral
    }

    #[inline]
    fn eat_decimal_digits(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    #[inline]
    fn eat_hex_digits(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_hexdigit() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn scan_slash(&mut self, flags: &mut TokenFlags) -> TokenKind {
        match self.peek_at(1) {
            Some(b'/') => {
                let kind = if self.peek_at(2) == Some(b'/') {
                    self.pos += 3;
                    TokenKind::MarkdownDocComment
                } else {
                    self.pos += 2;
                    TokenKind::LineComment
                };
                if let Some(rel) = memchr2(b'\n', b'\r', self.remaining()) {
                    self.pos += rel;
                } else {
                    self.pos = self.bytes.len();
                }
                kind
            }
            Some(b'*') => {
                // `/**/` is a traditional block comment, not a Javadoc comment.
                let is_doc = self.peek_at(2) == Some(b'*') && self.peek_at(3) != Some(b'/');
                self.pos += 2;
                loop {
                    let Some(rel) = memchr(b'*', self.remaining()) else {
                        self.pos = self.bytes.len();
                        *flags = flags.union(TokenFlags::UNTERMINATED);
                        break;
                    };
                    self.pos += rel + 1;
                    if self.peek() == Some(b'/') {
                        self.pos += 1;
                        break;
                    }
                }
                if is_doc {
                    TokenKind::DocComment
                } else {
                    TokenKind::BlockComment
                }
            }
            Some(b'=') => {
                self.pos += 2;
                TokenKind::SlashEq
            }
            _ => {
                self.pos += 1;
                TokenKind::Slash
            }
        }
    }

    fn scan_string_or_text_block(&mut self, flags: &mut TokenFlags) -> TokenKind {
        if self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
            return self.scan_text_block(flags);
        }
        self.scan_string_literal(flags)
    }

    fn scan_string_literal(&mut self, flags: &mut TokenFlags) -> TokenKind {
        self.pos += 1; // opening `"`
        loop {
            let rest = self.remaining();
            let stop = memchr3(b'"', b'\\', b'\n', rest);
            let search_slice = match stop {
                Some(idx) => &rest[..idx],
                None => rest,
            };
            // Check for bare `\r` earlier than any `"`, `\`, or `\n`.
            if let Some(cr_idx) = memchr(b'\r', search_slice) {
                self.pos += cr_idx;
                *flags = flags.union(TokenFlags::UNTERMINATED);
                return TokenKind::StringLiteral;
            }

            let Some(idx) = stop else {
                self.pos = self.bytes.len();
                *flags = flags.union(TokenFlags::UNTERMINATED);
                return TokenKind::StringLiteral;
            };

            self.pos += idx;
            match self.bytes[self.pos] {
                b'"' => {
                    self.pos += 1;
                    return TokenKind::StringLiteral;
                }
                b'\n' => {
                    // Recover cleanly before line terminator so subsequent lines stay intact.
                    *flags = flags.union(TokenFlags::UNTERMINATED);
                    return TokenKind::StringLiteral;
                }
                b'\\' => {
                    self.pos += 1;
                    match self.peek() {
                        None | Some(b'\n' | b'\r') => {
                            *flags = flags.union(TokenFlags::UNTERMINATED);
                            return TokenKind::StringLiteral;
                        }
                        Some(b) if b < 0x80 => {
                            self.pos += 1;
                        }
                        Some(_) => {
                            let ch = self.src[self.pos..]
                                .chars()
                                .next()
                                .expect("valid UTF-8 char boundary");
                            self.pos += ch.len_utf8();
                        }
                    }
                }
                _ => unreachable!("memchr3 only returns indices matching target bytes"),
            }
        }
    }

    fn scan_text_block(&mut self, flags: &mut TokenFlags) -> TokenKind {
        self.pos += 3; // opening `"""`

        // JLS §3.10.6: opening delimiter must be followed by optional horizontal whitespace
        // and a line terminator. We still scan to closing `"""` even if malformed so recovery
        // stays predictable.
        let after_open = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | 0x0C) {
                self.pos += 1;
            } else {
                break;
            }
        }
        match self.peek() {
            Some(b'\n') => {
                self.pos += 1;
            }
            Some(b'\r') => {
                self.pos += 1;
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
            }
            _ => {
                // Rewind whitespace so malformed single-line `"""..."""` can still find closing `"""`.
                self.pos = after_open;
            }
        }

        loop {
            let Some(rel) = memchr2(b'"', b'\\', self.remaining()) else {
                self.pos = self.bytes.len();
                *flags = flags.union(TokenFlags::UNTERMINATED);
                return TokenKind::TextBlockLiteral;
            };
            self.pos += rel;
            match self.bytes[self.pos] {
                b'"' => {
                    if self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
                        self.pos += 3;
                        return TokenKind::TextBlockLiteral;
                    }
                    self.pos += 1;
                }
                b'\\' => {
                    self.pos += 1;
                    match self.peek() {
                        None => {
                            *flags = flags.union(TokenFlags::UNTERMINATED);
                            return TokenKind::TextBlockLiteral;
                        }
                        Some(b'\r') => {
                            self.pos += 1;
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        Some(b) if b < 0x80 => {
                            self.pos += 1;
                        }
                        Some(_) => {
                            let ch = self.src[self.pos..]
                                .chars()
                                .next()
                                .expect("valid UTF-8 char boundary");
                            self.pos += ch.len_utf8();
                        }
                    }
                }
                _ => unreachable!("memchr2 only returns indices matching target bytes"),
            }
        }
    }

    fn scan_char_literal(&mut self, flags: &mut TokenFlags) -> TokenKind {
        self.pos += 1; // opening `'`
        loop {
            match self.peek() {
                None | Some(b'\n' | b'\r') => {
                    *flags = flags.union(TokenFlags::UNTERMINATED);
                    return TokenKind::CharLiteral;
                }
                Some(b'\'') => {
                    self.pos += 1;
                    return TokenKind::CharLiteral;
                }
                Some(b'\\') => {
                    self.pos += 1;
                    match self.peek() {
                        None | Some(b'\n' | b'\r') => {
                            *flags = flags.union(TokenFlags::UNTERMINATED);
                            return TokenKind::CharLiteral;
                        }
                        Some(b) if b < 0x80 => {
                            self.pos += 1;
                        }
                        Some(_) => {
                            let ch = self.src[self.pos..]
                                .chars()
                                .next()
                                .expect("valid UTF-8 char boundary");
                            self.pos += ch.len_utf8();
                        }
                    }
                }
                Some(b) if b < 0x80 => {
                    self.pos += 1;
                }
                Some(_) => {
                    let ch = self.src[self.pos..]
                        .chars()
                        .next()
                        .expect("valid UTF-8 char boundary");
                    self.pos += ch.len_utf8();
                }
            }
        }
    }
}

fn valid_digit_group(bytes: &[u8], radix: u32, required: bool) -> bool {
    if bytes.is_empty() {
        return !required;
    }
    bytes.first() != Some(&b'_')
        && bytes.last() != Some(&b'_')
        && bytes
            .iter()
            .all(|&b| b == b'_' || (b as char).is_digit(radix))
}

fn valid_literal(kind: TokenKind, text: &str) -> bool {
    match kind {
        TokenKind::IntLiteral | TokenKind::FloatLiteral => valid_number(kind, text.as_bytes()),
        TokenKind::StringLiteral | TokenKind::CharLiteral => valid_quoted(kind, text),
        TokenKind::TextBlockLiteral => valid_text_block(text),
        _ => true,
    }
}

fn valid_number(kind: TokenKind, bytes: &[u8]) -> bool {
    let is_float = kind == TokenKind::FloatLiteral;
    let hex = bytes.starts_with(b"0x") || bytes.starts_with(b"0X");
    let binary = bytes.starts_with(b"0b") || bytes.starts_with(b"0B");
    let suffix = bytes.last().is_some_and(|b| {
        if is_float {
            matches!(b, b'f' | b'F' | b'd' | b'D')
        } else {
            matches!(b, b'l' | b'L')
        }
    });
    let bytes = &bytes[..bytes.len() - usize::from(suffix)];
    if binary {
        return valid_digit_group(&bytes[2..], 2, true);
    }
    if hex {
        let body = &bytes[2..];
        if !is_float {
            return valid_digit_group(body, 16, true);
        }
        let Some(p) = body.iter().position(|b| matches!(b, b'p' | b'P')) else {
            return false;
        };
        let significand = &body[..p];
        let exponent = &body[p + 1..];
        let exponent = exponent
            .strip_prefix(b"+")
            .or_else(|| exponent.strip_prefix(b"-"))
            .unwrap_or(exponent);
        let dot = significand
            .iter()
            .position(|&b| b == b'.')
            .unwrap_or(significand.len());
        let before = &significand[..dot];
        let after = if dot < significand.len() {
            &significand[dot + 1..]
        } else {
            &[]
        };
        return (!before.is_empty() || !after.is_empty())
            && valid_digit_group(before, 16, false)
            && valid_digit_group(after, 16, false)
            && valid_digit_group(exponent, 10, true);
    }
    let exponent_pos = bytes.iter().position(|b| matches!(b, b'e' | b'E'));
    let significand = exponent_pos.map_or(bytes, |p| &bytes[..p]);
    if let Some(p) = exponent_pos {
        let exponent = &bytes[p + 1..];
        let exponent = exponent
            .strip_prefix(b"+")
            .or_else(|| exponent.strip_prefix(b"-"))
            .unwrap_or(exponent);
        if !valid_digit_group(exponent, 10, true) {
            return false;
        }
    }
    let dot = significand
        .iter()
        .position(|&b| b == b'.')
        .unwrap_or(significand.len());
    let before = &significand[..dot];
    let after = if dot < significand.len() {
        &significand[dot + 1..]
    } else {
        &[]
    };
    if !valid_digit_group(before, 10, dot != 0) || !valid_digit_group(after, 10, false) {
        return false;
    }
    if !is_float && bytes.len() > 1 && bytes[0] == b'0' {
        return bytes.iter().all(|&b| matches!(b, b'0'..=b'7' | b'_'));
    }
    true
}

fn valid_text_block(text: &str) -> bool {
    let content = &text[3..text.len() - 3];
    let content = content.trim_start_matches([' ', '\t', '\x0c']);
    if !matches!(content.as_bytes().first(), Some(b'\r' | b'\n')) {
        return false;
    }
    valid_escapes(content, true).is_some()
}

fn valid_quoted(kind: TokenKind, text: &str) -> bool {
    valid_escapes(&text[1..text.len() - 1], false)
        .is_some_and(|units| kind != TokenKind::CharLiteral || units == 1)
}

fn valid_escapes(text: &str, text_block: bool) -> Option<usize> {
    let mut chars = text.chars().peekable();
    let mut units = 0;
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            units += ch.len_utf16();
            continue;
        }
        match chars.next() {
            Some('b' | 't' | 'n' | 'f' | 'r' | 's' | '"' | '\'' | '\\') => {}
            Some(first @ '0'..='7') => {
                let max = if first <= '3' { 2 } else { 1 };
                for _ in 0..max {
                    if chars.peek().is_some_and(|c| matches!(c, '0'..='7')) {
                        chars.next();
                    } else {
                        break;
                    }
                }
            }
            Some('\n') if text_block => continue,
            Some('\r') if text_block => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                continue;
            }
            _ => return None,
        }
        units += 1;
    }
    Some(units)
}

#[inline]
fn is_java_ident_start_unicode(ch: char) -> bool {
    crate::java_identifiers::has_property(ch, 1)
}

#[inline]
fn is_java_ident_part_unicode(ch: char) -> bool {
    crate::java_identifiers::has_property(ch, 2)
}

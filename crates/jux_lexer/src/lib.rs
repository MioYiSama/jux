//! Zero-copy, fault-tolerant lexer for Java 8–25 LTS source code.
//!
//! Design highlights:
//! - Hand-written `[u8; 256]` first-byte lookup table paired with `memchr` SIMD
//!   scanning for comments, strings, text blocks, and `\u` probe detection.
//! - Dual-path JLS §3.3 Unicode escape handling: zero-allocation fast path when
//!   no `\u` appears (99.9%+ of real Java files) and exact original-source byte
//!   offset mapping when `\uXXXX` escapes are present.
//! - Contextual keywords (`var`, `record`, `sealed`, `permits`, `yield`, `when`,
//!   `module`, `value`, etc.) stay [`TokenKind::Ident`] so older code using them
//!   as variable names is never misclassified.
//! - Lossless round-trip invariant: for any valid UTF-8 string `src`, the sum of
//!   emitted token lengths equals `src.len()`.

mod java_identifiers;
mod scanner;
mod token_kind;
mod unicode_escape;

pub use scanner::{
    SpannedToken, Token, TokenFlags, tokenize, tokenize_for_parser, tokenize_spanned,
};
pub use token_kind::TokenKind;
pub use unicode_escape::{decode_unicode_escapes, has_unicode_escape_candidate};

#[cfg(test)]
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}

    assert_send_sync_static::<TokenKind>();
    assert_send_sync_static::<TokenFlags>();
    assert_send_sync_static::<Token>();
    assert_send_sync_static::<SpannedToken>();

    // Ensure Token stays compact (8 bytes) for dense token streams.
    assert!(std::mem::size_of::<Token>() == 8);
};

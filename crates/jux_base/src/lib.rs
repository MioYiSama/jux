//! Core primitive types and foundational contract invariants for `jux`.
//!
//! This crate lives in Layer 0 of the workspace dependency hierarchy and has no
//! dependencies on higher-level toolchain crates, Salsa, or network/filesystem
//! runtimes. It provides:
//!
//! - Strong text coordinate types ([`Utf8Offset`], [`Utf8Range`], [`Utf16Offset`],
//!   [`Utf16Range`], [`LineCol`], [`LspPosition`], [`DisplayCol`]) and [`LineIndex`]
//!   for lossless, surrogate-pair-aware coordinate conversion across Rust UTF-8,
//!   Java `CharSequence` UTF-16, LSP JSON-RPC, and terminal display columns.
//! - Compact typed arena storage ([`Arena`]), indices ([`Idx`]), index ranges
//!   ([`IdxRange`]), and file identifiers ([`FileId`]).
//! - Compilation specification primitives ([`SpecChannel`], [`ReleaseTarget`],
//!   [`PlatformApiMode`]) enforcing JEP 247 platform view separation and
//!   stable/experimental cache isolation.
//! - Strongly typed cryptographic digests ([`Digest`] for BLAKE3 and
//!   [`Sha256Digest`] for SHA-256) with length-prefixed domain hashing helpers.

mod digest;
mod idx;
mod line_index;
mod spec;
mod text;
pub mod trace;
mod view;

pub use digest::{Digest, DigestHasher, ParseDigestError, Sha256Digest, Sha256Hasher};
pub use idx::{Arena, ArenaIter, FileId, Idx, IdxOverflowError, IdxRange, IdxRangeIter};
pub use line_index::{LineIndex, TextTooLargeError};
pub use spec::{
    ExperimentalChannel, InvalidReleaseTargetError, InvalidSpecChannelError, PlatformApiError,
    PlatformApiMode, ReleaseTarget, SpecChannel,
};
pub use text::{
    DisplayCol, InvalidRangeError, LineCol, LspPosition, TextOffsetOverflowError, Utf8Offset,
    Utf8Range, Utf16Offset, Utf16Range,
};
pub use view::{CompilationView, SourceVisibility};

#[cfg(test)]
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}

    assert_send_sync_static::<Utf8Offset>();
    assert_send_sync_static::<Utf8Range>();
    assert_send_sync_static::<Utf16Offset>();
    assert_send_sync_static::<Utf16Range>();
    assert_send_sync_static::<LineCol>();
    assert_send_sync_static::<LspPosition>();
    assert_send_sync_static::<DisplayCol>();
    assert_send_sync_static::<LineIndex>();
    assert_send_sync_static::<Idx<()>>();
    assert_send_sync_static::<IdxRange<()>>();
    assert_send_sync_static::<Arena<u32>>();
    assert_send_sync_static::<FileId>();
    assert_send_sync_static::<SpecChannel>();
    assert_send_sync_static::<ReleaseTarget>();
    assert_send_sync_static::<PlatformApiMode>();
    assert_send_sync_static::<SourceVisibility>();
    assert_send_sync_static::<CompilationView>();
    assert_send_sync_static::<Digest>();
    assert_send_sync_static::<Sha256Digest>();
};

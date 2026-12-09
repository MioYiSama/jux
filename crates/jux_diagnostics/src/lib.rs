//! Unified diagnostic model, structured [`CodeFix`] edits, and TTY renderer
//! for `jux`.
//!
//! All diagnostic producers (lexer, parser, Tier 1/Tier 2 linters, semantic
//! checker, and `jux-javacd`) emit [`Diagnostic`] values anchored to canonical
//! [`jux_base::Utf8Range`] spans. The same structured [`CodeFix`] edits drive
//! both CLI auto-fixes and LSP code actions so editor and CI behavior stay
//! byte-for-byte identical.

mod diagnostic;
mod edit;
mod render;

pub use diagnostic::{Diagnostic, DiagnosticCode, FileSpan, RelatedSpan, Severity};
pub use edit::{Applicability, ApplyEditError, CodeFix, FileTextEdit, TextEdit, apply_text_edits};
pub use render::{
    ColorMode, RenderOptions, SingleFileSource, SourceFileView, SourceLookup, render_diagnostic,
    write_diagnostic,
};

#[cfg(test)]
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}

    assert_send_sync_static::<DiagnosticCode>();
    assert_send_sync_static::<Severity>();
    assert_send_sync_static::<FileSpan>();
    assert_send_sync_static::<RelatedSpan>();
    assert_send_sync_static::<TextEdit>();
    assert_send_sync_static::<FileTextEdit>();
    assert_send_sync_static::<Applicability>();
    assert_send_sync_static::<CodeFix>();
    assert_send_sync_static::<Diagnostic>();
    assert_send_sync_static::<ColorMode>();
    assert_send_sync_static::<RenderOptions>();
};

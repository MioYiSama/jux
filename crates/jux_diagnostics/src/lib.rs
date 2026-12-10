//! Unified diagnostic model, structured [`CodeFix`] edits, and TTY renderer
//! for `jux`.
//!
//! All diagnostic producers (lexer, parser, Tier 1/Tier 2 linters, semantic
//! checker, and `jux-javacd`) emit [`Diagnostic`] values anchored to canonical
//! [`jux_base::Utf8Range`] spans. The same structured [`CodeFix`] edits drive
//! both CLI auto-fixes and LSP code actions so editor and CI behavior stay
//! byte-for-byte identical.

mod checkstyle_xml;
mod diagnostic;
mod edit;
mod json;
mod render;
mod sarif;
mod structured;

pub use checkstyle_xml::render_diagnostics_checkstyle_xml;
pub use diagnostic::{Diagnostic, DiagnosticCode, FileSpan, RelatedSpan, Severity};
pub use json::render_diagnostics_json;
pub use sarif::{RuleDescriptor, render_diagnostics_sarif};

/// Output backend for a collection of diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OutputFormat {
    /// Human-readable terminal output.
    #[default]
    Tty,
    /// Jux JSON output.
    Json,
    /// SARIF 2.1.0 output.
    Sarif,
    /// Checkstyle XML output.
    CheckstyleXml,
}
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

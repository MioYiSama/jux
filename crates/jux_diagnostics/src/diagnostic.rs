//! Core diagnostic types shared across CLI, linters, `jux-javacd`, and LSP.

use std::borrow::Cow;
use std::fmt;

use jux_base::{FileId, Utf8Range};

use crate::edit::CodeFix;

/// Stable diagnostic identifier (for example `"syntax/unexpected-token"` or
/// `"valhalla/identity-lock-on-value-class"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DiagnosticCode(Cow<'static, str>);

impl DiagnosticCode {
    /// Creates a `DiagnosticCode` from a static string slice without allocating.
    #[inline]
    pub const fn from_static(code: &'static str) -> Self {
        Self(Cow::Borrowed(code))
    }

    /// Creates a `DiagnosticCode` from an owned string.
    #[inline]
    pub fn new(code: impl Into<String>) -> Self {
        Self(Cow::Owned(code.into()))
    }

    /// Returns the diagnostic code as a string slice.
    #[inline]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&'static str> for DiagnosticCode {
    #[inline]
    fn from(value: &'static str) -> Self {
        Self::from_static(value)
    }
}

impl From<String> for DiagnosticCode {
    #[inline]
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl AsRef<str> for DiagnosticCode {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Severity level of a [`Diagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Severity {
    /// Hard error that fails compilation or checking.
    Error,
    /// Potential bug or policy violation that does not halt compilation.
    Warning,
    /// Informational diagnostic.
    Info,
    /// Subtle suggestion or editor hint.
    Hint,
}

impl Severity {
    /// Returns the lowercase human-readable label for this severity.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
            Self::Hint => "hint",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A UTF-8 byte span anchored to a specific [`FileId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FileSpan {
    /// File containing the span.
    pub file_id: FileId,
    /// Canonical UTF-8 byte range within the file.
    pub range: Utf8Range,
}

impl FileSpan {
    /// Creates a new `FileSpan`.
    #[inline]
    pub const fn new(file_id: FileId, range: Utf8Range) -> Self {
        Self { file_id, range }
    }
}

/// A secondary span providing context for a [`Diagnostic`] (such as a prior
/// declaration or conflicting branch).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RelatedSpan {
    /// Location of the related code.
    pub span: FileSpan,
    /// Explanation attached to this location.
    pub message: String,
}

impl RelatedSpan {
    /// Creates a new `RelatedSpan`.
    pub fn new(span: FileSpan, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// A structured diagnostic emitted by any `jux` frontend, linter, or compiler
/// adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Diagnostic {
    /// Stable diagnostic identifier.
    pub code: DiagnosticCode,
    /// Severity level.
    pub severity: Severity,
    /// Primary human-readable diagnostic message.
    pub message: String,
    /// Primary source location highlighted by this diagnostic.
    pub primary_span: FileSpan,
    /// Optional primary label rendered directly under `primary_span`.
    pub primary_label: Option<String>,
    /// Secondary spans providing additional context.
    pub related: Vec<RelatedSpan>,
    /// Free-form explanatory notes rendered below the snippet.
    pub notes: Vec<String>,
    /// Zero or more structured auto-fixes associated with this diagnostic.
    pub fixes: Vec<CodeFix>,
}

impl Diagnostic {
    /// Creates a new `Diagnostic` with the required core fields.
    pub fn new(
        code: impl Into<DiagnosticCode>,
        severity: Severity,
        message: impl Into<String>,
        primary_span: FileSpan,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            message: message.into(),
            primary_span,
            primary_label: None,
            related: Vec::new(),
            notes: Vec::new(),
            fixes: Vec::new(),
        }
    }

    /// Creates an error-severity `Diagnostic`.
    pub fn error(
        code: impl Into<DiagnosticCode>,
        message: impl Into<String>,
        primary_span: FileSpan,
    ) -> Self {
        Self::new(code, Severity::Error, message, primary_span)
    }

    /// Creates a warning-severity `Diagnostic`.
    pub fn warning(
        code: impl Into<DiagnosticCode>,
        message: impl Into<String>,
        primary_span: FileSpan,
    ) -> Self {
        Self::new(code, Severity::Warning, message, primary_span)
    }

    /// Attaches a label rendered next to the primary underline.
    #[must_use]
    pub fn with_primary_label(mut self, label: impl Into<String>) -> Self {
        self.primary_label = Some(label.into());
        self
    }

    /// Adds a related context span.
    #[must_use]
    pub fn with_related(mut self, span: FileSpan, message: impl Into<String>) -> Self {
        self.related.push(RelatedSpan::new(span, message));
        self
    }

    /// Adds a note line rendered beneath the snippet.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Adds a structured [`CodeFix`] suggestion.
    #[must_use]
    pub fn with_fix(mut self, fix: CodeFix) -> Self {
        self.fixes.push(fix);
        self
    }
}

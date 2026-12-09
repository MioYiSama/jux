//! Structured text edits, [`CodeFix`], and safe edit application.

use jux_base::{FileId, Utf8Range};
use thiserror::Error;

/// Safety classification controlling when a [`CodeFix`] may be applied
/// automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Applicability {
    /// Semantics-preserving fix eligible for automatic `--fix` application.
    Safe,
    /// Fix that may alter runtime behavior or requires `--unsafe-fixes`.
    Unsafe,
    /// Suggestion shown to the user or offered interactively, never applied automatically.
    DisplayOnly,
}

/// A single replacement of a [`Utf8Range`] within one source file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextEdit {
    /// Byte range in the original document to replace.
    pub range: Utf8Range,
    /// Replacement UTF-8 text (empty string for deletion).
    pub replacement: String,
}

impl TextEdit {
    /// Creates a replacement edit for `range`.
    pub fn replace(range: Utf8Range, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    /// Creates a pure insertion edit at `at`.
    pub fn insert(at: jux_base::Utf8Offset, text: impl Into<String>) -> Self {
        Self {
            range: Utf8Range::empty(at),
            replacement: text.into(),
        }
    }

    /// Creates a pure deletion edit for `range`.
    pub fn delete(range: Utf8Range) -> Self {
        Self {
            range,
            replacement: String::new(),
        }
    }
}

/// A [`TextEdit`] scoped to a specific [`FileId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FileTextEdit {
    /// Target file identifier.
    pub file_id: FileId,
    /// Edit to apply within `file_id`.
    pub edit: TextEdit,
}

impl FileTextEdit {
    /// Creates a new `FileTextEdit`.
    pub fn new(file_id: FileId, edit: TextEdit) -> Self {
        Self { file_id, edit }
    }

    /// Creates a replacement edit on `file_id`.
    pub fn replace(file_id: FileId, range: Utf8Range, replacement: impl Into<String>) -> Self {
        Self {
            file_id,
            edit: TextEdit::replace(range, replacement),
        }
    }
}

/// A structured fix suggestion attached to a [`crate::Diagnostic`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CodeFix {
    /// Short action title shown in CLI help and IDE code action menus.
    pub title: String,
    /// Automatic application policy.
    pub applicability: Applicability,
    /// Edits that make up this fix (may span multiple files).
    pub edits: Vec<FileTextEdit>,
}

impl CodeFix {
    /// Creates a new `CodeFix`.
    pub fn new(
        title: impl Into<String>,
        applicability: Applicability,
        edits: Vec<FileTextEdit>,
    ) -> Self {
        Self {
            title: title.into(),
            applicability,
            edits,
        }
    }

    /// Creates a [`Applicability::Safe`] fix.
    pub fn safe(title: impl Into<String>, edits: Vec<FileTextEdit>) -> Self {
        Self::new(title, Applicability::Safe, edits)
    }

    /// Creates an [`Applicability::Unsafe`] fix.
    pub fn unsafe_fix(title: impl Into<String>, edits: Vec<FileTextEdit>) -> Self {
        Self::new(title, Applicability::Unsafe, edits)
    }

    /// Creates an [`Applicability::DisplayOnly`] suggestion.
    pub fn display_only(title: impl Into<String>, edits: Vec<FileTextEdit>) -> Self {
        Self::new(title, Applicability::DisplayOnly, edits)
    }
}

/// Error returned when applying a set of [`TextEdit`]s to source text fails.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ApplyEditError {
    /// An edit range extends beyond the end of the source text.
    #[error("edit range {range} is out of bounds for source length {source_len}")]
    OutOfBounds {
        /// The offending edit range.
        range: Utf8Range,
        /// Byte length of the source string.
        source_len: usize,
    },
    /// An edit boundary falls inside a multi-byte UTF-8 character.
    #[error("edit range {range} does not align to UTF-8 character boundaries")]
    InvalidCharBoundary {
        /// The misaligned edit range.
        range: Utf8Range,
    },
    /// Two edits overlap or insert ambiguously at the same offset.
    #[error("overlapping text edits: {first} and {second}")]
    Overlapping {
        /// Earlier edit range.
        first: Utf8Range,
        /// Conflicting edit range.
        second: Utf8Range,
    },
}

/// Applies a slice of non-overlapping [`TextEdit`]s to `source` and returns the
/// rewritten text.
///
/// Edits may be passed in any order; they are validated against UTF-8 character
/// boundaries and sorted deterministically before application.
///
/// # Errors
///
/// Returns [`ApplyEditError`] if any edit is out of bounds, splits a UTF-8
/// character, or overlaps another edit.
pub fn apply_text_edits(source: &str, edits: &[TextEdit]) -> Result<String, ApplyEditError> {
    if edits.is_empty() {
        return Ok(source.to_owned());
    }

    let mut ordered: Vec<&TextEdit> = edits.iter().collect();
    ordered.sort_by_key(|edit| (edit.range.start(), edit.range.end()));

    let source_len = source.len();
    for edit in &ordered {
        let start = edit.range.start().as_usize();
        let end = edit.range.end().as_usize();
        if end > source_len {
            return Err(ApplyEditError::OutOfBounds {
                range: edit.range,
                source_len,
            });
        }
        if !source.is_char_boundary(start) || !source.is_char_boundary(end) {
            return Err(ApplyEditError::InvalidCharBoundary { range: edit.range });
        }
    }

    for pair in ordered.windows(2) {
        let first = pair[0].range;
        let second = pair[1].range;
        let overlapping = first.end() > second.start()
            || (first.is_empty() && second.is_empty() && first.start() == second.start());
        if overlapping {
            return Err(ApplyEditError::Overlapping { first, second });
        }
    }

    let mut out = String::with_capacity(source_len);
    let mut cursor = 0;
    for edit in ordered {
        let start = edit.range.start().as_usize();
        let end = edit.range.end().as_usize();
        out.push_str(&source[cursor..start]);
        out.push_str(&edit.replacement);
        cursor = end;
    }
    out.push_str(&source[cursor..]);
    Ok(out)
}

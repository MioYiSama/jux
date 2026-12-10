use jux_base::{Utf8Offset, Utf8Range};
use serde_json::{Value, json};

use crate::{FileSpan, SourceFileView, SourceLookup};

pub(crate) fn position(view: SourceFileView<'_>, offset: Utf8Offset) -> Option<Value> {
    let bytes = view.line_index.line_col(offset)?;
    let utf16 = view.line_index.utf8_to_lsp(offset)?;
    let line_start = view.line_index.line_range(bytes.line)?.start().as_usize();
    let prefix = view.text.get(line_start..offset.as_usize())?;
    Some(json!({
        "line": u64::from(bytes.line) + 1,
        "column": prefix.chars().count() + 1,
        "utf8_column": u64::from(bytes.col) + 1,
        "utf16_column": u64::from(utf16.utf16_col) + 1,
    }))
}

pub(crate) fn span(span: FileSpan, sources: &dyn SourceLookup) -> Value {
    let view = sources.source(span.file_id);
    let utf16 = view.and_then(|v| v.line_index.utf8_range_to_utf16(span.range));
    json!({
        "file_id": span.file_id.as_u32(),
        "path": view.map(|v| v.path),
        "utf8_range": {"start": span.range.start().as_u32(), "end": span.range.end().as_u32()},
        "utf16_range": utf16.map(|r| json!({"start": r.start().as_u32(), "end": r.end().as_u32()})),
        "start": view.and_then(|v| position(v, span.range.start())),
        "end": view.and_then(|v| position(v, span.range.end())),
    })
}

pub(crate) fn region(view: SourceFileView<'_>, range: Utf8Range) -> Option<Value> {
    let start = view.line_index.utf8_to_lsp(range.start())?;
    let end = view.line_index.utf8_to_lsp(range.end())?;
    Some(json!({
        "startLine": u64::from(start.line) + 1,
        "startColumn": u64::from(start.utf16_col) + 1,
        "endLine": u64::from(end.line) + 1,
        "endColumn": u64::from(end.utf16_col) + 1,
        "byteOffset": range.start().as_u32(),
        "byteLength": range.len(),
    }))
}

// SARIF artifact locations are URIs, not raw filesystem paths.
pub(crate) fn uri(path: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let mut path = path;
    let mut drive = false;
    if cfg!(windows) {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\").or_else(|| {
            path.strip_prefix(r"\\")
                .filter(|path| !path.starts_with("?\\"))
        }) {
            out.push_str("file://");
            path = unc;
        } else {
            path = path.strip_prefix(r"\\?\").unwrap_or(path);
            drive = matches!(path.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
            if drive {
                out.push_str("file:///");
            }
        }
    } else if path.starts_with('/') {
        out.push_str("file://");
    }
    for (index, byte) in path.bytes().enumerate() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/')
            || (drive && index == 1)
        {
            out.push(char::from(byte));
        } else if cfg!(windows) && byte == b'\\' {
            out.push('/');
        } else {
            write!(out, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    out
}

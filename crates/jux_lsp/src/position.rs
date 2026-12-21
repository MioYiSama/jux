//! All wire offsets pass through the negotiated encoding and the same line table.
use crate::{Result, invalid};
use jux_base::{LineCol, LineIndex, LspPosition, Utf8Offset, Utf8Range};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    #[default]
    Utf16,
}
impl Encoding {
    pub(crate) fn negotiate(init: &Value) -> Self {
        init.pointer("/capabilities/general/positionEncodings")
            .and_then(Value::as_array)
            .and_then(|list| {
                list.iter().find_map(|v| match v.as_str()? {
                    "utf-8" => Some(Self::Utf8),
                    "utf-16" => Some(Self::Utf16),
                    _ => None,
                })
            })
            .unwrap_or_default()
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
        }
    }
    pub(crate) fn offset(self, lines: &LineIndex, value: &Value) -> Result<Utf8Offset> {
        let pos: lsp_types::Position =
            serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
        match self {
            Self::Utf8 => lines.offset_of_line_col(LineCol::new(pos.line, pos.character)),
            Self::Utf16 => lines.lsp_to_utf8(LspPosition::new(pos.line, pos.character)),
        }
        .filter(|&o| {
            lines
                .line_range(pos.line)
                .is_some_and(|r| r.contains_inclusive(o))
        })
        .ok_or_else(|| invalid("position is outside the line or splits a character"))
    }
    pub(crate) fn range(self, lines: &LineIndex, value: &Value) -> Result<Utf8Range> {
        Utf8Range::try_new(
            self.offset(lines, &value["start"])?,
            self.offset(lines, &value["end"])?,
        )
        .map_err(|_| invalid("reversed range"))
    }
    pub(crate) fn position(self, lines: &LineIndex, offset: Utf8Offset) -> Value {
        let pos = match self {
            Self::Utf8 => lines.line_col(offset).map(|p| (p.line, p.col)),
            Self::Utf16 => lines.utf8_to_lsp(offset).map(|p| (p.line, p.utf16_col)),
        };
        pos.map_or(
            Value::Null,
            |(line, character)| json!({"line":line,"character":character}),
        )
    }
    pub(crate) fn indexed_span(self, lines: &LineIndex, range: Utf8Range) -> Value {
        json!({"start":self.position(lines,range.start()),"end":self.position(lines,range.end())})
    }
    pub(crate) fn span(self, text: &str, range: Utf8Range) -> Result<Value> {
        let lines = LineIndex::try_new(text)
            .map_err(|_| crate::failed("source text exceeds maximum indexed size"))?;
        Ok(self.indexed_span(&lines, range))
    }
    pub(crate) fn patch(self, original: &str, changes: &Value) -> Result<String> {
        let changes = changes
            .as_array()
            .filter(|c| !c.is_empty())
            .ok_or_else(|| invalid("missing contentChanges"))?;
        let mut text = String::new();
        for (i, change) in changes.iter().enumerate() {
            let replacement = change["text"]
                .as_str()
                .ok_or_else(|| invalid("missing change text"))?;
            if change["range"].is_null() {
                LineIndex::check_len(replacement.len())
                    .map_err(|_| invalid("source text exceeds maximum indexed size"))?;
                text.clear();
                text.push_str(replacement);
            } else {
                if i == 0 {
                    LineIndex::check_len(original.len())
                        .map_err(|_| invalid("source text exceeds maximum indexed size"))?;
                    text.push_str(original);
                }
                let lines = LineIndex::try_new(&text)
                    .map_err(|_| invalid("source text exceeds maximum indexed size"))?;
                let span = self.range(&lines, &change["range"])?;
                let range = span.to_usize_range();
                let new_len = text
                    .len()
                    .checked_sub(range.len())
                    .and_then(|len| len.checked_add(replacement.len()));
                if new_len.is_none_or(|len| LineIndex::check_len(len).is_err()) {
                    return Err(invalid("source text exceeds maximum indexed size"));
                }
                text.replace_range(range, replacement);
            }
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_use_intermediate_text_and_reject_split_scalars() {
        let src = "中\u{1f680}\r\nend";
        for (encoding, before, after) in [(Encoding::Utf8, 3, 7), (Encoding::Utf16, 1, 3)] {
            let point = |ch| json!({"line":0,"character":ch});
            let lines = LineIndex::new(src);
            for bad in [before + 1, after + 1, after + 2, 999] {
                assert!(encoding.offset(&lines, &point(bad)).is_err());
            }
            let changes = json!([{"range":{"start":point(before),"end":point(after)},"text":"ab"},{"range":{"start":point(before+1),"end":point(before+2)},"text":"c"}]);
            assert_eq!(
                encoding.patch(src, &changes).expect("valid edits"),
                "中ac\r\nend"
            );
        }
    }

    #[test]
    fn oversized_length_is_rejected_without_allocating() {
        let max = usize::try_from(u32::MAX).expect("u32 fits usize");
        assert!(LineIndex::check_len(max).is_ok());
        assert!(LineIndex::check_len(max + 1).is_err());
    }
}

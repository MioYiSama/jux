//! JLS §3.10.6 Text Block runtime value evaluator and value-preserving re-indenter.
//!
//! Guarantees that re-indenting any valid Java text block (`"""..."""`) preserves
//! its compiled runtime `String` constant value character-for-character, including:
//! - incidental whitespace stripping determined by both content lines and the
//!   closing `"""` delimiter position;
//! - empty and whitespace-only lines;
//! - `\s` trailing space escapes;
//! - `\<line-terminator>` line continuation escapes;
//! - escaped triple quotes (`\"\"\"`) and standard/octal escapes.

/// Evaluates a raw Java text block literal (`"""..."""`) into its JLS §3.10.6
/// runtime string value, returning `None` if the literal is syntactically malformed
/// or unterminated.
pub fn evaluate_text_block(raw: &str) -> Option<String> {
    let body = extract_text_block_body(raw)?;

    // Step 1: Normalize line terminators (\r\n and \r -> \n).
    let normalized = normalize_line_terminators(body);

    // Step 2: Split into lines (preserving empty trailing line after last `\n`).
    let lines: Vec<&str> = normalized.split('\n').collect();

    // Compute minimum incidental leading whitespace across all non-blank lines
    // AND the last line (closing delimiter line, even if blank!).
    let last_idx = lines.len().saturating_sub(1);
    let mut min_indent = usize::MAX;
    for (idx, line) in lines.iter().enumerate() {
        let is_blank = is_java_whitespace_only(line);
        if !is_blank || idx == last_idx {
            let leading = count_leading_java_whitespace_chars(line);
            if leading < min_indent {
                min_indent = leading;
            }
        }
    }
    if min_indent == usize::MAX {
        min_indent = 0;
    }

    // Strip incidental leading whitespace and all trailing whitespace on every line.
    let mut stripped = String::with_capacity(normalized.len());
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            stripped.push('\n');
        }
        if !is_java_whitespace_only(line) {
            let after_leading = skip_n_chars(line, min_indent);
            let trimmed = trim_trailing_java_whitespace(after_leading);
            stripped.push_str(trimmed);
        }
    }

    // Step 3: Translate Java escape sequences (including `\s` and `\<LF>`).
    translate_text_block_escapes(&stripped)
}

/// Re-indents a raw Java text block literal (`"""..."""`) to `target_indent` while
/// strictly preserving its JLS §3.10.6 runtime string value.
///
/// If the literal is malformed, unterminated, or contains any `\u` Unicode escape
/// candidate anywhere in `raw` (including conservative matches such as `\\u`), the
/// original `raw` bytes are returned untouched without normalizing line endings or
/// re-indenting, because JLS §3.3 translates Unicode escapes before text block
/// line splitting and incidental whitespace stripping.
pub fn reindent_text_block(raw: &str, target_indent: &str, line_ending: &str) -> String {
    if contains_unicode_escape_candidate(raw) {
        return raw.to_owned();
    }

    let Some(body) = extract_text_block_body(raw) else {
        return raw.to_owned();
    };

    let normalized = normalize_line_terminators(body);
    let lines: Vec<&str> = normalized.split('\n').collect();

    // Guard against tabs inside preserved relative indentation? No: stripping `min_indent`
    // characters from every non-blank line + closing line and prepending `target_indent`
    // shifts every counted line's leading whitespace count by `target_indent.chars().count() - min_indent`,
    // so the new minimum is `target_indent.chars().count()` and `line[min_indent..]` is
    // preserved bit-for-bit regardless of tabs or spaces!
    let last_idx = lines.len().saturating_sub(1);
    let mut min_indent = usize::MAX;
    for (idx, line) in lines.iter().enumerate() {
        let is_blank = is_java_whitespace_only(line);
        if !is_blank || idx == last_idx {
            let leading = count_leading_java_whitespace_chars(line);
            if leading < min_indent {
                min_indent = leading;
            }
        }
    }
    if min_indent == usize::MAX {
        min_indent = 0;
    }

    let mut out = String::with_capacity(raw.len() + target_indent.len() * lines.len());
    out.push_str("\"\"\"");
    out.push_str(line_ending);

    for (idx, line) in lines.iter().enumerate() {
        let is_last = idx == last_idx;
        let is_blank = is_java_whitespace_only(line);

        if is_blank && !is_last {
            // Blank interior lines have no significant characters; emit clean empty line.
            out.push_str(line_ending);
        } else {
            out.push_str(target_indent);
            let rest = skip_n_chars(line, min_indent);
            if is_last {
                // On the closing delimiter line, preserve any non-whitespace content
                // (or relative leading spaces if the closing delimiter had more indent
                // than some content line — impossible since min_indent <= last_indent,
                // wait: last_indent >= min_indent IS possible when closing """ is MORE
                // indented than content!). Preserving `rest` handles that exact case!
                out.push_str(rest);
                out.push_str("\"\"\"");
            } else {
                // Trim incidental trailing spaces (JLS strips trailing whitespace BEFORE
                // `\s` escape translation, so `\s` ends with `'s'` and is untouched, while
                // `\` line continuation must remain immediately before the line ending).
                out.push_str(trim_trailing_java_whitespace(rest));
                out.push_str(line_ending);
            }
        }
    }

    #[cfg(debug_assertions)]
    {
        let before_val = evaluate_text_block(raw);
        let after_val = evaluate_text_block(&out);
        debug_assert_eq!(
            before_val, after_val,
            "text block re-indentation altered runtime string value!\nBEFORE:\n{raw}\nAFTER:\n{out}"
        );
    }

    out
}

/// Extracts the content slice between the opening `"""<ws><newline>` and closing `"""`.
fn extract_text_block_body(raw: &str) -> Option<&str> {
    let after_open = raw.strip_prefix("\"\"\"")?;
    let without_close = after_open.strip_suffix("\"\"\"")?;

    // JLS §3.10.6: opening delimiter must be followed by zero or more whitespace
    // (space, tab, formfeed) and a line terminator.
    let bytes = without_close.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | 0x0C) {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'\r' {
        i += 1;
        if i < bytes.len() && bytes[i] == b'\n' {
            i += 1;
        }
    } else if bytes[i] == b'\n' {
        i += 1;
    } else {
        return None;
    }

    Some(&without_close[i..])
}

fn normalize_line_terminators(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

#[inline]
fn is_java_whitespace(c: char) -> bool {
    // Matches Java's Character.isWhitespace (excluding line terminators which are split out).
    matches!(
        c,
        ' ' | '\t'
            | '\x0B'
            | '\x0C'
            | '\x1C'..='\x1F'
            | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

fn is_java_whitespace_only(s: &str) -> bool {
    s.chars().all(is_java_whitespace)
}

fn count_leading_java_whitespace_chars(s: &str) -> usize {
    s.chars().take_while(|&c| is_java_whitespace(c)).count()
}

fn skip_n_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((byte_idx, _)) => &s[byte_idx..],
        None => "",
    }
}

fn trim_trailing_java_whitespace(s: &str) -> &str {
    s.trim_end_matches(is_java_whitespace)
}

fn contains_unicode_escape_candidate(raw: &str) -> bool {
    raw.contains("\\u")
}

/// Translates Java string / text block escape sequences per JLS §3.10.7.
fn translate_text_block_escapes(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let esc = chars.next()?;
        match esc {
            'b' => out.push('\u{0008}'),
            's' => out.push(' '),
            't' => out.push('\t'),
            'n' => out.push('\n'),
            'f' => out.push('\u{000C}'),
            'r' => out.push('\r'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            '\\' => out.push('\\'),
            // Line continuation: `\<LF>` removes both backslash and newline.
            '\n' => {}
            // Octal escape: \0 .. \377
            d @ '0'..='7' => {
                let mut val = (d as u32) - ('0' as u32);
                if let Some(&d2 @ '0'..='7') = chars.peek() {
                    chars.next();
                    val = val * 8 + ((d2 as u32) - ('0' as u32));
                    if d <= '3'
                        && let Some(&d3 @ '0'..='7') = chars.peek()
                    {
                        chars.next();
                        val = val * 8 + ((d3 as u32) - ('0' as u32));
                    }
                }
                out.push(char::from_u32(val)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_incidental_indent_and_closing_delimiter() {
        let raw = "\"\"\"\n        hello\n        world\n    \"\"\"";
        assert_eq!(
            evaluate_text_block(raw).as_deref(),
            Some("    hello\n    world\n")
        );
        let reindented = reindent_text_block(raw, "  ", "\n");
        assert_eq!(reindented, "\"\"\"\n      hello\n      world\n  \"\"\"");
        assert_eq!(
            evaluate_text_block(&reindented).as_deref(),
            Some("    hello\n    world\n")
        );
    }

    #[test]
    fn preserves_trailing_space_and_line_continuation() {
        let raw = "\"\"\"\n        foo   \\s\n        bar \\\n        baz\n        \"\"\"";
        assert_eq!(
            evaluate_text_block(raw).as_deref(),
            Some("foo    \nbar baz\n")
        );
        let reindented = reindent_text_block(raw, "    ", "\n");
        assert_eq!(evaluate_text_block(&reindented), evaluate_text_block(raw));
    }

    #[test]
    fn preserves_closing_delimiter_more_indented_than_content() {
        let raw = "\"\"\"\n    hello\n        world\n        \"\"\"";
        assert_eq!(
            evaluate_text_block(raw).as_deref(),
            Some("hello\n    world\n")
        );
        let reindented = reindent_text_block(raw, "  ", "\n");
        assert_eq!(evaluate_text_block(&reindented), evaluate_text_block(raw));
    }

    #[test]
    fn preserves_closing_delimiter_on_content_line() {
        let raw = "\"\"\"\n        hello\n        world\"\"\"";
        assert_eq!(evaluate_text_block(raw).as_deref(), Some("hello\nworld"));
        let reindented = reindent_text_block(raw, "    ", "\n");
        assert_eq!(reindented, "\"\"\"\n    hello\n    world\"\"\"");
        assert_eq!(evaluate_text_block(&reindented), evaluate_text_block(raw));
    }

    #[test]
    fn bypasses_unicode_escape_candidates_verbatim_including_crlf() {
        let cases = [
            // Non-leading \u000a
            "\"\"\"\n            x\\u000a y\n            \"\"\"",
            // Multi-u \uuuu000a
            "\"\"\"\n            a\\uuuu000a  b\n            \"\"\"",
            // Non-leading \u000d
            "\"\"\"\n            p\\u000d q\n            \"\"\"",
            // Leading \u0020
            "\"\"\"\n            \\u0020leading\n            \"\"\"",
            // Conservative false positive: escaped backslash before u
            "\"\"\"\n            literal \\\\u000a text\n            \"\"\"",
            // CRLF line endings must remain untouched even when line_ending is LF
            "\"\"\"\r\n            x\\u000a y\r\n            \"\"\"",
        ];

        for raw in cases {
            assert_eq!(
                reindent_text_block(raw, "  ", "\n").as_bytes(),
                raw.as_bytes(),
                "expected verbatim bypass for unicode escape candidate: {raw:?}"
            );
            assert_eq!(
                reindent_text_block(raw, "\t", "\n").as_bytes(),
                raw.as_bytes(),
                "expected verbatim bypass with tab indent for unicode escape candidate: {raw:?}"
            );
        }
    }

    #[test]
    fn still_reindents_backslashes_without_unicode_escape_candidate() {
        let raw = "\"\"\"\n            keep   \\s\n            join \\\n            end \\\\ \\t\n            \"\"\"";
        let reindented = reindent_text_block(raw, "    ", "\n");
        assert_ne!(reindented, raw);
        assert_eq!(
            reindented,
            "\"\"\"\n    keep   \\s\n    join \\\n    end \\\\ \\t\n    \"\"\""
        );
        assert_eq!(
            evaluate_text_block(&reindented).as_deref(),
            Some("keep    \njoin end \\ \t\n")
        );
    }
}

//! Conversion of Java documentation comments to Markdown.

use std::fmt::Write as _;

/// Converts classic and Markdown documentation comments to readable Markdown.
#[must_use]
pub fn markdown(comment: &str) -> String {
    let comment = comment.trim();
    let classic = comment.starts_with("/**");
    let body = if let Some(body) = comment.strip_prefix("/**") {
        body.strip_suffix("*/").unwrap_or(body)
    } else {
        comment
    };
    let mut text = String::with_capacity(body.len());
    for line in body.lines() {
        let line = line.trim_start();
        let line = line
            .strip_prefix(if classic { "*" } else { "///" })
            .unwrap_or(line);
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(
            line.strip_prefix(' ')
                .unwrap_or(line)
                .trim_end_matches('\r'),
        );
    }
    let mut out = String::with_capacity(text.len());
    let mut section = "";
    let mut rest = text.trim();
    while !rest.is_empty() {
        if rest.starts_with('@')
            && (out.is_empty() || out.ends_with('\n'))
            && let Some(tail) = block_tag(rest, &mut out, &mut section)
        {
            rest = tail;
            continue;
        }
        if let Some(tail) = rest.strip_prefix("{@")
            && let Some((tag, tail)) = inline_tag(tail)
        {
            let (kind, value) = split_word(tag);
            match kind {
                "code" => code(&mut out, value, false),
                "literal" => literal(&mut out, value),
                "link" | "linkplain" => reference(&mut out, value, kind == "link"),
                "return" => {
                    let _ = write!(out, "**Returns:** {value}");
                }
                _ => {
                    let _ = write!(out, "{{@{tag}}}");
                }
            }
            rest = tail;
            continue;
        }
        if classic
            && rest.starts_with('<')
            && let Some(tail) = html(rest, &mut out)
        {
            rest = tail;
            continue;
        }
        if !classic && rest.starts_with('`') {
            let count = rest.bytes().take_while(|&b| b == b'`').count();
            let end = rest[count..]
                .find(&rest[..count])
                .map_or(rest.len(), |i| i + count * 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let len = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| matches!(c, '@' | '{' | '<' | '`'))
            .map_or(rest.len(), |(i, _)| i);
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out.truncate(out.trim_end().len());
    out
}

fn split_word(value: &str) -> (&str, &str) {
    value
        .split_once(char::is_whitespace)
        .map_or((value, ""), |(word, rest)| (word, rest.trim_start()))
}

fn block_tag<'a>(text: &'a str, out: &mut String, section: &mut &'static str) -> Option<&'a str> {
    let (line, tail) = text.split_once('\n').unwrap_or((text, ""));
    let (tag, body) = split_word(line);
    let title = match tag {
        "@param" => "Parameters",
        "@throws" | "@exception" => "Throws",
        "@return" => "Returns",
        "@see" => "See also",
        "@since" => "Since",
        "@deprecated" => "Deprecated",
        "@apiNote" => "API note",
        "@implNote" => "Implementation note",
        "@implSpec" => "Implementation requirements",
        "@author" => "Author",
        "@version" => "Version",
        _ => return None,
    };
    if *section != title {
        paragraph(out);
        let _ = write!(out, "**{title}:**");
        *section = title;
    }
    match tag {
        "@param" | "@throws" | "@exception" => {
            let (name, description) = split_word(body);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            let _ = write!(out, "- `{name}` ");
            Some(&text[line.len() - description.len()..])
        }
        "@see" if !body.starts_with(['<', '"', '{']) => {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("- ");
            reference(out, body, true);
            out.push('\n');
            Some(tail)
        }
        _ => {
            out.push(' ');
            Some(&text[line.len() - body.len()..])
        }
    }
}

fn paragraph(out: &mut String) {
    if !out.is_empty() {
        out.truncate(out.trim_end().len());
        out.push_str("\n\n");
    }
}

// Java examples can contain nested braces, e.g. {@code new int[] {1, 2}}.
fn inline_tag(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    for (i, c) in text.match_indices(['{', '}']) {
        match c {
            "{" => depth += 1,
            _ if depth == 0 => return Some((&text[..i], &text[i + 1..])),
            _ => depth -= 1,
        }
    }
    None
}

fn reference(out: &mut String, value: &str, monospace: bool) {
    let mut params = false;
    let label = value
        .split_once(|c: char| {
            match c {
                '(' => params = true,
                ')' => params = false,
                _ => {}
            }
            !params && c.is_whitespace()
        })
        .map_or(value, |(_, label)| label.trim());
    if monospace {
        code(out, label, false);
    } else {
        literal(out, label);
    }
}

fn literal(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '`' | '*' | '_' | '[' | ']' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
}

fn code(out: &mut String, value: &str, block: bool) {
    let mut width = if block { 3 } else { 1 };
    let mut run = 0;
    for b in value.bytes() {
        run = if b == b'`' { run + 1 } else { 0 };
        width = width.max(run + 1);
    }
    let pad = !block && (value.starts_with('`') || value.ends_with('`'));
    if block {
        paragraph(out);
    }
    out.extend(std::iter::repeat_n('`', width));
    if block {
        out.push_str("java\n");
    } else if pad {
        out.push(' ');
    }
    out.push_str(value);
    if block {
        out.push('\n');
    } else if pad {
        out.push(' ');
    }
    out.extend(std::iter::repeat_n('`', width));
    if block {
        out.push_str("\n\n");
    }
}

fn html<'a>(text: &'a str, out: &mut String) -> Option<&'a str> {
    let (tag, rest) = text[1..].split_once('>')?;
    let (name, attrs) = split_word(tag.trim_end_matches('/'));
    match name {
        "p" | "/p" | "ul" | "/ul" | "ol" | "/ol" => paragraph(out),
        "br" => out.push_str("  \n"),
        "li" => {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("- ");
        }
        "/li" => (),
        "strong" | "/strong" | "b" | "/b" => out.push_str("**"),
        "em" | "/em" | "i" | "/i" => out.push('*'),
        "a" => {
            let (label, tail) = rest.split_once("</a>")?;
            let url = attrs
                .strip_prefix("href=")
                .and_then(|s| s.split(['\'', '"']).nth(1));
            if let Some(url) = url.filter(|s| {
                (s.starts_with("https://") || s.starts_with("http://"))
                    && !s.contains([')', '\n', ' '])
            }) {
                let _ = write!(out, "[{label}]({url})");
            } else {
                out.push_str(label);
            }
            return Some(tail);
        }
        "pre" | "code" | "tt" => {
            let block = name == "pre";
            let close = match name {
                "pre" => "</pre>",
                "tt" => "</tt>",
                _ => "</code>",
            };
            let (value, tail) = rest.split_once(close)?;
            let value = value.trim_matches('\n').trim_end();
            if let Some(raw) = value
                .trim()
                .strip_prefix("{@code")
                .and_then(|s| s.strip_suffix('}'))
            {
                code(
                    out,
                    raw.strip_prefix(' ')
                        .unwrap_or(raw)
                        .trim_matches('\n')
                        .trim_end(),
                    block,
                );
            } else {
                let raw = value
                    .strip_prefix("<code>")
                    .and_then(|s| s.strip_suffix("</code>"))
                    .unwrap_or(value);
                let decoded = raw
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&");
                code(out, decoded.trim_matches('\n'), block);
            }
            return Some(tail);
        }
        _ => return None,
    }
    Some(rest)
}

#[cfg(test)]
mod tests {
    use super::markdown;

    #[test]
    fn grouped_tags_and_references() {
        let doc = markdown(
            "/** Use {@link #put(int, int) put} with {@literal <T>}.\n * @param <T> element\n * @param x first\n *   line two\n * @return {@code x}\n * @throws Error bad input\n * @exception Bad worse\n * @see #put(int, int)\n */",
        );
        assert_eq!(
            doc,
            "Use `put` with &lt;T&gt;.\n\n**Parameters:**\n- `<T>` element\n- `x` first\n  line two\n\n**Returns:** `x`\n\n**Throws:**\n- `Error` bad input\n- `Bad` worse\n\n**See also:**\n- `#put(int, int)`"
        );
    }

    #[test]
    fn html_and_code_examples() {
        let doc = markdown(
            "/** <b>Example</b><p><ul><li>one<li>two</ul><pre>{@code\n * if (x < 2) {\n *     x++;\n * }\n * }</pre> */",
        );
        assert_eq!(
            doc,
            "**Example**\n\n- one\n- two\n\n```java\nif (x < 2) {\n    x++;\n}\n```"
        );
        assert_eq!(
            markdown("/** {@code new int[] {1}} and <code>A&lt;B&gt;</code> */"),
            "`new int[] {1}` and `A<B>`"
        );
        assert_eq!(
            markdown("/** before {@link unfinished */"),
            "before {@link unfinished"
        );
    }

    #[test]
    fn markdown_examples_are_not_javadoc_tags() {
        assert_eq!(
            markdown("/// # Title\n/// A **value**\n/// ```java\n/// @param x\n/// ```"),
            "# Title\nA **value**\n```java\n@param x\n```"
        );
    }
}

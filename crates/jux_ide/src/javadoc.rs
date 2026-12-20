//! Conversion of Java documentation comments to Markdown.

/// Converts classic and Markdown documentation comments to readable Markdown.
#[must_use]
pub fn markdown(comment: &str) -> String {
    let comment = comment.trim();
    let classic = comment.starts_with("/**");
    let body = if classic {
        comment
            .strip_prefix("/**")
            .unwrap_or(comment)
            .strip_suffix("*/")
            .unwrap_or(comment)
    } else {
        comment
    };
    let mut result = String::new();
    for line in body.lines() {
        let line = line.trim_start();
        let line = if classic {
            line.strip_prefix('*')
                .unwrap_or(line)
                .strip_prefix(' ')
                .unwrap_or(line.strip_prefix('*').unwrap_or(line))
        } else {
            line.strip_prefix("///")
                .unwrap_or(line)
                .strip_prefix(' ')
                .unwrap_or(line.strip_prefix("///").unwrap_or(line))
        };
        if !result.is_empty() {
            result.push('\n');
        }
        if let Some(rest) = line.strip_prefix("@param ") {
            result.push_str("**Parameters:** ");
            result.push_str(rest);
        } else if let Some(rest) = line.strip_prefix("@return ") {
            result.push_str("**Returns:** ");
            result.push_str(rest);
        } else if let Some(rest) = line
            .strip_prefix("@throws ")
            .or_else(|| line.strip_prefix("@exception "))
        {
            result.push_str("**Throws:** ");
            result.push_str(rest);
        } else if let Some(rest) = line.strip_prefix("@deprecated") {
            result.push_str("**Deprecated:** ");
            result.push_str(rest.trim_start());
        } else {
            result.push_str(line);
        }
    }
    let mut out = String::new();
    let mut rest = result.as_str();
    while let Some(start) = rest.find("{@") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let tag = &rest[start + 2..start + end];
        let (kind, value) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        match kind {
            "code" => {
                out.push('`');
                out.push_str(value.trim());
                out.push('`');
            }
            "literal" => out.push_str(value.trim()),
            "link" | "linkplain" => {
                let value = value.trim();
                out.push_str(
                    value
                        .split_once(char::is_whitespace)
                        .map_or(value, |(_, label)| label.trim()),
                );
            }
            _ => out.push_str(tag),
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    for (from, to) in [
        ("<pre>", "\n```\n"),
        ("</pre>", "\n```\n"),
        ("<code>", "`"),
        ("</code>", "`"),
        ("<p>", "\n\n"),
        ("</p>", "\n"),
        ("<ul>", "\n"),
        ("</ul>", "\n"),
        ("<li>", "\n- "),
        ("</li>", ""),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&amp;", "&"),
    ] {
        out = out.replace(from, to);
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::markdown;
    #[test]
    fn classic_and_markdown_comments() {
        assert_eq!(
            markdown("/**\n * Use {@code x}.\n * @return a value\n */"),
            "Use `x`.\n**Returns:** a value"
        );
        assert_eq!(
            markdown("/// # Title\n/// A **value**"),
            "# Title\nA **value**"
        );
    }
}

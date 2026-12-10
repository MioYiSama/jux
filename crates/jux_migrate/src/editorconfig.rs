use toml::Value;
use toml::map::Map;

// Match the same generic Java sections recognized by jux_fmt.
fn matches_java(pattern: &str) -> bool {
    matches!(pattern, "*" | "*.java" | "**.java")
        || pattern
            .strip_prefix("*.{")
            .and_then(|s| s.strip_suffix('}'))
            .is_some_and(|exts| exts.split(',').any(|ext| ext.trim() == "java"))
}

pub(crate) fn apply(content: &str, fmt: &mut Map<String, Value>) {
    let mut matches = false;
    let mut section = Map::new();
    let mut has_indent_size = false;
    for line in content.lines().map(str::trim) {
        if line.starts_with('#') || line.starts_with(';') || line.is_empty() {
            continue;
        }
        if let Some(pattern) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if matches {
                fmt.extend(std::mem::take(&mut section));
            }
            section.clear();
            matches = matches_java(pattern.trim());
            has_indent_size = false;
            continue;
        }
        if !matches {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        match key.as_str() {
            "indent_style" if value == "space" || value == "tab" => {
                section.insert(
                    "indent-style".into(),
                    Value::String(if value == "space" { "spaces" } else { "tabs" }.into()),
                );
            }
            "indent_size" | "tab_width" => {
                if let Ok(size) = value.parse::<i64>()
                    && size > 0
                    && (key == "indent_size" || !has_indent_size)
                {
                    section.insert("indent-width".into(), Value::Integer(size));
                    if key == "indent_size" {
                        has_indent_size = true;
                    }
                }
            }
            "max_line_length" => {
                if let Ok(size) = value.parse::<i64>()
                    && size > 0
                {
                    section.insert("line-width".into(), Value::Integer(size));
                }
            }
            "end_of_line" if value == "lf" || value == "crlf" => {
                section.insert("line-ending".into(), Value::String(value));
            }
            _ => {}
        }
    }
    if matches {
        fmt.extend(std::mem::take(&mut section));
    }
}

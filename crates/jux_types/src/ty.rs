//! Structural Java types used by inference and overload selection.

use std::fmt;

/// A Java type, including unresolved and error-recovery types.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Ty {
    /// A primitive type.
    Primitive(String),
    /// A named type and its type arguments.
    Named(String, Vec<Self>),
    /// An array component type.
    Array(Box<Self>),
    /// A wildcard with an optional upper or lower bound.
    Wildcard(Option<(Bound, Box<Self>)>),
    /// The null type.
    Null,
    /// The void type.
    Void,
    /// An unknown type, absorbing subsequent errors.
    Error,
}

/// The direction of a wildcard bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Bound {
    /// An upper bound.
    Extends,
    /// A lower bound.
    Super,
}

fn strip_annotations(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut result = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        if ch != '@' {
            result.push(ch);
            continue;
        }
        while chars
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || matches!(*c, '_' | '$' | '.'))
        {
            chars.next();
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek() == Some(&'(') {
            let mut depth = 0usize;
            let mut quote = None;
            let mut escaped = false;
            for c in chars.by_ref() {
                if let Some(delimiter) = quote {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == delimiter {
                        quote = None;
                    }
                } else if matches!(c, '\'' | '"') {
                    quote = Some(c);
                } else if c == '(' {
                    depth += 1;
                } else if c == ')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        }
        result.push(' ');
    }
    result
}

impl Ty {
    /// Parses a declaration type, preserving generic arguments and arrays.
    pub(crate) fn parse(text: &str) -> Self {
        if text.contains('@') {
            return Self::parse(&strip_annotations(text));
        }
        let text = text.trim();
        if text.is_empty() || text == "<error>" {
            return Self::Error;
        }
        if text == "?" {
            return Self::Wildcard(None);
        }
        if let Some(bound) = text
            .strip_prefix('?')
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix("extends "))
        {
            return Self::Wildcard(Some((Bound::Extends, Box::new(Self::parse(bound)))));
        }
        if let Some(bound) = text
            .strip_prefix('?')
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix("super "))
        {
            return Self::Wildcard(Some((Bound::Super, Box::new(Self::parse(bound)))));
        }
        if let Some(component) = text.strip_suffix("...").or_else(|| text.strip_suffix("[]")) {
            return Self::Array(Box::new(Self::parse(component)));
        }
        let mut depth = 0usize;
        let mut qualifier = None;
        for (pos, ch) in text.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && text[pos + 1..].trim_start().starts_with('.') {
                        qualifier = Some(pos + 1);
                    }
                }
                '&' if depth == 0 => return Self::Named(text.to_owned(), Vec::new()),
                _ => {}
            }
        }
        // The final segment owns the member type's arguments. Keeping the
        // qualifier's '<...>' here would resolve Outer<T>.Inner<U> as Outer.
        if let Some(pos) = qualifier {
            let mut owner = String::with_capacity(text.len());
            for ch in text[..pos].chars() {
                match ch {
                    '<' => depth += 1,
                    '>' => depth = depth.saturating_sub(1),
                    _ if depth == 0 && !ch.is_whitespace() => owner.push(ch),
                    _ => {}
                }
            }
            owner.push_str(text[pos..].trim_start());
            return Self::parse(&owner);
        }
        match text {
            "null" => return Self::Null,
            "void" => return Self::Void,
            "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double" => {
                return Self::Primitive(text.to_owned());
            }
            _ => {}
        }
        if let Some(start) = text.find('<')
            && let Some(inner) = text.get(start + 1..).and_then(|s| s.strip_suffix('>'))
        {
            let mut depth = 0usize;
            let mut last = 0;
            let mut args = Vec::new();
            for (i, ch) in inner.char_indices() {
                match ch {
                    '<' => depth += 1,
                    '>' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        args.push(Self::parse(&inner[last..i]));
                        last = i + 1;
                    }
                    _ => {}
                }
            }
            if !inner.trim().is_empty() {
                args.push(Self::parse(&inner[last..]));
            }
            return Self::Named(text[..start].trim().to_owned(), args);
        }
        Self::Named(text.to_owned(), Vec::new())
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Primitive(name) => f.write_str(name),
            Self::Named(name, args) => {
                f.write_str(name)?;
                if !args.is_empty() {
                    f.write_str("<")?;
                    for (i, arg) in args.iter().enumerate() {
                        if i != 0 {
                            f.write_str(", ")?;
                        }
                        write!(f, "{arg}")?;
                    }
                    f.write_str(">")?;
                }
                Ok(())
            }
            Self::Array(component) => write!(f, "{component}[]"),
            Self::Wildcard(None) => f.write_str("?"),
            Self::Wildcard(Some((Bound::Extends, bound))) => write!(f, "? extends {bound}"),
            Self::Wildcard(Some((Bound::Super, bound))) => write!(f, "? super {bound}"),
            Self::Null => f.write_str("null"),
            Self::Void => f.write_str("void"),
            Self::Error => f.write_str("<error>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Ty;

    #[test]
    fn strips_type_use_annotations_in_nested_types() {
        assert_eq!(Ty::parse("@NonNull T"), Ty::parse("T"));
        assert_eq!(
            Ty::parse("List<@a.Mark(value = \"@x\") ? extends @NonNull String>"),
            Ty::parse("List<? extends String>")
        );
        assert_eq!(Ty::parse("String @A []"), Ty::parse("String[]"));
    }
}

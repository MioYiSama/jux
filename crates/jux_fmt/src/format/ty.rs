//! Formatting for Java types, generics, wildcards, bounds, and qualified names.

use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

use crate::doc::Doc;
use crate::format::FormatContext;

/// Formats a dot-separated `QualifiedName` (`a.b.c`).
pub(super) fn format_qualified_name<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `<T extends A & B, U>` type parameter list.
pub(super) fn format_type_param_list<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::Lt, SyntaxKind::Gt, false)
}

/// Formats `[@Ann] T [extends A & B]`.
pub(super) fn format_type_param<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::TypeBound => {
                parts.push(ctx.b.space());
                parts.push(format_type_bound(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `extends A & B`.
pub(super) fn format_type_bound<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::ExtendsKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Amp => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `<A, ? extends B>` or diamond `<>`.
pub(super) fn format_type_arg_list<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::Lt, SyntaxKind::Gt, false)
}

/// Formats `[@Ann] ? [extends T | super T]`.
pub(super) fn format_wildcard_type<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::ExtendsKw | SyntaxKind::SuperKw) =>
            {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `[@Ann] int` / `void`.
pub(super) fn format_primitive_type<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `Outer<A>.Inner<B>`.
pub(super) fn format_class_type<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `[@Ann] Foo<Bar>`.
pub(super) fn format_class_type_segment<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `T[][]` or `T @Ann []`.
pub(super) fn format_array_type<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArrayDim => {
                if n.children().any(|c| c.kind() == SyntaxKind::Annotation) {
                    parts.push(ctx.b.space());
                }
                parts.push(format_array_dim(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `[@Ann] []` or `[@Ann] [expr]`.
pub(super) fn format_array_dim<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `A & B & C`.
pub(super) fn format_intersection_type<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Amp => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `Ex1 | Ex2`.
pub(super) fn format_union_type<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Pipe => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `var`.
pub(super) fn format_var_type<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

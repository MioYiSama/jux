//! Formatting for Java 8–25 statements, blocks, switch expressions/statements,
//! try-with-resources, and pattern matching.

use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::doc::Doc;
use crate::format::FormatContext;
use crate::format::decl::{ModifierLayout, format_modifiers};
use crate::format::expr::format_binary_expr_aligned;

/// Formats a `{ stmt* }` block.
pub(super) fn format_block<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut lbrace: Option<SyntaxToken> = None;
    let mut rbrace: Option<SyntaxToken> = None;
    let mut stmts: Vec<SyntaxNode> = Vec::new();
    let mut extra_tokens: Vec<SyntaxToken> = Vec::new();

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LBrace && lbrace.is_none() => {
                lbrace = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RBrace => {
                rbrace = Some(t);
            }
            SyntaxElement::Node(n) => stmts.push(n),
            SyntaxElement::Token(t) => extra_tokens.push(t),
        }
    }

    let lbrace_doc = lbrace.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    if stmts.is_empty() && extra_tokens.is_empty() {
        if let Some(rb) = rbrace {
            if ctx.comments.has_unformatted_leading_comments(&rb) {
                let dangling = ctx.format_dangling_comments(&rb);
                let rb_doc = ctx.token_without_leading(&rb);
                return ctx.b.concat([
                    lbrace_doc,
                    ctx.b.indent(ctx.b.concat([ctx.b.hard_line(), dangling])),
                    ctx.b.hard_line(),
                    rb_doc,
                ]);
            }
            // Keep the handler's closing line distinct in javac's line table.
            // SpotBugs uses it when inspecting an intentionally empty catch.
            let separator = if node
                .parent()
                .is_some_and(|p| p.kind() == SyntaxKind::CatchClause)
            {
                ctx.b.hard_line()
            } else {
                Doc::Empty
            };
            return ctx.b.concat([lbrace_doc, separator, ctx.token(&rb)]);
        }
        return lbrace_doc;
    }

    let mut body_parts = Vec::new();
    if !stmts.is_empty() {
        body_parts.push(ctx.format_statement_like_list(&stmts, |_, _| false));
    }
    for t in &extra_tokens {
        body_parts.push(ctx.token(t));
    }

    let rbrace_doc = if let Some(rb) = rbrace {
        if ctx.comments.has_unformatted_leading_comments(&rb) {
            let dangling = ctx.format_dangling_comments(&rb);
            body_parts.push(ctx.b.hard_line());
            body_parts.push(dangling);
            ctx.token_without_leading(&rb)
        } else {
            ctx.token(&rb)
        }
    } else {
        ctx.b.empty()
    };

    ctx.b.concat([
        lbrace_doc,
        ctx.b
            .indent(ctx.b.concat([ctx.b.hard_line(), ctx.b.concat(body_parts)])),
        ctx.b.hard_line(),
        rbrace_doc,
    ])
}

/// Formats `final var x = 1, y = 2;`.
pub(super) fn format_local_var_decl_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut saw_type = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Inline));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::VarDeclarator => {
                parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Node(n) if !saw_type => {
                saw_type = true;
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.soft_line_or_space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }

    ctx.b.group(ctx.b.concat(parts))
}

/// Formats a local type declaration statement (`class Local {}`).
pub(super) fn format_local_type_decl_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `if (cond) then [else alt]`.
pub(super) fn format_if_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut prev_was_block = false;
    let mut after_rparen = false;
    let mut after_else = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::IfKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LParen => {
                parts.push(ctx.token(&t));
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                parts.push(ctx.token(&t));
                after_rparen = true;
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::ElseKw => {
                if prev_was_block {
                    parts.push(ctx.b.space());
                } else {
                    parts.push(ctx.b.hard_line());
                }
                parts.push(ctx.token(&t));
                after_else = true;
                prev_was_block = false;
            }
            SyntaxElement::Node(n) if after_rparen => {
                after_rparen = false;
                prev_was_block = n.kind() == SyntaxKind::Block;
                parts.push(format_branch_body(ctx, &n));
            }
            SyntaxElement::Node(n) if after_else => {
                after_else = false;
                if n.kind() == SyntaxKind::IfStmt {
                    parts.push(ctx.b.space());
                    parts.push(format_if_stmt(ctx, &n));
                } else {
                    parts.push(format_branch_body(ctx, &n));
                }
            }
            other => parts.push(ctx.element(&other)),
        }
    }

    ctx.b.concat(parts)
}

/// Formats a control-flow branch body (`{ ... }` stays on same line; single-statement
/// branch stays inline if short or indents on next line).
fn format_branch_body<'a>(ctx: &mut FormatContext<'a, '_>, body: &SyntaxNode) -> Doc<'a> {
    match body.kind() {
        SyntaxKind::Block => ctx.b.concat([ctx.b.space(), format_block(ctx, body)]),
        SyntaxKind::EmptyStmt => ctx.format_node(body),
        _ => ctx.b.group(
            ctx.b
                .indent(ctx.b.concat([ctx.b.hard_line(), ctx.format_node(body)])),
        ),
    }
}

/// Formats classic `for (init; cond; update) body`.
pub(super) fn format_for_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut header_parts = Vec::new();
    let mut body_node: Option<SyntaxNode> = None;
    let mut after_rparen = false;
    let mut semi_count = 0usize;

    for elem in node.children_with_tokens() {
        if after_rparen {
            if let SyntaxElement::Node(n) = elem {
                body_node = Some(n);
            } else {
                header_parts.push(ctx.element(&elem));
            }
            continue;
        }
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::ForKw => {
                header_parts.push(ctx.token(&t));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Semi => {
                semi_count += 1;
                header_parts.push(ctx.token(&t));
                // Space after `;` unless immediately followed by `;` or `)`.
                if semi_count <= 2 {
                    header_parts.push(ctx.b.soft_line_or_space());
                }
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                // Trim trailing space before `)` in `for (;;)` if last part was SoftLineOrSpace.
                if matches!(header_parts.last(), Some(Doc::SoftLineOrSpace)) {
                    header_parts.pop();
                }
                header_parts.push(ctx.token(&t));
                after_rparen = true;
            }
            SyntaxElement::Node(n) => {
                header_parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Token(t) => header_parts.push(ctx.token(&t)),
        }
    }

    let header = ctx.b.group(ctx.b.concat(header_parts));
    if let Some(body) = body_node {
        ctx.b.concat([header, format_branch_body(ctx, &body)])
    } else {
        header
    }
}

/// Formats `ForInit` (`int i = 0, j = 1` or `a = 1, b = 2`).
pub(super) fn format_for_init<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let has_var_decl = node
        .children()
        .any(|c| c.kind() == SyntaxKind::VarDeclarator);
    let mut parts = Vec::new();
    let mut saw_type = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Inline));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n)
                if has_var_decl && n.kind() != SyntaxKind::VarDeclarator && !saw_type =>
            {
                saw_type = true;
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `ForUpdate` (`i++, j--`).
pub(super) fn format_for_update<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats enhanced `for (Type x : iterable) body`.
pub(super) fn format_enhanced_for_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut header_parts = Vec::new();
    let mut body_node: Option<SyntaxNode> = None;
    let mut after_rparen = false;
    let mut saw_type = false;

    for elem in node.children_with_tokens() {
        if after_rparen {
            if let SyntaxElement::Node(n) = elem {
                body_node = Some(n);
            } else {
                header_parts.push(ctx.element(&elem));
            }
            continue;
        }
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::ForKw => {
                header_parts.push(ctx.token(&t));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                header_parts.push(format_modifiers(ctx, &n, ModifierLayout::Inline));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if !saw_type => {
                saw_type = true;
                header_parts.push(ctx.format_node(&n));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Colon => {
                header_parts.push(ctx.b.space());
                header_parts.push(ctx.token(&t));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                header_parts.push(ctx.token(&t));
                after_rparen = true;
            }
            other => header_parts.push(ctx.element(&other)),
        }
    }

    let header = ctx.b.group(ctx.b.concat(header_parts));
    if let Some(body) = body_node {
        ctx.b.concat([header, format_branch_body(ctx, &body)])
    } else {
        header
    }
}

/// Formats `while (cond) body`.
pub(super) fn format_while_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut header_parts = Vec::new();
    let mut body_node: Option<SyntaxNode> = None;
    let mut after_rparen = false;

    for elem in node.children_with_tokens() {
        if after_rparen {
            if let SyntaxElement::Node(n) = elem {
                body_node = Some(n);
            } else {
                header_parts.push(ctx.element(&elem));
            }
            continue;
        }
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::WhileKw => {
                header_parts.push(ctx.token(&t));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                header_parts.push(ctx.token(&t));
                after_rparen = true;
            }
            other => header_parts.push(ctx.element(&other)),
        }
    }

    let header = ctx.b.group(ctx.b.concat(header_parts));
    if let Some(body) = body_node {
        ctx.b.concat([header, format_branch_body(ctx, &body)])
    } else {
        header
    }
}

/// Formats `do body while (cond);`.
pub(super) fn format_do_while_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut after_do = false;
    let mut body_was_block = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::DoKw => {
                parts.push(ctx.token(&t));
                after_do = true;
            }
            SyntaxElement::Node(n) if after_do => {
                after_do = false;
                body_was_block = n.kind() == SyntaxKind::Block;
                parts.push(format_branch_body(ctx, &n));
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::WhileKw => {
                if body_was_block {
                    parts.push(ctx.b.space());
                } else {
                    parts.push(ctx.b.hard_line());
                }
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }

    ctx.b.concat(parts)
}

/// Formats `switch (expr) { ... }` statement (also reused by `SwitchExpr`).
pub(super) fn format_switch_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::SwitchKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::SwitchBlock => {
                parts.push(ctx.b.space());
                parts.push(format_switch_block(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `{ switch_group* | switch_rule* }`.
pub(super) fn format_switch_block<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    format_block(ctx, node)
}

/// Formats classic `case ...: (case ...:)* stmt*` switch group.
pub(super) fn format_switch_group<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut label_parts: Vec<Doc<'a>> = Vec::new();
    let mut stmts: Vec<SyntaxNode> = Vec::new();
    let mut seen_first_label = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::SwitchLabel => {
                if seen_first_label {
                    label_parts.push(ctx.b.hard_line());
                }
                label_parts.push(format_switch_label(ctx, &n));
                seen_first_label = true;
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Colon => {
                label_parts.push(ctx.token(&t));
            }
            SyntaxElement::Node(n) => stmts.push(n),
            SyntaxElement::Token(t) => label_parts.push(ctx.token(&t)),
        }
    }

    let labels = ctx.b.concat(label_parts);
    if stmts.is_empty() {
        return labels;
    }

    let stmt_doc = ctx.format_statement_like_list(&stmts, |_, _| false);
    ctx.b.concat([
        labels,
        ctx.b.indent(ctx.b.concat([ctx.b.hard_line(), stmt_doc])),
    ])
}

/// Formats arrow `case ... -> expr; | throw ...; | { ... }` switch rule.
pub(super) fn format_switch_rule<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut after_arrow = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Arrow => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                after_arrow = true;
            }
            SyntaxElement::Node(n) if after_arrow => {
                after_arrow = false;
                if n.kind() == SyntaxKind::Block {
                    parts.push(ctx.b.space());
                    parts.push(format_block(ctx, &n));
                } else {
                    let body = if n.kind() == SyntaxKind::BinaryExpr {
                        format_binary_expr_aligned(ctx, &n)
                    } else {
                        ctx.format_node(&n)
                    };
                    parts.push(
                        ctx.b
                            .continuation_indent(ctx.b.concat([ctx.b.soft_line_or_space(), body])),
                    );
                }
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.group(ctx.b.concat(parts))
}

/// Formats `case e1, e2 [when guard]` or `default`.
pub(super) fn format_switch_label<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::CaseKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.soft_line_or_space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Guard => {
                parts.push(ctx.b.space());
                parts.push(format_guard(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.group(ctx.b.concat(parts))
}

/// Formats a single `CaseLabelElem`.
pub(super) fn format_case_label_elem<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `try [(resources)] { ... } catch* [finally]`.
pub(super) fn format_try_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::TryKw => {
                parts.push(ctx.token(&t));
            }
            SyntaxElement::Node(n)
                if matches!(
                    n.kind(),
                    SyntaxKind::ResourceSpec
                        | SyntaxKind::Block
                        | SyntaxKind::CatchClause
                        | SyntaxKind::FinallyClause
                ) =>
            {
                parts.push(ctx.b.space());
                parts.push(ctx.format_node(&n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `(resource; ...)` in try-with-resources.
pub(super) fn format_resource_spec<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut open: Option<SyntaxToken> = None;
    let mut close: Option<SyntaxToken> = None;
    let mut items: Vec<(SyntaxNode, Option<SyntaxToken>)> = Vec::new();

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LParen && open.is_none() => {
                open = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                close = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Semi => {
                if let Some(last) = items.last_mut() {
                    last.1 = Some(t);
                }
            }
            SyntaxElement::Node(n) => items.push((n, None)),
            SyntaxElement::Token(_) => {}
        }
    }

    let open_doc = open.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    let mut inner_parts = Vec::new();
    for (idx, (res, semi)) in items.iter().enumerate() {
        if idx > 0 {
            inner_parts.push(ctx.b.soft_line_or_space());
        }
        inner_parts.push(format_resource(ctx, res));
        if let Some(s) = semi {
            inner_parts.push(ctx.token(s));
        }
    }

    let close_doc = close.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    ctx.b.group(
        ctx.b.concat([
            open_doc,
            ctx.b
                .continuation_indent(ctx.b.concat([ctx.b.soft_line(), ctx.b.concat(inner_parts)])),
            ctx.b.soft_line(),
            close_doc,
        ]),
    )
}

/// Formats a single try-with-resources `Resource`.
pub(super) fn format_resource<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let has_declarator = node
        .children()
        .any(|c| c.kind() == SyntaxKind::VarDeclarator);
    let mut parts = Vec::new();
    let mut saw_type = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Inline));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n)
                if has_declarator && n.kind() != SyntaxKind::VarDeclarator && !saw_type =>
            {
                saw_type = true;
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `catch (Ex e) { ... }`.
pub(super) fn format_catch_clause<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::CatchKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Block => {
                parts.push(ctx.b.space());
                parts.push(format_block(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `final Ex1 | Ex2 e` inside `catch (...)`.
pub(super) fn format_catch_param<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut saw_type = false;
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Inline));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if !saw_type => {
                saw_type = true;
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `finally { ... }`.
pub(super) fn format_finally_clause<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::FinallyKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `synchronized (expr) { ... }`.
pub(super) fn format_synchronized_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::SynchronizedKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Block => {
                parts.push(ctx.b.space());
                parts.push(format_block(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `return [expr];`.
pub(super) fn format_return_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let has_expr = node.children().next().is_some();
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::ReturnKw => {
                parts.push(ctx.token(&t));
                if has_expr {
                    parts.push(ctx.b.space());
                }
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `throw expr;`.
pub(super) fn format_throw_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::ThrowKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `break [label];` or `continue [label];`.
pub(super) fn format_break_or_continue_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let has_label = node.child_tokens().any(|t| t.kind() == SyntaxKind::Ident);
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::BreakKw | SyntaxKind::ContinueKw) =>
            {
                parts.push(ctx.token(&t));
                if has_label {
                    parts.push(ctx.b.space());
                }
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `yield expr;`.
pub(super) fn format_yield_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::YieldKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `assert cond [: msg];`.
pub(super) fn format_assert_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::AssertKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Colon => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `label: stmt`.
pub(super) fn format_labeled_stmt<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Colon => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.hard_line());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `expr;`.
pub(super) fn format_expr_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `;`.
pub(super) fn format_empty_stmt<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `[<T>](this | super)(args);`.
pub(super) fn format_explicit_ctor_invocation<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `[final | @Ann]* (Type | var) name`.
pub(super) fn format_type_pattern<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut saw_type = false;
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Inline));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if !saw_type => {
                saw_type = true;
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `Point(int x, int y)`.
pub(super) fn format_record_pattern<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `(pattern, ...)` inside a record pattern.
pub(super) fn format_record_pattern_list<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::LParen, SyntaxKind::RParen, false)
}

/// Formats `_` unnamed pattern.
pub(super) fn format_unnamed_pattern<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `when expr` switch guard.
pub(super) fn format_guard<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::WhenKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

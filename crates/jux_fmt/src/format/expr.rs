//! Formatting for Java 8–25 expressions, fluent call chains, lambdas, casts,
//! array initializers, and switch expressions.

use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::doc::Doc;
use crate::format::FormatContext;
use crate::format::decl::{ModifierLayout, format_modifiers};
use crate::format::stmt::format_switch_stmt;

/// Formats `lhs = rhs`, `lhs += rhs`, etc.
pub(super) fn format_assign_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut after_op = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if is_assign_op(t.kind()) => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                after_op = true;
            }
            SyntaxElement::Node(n) if after_op => {
                after_op = false;
                let rhs = if n.kind() == SyntaxKind::BinaryExpr {
                    // The assignment already contributes a continuation indent; keep
                    // chained binary continuations aligned with that indent instead of
                    // nesting a second continuation level.
                    format_binary_expr_aligned(ctx, &n)
                } else {
                    ctx.format_node(&n)
                };
                if matches!(
                    n.kind(),
                    SyntaxKind::LambdaExpr | SyntaxKind::SwitchExpr | SyntaxKind::ArrayInit
                ) || is_text_block_node(&n)
                {
                    parts.push(ctx.b.space());
                    parts.push(rhs);
                } else {
                    parts.push(
                        ctx.b
                            .continuation_indent(ctx.b.concat([ctx.b.soft_line_or_space(), rhs])),
                    );
                }
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.group(ctx.b.concat(parts))
}

fn is_assign_op(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Eq
            | SyntaxKind::PlusEq
            | SyntaxKind::MinusEq
            | SyntaxKind::StarEq
            | SyntaxKind::SlashEq
            | SyntaxKind::PercentEq
            | SyntaxKind::AmpEq
            | SyntaxKind::PipeEq
            | SyntaxKind::CaretEq
            | SyntaxKind::ShlEq
            | SyntaxKind::ShrEq
            | SyntaxKind::UshrEq
    )
}

fn is_text_block_node(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::LiteralExpr
        && node
            .first_token()
            .is_some_and(|t| t.kind() == SyntaxKind::TextBlockLiteral)
}

/// Formats `cond ? then_expr : else_expr`.
pub(super) fn format_ternary_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut cond_doc = ctx.b.empty();
    let mut rest_parts = Vec::new();
    let mut seen_question = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::Question | SyntaxKind::Colon) =>
            {
                seen_question = true;
                rest_parts.push(ctx.b.soft_line_or_space());
                rest_parts.push(ctx.token(&t));
                rest_parts.push(ctx.b.space());
            }
            other if !seen_question => {
                cond_doc = ctx.b.concat([cond_doc, ctx.element(&other)]);
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::BinaryExpr => {
                rest_parts.push(format_binary_expr_aligned(ctx, &n));
            }
            other => {
                rest_parts.push(ctx.element(&other));
            }
        }
    }

    ctx.b.group(ctx.b.concat([
        cond_doc,
        ctx.b.continuation_indent(ctx.b.concat(rest_parts)),
    ]))
}

/// Formats `lhs op rhs`, flattening chains of binary expressions for clean line wrapping.
pub(super) fn format_binary_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let (head_doc, tail_doc) = flatten_binary_parts(ctx, node);
    ctx.b.group(
        ctx.b
            .concat([head_doc, ctx.b.continuation_indent(tail_doc)]),
    )
}

/// Formats a binary expression whose enclosing container already supplies a
/// continuation indent (assignment RHS, call argument, ternary branch, lambda body,
/// parenthesized expression, or switch rule). Its operator continuations align with
/// the first operand's line instead of adding a second continuation indent level.
pub(super) fn format_binary_expr_aligned<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    // Callers invoke this directly rather than through `format_node`, so honor
    // `@formatter:off` protection exactly like the general node dispatcher.
    let text_range = node.text_range();
    if !text_range.is_empty() && ctx.is_entirely_protected(text_range) {
        return ctx.format_verbatim_node(node);
    }
    let (head_doc, tail_doc) = flatten_binary_parts(ctx, node);
    ctx.b.group(ctx.b.concat([head_doc, tail_doc]))
}

fn flatten_binary_parts<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> (Doc<'a>, Doc<'a>) {
    let mut head_doc = ctx.b.empty();
    let mut tail_parts: Vec<Doc<'a>> = Vec::new();
    flatten_binary(ctx, node, &mut head_doc, &mut tail_parts, true);
    (head_doc, ctx.b.concat(tail_parts))
}

fn flatten_binary<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
    head_doc: &mut Doc<'a>,
    tail_parts: &mut Vec<Doc<'a>>,
    is_leftmost: bool,
) {
    let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
    let Some(op_idx) = children.iter().position(|e| e.as_token().is_some()) else {
        let doc = ctx.format_verbatim_node(node);
        if is_leftmost && head_doc.is_empty() {
            *head_doc = doc;
        } else {
            tail_parts.push(doc);
        }
        return;
    };

    let op_tok = children[op_idx]
        .as_token()
        .expect("op_idx points to operator token");

    // Left operand
    let left_elems = &children[..op_idx];
    if left_elems.len() == 1
        && let SyntaxElement::Node(left_node) = &left_elems[0]
        && left_node.kind() == SyntaxKind::BinaryExpr
        && same_binary_group(left_node, op_tok.kind())
    {
        flatten_binary(ctx, left_node, head_doc, tail_parts, is_leftmost);
    } else {
        let left_doc = ctx.b.concat(left_elems.iter().map(|e| ctx.element(e)));
        if is_leftmost && head_doc.is_empty() {
            *head_doc = left_doc;
        } else {
            tail_parts.push(left_doc);
        }
    }

    // Operator + right operand (break before operator for readability: Google / Palantir style).
    tail_parts.push(ctx.b.soft_line_or_space());
    tail_parts.push(ctx.token(op_tok));
    tail_parts.push(ctx.b.space());

    let right_elems = &children[op_idx + 1..];
    for elem in right_elems {
        tail_parts.push(ctx.element(elem));
    }
}

fn same_binary_group(node: &SyntaxNode, op: SyntaxKind) -> bool {
    let group = binary_group_id(op);
    let Some(inner_op) = node.child_tokens().next().map(|t| t.kind()) else {
        return false;
    };
    group != 0 && binary_group_id(inner_op) == group
}

/// Maps binary operators to their Java precedence level (higher binds tighter) so
/// only operators in the same precedence group are flattened into one flat chain.
/// Distinct precedence levels stay nested and keep their grouping visible.
const fn binary_group_id(kind: SyntaxKind) -> u8 {
    match kind {
        SyntaxKind::Star | SyntaxKind::Slash | SyntaxKind::Percent => 1,
        SyntaxKind::Plus | SyntaxKind::Minus => 2,
        SyntaxKind::Shl | SyntaxKind::Shr | SyntaxKind::Ushr => 3,
        SyntaxKind::Lt | SyntaxKind::LtEq | SyntaxKind::Gt | SyntaxKind::GtEq => 4,
        SyntaxKind::EqEq | SyntaxKind::BangEq => 5,
        SyntaxKind::Amp => 6,
        SyntaxKind::Caret => 7,
        SyntaxKind::Pipe => 8,
        SyntaxKind::AmpAmp => 9,
        SyntaxKind::PipePipe => 10,
        _ => 0,
    }
}

/// Formats `expr instanceof (Type | Pattern)`.
pub(super) fn format_instanceof_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::InstanceofKw => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.group(ctx.b.concat(parts))
}

/// Formats `!x`, `-x`, `++x`, `~x`, etc., preserving a separating space when
/// adjacent tokens would otherwise merge under Java's longest-match lexing.
pub(super) fn format_prefix_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut elems = node.children_with_tokens().peekable();
    while let Some(elem) = elems.next() {
        parts.push(ctx.element(&elem));
        if let SyntaxElement::Token(op) = elem
            && let Some(next_kind) = elems.peek().and_then(first_token_kind)
            && prefix_needs_space(op.kind(), next_kind)
        {
            parts.push(ctx.b.space());
        }
    }
    ctx.b.concat(parts)
}

fn first_token_kind(elem: &SyntaxElement) -> Option<SyntaxKind> {
    match elem {
        SyntaxElement::Token(tok) => Some(tok.kind()),
        SyntaxElement::Node(node) => node.first_token().map(|tok| tok.kind()),
    }
}

const fn prefix_needs_space(op: SyntaxKind, next: SyntaxKind) -> bool {
    match op {
        SyntaxKind::Plus => matches!(
            next,
            SyntaxKind::Plus
                | SyntaxKind::PlusPlus
                | SyntaxKind::PlusEq
                | SyntaxKind::Eq
                | SyntaxKind::EqEq
        ),
        SyntaxKind::Minus => matches!(
            next,
            SyntaxKind::Minus
                | SyntaxKind::MinusMinus
                | SyntaxKind::MinusEq
                | SyntaxKind::Arrow
                | SyntaxKind::Eq
                | SyntaxKind::EqEq
                | SyntaxKind::Gt
                | SyntaxKind::GtEq
                | SyntaxKind::Shr
                | SyntaxKind::Ushr
                | SyntaxKind::ShrEq
                | SyntaxKind::UshrEq
        ),
        SyntaxKind::Bang => matches!(next, SyntaxKind::Eq | SyntaxKind::EqEq),
        _ => false,
    }
}

/// Formats `x++`, `x--`.
pub(super) fn format_postfix_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `(Type) expr` or `(A & B) expr`.
pub(super) fn format_cast_expr<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `(expr)`.
pub(super) fn format_paren_expr<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut open_tok: Option<SyntaxToken> = None;
    let mut close_tok: Option<SyntaxToken> = None;
    let mut inner_elems = Vec::new();

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LParen && open_tok.is_none() => {
                open_tok = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RParen => {
                close_tok = Some(t);
            }
            other => inner_elems.push(other),
        }
    }

    let open = open_tok.as_ref().map_or(Doc::Empty, |t| ctx.token(t));
    let inner_doc = if inner_elems.len() == 1
        && let SyntaxElement::Node(n) = &inner_elems[0]
        && n.kind() == SyntaxKind::BinaryExpr
    {
        format_binary_expr_aligned(ctx, n)
    } else {
        ctx.b.concat(inner_elems.iter().map(|e| ctx.element(e)))
    };
    let close = close_tok.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    ctx.b.group(
        ctx.b.concat([
            open,
            ctx.b
                .continuation_indent(ctx.b.concat([ctx.b.soft_line(), inner_doc])),
            ctx.b.soft_line(),
            close,
        ]),
    )
}

/// Formats a `LiteralExpr` (including `TextBlockLiteral` routed to `Doc::TextBlock`).
pub(super) fn format_literal_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats a `NameExpr`.
pub(super) fn format_name_expr<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `[Type.]this` or `[Type.]super`.
pub(super) fn format_this_or_super_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `expr.field`, delegating fluent method chains when nested inside calls.
pub(super) fn format_field_access_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// A single link in a flattened fluent call chain (`.method(args)` or `.field`).
enum ChainSegment {
    /// `.field` or `.<T>method(args)` or `.method(args)`
    DotMember {
        dot: SyntaxToken,
        type_args: Option<SyntaxNode>,
        name: Option<SyntaxToken>,
        args: Option<SyntaxNode>,
    },
    /// Trailing `(...)` directly on an expression (e.g. `foo()(bar)`).
    DirectCall(SyntaxNode),
}

/// Monotonic phase separating the unbreakable chain prefix (`head_docs`) from the
/// breakable continuation suffix (`chain_docs`). Once [`Self::Tail`] is entered,
/// no segment may write back to `head_docs`.
#[derive(Clone, Copy)]
enum ChainPhase {
    /// Emitting prefix segments; a single leading `.method(...)` call may still stay on `head_docs`.
    HeadAttachable,
    /// Emitting prefix segments after a leading call or non-simple root; the next `.method(...)`
    /// call starts [`Self::Tail`].
    Head,
    /// Emitting breakable continuation segments into `chain_docs`.
    Tail,
}

/// Formats `CallExpr` with fluent method-chain flattening (`stream().filter(...).map(...).toList()`).
pub(super) fn format_call_expr<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut segments = Vec::new();
    let root = unwind_call_chain(node, &mut segments);
    segments.reverse();

    // Count how many `.method(...)` call links are in the chain.
    let dot_call_count = segments
        .iter()
        .filter(|s| matches!(s, ChainSegment::DotMember { args: Some(_), .. }))
        .count();

    if dot_call_count < 2 {
        // Simple non-fluent call (`foo(a, b)` or `obj.bar(a, b)`): format directly.
        return format_call_expr_direct(ctx, node);
    }

    let root_doc = ctx.format_node(&root);
    let mut head_docs = vec![root_doc];
    let mut chain_docs = Vec::with_capacity(segments.len() * 3);

    // Keep the first `.method(...)` call attached to a simple identifier/field receiver
    // (e.g. `items.stream()\n    .filter(...)\n    .map(...)`) when followed by further calls.
    // A leading `DirectCall` (e.g. `factory(a)`) stays in `head_docs` and counts as that first
    // call, so subsequent `.method(...)` links move monotonically into `chain_docs`.
    let mut phase = if matches!(
        root.kind(),
        SyntaxKind::NameExpr
            | SyntaxKind::ThisExpr
            | SyntaxKind::SuperExpr
            | SyntaxKind::FieldAccessExpr
    ) {
        ChainPhase::HeadAttachable
    } else {
        ChainPhase::Head
    };

    for seg in segments {
        match seg {
            ChainSegment::DotMember {
                dot,
                type_args,
                name,
                args,
            } => {
                let is_call = args.is_some();
                let target = match phase {
                    ChainPhase::HeadAttachable | ChainPhase::Head if !is_call => &mut head_docs,
                    ChainPhase::HeadAttachable => {
                        phase = ChainPhase::Tail;
                        &mut head_docs
                    }
                    ChainPhase::Head => {
                        phase = ChainPhase::Tail;
                        chain_docs.push(ctx.b.soft_line());
                        &mut chain_docs
                    }
                    ChainPhase::Tail => {
                        if is_call {
                            chain_docs.push(ctx.b.soft_line());
                        }
                        &mut chain_docs
                    }
                };
                target.push(ctx.token(&dot));
                if let Some(ta) = type_args {
                    target.push(ctx.format_node(&ta));
                }
                if let Some(nm) = name {
                    target.push(ctx.token(&nm));
                }
                if let Some(al) = args {
                    target.push(format_arg_list(ctx, &al));
                }
            }
            ChainSegment::DirectCall(al) => {
                let target = match phase {
                    ChainPhase::HeadAttachable | ChainPhase::Head => {
                        phase = ChainPhase::Head;
                        &mut head_docs
                    }
                    ChainPhase::Tail => &mut chain_docs,
                };
                target.push(format_arg_list(ctx, &al));
            }
        }
    }

    ctx.b.group(ctx.b.concat([
        ctx.b.concat(head_docs),
        ctx.b.continuation_indent(ctx.b.concat(chain_docs)),
    ]))
}

fn unwind_call_chain(node: &SyntaxNode, segments: &mut Vec<ChainSegment>) -> SyntaxNode {
    match node.kind() {
        SyntaxKind::CallExpr => {
            let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
            // Shape 1: `expr.<T>method(args)` (direct Dot + TypeArgList + ident + ArgList)
            if let Some(dot_pos) = children.iter().position(|e| e.kind() == SyntaxKind::Dot)
                && dot_pos == 1
                && let Some(recv) = children[0].as_node()
                && let Some(dot) = children[1].as_token()
            {
                let mut type_args = None;
                let mut name = None;
                let mut args = None;
                for elem in &children[2..] {
                    match elem {
                        SyntaxElement::Node(n) if n.kind() == SyntaxKind::TypeArgList => {
                            type_args = Some(n.clone());
                        }
                        SyntaxElement::Token(t)
                            if matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::SuperKw) =>
                        {
                            name = Some(t.clone());
                        }
                        SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArgList => {
                            args = Some(n.clone());
                        }
                        _ => {}
                    }
                }
                segments.push(ChainSegment::DotMember {
                    dot: dot.clone(),
                    type_args,
                    name,
                    args,
                });
                return unwind_call_chain(recv, segments);
            }

            // Shape 2: `callee(args)` where `callee` is `FieldAccessExpr` (`recv.method`).
            if children.len() == 2
                && let Some(callee) = children[0].as_node()
                && let Some(arg_list) = children[1].as_node()
                && arg_list.kind() == SyntaxKind::ArgList
            {
                if callee.kind() == SyntaxKind::FieldAccessExpr {
                    let fa_children: Vec<SyntaxElement> = callee.children_with_tokens().collect();
                    if fa_children.len() == 3
                        && let Some(recv) = fa_children[0].as_node()
                        && let Some(dot) = fa_children[1].as_token()
                        && let Some(name) = fa_children[2].as_token()
                        && dot.kind() == SyntaxKind::Dot
                    {
                        segments.push(ChainSegment::DotMember {
                            dot: dot.clone(),
                            type_args: None,
                            name: Some(name.clone()),
                            args: Some(arg_list.clone()),
                        });
                        return unwind_call_chain(recv, segments);
                    }
                }
                segments.push(ChainSegment::DirectCall(arg_list.clone()));
                return unwind_call_chain(callee, segments);
            }

            node.clone()
        }
        SyntaxKind::FieldAccessExpr => {
            let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
            if children.len() == 3
                && let Some(recv) = children[0].as_node()
                && let Some(dot) = children[1].as_token()
                && let Some(name) = children[2].as_token()
                && dot.kind() == SyntaxKind::Dot
                && matches!(
                    recv.kind(),
                    SyntaxKind::CallExpr | SyntaxKind::FieldAccessExpr
                )
            {
                segments.push(ChainSegment::DotMember {
                    dot: dot.clone(),
                    type_args: None,
                    name: Some(name.clone()),
                    args: None,
                });
                return unwind_call_chain(recv, segments);
            }
            node.clone()
        }
        _ => node.clone(),
    }
}

fn format_call_expr_direct<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `(arg1, arg2, ...)` invocation argument list.
pub(super) fn format_arg_list<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    ctx.format_call_arg_list(node)
}

/// Formats `arr[index]`.
pub(super) fn format_array_access_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `[expr.]new [<T>] Foo<U>(args) [{ body }]`.
pub(super) fn format_new_expr<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::NewKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::TypeArgList => {
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ClassBody => {
                parts.push(ctx.b.space());
                parts.push(ctx.format_node(&n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `new int[10][]` or `new int[] {1, 2}`.
pub(super) fn format_new_array_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::NewKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArrayDim => {
                if n.children().any(|c| c.kind() == SyntaxKind::Annotation) {
                    parts.push(ctx.b.space());
                }
                parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArrayInit => {
                parts.push(ctx.b.space());
                parts.push(format_array_init(ctx, &n));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `{ a, b, c }` array initializer, using greedy [`Doc::Fill`] for long flat lists
/// and preserving `@formatter:off` protection zones inside initializers.
#[expect(
    clippy::too_many_lines,
    reason = "array initializer handles empty, leading comma, nested, flat fill, and comment preservation"
)]
pub(super) fn format_array_init<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    // Preserve `@formatter:off` zones cleanly when they start inside an array initializer.
    if ctx.comments.is_protected(node.full_range()) {
        return ctx.format_verbatim_node(node);
    }

    let mut open: Option<SyntaxToken> = None;
    let mut close: Option<SyntaxToken> = None;
    let mut entries: Vec<(SyntaxElement, Vec<SyntaxToken>)> = Vec::new();
    let mut leading_commas: Vec<SyntaxToken> = Vec::new();

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LBrace && open.is_none() => {
                open = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RBrace => {
                close = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                if let Some((_, commas)) = entries.last_mut() {
                    commas.push(t);
                } else {
                    leading_commas.push(t);
                }
            }
            other => entries.push((other, Vec::new())),
        }
    }

    let open_doc = open.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    if entries.is_empty() {
        if !leading_commas.is_empty() {
            let mut item_docs = Vec::with_capacity(leading_commas.len() + 2);
            for cm in &leading_commas {
                item_docs.push(ctx.token(cm));
            }
            let close_doc = if let Some(cl) = close {
                if ctx.comments.has_unformatted_leading_comments(&cl) {
                    let dangling = ctx.format_dangling_comments(&cl);
                    item_docs.push(ctx.b.hard_line());
                    item_docs.push(dangling);
                    ctx.token_without_leading(&cl)
                } else {
                    ctx.token(&cl)
                }
            } else {
                ctx.b.empty()
            };
            return ctx.b.group(
                ctx.b.concat([
                    open_doc,
                    ctx.b
                        .indent(ctx.b.concat([ctx.b.soft_line(), ctx.b.concat(item_docs)])),
                    ctx.b.soft_line(),
                    close_doc,
                ]),
            );
        }
        if let Some(cl) = close {
            if ctx.comments.has_unformatted_leading_comments(&cl) {
                let dangling = ctx.format_dangling_comments(&cl);
                let cl_doc = ctx.token_without_leading(&cl);
                return ctx.b.concat([
                    open_doc,
                    ctx.b.indent(ctx.b.concat([ctx.b.hard_line(), dangling])),
                    ctx.b.hard_line(),
                    cl_doc,
                ]);
            }
            return ctx.b.concat([open_doc, ctx.token(&cl)]);
        }
        return open_doc;
    }

    let has_nested_init = entries
        .iter()
        .any(|(e, _)| e.kind() == SyntaxKind::ArrayInit);

    let mut item_docs = Vec::with_capacity(entries.len() * 2);
    for cm in &leading_commas {
        item_docs.push(ctx.token(cm));
    }
    for (idx, (elem, commas)) in entries.into_iter().enumerate() {
        let mut entry_doc = ctx.element(&elem);
        for cm in commas {
            entry_doc = ctx.b.concat([entry_doc, ctx.token(&cm)]);
        }
        if has_nested_init {
            if idx > 0 {
                item_docs.push(ctx.b.hard_line());
            }
            item_docs.push(entry_doc);
        } else {
            if idx > 0 {
                item_docs.push(ctx.b.soft_line_or_space());
            }
            item_docs.push(entry_doc);
        }
    }

    let close_doc = if let Some(cl) = close {
        if ctx.comments.has_unformatted_leading_comments(&cl) {
            let dangling = ctx.format_dangling_comments(&cl);
            item_docs.push(ctx.b.hard_line());
            item_docs.push(dangling);
            ctx.token_without_leading(&cl)
        } else {
            ctx.token(&cl)
        }
    } else {
        ctx.b.empty()
    };

    if has_nested_init {
        ctx.b.concat([
            open_doc,
            ctx.b
                .indent(ctx.b.concat([ctx.b.hard_line(), ctx.b.concat(item_docs)])),
            ctx.b.hard_line(),
            close_doc,
        ])
    } else {
        // Use `Fill` so numeric/string array literals pack greedily across lines!
        let fill_doc = ctx.b.fill(item_docs);
        ctx.b.group(ctx.b.concat([
            open_doc,
            ctx.b.indent(ctx.b.concat([ctx.b.soft_line(), fill_doc])),
            ctx.b.soft_line(),
            close_doc,
        ]))
    }
}

/// Formats `String.class`, `int[].class`, `void.class`.
pub(super) fn format_class_literal_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `Type::method`, `Type::<T>new`, `expr::method`.
pub(super) fn format_method_ref_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `x -> expr`, `(a, b) -> { ... }`.
pub(super) fn format_lambda_expr<'a>(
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
                    parts.push(ctx.format_node(&n));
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

/// Formats `(a, b)` or `(final String a, var b)` lambda parameter list.
pub(super) fn format_lambda_param_list<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::LParen, SyntaxKind::RParen, false)
}

/// Formats a single `LambdaParam`.
pub(super) fn format_lambda_param<'a>(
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
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                parts.push(ctx.b.space());
                parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::DotDotDot => {
                parts.push(ctx.token(&t));
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArrayDim => {
                parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Node(n) if !saw_type => {
                saw_type = true;
                parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::UnderscoreKw) =>
            {
                if saw_type {
                    parts.push(ctx.b.space());
                }
                parts.push(ctx.token(&t));
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `switch (x) { ... }` expression.
pub(super) fn format_switch_expr<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    format_switch_stmt(ctx, node)
}

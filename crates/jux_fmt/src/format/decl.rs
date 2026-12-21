//! Formatting for Java 8–25 declarations, imports, modifiers, annotations, types,
//! records, enums, and modules.

use jux_base::Utf8Offset;
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::doc::Doc;
use crate::format::expr::format_binary_expr_aligned;
use crate::format::{
    FormatContext, has_blank_line_between_after, has_blank_line_between_tokens_after,
};
use crate::options::ImportGroup;

/// Controls whether declaration annotations sit on their own lines or inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModifierLayout {
    /// Separate line per leading declaration annotation (types, methods, constructors, fields).
    Declaration,
    /// Inline space-separated (parameters, local variables, record components, patterns).
    Inline,
}

/// Formats `CompilationUnit`, `CompactCompilationUnit`, or `ModuleCompilationUnit`.
pub(super) fn format_source_file<'a>(
    ctx: &mut FormatContext<'a, '_>,
    root: &SyntaxNode,
) -> Doc<'a> {
    let nodes: Vec<SyntaxNode> = root.children().collect();
    if nodes.is_empty() {
        return ctx.b.empty();
    }

    let mut parts: Vec<Doc<'a>> = Vec::new();
    let mut i = 0usize;
    let mut prev_node: Option<&SyntaxNode> = None;
    let mut last_protected_end: Option<Utf8Offset> = None;
    let mut pending_sep: Option<Doc<'a>> = None;

    while i < nodes.len() {
        let node = &nodes[i];

        // Check for a `@formatter:off` protected region owned by this top-level list.
        if let Some(region) = ctx.list_protected_region(node) {
            if let Some(sep) = pending_sep.take() {
                parts.push(sep);
            } else if !parts.is_empty() {
                parts.push(ctx.b.empty_line());
            }
            let emitted = ctx.emit_protected_list_span(&nodes, i, region);
            parts.push(emitted.doc);
            last_protected_end = Some(emitted.emitted_end);
            if let Some(last_idx) = emitted.last_covered_idx {
                prev_node = Some(&nodes[last_idx]);
            } else {
                prev_node = None;
                pending_sep = emitted.trailing_sep_for_same_item;
            }
            i = emitted.next_idx;
            continue;
        }

        // Collect contiguous sortable `ImportDecl` runs for pure-syntax grouping & sorting.
        if node.kind() == SyntaxKind::ImportDecl && is_sortable_import(ctx, node) {
            let run_start = i;
            while i < nodes.len()
                && nodes[i].kind() == SyntaxKind::ImportDecl
                && is_sortable_import(ctx, &nodes[i])
                && ctx.list_protected_region(&nodes[i]).is_none()
            {
                i += 1;
            }
            let import_doc = format_sorted_import_run(ctx, &nodes[run_start..i]);
            if !import_doc.is_empty() {
                if let Some(sep) = pending_sep.take() {
                    parts.push(sep);
                } else if !parts.is_empty() {
                    parts.push(ctx.b.empty_line());
                }
                parts.push(import_doc);
                prev_node = Some(&nodes[i - 1]);
                last_protected_end = None;
            }
            continue;
        }

        if let Some(sep) = pending_sep.take() {
            parts.push(sep);
        } else if !parts.is_empty() {
            // In JEP 512 compact source files, consecutive fields stay compact unless
            // separated by an explicit blank line or leading comments/Javadoc.
            if let Some(prev) = prev_node
                && root.kind() == SyntaxKind::CompactCompilationUnit
                && prev.kind() == SyntaxKind::FieldDecl
                && node.kind() == SyntaxKind::FieldDecl
                && !has_blank_line_between_after(prev, node, last_protected_end)
                && !node
                    .first_token()
                    .is_some_and(|t| ctx.comments.has_unformatted_leading_comments(&t))
            {
                parts.push(ctx.b.hard_line());
            } else {
                parts.push(ctx.b.empty_line());
            }
        }

        parts.push(ctx.format_node(node));
        prev_node = Some(node);
        last_protected_end = None;
        i += 1;
    }

    ctx.b.concat(parts)
}

fn is_sortable_import(ctx: &FormatContext<'_, '_>, node: &SyntaxNode) -> bool {
    if ctx.comments.is_protected(node.full_range()) {
        return false;
    }
    // Never reorder an import containing syntax errors.
    !node.descendants().any(|d| d.kind() == SyntaxKind::Error)
}

#[derive(Debug)]
struct ImportEntry<'a> {
    group_idx: usize,
    sort_target: String,
    original_idx: usize,
    node: &'a SyntaxNode,
}

fn format_sorted_import_run<'a>(
    ctx: &mut FormatContext<'a, '_>,
    imports: &[SyntaxNode],
) -> Doc<'a> {
    if imports.is_empty() {
        return ctx.b.empty();
    }

    // Preserve any file-header comments (separated by a blank line above the first import)
    // before sorting so license headers never get dragged into the middle of sorted imports!
    let mut header_doc = ctx.b.empty();
    if let Some(first_tok) = imports[0].first_token()
        && let Some(split_offset) = find_file_header_split_offset(&first_tok)
    {
        header_doc = ctx.format_leading_comments_before(&first_tok, split_offset, false);
    }

    let mut entries: Vec<ImportEntry<'_>> = imports
        .iter()
        .enumerate()
        .map(|(idx, node)| classify_import(ctx, node, idx))
        .collect();

    entries.sort_by(|a, b| {
        a.group_idx
            .cmp(&b.group_idx)
            .then_with(|| a.sort_target.cmp(&b.sort_target))
            .then_with(|| a.original_idx.cmp(&b.original_idx))
    });

    let mut parts = Vec::with_capacity(entries.len() * 2 + 2);
    if !header_doc.is_empty() {
        parts.push(header_doc);
        parts.push(ctx.b.empty_line());
    }

    let mut prev_group: Option<usize> = None;
    for entry in entries {
        if let Some(pg) = prev_group {
            if pg == entry.group_idx {
                parts.push(ctx.b.hard_line());
            } else {
                parts.push(ctx.b.empty_line());
            }
        }
        parts.push(format_import_decl(ctx, entry.node));
        prev_group = Some(entry.group_idx);
    }

    ctx.b.concat(parts)
}

/// If `tok`'s leading trivia contains comment(s) separated from the token (or from
/// subsequent comments) by a blank line, returns the byte offset right after the last
/// comment before the final blank line, so file headers stay pinned above sorted imports.
fn find_file_header_split_offset(tok: &SyntaxToken) -> Option<Utf8Offset> {
    let trivia = tok.leading_trivia();
    let mut last_comment_end: Option<Utf8Offset> = None;
    let mut split_after: Option<Utf8Offset> = None;
    let mut newlines = 0usize;

    for piece in &trivia {
        match piece.kind() {
            SyntaxKind::Newline => {
                newlines += 1;
                if newlines >= 2
                    && let Some(end) = last_comment_end
                {
                    split_after = Some(end);
                }
            }
            SyntaxKind::Whitespace => {}
            k if k.is_comment() => {
                last_comment_end = Some(piece.range().end());
                newlines = 0;
            }
            _ => {}
        }
    }

    split_after
}

fn classify_import<'a>(
    ctx: &FormatContext<'_, '_>,
    node: &'a SyntaxNode,
    original_idx: usize,
) -> ImportEntry<'a> {
    let is_static = node
        .child_tokens()
        .any(|t| t.kind() == SyntaxKind::StaticKw);
    let is_module = node
        .child_tokens()
        .any(|t| t.kind() == SyntaxKind::ModuleKw);
    let is_wildcard = node.child_tokens().any(|t| t.kind() == SyntaxKind::Star);

    let mut path = String::new();
    if let Some(qname) = node
        .children()
        .find(|c| c.kind() == SyntaxKind::QualifiedName)
    {
        for elem in qname.children_with_tokens() {
            if let SyntaxElement::Token(t) = elem {
                path.push_str(t.text());
            }
        }
    }

    let group_idx = match_import_group(&ctx.options.import_order, &path, is_static, is_module);
    let sort_target = if is_wildcard {
        format!("{path}.*")
    } else {
        path
    };

    ImportEntry {
        group_idx,
        sort_target,
        original_idx,
        node,
    }
}

fn match_import_group(
    order: &[ImportGroup],
    path: &str,
    is_static: bool,
    is_module: bool,
) -> usize {
    if is_module {
        return order
            .iter()
            .position(|g| matches!(g, ImportGroup::Module))
            .unwrap_or(order.len());
    }
    if is_static {
        return order
            .iter()
            .position(|g| matches!(g, ImportGroup::Static))
            .unwrap_or(order.len());
    }

    // Prefer the longest matching explicit package prefix.
    let mut best_prefix: Option<(usize, usize)> = None;
    for (idx, group) in order.iter().enumerate() {
        if let ImportGroup::Prefix(prefix) = group
            && (path == prefix
                || (path.starts_with(prefix.as_str())
                    && path.as_bytes().get(prefix.len()) == Some(&b'.')))
        {
            match best_prefix {
                Some((_, best_len)) if prefix.len() <= best_len => {}
                _ => best_prefix = Some((idx, prefix.len())),
            }
        }
    }
    if let Some((idx, _)) = best_prefix {
        return idx;
    }

    order
        .iter()
        .position(|g| matches!(g, ImportGroup::Wildcard))
        .unwrap_or(order.len())
}

/// Formats `package a.b.c;`.
pub(super) fn format_package_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Declaration));
                parts.push(ctx.b.hard_line());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::PackageKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `import [static | module] a.b.*;`.
pub(super) fn format_import_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t)
                if matches!(
                    t.kind(),
                    SyntaxKind::ImportKw | SyntaxKind::StaticKw | SyntaxKind::ModuleKw
                ) =>
            {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `[annotations] [open] module a.b { ... }`.
pub(super) fn format_module_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Declaration));
                parts.push(ctx.b.hard_line());
            }
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::OpenKw | SyntaxKind::ModuleKw) =>
            {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ModuleBody => {
                parts.push(ctx.b.space());
                parts.push(format_module_body(ctx, &n));
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `{ directive* }` inside a module declaration.
pub(super) fn format_module_body<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    format_braced_member_body(ctx, node, |_, _| false)
}

/// Formats `requires` / `exports` / `opens` / `uses` / `provides` directives.
pub(super) fn format_module_directive<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t)
                if matches!(
                    t.kind(),
                    SyntaxKind::RequiresKw
                        | SyntaxKind::TransitiveKw
                        | SyntaxKind::StaticKw
                        | SyntaxKind::ExportsKw
                        | SyntaxKind::OpensKw
                        | SyntaxKind::UsesKw
                        | SyntaxKind::ProvidesKw
                ) =>
            {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::ToKw | SyntaxKind::WithKw) =>
            {
                parts.push(ctx.b.soft_line_or_space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.soft_line_or_space());
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.group(ctx.b.continuation_indent(ctx.b.concat(parts)))
}

/// Formats `class`, `interface`, `@interface`, `enum`, and `record` declarations.
pub(super) fn format_type_decl<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut header_parts = Vec::new();
    let mut body_doc = ctx.b.empty();
    let mut after_at_interface = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Declaration);
                header_parts.push(mod_doc);
                if ends_with_newline {
                    header_parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    header_parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::At => {
                header_parts.push(ctx.token(&t));
                after_at_interface = true;
            }
            SyntaxElement::Token(t)
                if matches!(
                    t.kind(),
                    SyntaxKind::ClassKw
                        | SyntaxKind::InterfaceKw
                        | SyntaxKind::EnumKw
                        | SyntaxKind::RecordKw
                ) =>
            {
                let _ = after_at_interface;
                after_at_interface = false;
                header_parts.push(ctx.token(&t));
                header_parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n)
                if matches!(
                    n.kind(),
                    SyntaxKind::ExtendsClause
                        | SyntaxKind::ImplementsClause
                        | SyntaxKind::PermitsClause
                ) =>
            {
                header_parts.push(
                    ctx.b.continuation_indent(
                        ctx.b
                            .concat([ctx.b.soft_line_or_space(), format_type_list_clause(ctx, &n)]),
                    ),
                );
            }
            SyntaxElement::Node(n)
                if matches!(
                    n.kind(),
                    SyntaxKind::ClassBody | SyntaxKind::EnumBody | SyntaxKind::AnnotationBody
                ) =>
            {
                body_doc = ctx.format_node(&n);
            }
            SyntaxElement::Node(n) => header_parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => header_parts.push(ctx.token(&t)),
        }
    }

    let header = ctx.b.group(ctx.b.concat(header_parts));
    if body_doc.is_empty() {
        header
    } else {
        ctx.b.concat([header, ctx.b.space(), body_doc])
    }
}

/// Formats `extends`, `implements`, `permits`, or `throws` clauses.
pub(super) fn format_type_list_clause<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t)
                if matches!(
                    t.kind(),
                    SyntaxKind::ExtendsKw
                        | SyntaxKind::ImplementsKw
                        | SyntaxKind::PermitsKw
                        | SyntaxKind::ThrowsKw
                ) =>
            {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.soft_line_or_space());
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.group(ctx.b.concat(parts))
}

/// Formats `{ member* }` class, interface, record, or anonymous class body.
pub(super) fn format_class_body<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    format_braced_member_body(ctx, node, should_blank_line_members)
}

/// Formats `{ annotation_elem* }` body of an `@interface`.
pub(super) fn format_annotation_body<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    format_braced_member_body(ctx, node, should_blank_line_members)
}

fn should_blank_line_members(prev: &SyntaxNode, curr: &SyntaxNode) -> bool {
    if matches!(prev.kind(), SyntaxKind::EmptyDecl) || matches!(curr.kind(), SyntaxKind::EmptyDecl)
    {
        return false;
    }
    // Consecutive fields or annotation elements stay compact unless the next member
    // carries a Javadoc comment (explicit blank lines are preserved separately).
    let compact_pair = matches!(
        (prev.kind(), curr.kind()),
        (SyntaxKind::FieldDecl, SyntaxKind::FieldDecl)
            | (
                SyntaxKind::AnnotationElemDecl,
                SyntaxKind::AnnotationElemDecl
            )
    );
    !compact_pair || has_leading_doc_comment(curr)
}

fn has_leading_doc_comment(node: &SyntaxNode) -> bool {
    node.first_token().is_some_and(|t| {
        t.green().leading_trivia().iter().any(|p| {
            matches!(
                p.kind(),
                SyntaxKind::DocComment | SyntaxKind::MarkdownDocComment
            )
        })
    })
}

fn format_braced_member_body<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
    blank_line_between: impl Fn(&SyntaxNode, &SyntaxNode) -> bool,
) -> Doc<'a> {
    let mut lbrace: Option<SyntaxToken> = None;
    let mut rbrace: Option<SyntaxToken> = None;
    let mut members: Vec<SyntaxNode> = Vec::new();
    let mut extra_tokens: Vec<SyntaxToken> = Vec::new();

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LBrace && lbrace.is_none() => {
                lbrace = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RBrace => {
                rbrace = Some(t);
            }
            SyntaxElement::Node(n) => members.push(n),
            SyntaxElement::Token(t) => extra_tokens.push(t),
        }
    }

    let lbrace_doc = lbrace.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    if members.is_empty() && extra_tokens.is_empty() {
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
            return ctx.b.concat([lbrace_doc, ctx.token(&rb)]);
        }
        return lbrace_doc;
    }

    let mut body_parts = Vec::new();
    let mut emitted_end: Option<Utf8Offset> = None;
    if !members.is_empty() {
        let (list_doc, list_end) =
            ctx.format_statement_like_list_with_end(&members, blank_line_between);
        body_parts.push(list_doc);
        emitted_end = list_end;
    }
    for t in &extra_tokens {
        if emitted_end.is_none_or(|end| t.text_range().end() > end) {
            body_parts.push(ctx.token(t));
        }
    }

    if rbrace
        .as_ref()
        .is_some_and(|rb| emitted_end.is_some_and(|end| rb.text_range().end() <= end))
    {
        return ctx.b.concat([
            lbrace_doc,
            ctx.b
                .indent(ctx.b.concat([ctx.b.hard_line(), ctx.b.concat(body_parts)])),
        ]);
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

/// Formats `{ CONST1, CONST2; members... }` body of an `enum`.
#[expect(
    clippy::too_many_lines,
    reason = "enum body handles empty, inline-simple, multiline constants, optional semicolon, and members"
)]
pub(super) fn format_enum_body<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut lbrace: Option<SyntaxToken> = None;
    let mut rbrace: Option<SyntaxToken> = None;
    let mut semi: Option<SyntaxToken> = None;
    let mut constants: Vec<(SyntaxNode, Vec<SyntaxToken>)> = Vec::new();
    let mut leading_commas: Vec<SyntaxToken> = Vec::new();
    let mut stray_tokens: Vec<SyntaxToken> = Vec::new();
    let mut members: Vec<SyntaxNode> = Vec::new();
    let mut saw_semi = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::LBrace && lbrace.is_none() => {
                lbrace = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::RBrace => {
                rbrace = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Semi && !saw_semi => {
                saw_semi = true;
                semi = Some(t);
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma && !saw_semi => {
                if let Some((_, commas)) = constants.last_mut() {
                    commas.push(t);
                } else {
                    leading_commas.push(t);
                }
            }
            SyntaxElement::Node(n) if !saw_semi && n.kind() == SyntaxKind::EnumConstant => {
                constants.push((n, Vec::new()));
            }
            SyntaxElement::Node(n) => {
                members.push(n);
            }
            SyntaxElement::Token(t) => stray_tokens.push(t),
        }
    }

    let lbrace_doc = lbrace.as_ref().map_or(Doc::Empty, |t| ctx.token(t));

    if constants.is_empty() && members.is_empty() && semi.is_none() && stray_tokens.is_empty() {
        if !leading_commas.is_empty() {
            let comma_parts: Vec<Doc<'a>> = leading_commas.iter().map(|t| ctx.token(t)).collect();
            let rb_doc = if let Some(rb) = rbrace {
                if ctx.comments.has_unformatted_leading_comments(&rb) {
                    let dangling = ctx.format_dangling_comments(&rb);
                    ctx.b
                        .concat([dangling, ctx.b.hard_line(), ctx.token_without_leading(&rb)])
                } else {
                    ctx.token(&rb)
                }
            } else {
                ctx.b.empty()
            };
            return ctx.b.concat([
                lbrace_doc,
                ctx.b
                    .indent(ctx.b.concat([ctx.b.hard_line(), ctx.b.concat(comma_parts)])),
                ctx.b.hard_line(),
                rb_doc,
            ]);
        }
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
            return ctx.b.concat([lbrace_doc, ctx.token(&rb)]);
        }
        return lbrace_doc;
    }

    // Simple enums without args, class bodies, annotations, or members can fit on one line
    // if short and comment-free!
    let simple_inline = members.is_empty()
        && semi.is_none()
        && !constants.is_empty()
        && constants.iter().all(|(c, commas)| {
            !c.children().any(|ch| {
                matches!(
                    ch.kind(),
                    SyntaxKind::ArgList | SyntaxKind::ClassBody | SyntaxKind::Modifiers
                )
            }) && !c.descendants_with_tokens().any(|e| {
                e.as_token().is_some_and(|t| {
                    ctx.comments.has_unformatted_leading_comments(t)
                        || ctx.comments.has_unformatted_trailing_comments(t)
                })
            }) && commas.iter().all(|cm| {
                !ctx.comments.has_unformatted_leading_comments(cm)
                    && !ctx.comments.has_unformatted_trailing_comments(cm)
            })
        })
        && rbrace
            .as_ref()
            .is_none_or(|rb| !ctx.comments.has_unformatted_leading_comments(rb));

    if simple_inline {
        let mut const_parts = Vec::new();
        for (idx, (c, commas)) in constants.iter().enumerate() {
            if idx > 0 {
                const_parts.push(ctx.b.soft_line_or_space());
            }
            const_parts.push(format_enum_constant(ctx, c));
            for cm in commas {
                const_parts.push(ctx.token(cm));
            }
        }
        let rb_doc = rbrace.as_ref().map_or(Doc::Empty, |t| ctx.token(t));
        return ctx.b.group(
            ctx.b.concat([
                lbrace_doc,
                ctx.b.indent(
                    ctx.b
                        .concat([ctx.b.soft_line_or_space(), ctx.b.concat(const_parts)]),
                ),
                ctx.b.soft_line_or_space(),
                rb_doc,
            ]),
        );
    }

    let mut body_parts = Vec::new();
    for cm in &leading_commas {
        body_parts.push(ctx.token(cm));
        body_parts.push(ctx.b.hard_line());
    }
    for (idx, (c, commas)) in constants.iter().enumerate() {
        if idx > 0 {
            let (prev, prev_commas) = &constants[idx - 1];
            let prev_token = prev_commas.last().cloned().or_else(|| prev.last_token());
            if prev_token
                .zip(c.first_token())
                .is_some_and(|(prev, curr)| has_blank_line_between_tokens_after(&prev, &curr, None))
            {
                body_parts.push(ctx.b.empty_line());
            } else {
                body_parts.push(ctx.b.hard_line());
            }
        }
        body_parts.push(format_enum_constant(ctx, c));
        for cm in commas {
            body_parts.push(ctx.token(cm));
        }
    }

    if let Some(s) = semi {
        body_parts.push(ctx.token(&s));
    }
    for tok in &stray_tokens {
        body_parts.push(ctx.token(tok));
    }

    let mut emitted_end: Option<Utf8Offset> = None;
    if !members.is_empty() {
        if !constants.is_empty() || !body_parts.is_empty() {
            body_parts.push(ctx.b.empty_line());
        }
        let (list_doc, list_end) =
            ctx.format_statement_like_list_with_end(&members, should_blank_line_members);
        body_parts.push(list_doc);
        emitted_end = list_end;
    }

    if rbrace
        .as_ref()
        .is_some_and(|rb| emitted_end.is_some_and(|end| rb.text_range().end() <= end))
    {
        return ctx.b.concat([
            lbrace_doc,
            ctx.b
                .indent(ctx.b.concat([ctx.b.hard_line(), ctx.b.concat(body_parts)])),
        ]);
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

/// Formats a single `EnumConstant` (`[@Ann] NAME[(args)] [{ body }]`).
pub(super) fn format_enum_constant<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                parts.push(format_modifiers(ctx, &n, ModifierLayout::Declaration));
                parts.push(ctx.b.hard_line());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ClassBody => {
                parts.push(ctx.b.space());
                parts.push(format_class_body(ctx, &n));
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats an annotation element declaration (`String value() default "";`).
pub(super) fn format_annotation_elem_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Declaration);
                parts.push(mod_doc);
                if ends_with_newline {
                    parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::DefaultValue => {
                parts.push(ctx.b.space());
                parts.push(format_default_value(ctx, &n));
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArrayDim => {
                parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Node(n) => {
                // Return type
                parts.push(ctx.format_node(&n));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `default <expr>` inside an annotation element declaration.
pub(super) fn format_default_value<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::DefaultKw => {
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `(RecordComponent, ...)` record header.
pub(super) fn format_record_header<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::LParen, SyntaxKind::RParen, false)
}

/// Formats a single `RecordComponent`.
pub(super) fn format_record_component<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    format_typed_param_like(ctx, node)
}

/// Formats a `FieldDecl` (`[Modifiers] Type decl1, decl2;`).
pub(super) fn format_field_decl<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut saw_type = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Declaration);
                parts.push(mod_doc);
                if ends_with_newline {
                    parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::VarDeclarator => {
                parts.push(format_var_declarator(ctx, &n));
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
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Eq => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }

    ctx.b.group(ctx.b.concat(parts))
}

/// Formats a `VarDeclarator` (`name[][] = init`).
pub(super) fn format_var_declarator<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut after_eq = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Eq => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                after_eq = true;
            }
            SyntaxElement::Node(n) if after_eq => {
                after_eq = false;
                let init_doc = if n.kind() == SyntaxKind::BinaryExpr {
                    // The declarator already supplies a continuation indent; align operator
                    // continuations with it instead of nesting a second continuation level.
                    format_binary_expr_aligned(ctx, &n)
                } else {
                    ctx.format_node(&n)
                };
                // Array initializers, lambdas, switch expressions, and text blocks stay snug
                // after `= ` instead of forcing an awkward break right after `=`.
                if matches!(
                    n.kind(),
                    SyntaxKind::ArrayInit | SyntaxKind::LambdaExpr | SyntaxKind::SwitchExpr
                ) || is_text_block_literal(&n)
                {
                    parts.push(ctx.b.space());
                    parts.push(init_doc);
                } else {
                    parts.push(
                        ctx.b.continuation_indent(
                            ctx.b.concat([ctx.b.soft_line_or_space(), init_doc]),
                        ),
                    );
                }
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }

    ctx.b.group(ctx.b.concat(parts))
}

fn is_text_block_literal(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::LiteralExpr
        && node
            .first_token()
            .is_some_and(|t| t.kind() == SyntaxKind::TextBlockLiteral)
}

/// Formats a `MethodDecl`.
pub(super) fn format_method_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut sig_parts = Vec::new();
    let mut body_doc = ctx.b.empty();
    let mut semi_doc = ctx.b.empty();
    let mut saw_return_type = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Declaration);
                sig_parts.push(mod_doc);
                if ends_with_newline {
                    sig_parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    sig_parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::TypeParamList => {
                sig_parts.push(ctx.format_node(&n));
                sig_parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ParamList => {
                sig_parts.push(format_param_list(ctx, &n));
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ArrayDim => {
                sig_parts.push(ctx.format_node(&n));
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ThrowsClause => {
                sig_parts.push(
                    ctx.b.continuation_indent(
                        ctx.b
                            .concat([ctx.b.soft_line_or_space(), format_type_list_clause(ctx, &n)]),
                    ),
                );
            }
            SyntaxElement::Node(n)
                if matches!(n.kind(), SyntaxKind::Block | SyntaxKind::LazyBlock) =>
            {
                body_doc = ctx.format_node(&n);
            }
            SyntaxElement::Node(n) if !saw_return_type => {
                saw_return_type = true;
                sig_parts.push(ctx.format_node(&n));
                sig_parts.push(ctx.b.space());
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Semi => {
                semi_doc = ctx.token(&t);
            }
            SyntaxElement::Node(n) => sig_parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => sig_parts.push(ctx.token(&t)),
        }
    }

    let sig = ctx.b.group(ctx.b.concat(sig_parts));
    if !body_doc.is_empty() {
        ctx.b.concat([sig, ctx.b.space(), body_doc])
    } else if !semi_doc.is_empty() {
        ctx.b.concat([sig, semi_doc])
    } else {
        sig
    }
}

/// Formats a `ConstructorDecl`.
pub(super) fn format_constructor_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut sig_parts = Vec::new();
    let mut body_doc = ctx.b.empty();

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Declaration);
                sig_parts.push(mod_doc);
                if ends_with_newline {
                    sig_parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    sig_parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::TypeParamList => {
                sig_parts.push(ctx.format_node(&n));
                sig_parts.push(ctx.b.space());
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::ThrowsClause => {
                sig_parts.push(
                    ctx.b.continuation_indent(
                        ctx.b
                            .concat([ctx.b.soft_line_or_space(), format_type_list_clause(ctx, &n)]),
                    ),
                );
            }
            SyntaxElement::Node(n)
                if matches!(n.kind(), SyntaxKind::Block | SyntaxKind::LazyBlock) =>
            {
                body_doc = ctx.format_node(&n);
            }
            SyntaxElement::Node(n) => sig_parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => sig_parts.push(ctx.token(&t)),
        }
    }

    let sig = ctx.b.group(ctx.b.concat(sig_parts));
    if body_doc.is_empty() {
        sig
    } else {
        ctx.b.concat([sig, ctx.b.space(), body_doc])
    }
}

/// Formats a `CompactConstructorDecl` (`public Point { ... }`).
pub(super) fn format_compact_constructor_decl<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    format_constructor_decl(ctx, node)
}

/// Formats a static or instance `InitializerBlock` (`[static] { ... }`).
pub(super) fn format_initializer_block<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Declaration);
                parts.push(mod_doc);
                if ends_with_newline {
                    parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Node(n) => parts.push(ctx.format_node(&n)),
            SyntaxElement::Token(t) => parts.push(ctx.token(&t)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats an `EmptyDecl` (`;`).
pub(super) fn format_empty_decl<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `Modifiers` with JLS canonical keyword order normalization while preserving
/// leading declaration annotations, trailing JSR-308 type-use annotations, and all comments.
pub(super) fn format_modifiers<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
    layout: ModifierLayout,
) -> Doc<'a> {
    format_modifiers_with_trailing(ctx, node, layout).0
}

/// Returns `(doc, needs_trailing_newline)` so callers know whether to place
/// a newline or a space after the modifiers (for declaration annotations or
/// modifiers ending in a trailing line comment).
fn format_modifiers_with_trailing<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
    layout: ModifierLayout,
) -> (Doc<'a>, bool) {
    let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
    if children.is_empty() {
        return (ctx.b.empty(), false);
    }

    // Emit the declaration's leading trivia (Javadoc / comments attached to the very first
    // token of Modifiers) BEFORE any keyword reordering so Javadoc never moves!
    let decl_leading = node
        .first_token()
        .map_or(Doc::Empty, |t| ctx.format_leading_comments(&t));

    let mut parts: Vec<Doc<'a>> = Vec::new();
    if !decl_leading.is_empty() {
        parts.push(decl_leading);
    }

    let mut idx = 0usize;
    let mut saw_any_keyword = false;
    let mut last_was_decl_ann = false;
    let mut last_ended_with_line_comment = false;

    while idx < children.len() {
        match &children[idx] {
            SyntaxElement::Node(ann) if ann.kind() == SyntaxKind::Annotation => {
                let has_leading_line_comment = ann
                    .first_token()
                    .is_some_and(|t| has_unformatted_leading_line_comment(ctx, &t));
                let ends_with_line_comment =
                    element_has_unformatted_trailing_line_comment(ctx, &children[idx]);
                push_modifier_separator(
                    ctx,
                    &mut parts,
                    &decl_leading,
                    last_ended_with_line_comment
                        || has_leading_line_comment
                        || (last_was_decl_ann && layout == ModifierLayout::Declaration),
                );
                parts.push(format_annotation(ctx, ann));
                // Annotations appearing BEFORE any modifier keyword in Declaration layout
                // are declaration annotations (`@Override`, `@Deprecated`, etc.) and get
                // their own line. Annotations AFTER a keyword (`public @Nullable String`)
                // are type-use annotations and stay inline!
                last_was_decl_ann = !saw_any_keyword && layout == ModifierLayout::Declaration;
                last_ended_with_line_comment = ends_with_line_comment;
                idx += 1;
            }
            elem if is_sortable_modifier_keyword(ctx, elem) => {
                // Collect a contiguous run of modifier keywords without line-comment
                // boundaries and normalize them to canonical JLS order.
                let run_start = idx;
                while idx < children.len() && is_sortable_modifier_keyword(ctx, &children[idx]) {
                    idx += 1;
                }
                push_modifier_separator(
                    ctx,
                    &mut parts,
                    &decl_leading,
                    last_was_decl_ann || last_ended_with_line_comment,
                );
                push_sorted_keyword_run(ctx, &children[run_start..idx], &mut parts);
                saw_any_keyword = true;
                last_was_decl_ann = false;
                last_ended_with_line_comment = false;
            }
            SyntaxElement::Token(tok) if modifier_rank(tok.kind()).is_some() => {
                // Modifier keywords carrying line comments form uncrossable sorting
                // boundaries and must be separated with real hard lines.
                let has_leading_line_comment = has_unformatted_leading_line_comment(ctx, tok);
                let has_trailing_line_comment = has_unformatted_trailing_line_comment(ctx, tok);
                push_modifier_separator(
                    ctx,
                    &mut parts,
                    &decl_leading,
                    last_was_decl_ann || last_ended_with_line_comment || has_leading_line_comment,
                );
                parts.push(ctx.token(tok));
                saw_any_keyword = true;
                last_was_decl_ann = false;
                last_ended_with_line_comment = has_trailing_line_comment;
                idx += 1;
            }
            other => {
                let ends_with_line_comment =
                    element_has_unformatted_trailing_line_comment(ctx, other);
                push_modifier_separator(
                    ctx,
                    &mut parts,
                    &decl_leading,
                    last_was_decl_ann || last_ended_with_line_comment,
                );
                parts.push(ctx.element(other));
                last_was_decl_ann = false;
                last_ended_with_line_comment = ends_with_line_comment;
                idx += 1;
            }
        }
    }

    (
        ctx.b.concat(parts),
        last_was_decl_ann || last_ended_with_line_comment,
    )
}

fn push_modifier_separator<'a>(
    ctx: &FormatContext<'a, '_>,
    parts: &mut Vec<Doc<'a>>,
    decl_leading: &Doc<'a>,
    use_hard_line: bool,
) {
    if parts.is_empty() || decl_leading_only(parts, decl_leading) {
        return;
    }
    if use_hard_line {
        parts.push(ctx.b.hard_line());
    } else {
        parts.push(ctx.b.space());
    }
}

fn push_sorted_keyword_run<'a>(
    ctx: &mut FormatContext<'a, '_>,
    run: &[SyntaxElement],
    parts: &mut Vec<Doc<'a>>,
) {
    let mut kw_run: Vec<(u8, usize, &SyntaxToken)> = run
        .iter()
        .enumerate()
        .filter_map(|(pos, e)| {
            let tok = e.as_token()?;
            let rank = modifier_rank(tok.kind())?;
            Some((rank, pos, tok))
        })
        .collect();
    kw_run.sort_by_key(|&(rank, pos, _)| (rank, pos));

    for (k_idx, (_, _, kw_tok)) in kw_run.into_iter().enumerate() {
        if k_idx > 0 {
            parts.push(ctx.b.space());
        }
        parts.push(ctx.token(kw_tok));
    }
}

fn has_unformatted_trailing_line_comment(ctx: &FormatContext<'_, '_>, tok: &SyntaxToken) -> bool {
    tok.trailing_trivia().iter().any(|piece| {
        matches!(
            piece.kind(),
            SyntaxKind::LineComment | SyntaxKind::MarkdownDocComment
        ) && ctx.comments.is_unformatted(piece.range().start())
    })
}

fn has_unformatted_leading_line_comment(ctx: &FormatContext<'_, '_>, tok: &SyntaxToken) -> bool {
    tok.leading_trivia().iter().any(|piece| {
        matches!(
            piece.kind(),
            SyntaxKind::LineComment | SyntaxKind::MarkdownDocComment
        ) && ctx.comments.is_unformatted(piece.range().start())
    })
}

fn element_has_unformatted_trailing_line_comment(
    ctx: &FormatContext<'_, '_>,
    elem: &SyntaxElement,
) -> bool {
    match elem {
        SyntaxElement::Token(tok) => has_unformatted_trailing_line_comment(ctx, tok),
        SyntaxElement::Node(node) => node
            .last_token()
            .is_some_and(|tok| has_unformatted_trailing_line_comment(ctx, &tok)),
    }
}

fn is_sortable_modifier_keyword(ctx: &FormatContext<'_, '_>, elem: &SyntaxElement) -> bool {
    let SyntaxElement::Token(tok) = elem else {
        return false;
    };
    modifier_rank(tok.kind()).is_some()
        && !has_unformatted_leading_line_comment(ctx, tok)
        && !has_unformatted_trailing_line_comment(ctx, tok)
}

fn decl_leading_only(parts: &[Doc<'_>], decl_leading: &Doc<'_>) -> bool {
    parts.len() == 1 && !decl_leading.is_empty()
}

/// Canonical JLS modifier keyword order (JLS §8.1.1 / §8.3.1 / §8.4.3 / §8.1.1.2).
fn modifier_rank(kind: SyntaxKind) -> Option<u8> {
    match kind {
        SyntaxKind::PublicKw => Some(0),
        SyntaxKind::ProtectedKw => Some(1),
        SyntaxKind::PrivateKw => Some(2),
        SyntaxKind::AbstractKw => Some(3),
        SyntaxKind::DefaultKw => Some(4),
        SyntaxKind::StaticKw => Some(5),
        SyntaxKind::SealedKw => Some(6),
        SyntaxKind::NonSealedKw => Some(7),
        SyntaxKind::FinalKw => Some(8),
        SyntaxKind::TransientKw => Some(9),
        SyntaxKind::VolatileKw => Some(10),
        SyntaxKind::SynchronizedKw => Some(11),
        SyntaxKind::NativeKw => Some(12),
        SyntaxKind::StrictfpKw => Some(13),
        SyntaxKind::ValueKw => Some(14),
        _ => None,
    }
}

/// Formats `@Ann` or `@Ann(...)`.
pub(super) fn format_annotation<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    for elem in node.children_with_tokens() {
        parts.push(ctx.element(&elem));
    }
    ctx.b.concat(parts)
}

/// Formats `(...)` annotation argument list.
pub(super) fn format_annotation_arg_list<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::LParen, SyntaxKind::RParen, false)
}

/// Formats `key = value` inside an annotation argument list.
pub(super) fn format_annotation_elem_pair<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut after_eq = false;
    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Eq => {
                parts.push(ctx.b.space());
                parts.push(ctx.token(&t));
                parts.push(ctx.b.space());
                after_eq = true;
            }
            SyntaxElement::Node(n) if after_eq => {
                after_eq = false;
                if n.kind() == SyntaxKind::BinaryExpr {
                    // The annotation argument list already supplies a continuation indent
                    // for the pair; align operator continuations with it rather than nesting.
                    parts.push(format_binary_expr_aligned(ctx, &n));
                } else {
                    parts.push(ctx.format_node(&n));
                }
            }
            other => parts.push(ctx.element(&other)),
        }
    }
    ctx.b.concat(parts)
}

/// Formats `{ val1, val2 }` annotation array initializer.
pub(super) fn format_annotation_array_init<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::LBrace, SyntaxKind::RBrace, true)
}

/// Formats `(Param, ...)` formal parameter list.
pub(super) fn format_param_list<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    ctx.format_delimited_comma_list(node, SyntaxKind::LParen, SyntaxKind::RParen, false)
}

/// Formats a formal `Param`.
pub(super) fn format_param<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    format_typed_param_like(ctx, node)
}

/// Formats an explicit `ReceiverParam` (`Type [Outer.]this`).
pub(super) fn format_receiver_param<'a>(
    ctx: &mut FormatContext<'a, '_>,
    node: &SyntaxNode,
) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut saw_type = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Inline);
                parts.push(mod_doc);
                if ends_with_newline {
                    parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    parts.push(ctx.b.space());
                }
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

fn format_typed_param_like<'a>(ctx: &mut FormatContext<'a, '_>, node: &SyntaxNode) -> Doc<'a> {
    let mut parts = Vec::new();
    let mut saw_type = false;
    let mut prev_was_varargs = false;

    for elem in node.children_with_tokens() {
        match elem {
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Modifiers => {
                let (mod_doc, ends_with_newline) =
                    format_modifiers_with_trailing(ctx, &n, ModifierLayout::Inline);
                parts.push(mod_doc);
                if ends_with_newline {
                    parts.push(ctx.b.hard_line());
                } else if !mod_doc.is_empty() {
                    parts.push(ctx.b.space());
                }
            }
            SyntaxElement::Node(n) if n.kind() == SyntaxKind::Annotation => {
                // Varargs type-use annotation: `String @Ann ... args`
                parts.push(ctx.b.space());
                parts.push(format_annotation(ctx, &n));
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::DotDotDot => {
                // Space before `...` only if preceded by a varargs annotation.
                if let Some(prev) = t.parent().children().last()
                    && prev.kind() == SyntaxKind::Annotation
                {
                    parts.push(ctx.b.space());
                }
                parts.push(ctx.token(&t));
                prev_was_varargs = true;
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
                if saw_type || prev_was_varargs {
                    parts.push(ctx.b.space());
                }
                parts.push(ctx.token(&t));
                prev_was_varargs = false;
            }
            other => parts.push(ctx.element(&other)),
        }
    }

    ctx.b.concat(parts)
}

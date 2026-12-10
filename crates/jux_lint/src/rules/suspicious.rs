use super::{child, fix, has_comment, method_name, text, tokens};
use crate::context::LintContext;
use jux_diagnostics::Applicability;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

pub(super) fn check(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    match node.kind() {
        K::CatchClause => {
            if let Some(block) = child(node, K::Block) {
                let ignored = child(node, K::CatchParam).is_some_and(|p| {
                    p.child_tokens()
                        .any(|t| matches!(t.text(), "ignored" | "expected" | "_"))
                });
                if !ignored && block.children().next().is_none() && !has_comment(&block) {
                    ctx.emit(
                        "suspicious/empty-catch-block",
                        block.text_range(),
                        "empty catch block",
                        None,
                    );
                }
            }
        }
        K::SwitchBlock => switch_block(node, ctx),
        K::IfStmt | K::ForStmt | K::EnhancedForStmt | K::WhileStmt | K::DoWhileStmt => {
            control(node, ctx);
        }
        K::LiteralExpr => literal(node, ctx),
        K::ClassDecl | K::EnumDecl | K::RecordDecl => equals_without_hashcode(node, ctx),
        K::MethodDecl => {
            if method_name(node).as_deref() == Some("finalize")
                && child(node, K::ParamList)
                    .is_some_and(|p| p.children().all(|n| n.kind() != K::Param))
            {
                ctx.emit(
                    "suspicious/finalize-declaration",
                    node.text_range(),
                    "finalization is deprecated",
                    None,
                );
            }
        }
        K::NewExpr
            if child(node, K::ClassBody)
                .is_some_and(|body| body.children().any(|n| n.kind() == K::InitializerBlock)) =>
        {
            ctx.emit(
                "suspicious/double-brace-initialization",
                node.text_range(),
                "anonymous class with initializer",
                None,
            );
        }
        _ => {}
    }
}

fn literal(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    if let Some(tok) = node.first_token().filter(|t| t.kind() == K::IntLiteral) {
        let s = tok.text();
        if s.ends_with('l') {
            let mut replacement = s.to_owned();
            replacement.pop();
            replacement.push('L');
            let suggestion = fix(
                ctx,
                tok.text_range(),
                replacement,
                "Use uppercase long suffix",
                Applicability::Safe,
            );
            ctx.emit(
                "suspicious/lowercase-long-suffix",
                tok.text_range(),
                "lowercase l is easily confused with 1",
                Some(suggestion),
            );
        }
        let digits = s.trim_end_matches(['l', 'L']).replace('_', "");
        if digits.len() > 1
            && digits.starts_with('0')
            && digits.bytes().all(|b| (b'0'..=b'7').contains(&b))
        {
            ctx.emit(
                "suspicious/confusing-octal-literal",
                tok.text_range(),
                "leading zero denotes octal",
                None,
            );
        }
    }
}

fn equals_without_hashcode(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    if let Some(body) = node
        .children()
        .find(|n| matches!(n.kind(), K::ClassBody | K::EnumBody))
    {
        let methods: Vec<_> = body
            .children()
            .filter(|n| n.kind() == K::MethodDecl)
            .collect();
        let equals = methods.iter().find(|m| {
            method_name(m).as_deref() == Some("equals")
                && child(m, K::ParamList).is_some_and(|p| {
                    let params: Vec<_> = p.children().filter(|n| n.kind() == K::Param).collect();
                    params.len() == 1
                        && child(&params[0], K::ClassType).is_some_and(|ty| {
                            matches!(text(&ty, ctx.source), "Object" | "java.lang.Object")
                        })
                })
        });
        if let Some(equals) = equals
            && !methods.iter().any(|m| {
                method_name(m).as_deref() == Some("hashCode")
                    && child(m, K::ParamList)
                        .is_some_and(|p| p.children().all(|n| n.kind() != K::Param))
            })
        {
            ctx.emit(
                "suspicious/equals-without-hashcode",
                equals.text_range(),
                "equals declared without hashCode",
                None,
            );
        }
    }
}

fn is_statement(k: K) -> bool {
    matches!(
        k,
        K::Block
            | K::IfStmt
            | K::ForStmt
            | K::EnhancedForStmt
            | K::WhileStmt
            | K::DoWhileStmt
            | K::SwitchStmt
            | K::TryStmt
            | K::SynchronizedStmt
            | K::ReturnStmt
            | K::ThrowStmt
            | K::BreakStmt
            | K::ContinueStmt
            | K::AssertStmt
            | K::LabeledStmt
            | K::ExprStmt
            | K::EmptyStmt
    )
}

fn control(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    for (index, body) in node
        .children()
        .filter(|n| is_statement(n.kind()))
        .enumerate()
    {
        if body.kind() == K::EmptyStmt {
            ctx.emit(
                "suspicious/empty-control-body",
                body.text_range(),
                "empty control body",
                None,
            );
        }
        if body.kind() != K::Block
            && !(node.kind() == K::IfStmt && index == 1 && body.kind() == K::IfStmt)
        {
            // Wrapping an unbraced nested if can change which if owns an else.
            let applicability = if body.kind() == K::IfStmt {
                Applicability::Unsafe
            } else {
                Applicability::Safe
            };
            let replacement = format!("{{ {} }}", text(&body, ctx.source));
            let suggestion = fix(
                ctx,
                body.text_range(),
                replacement,
                "Add braces",
                applicability,
            );
            ctx.emit(
                "suspicious/missing-control-braces",
                body.text_range(),
                "control body has no braces",
                Some(suggestion),
            );
        }
    }
    if matches!(
        node.kind(),
        K::IfStmt | K::WhileStmt | K::DoWhileStmt | K::ForStmt
    ) {
        // Only a top-level assignment is reported; parenthesized assignments used as
        // operands of comparisons are a common intentional idiom.
        if let Some(condition) = node
            .children()
            .find(|n| matches!(n.kind(), K::AssignExpr | K::ParenExpr))
        {
            let mut current = condition;
            while current.kind() == K::ParenExpr {
                let Some(inner) = current.children().next() else {
                    break;
                };
                current = inner;
            }
            if current.kind() == K::AssignExpr {
                ctx.emit(
                    "suspicious/assignment-in-condition",
                    current.text_range(),
                    "assignment used as a condition",
                    None,
                );
            }
        }
    }
}

fn switch_block(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let groups: Vec<_> = node
        .children()
        .filter(|n| matches!(n.kind(), K::SwitchGroup | K::SwitchRule))
        .collect();
    let default = groups.iter().position(|g| {
        g.children()
            .filter(|n| n.kind() == K::SwitchLabel)
            .any(|label| tokens(&label).any(|t| t.kind() == K::DefaultKw))
    });
    if default.is_none() {
        ctx.emit(
            "suspicious/missing-switch-default",
            node.text_range(),
            "switch has no default label",
            None,
        );
    } else if default.is_some_and(|i| i + 1 < groups.len()) {
        ctx.emit(
            "suspicious/default-not-last",
            groups[default.unwrap_or(0)].text_range(),
            "default label is not last",
            None,
        );
    }
    for pair in groups.windows(2) {
        let group = &pair[0];
        if group.kind() != K::SwitchGroup {
            continue;
        }
        let last = group
            .children()
            .filter(|n| n.kind() != K::SwitchLabel)
            .last();
        if let Some(last) = last {
            let comment = tokens(group)
                .flat_map(|t| t.leading_trivia().into_iter().chain(t.trailing_trivia()))
                .chain(
                    pair[1]
                        .first_token()
                        .into_iter()
                        .flat_map(|t| t.leading_trivia()),
                )
                .any(|tr| {
                    tr.kind().is_comment() && {
                        let s = tr.text().to_ascii_lowercase().replace(['-', ' '], "");
                        s.contains("fallthrough") || s.contains("fallsthrough")
                    }
                });
            if !terminates(&last) && !comment {
                ctx.emit(
                    "suspicious/switch-fallthrough",
                    group.text_range(),
                    "switch group may fall through",
                    None,
                );
            }
        }
    }
}

fn terminates(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::BreakStmt | K::ReturnStmt | K::ThrowStmt | K::ContinueStmt | K::YieldStmt => true,
        K::Block => node.children().last().is_some_and(|n| terminates(&n)),
        K::IfStmt => {
            let statements: Vec<_> = node.children().filter(|n| is_statement(n.kind())).collect();
            statements.len() == 2 && statements.iter().all(terminates)
        }
        _ => false,
    }
}

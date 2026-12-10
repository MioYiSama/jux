use super::{child, text};
use crate::context::LintContext;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

pub(super) fn check(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    if !matches!(
        node.kind(),
        K::MethodDecl | K::ConstructorDecl | K::CompactConstructorDecl
    ) {
        return;
    }
    if ![
        "complexity/cyclomatic-complexity",
        "complexity/too-many-parameters",
        "complexity/deep-nesting",
        "complexity/method-too-long",
    ]
    .iter()
    .any(|code| ctx.is_enabled(code))
    {
        return;
    }
    if let Some(params) = child(node, K::ParamList) {
        let count = params
            .children()
            .filter(|n| matches!(n.kind(), K::Param | K::ReceiverParam))
            .count();
        let max = ctx.threshold("complexity/too-many-parameters", 7);
        if count > max {
            ctx.emit(
                "complexity/too-many-parameters",
                params.text_range(),
                format!("{count} parameters exceeds {max}"),
                None,
            );
        }
    }
    let lines = text(node, ctx.source)
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1;
    let max = ctx.threshold("complexity/method-too-long", 100);
    if lines > max {
        ctx.emit(
            "complexity/method-too-long",
            node.text_range(),
            format!("{lines} lines exceeds {max}"),
            None,
        );
    }
    check_body(node, ctx);
}

fn check_body(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let Some(body) = child(node, K::Block) else {
        return;
    };
    let mut complexity = 1usize;
    let mut deepest = 0usize;
    let mut stack = vec![(body, 0usize)];
    while let Some((current, depth)) = stack.pop() {
        let kind = current.kind();
        if matches!(
            kind,
            K::LambdaExpr
                | K::ClassDecl
                | K::InterfaceDecl
                | K::EnumDecl
                | K::RecordDecl
                | K::MethodDecl
                | K::ConstructorDecl
        ) {
            continue;
        }
        let nesting = matches!(
            kind,
            K::IfStmt
                | K::ForStmt
                | K::EnhancedForStmt
                | K::WhileStmt
                | K::DoWhileStmt
                | K::SwitchStmt
                | K::TryStmt
                | K::SynchronizedStmt
        );
        let next = depth + usize::from(nesting);
        deepest = deepest.max(next);
        if matches!(
            kind,
            K::IfStmt
                | K::ForStmt
                | K::EnhancedForStmt
                | K::WhileStmt
                | K::DoWhileStmt
                | K::CatchClause
                | K::TernaryExpr
                | K::SwitchLabel
        ) {
            complexity += 1;
        }
        if kind == K::BinaryExpr
            && current
                .child_tokens()
                .any(|t| matches!(t.kind(), K::AmpAmp | K::PipePipe))
        {
            complexity += 1;
        }
        stack.extend(current.children().map(|n| (n, next)));
    }
    let max = ctx.threshold("complexity/cyclomatic-complexity", 15);
    if complexity > max {
        ctx.emit(
            "complexity/cyclomatic-complexity",
            node.text_range(),
            format!("complexity {complexity} exceeds {max}"),
            None,
        );
    }
    let max = ctx.threshold("complexity/deep-nesting", 4);
    if deepest > max {
        ctx.emit(
            "complexity/deep-nesting",
            node.text_range(),
            format!("nesting depth {deepest} exceeds {max}"),
            None,
        );
    }
}
